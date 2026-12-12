//! Parsing and state application for tool invocations and results.

use std::time::Instant;

use minicore_host_core::local_tools::{CommandResult, OutputData};
use minicore_host_core::{ToolCallState, ToolCallStateData, ToolInvocationData, ToolResultData};
use minicore_host_protocol::Timestamp;
use minicore_host_runtime::tools::ToolResultOutcome;
use serde_json::Value;

use super::format::{agent_subject, json_display, json_lines, json_tail};
use super::{AgentReceipt, EXPANDED_ROWS, ToolCall, ToolState};
use crate::transcript::agent_card;

impl ToolCall {
    /// Only complete invocation arguments enter the card.
    pub fn set_arguments(&mut self, arguments: &Value) {
        self.arguments = Some(arguments.clone());
        self.arguments_display = Some(json_display(arguments));
        let string = |key: &str| arguments.get(key).and_then(Value::as_str);
        self.detail = if self.name == "agent" {
            agent_subject(arguments)
        } else {
            string("path")
                .or_else(|| string("command"))
                .or_else(|| string("query"))
                .or_else(|| string("pattern"))
                .or_else(|| string("description"))
                .unwrap_or("")
                .lines()
                .next()
                .unwrap_or("")
                .to_owned()
        };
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

    /// What an `agent` wait returned, in words; other results keep their body.
    fn agent_wait_text(&self, content: &str) -> Option<&'static str> {
        if !(self.name == "agent" && self.detail.starts_with("wait")) {
            return None;
        }
        let value: Value = serde_json::from_str(content).ok()?;
        match value["status"].as_str()? {
            "input_available" => Some("A delegated result or new input arrived\n"),
            "timed_out" => Some("Nothing arrived before the wait timed out\n"),
            _ => None,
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
        if self.name == "agent" {
            self.detail = agent_card::head(&agent_subject(arguments), 512).to_owned();
            return;
        }
        self.detail = ["command", "path", "query", "pattern", "description"]
            .iter()
            .find_map(|key| arguments.get(key).and_then(Value::as_str))
            .map(|text| agent_card::head(text.lines().next().unwrap_or(""), 512).to_owned())
            .unwrap_or_default();
    }

    pub fn apply_preview_result(&mut self, result: &ToolResultData) {
        self.output.clear();
        self.output_dropped = 0;
        self.output_lines = None;
        self.output_from_result = false;
        self.truncated = false;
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
        let content = self.agent_wait_text(content).unwrap_or(content);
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
                .and_then(|value| value["error"]["message"].as_str())
                .map(str::to_owned);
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
                            return Some(format!(
                                "{}{}\n",
                                error["message"].as_str().unwrap_or("failed"),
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
                    let display =
                        formatted
                            .filter(|_| self.name != "bash" || preview)
                            .map(|value| {
                                if preview {
                                    json_tail(value)
                                } else {
                                    json_display(value)
                                }
                            });
                    // An unrecognized bash result keeps its existing pretty-JSON tail.
                    let bash_json =
                        formatted
                            .filter(|_| self.name == "bash" && !preview)
                            .map(|value| {
                                serde_json::to_string_pretty(value).expect("JSON values serialize")
                            });
                    self.truncated |= display.as_ref().is_some_and(|(_, truncated)| *truncated);
                    let body = read_text
                        .or(display.as_ref().map(|(text, _)| text.as_str()))
                        .or(bash_json.as_deref())
                        .unwrap_or(content);
                    self.output_lines =
                        Some(formatted.map_or_else(|| body.lines().count(), json_lines));
                    if preview {
                        self.truncated |= body.len() > agent_card::PREVIEW_BYTES;
                        self.push_output(agent_card::tail(body, agent_card::PREVIEW_BYTES));
                    } else if self.name == "bash" {
                        self.push_output(body);
                    } else {
                        self.push_head(body);
                    }
                }
            }
            self.output_from_result = true;
        }
        if preview {
            let drop = self.output.len().saturating_sub(EXPANDED_ROWS + 1);
            self.output.drain(..drop);
            self.output_dropped += drop;
            self.output.shrink_to_fit();
        } else {
            self.settle();
        }
    }
}
