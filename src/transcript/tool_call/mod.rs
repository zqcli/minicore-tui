//! Real tool invocations and their bounded presentation output.

mod format;
mod parse;
#[cfg(test)]
mod tests;

use std::time::{Duration, Instant};

use minicore_host_core::DelegationAssociation;
use minicore_host_core::local_tools::CommandStatus;
use minicore_host_protocol::{Timestamp, ToolCallId, ToolCallRef, TurnId};
use minicore_host_runtime::tools::ToolResultOutcome;
use serde_json::Value;

pub const EXPANDED_ROWS: usize = 200;
pub const OUTPUT_TAIL_LINES: usize = 400;
pub const OUTPUT_TAIL_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum ToolKey {
    Call(ToolCallRef),
    History {
        position: u64,
        tool_call_id: ToolCallId,
    },
}

impl ToolKey {
    pub fn turn_id(&self) -> Option<&TurnId> {
        match self {
            Self::Call(key) => Some(&key.turn_id),
            Self::History { .. } => None,
        }
    }

    pub fn tool_call_id(&self) -> &ToolCallId {
        match self {
            Self::Call(key) => &key.tool_call_id,
            Self::History { tool_call_id, .. } => tool_call_id,
        }
    }

    pub fn call_ref(&self) -> Option<&ToolCallRef> {
        match self {
            Self::Call(key) => Some(key),
            Self::History { .. } => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ToolCall {
    pub key: ToolKey,
    pub response_index: Option<u64>,
    pub name: String,
    pub arguments: Option<Value>,
    pub detail: String,
    pub state: ToolState,
    pub delegations: Vec<DelegationAssociation>,
    pub agent_card: Option<Box<super::agent_card::AgentCard>>,
    /// A native local-tool operation error, distinct from its execution outcome.
    pub result_error: Option<String>,
    pub recorded_at: Option<Timestamp>,
    pub started_at: Option<Instant>,
    pub duration: Option<Duration>,
    pub exit_code: Option<i64>,
    pub command_status: Option<CommandStatus>,
    pub signal: Option<i32>,
    pub cleanup_errors: Vec<String>,
    pub output: Vec<String>,
    pub output_dropped: usize,
    pub output_lines: Option<usize>,
    pub truncated: bool,
    pub expanded: Option<bool>,
    output_from_result: bool,
    result_seen: bool,
    arguments_display: Option<(String, bool)>,
    edit_input: Option<String>,
    pub(super) agent_receipt: Option<AgentReceipt>,
}

#[derive(Clone, Debug)]
pub(super) enum AgentReceipt {
    Team { used: u64, limit: u64 },
    Children(Box<[String]>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolState {
    Pending,
    Running,
    Succeeded,
    Failed,
    Denied,
    Cancelled,
    Interrupted,
}

impl ToolState {
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Succeeded | Self::Failed | Self::Denied | Self::Cancelled
        )
    }

    pub fn from_outcome(outcome: ToolResultOutcome) -> Self {
        match outcome {
            ToolResultOutcome::Success | ToolResultOutcome::InputProvided => Self::Succeeded,
            ToolResultOutcome::Failed => Self::Failed,
            ToolResultOutcome::Denied => Self::Denied,
            ToolResultOutcome::Cancelled => Self::Cancelled,
        }
    }
}

impl ToolCall {
    pub fn new(key: ToolCallRef, name: impl Into<String>) -> Self {
        Self::with_key(ToolKey::Call(key), name)
    }

    pub fn with_key(key: ToolKey, name: impl Into<String>) -> Self {
        Self {
            key,
            response_index: None,
            name: name.into(),
            arguments: None,
            detail: String::new(),
            state: ToolState::Pending,
            delegations: Vec::new(),
            agent_card: None,
            result_error: None,
            recorded_at: None,
            started_at: None,
            duration: None,
            exit_code: None,
            command_status: None,
            signal: None,
            cleanup_errors: Vec::new(),
            output: Vec::new(),
            output_dropped: 0,
            output_lines: None,
            truncated: false,
            expanded: None,
            output_from_result: false,
            result_seen: false,
            arguments_display: None,
            edit_input: None,
            agent_receipt: None,
        }
    }

    pub fn is_file_write(&self) -> bool {
        matches!(self.name.as_str(), "write" | "edit" | "apply_patch")
    }

    pub(crate) fn is_output_from_result(&self) -> bool {
        self.output_from_result
    }

    pub fn set_state(&mut self, state: ToolState) {
        if (!self.state.is_terminal() && self.state != ToolState::Interrupted)
            || state.is_terminal()
        {
            self.state = state;
        }
    }

    /// For `agent` tool calls, returns the action name (`create`, `send`, `inspect`, `wait`, …).
    pub fn agent_action(&self) -> Option<&str> {
        (self.name == "agent")
            .then(|| self.arguments.as_ref()?.get("action")?.as_str())
            .flatten()
    }

    pub fn expanded_input(&self) -> Option<&str> {
        let key = match self.name.as_str() {
            "bash" => "command",
            "write" => "content",
            "apply_patch" => "patch",
            "edit" => return self.edit_input.as_deref(),
            _ => return None,
        };
        self.arguments.as_ref()?.get(key)?.as_str()
    }

    /// A bounded, already formatted view of the complete native arguments.
    pub fn argument_display(&self) -> Option<(&str, bool)> {
        self.arguments_display
            .as_ref()
            .map(|(text, truncated)| (text.as_str(), *truncated))
    }

    pub fn is_running(&self) -> bool {
        self.state == ToolState::Running
    }

    pub fn has_result(&self) -> bool {
        self.result_seen
    }

    pub fn is_delegation_receipt(&self) -> bool {
        self.agent_card.is_none()
            && !self.delegations.is_empty()
            && self.key.call_ref().is_some_and(|key| {
                self.delegations
                    .iter()
                    .all(|association| &association.origin != key)
            })
    }

    pub fn is_expanded(&self, all_expanded: bool) -> bool {
        self.expanded.unwrap_or(all_expanded)
    }

    pub fn toggle_expanded(&mut self, all_expanded: bool) {
        let expanded = !self.is_expanded(all_expanded);
        self.expanded = (expanded != all_expanded).then_some(expanded);
    }

    pub fn output_content(&self) -> Vec<&str> {
        let mut lines: Vec<_> = self.output.iter().map(String::as_str).collect();
        if lines.last() == Some(&"") {
            lines.pop();
        }
        lines
    }
}
