//! Parsing and state application for tool invocations and results.

use std::time::Instant;

use minicore_host_core::local_tools::{CommandResult, OutputData};
use minicore_host_core::{ToolCallState, ToolCallStateData, ToolInvocationData, ToolResultData};
use minicore_host_protocol::Timestamp;
use minicore_host_runtime::tools::ToolResultOutcome;
use serde_json::Value;

use super::format::{
    argument_subject, json_display, json_head, json_lines, json_tail, json_tail_bounded,
};
use super::{AgentReceipt, OUTPUT_TAIL_BYTES, ToolCall, ToolState};
use crate::transcript::agent_card;

impl ToolCall {
    /// Only complete invocation arguments enter the card.
    pub fn set_arguments(&mut self, arguments: &Value) {
        self.arguments = Some(arguments.clone());
        self.arguments_display = Some(json_display(arguments));
        let string = |key: &str| arguments.get(key).and_then(Value::as_str);
        self.detail = argument_subject(&self.name, arguments);
        self.edit_input = if self.name == "edit" {
            string("old_text")
                .zip(string("new_text"))
                .map(|(old, new)| {
                    old.lines()
                        .map(|line| format!("-{line}\n"))
                        .chain(new.lines().map(|line| format!("+{line}\n")))
                        .collect()
                })
        } else {
            None
        };
        if let Some(card) = self.agent_card.as_deref_mut() {
            if card.task.is_empty()
                && let Some(text) = string("text")
            {
                card.task = agent_card::head(text, 512).to_owned();
            }
            if card.association.name.is_none()
                && let Some(member) = string("member").filter(|member| !member.trim().is_empty())
            {
                card.association.name = Some(member.trim().to_owned());
            }
            if card.agent_name.is_none()
                && let Some(name) = string("agent")
                    .or_else(|| string("name"))
                    .filter(|name| !name.trim().is_empty())
            {
                card.agent_name = Some(name.trim().to_owned());
            }
            if card.role_name.is_none()
                && let Some(role) = arguments
                    .pointer("/settings/role/name")
                    .and_then(Value::as_str)
                    .filter(|role| !role.trim().is_empty())
            {
                card.role_name = Some(role.trim().to_owned());
            }
        }
    }

    pub fn apply_invocation(&mut self, invocation: &ToolInvocationData) {
        self.name.clone_from(&invocation.name);
        self.set_arguments(&invocation.arguments);
        self.set_state(ToolState::Running);
        if !self.state.is_terminal() && self.started_at.is_none() {
            self.started_at = Some(Instant::now());
        }
        if self.recorded_at.is_none() {
            self.recorded_at = Some(Timestamp::now());
        }
    }

    pub fn apply_state(&mut self, state: &ToolCallStateData) {
        self.name.clone_from(&state.name);
        self.response_index = Some(state.response_index);
        self.delegations.clone_from(&state.delegations);
        if let Some(outcome) = state.outcome {
            self.set_state(ToolState::from_outcome(outcome));
        } else {
            match state.state {
                ToolCallState::Pending => self.set_state(ToolState::Pending),
                ToolCallState::Running => self.set_state(ToolState::Running),
                ToolCallState::Finished => {}
            }
        }
    }

    pub fn set_preview_arguments(&mut self, arguments: &Value) {
        self.detail = agent_card::head(&argument_subject(&self.name, arguments), 512).to_owned();
    }

    pub fn apply_preview_result(&mut self, result: &ToolResultData) {
        self.output.clear();
        self.output_dropped = 0;
        self.output_lines = None;
        self.output_from_result = false;
        self.truncated = false;
        self.apply_result_inner(result, true);
    }

    pub(crate) fn apply_preview_result_preserving_output(&mut self, result: &ToolResultData) {
        self.apply_result_inner(result, true);
    }

    pub fn apply_result(&mut self, result: &ToolResultData) {
        self.apply_result_inner(result, false);
    }

    fn apply_result_inner(&mut self, result: &ToolResultData, preview: bool) {
        self.result_seen = true;
        self.set_state(ToolState::from_outcome(result.outcome));
        self.duration = self
            .duration
            .or_else(|| self.started_at.map(|start| start.elapsed()));
        let content = result.output.content().as_str();
        let command = (self.name == "bash")
            .then(|| serde_json::from_str::<CommandResult>(content).ok())
            .flatten();
        if let Some(command) = &command {
            self.exit_code = command.exit_code.map(i64::from).or(self.exit_code);
            self.command_status = Some(command.status);
            self.signal = command.signal.or(self.signal);
            if !command.cleanup_errors.is_empty() {
                self.cleanup_errors = command.cleanup_errors.clone();
            }
        }
        let parsed = command
            .is_none()
            .then(|| serde_json::from_str::<Value>(content).ok())
            .flatten();
        if self.is_file_write() || matches!(self.name.as_str(), "read" | "bash") {
            self.result_error = parsed
                .as_ref()
                .filter(|value| value["status"] == "failed")
                .map(|value| {
                    value["error"]["message"]
                        .as_str()
                        .filter(|msg| !msg.trim().is_empty())
                        .map_or_else(|| json_head(value, 512).0, str::to_owned)
                });
        }
        if self.name == "agent" {
            self.agent_receipt = parsed
                .as_ref()
                .filter(|_| result.outcome == ToolResultOutcome::Success)
                .and_then(|value| match value["kind"].as_str()? {
                    "team.inspect" => {
                        let capacity = &value["delegation_capacity"];
                        Some(AgentReceipt::Team {
                            used: capacity["used"].as_u64()?,
                            limit: capacity["limit"].as_u64()?,
                        })
                    }
                    "children.send" => Some(AgentReceipt::Children(
                        value["deliveries"]
                            .as_array()?
                            .iter()
                            .filter(|row| row["status"] == "accepted")
                            .filter_map(|row| row["session_id"].as_str().map(str::to_owned))
                            .collect(),
                    )),
                    _ => None,
                });
        }
        if result.outcome == ToolResultOutcome::Failed && self.result_error.is_none() {
            self.result_error = parsed
                .as_ref()
                .and_then(|value| value["error"]["message"].as_str())
                .map(str::to_owned)
                .or_else(|| {
                    if command.is_some() {
                        return None;
                    }
                    let trimmed = content.trim();
                    (!trimmed.is_empty()).then(|| trimmed.chars().take(512).collect())
                });
        }
        if self.output.is_empty() {
            match command
                .as_ref()
                .map(|command| (&command.stdout.output, &command.stderr.output))
            {
                Some((OutputData::Utf8(stdout), OutputData::Utf8(stderr))) => {
                    self.output_lines = Some(stdout.lines().count() + stderr.lines().count());
                    let limit = if preview {
                        agent_card::PREVIEW_BYTES
                    } else {
                        usize::MAX
                    };
                    self.truncated |= stdout.len().saturating_add(stderr.len()) > limit;
                    let stderr = agent_card::tail(stderr, limit);
                    let stdout = agent_card::tail(stdout, limit.saturating_sub(stderr.len()));
                    self.push_output(stdout);
                    if !stdout.trim().is_empty() && !stderr.trim().is_empty() {
                        // Both streams interleave in one card; mark where stderr starts.
                        self.push_output(if stdout.ends_with('\n') {
                            "── stderr ──\n"
                        } else {
                            "\n── stderr ──\n"
                        });
                    }
                    self.push_output(stderr);
                }
                _ => {
                    let read_text = parsed
                        .as_ref()
                        .filter(|value| {
                            self.name == "read"
                                && value["status"] == "ok"
                                && value["kind"] == "file"
                        })
                        .and_then(|value| value["text"].as_str());
                    // Failures and directory listings read as text, not JSON.
                    let readable = parsed.as_ref().and_then(|value| {
                        if value["status"] == "failed" {
                            let error = &value["error"];
                            let message = error["message"]
                                .as_str()
                                .filter(|msg| !msg.trim().is_empty())?;
                            return Some(format!(
                                "{message}{}\n",
                                error["code"]
                                    .as_str()
                                    .map(|code| format!(" ({code})"))
                                    .unwrap_or_default()
                            ));
                        }
                        let entries = value["entries"]
                            .as_array()
                            .filter(|_| self.name == "read" && value["kind"] == "directory")?;
                        let mut listing = String::new();
                        for entry in entries {
                            listing.push_str(entry["name"].as_str().unwrap_or("?"));
                            if entry["kind"] == "directory" {
                                listing.push('/');
                            }
                            listing.push('\n');
                        }
                        if let Some(next) = value["next_offset"].as_u64() {
                            listing.push_str(&format!("… more from offset {next}\n"));
                        }
                        Some(listing)
                    });
                    let read_text = read_text.or(readable.as_deref());
                    let formatted = parsed.as_ref().filter(|_| read_text.is_none());
                    let mut dropped_prefix_lines = 0;
                    let display = formatted.map(|value| match (self.name == "bash", preview) {
                        (_, true) => {
                            let (text, truncated, dropped) = json_tail(value);
                            dropped_prefix_lines = dropped;
                            (text, truncated)
                        }
                        (true, false) => {
                            let (text, truncated, dropped) =
                                json_tail_bounded(value, OUTPUT_TAIL_BYTES);
                            dropped_prefix_lines = dropped;
                            (text, truncated)
                        }
                        (false, false) => json_display(value),
                    });
                    self.truncated |= display.as_ref().is_some_and(|(_, truncated)| *truncated);
                    let body = read_text
                        .or(display.as_ref().map(|(text, _)| text.as_str()))
                        .unwrap_or(content);
                    self.output_lines =
                        Some(formatted.map_or_else(|| body.lines().count(), json_lines));
                    if preview {
                        self.truncated |= body.len() > agent_card::PREVIEW_BYTES;
                        let tail = agent_card::tail(body, agent_card::PREVIEW_BYTES);
                        if tail.len() < body.len() {
                            dropped_prefix_lines += body[..body.len() - tail.len()]
                                .bytes()
                                .filter(|&b| b == b'\n')
                                .count();
                        }
                        self.push_output(tail);
                        self.output_dropped += dropped_prefix_lines;
                    } else if self.name == "bash" {
                        self.push_output(body);
                        self.output_dropped += dropped_prefix_lines;
                    } else {
                        self.push_head(body);
                    }
                }
            }
            self.output_from_result = true;
        }
        if preview {
            self.trim_tail_to_expanded();
            self.output.shrink_to_fit();
        } else {
            self.settle();
        }
    }
}
