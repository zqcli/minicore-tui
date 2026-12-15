//! Presentation blocks identified by native Host facts.

use std::time::Duration;

use minicore_host_protocol::{MessageMode, MessageSource, Timestamp, TurnId, TurnOutcome};

use super::{ToolCall, WebSearchStep};

/// Distinguishes Host native history replacement from a confirmed external
/// backend compaction (which never claims replacement of Host history).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CompactionScope {
    Native {
        source_position: u64,
        covered_items: u64,
    },
    External {
        compaction_id: String,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UserKind {
    Prompt,
    Steering,
    FollowUp,
    /// A child Session's settled result, delivered to its delegating parent.
    Delegated,
}

#[derive(Clone, Debug)]
pub enum Block {
    User {
        text: String,
        kind: UserKind,
        at: Option<Timestamp>,
        expanded: Option<bool>,
    },
    /// An agent-originated task, steer, or follow-up message received from a
    /// parent, peer, child, or external agent (distinct from human user input).
    AgentMessage {
        text: String,
        source: MessageSource,
        mode: Option<MessageMode>,
        at: Option<Timestamp>,
        expanded: Option<bool>,
    },
    Assistant {
        key: RequestKey,
        reasoning: String,
        text: String,
        streaming: bool,
        partial: bool,
        expanded: Option<bool>,
    },
    Tool(Box<ToolCall>),
    WebSearch(Box<WebSearchStep>),
    TurnEnd {
        turn_id: TurnId,
        outcome: TurnOutcome,
        finished_at: Option<Timestamp>,
        reason: Option<String>,
        fault_code: Option<u16>,
        duration: Option<Duration>,
        requests: u64,
        tool_rounds: u64,
        changes: Option<ChangeSummary>,
    },
    Summary {
        text: String,
    },
    Compaction {
        /// Presentation owner, from native history boundaries when not explicit.
        turn_id: Option<TurnId>,
        scope: CompactionScope,
        context_tokens: Option<minicore_host_protocol::CompactionContextTokens>,
        summary: String,
        expanded: Option<bool>,
    },
    EarlierHistory {
        hidden_items: u64,
    },
}

/// Seed history has a native position but no fabricated execution identity.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum RequestKey {
    Response {
        turn_id: TurnId,
        response_index: u64,
    },
    History {
        position: u64,
    },
}

impl RequestKey {
    pub fn response(turn_id: TurnId, response_index: u64) -> Self {
        Self::Response {
            turn_id,
            response_index,
        }
    }

    pub fn turn_id(&self) -> Option<&TurnId> {
        match self {
            Self::Response { turn_id, .. } => Some(turn_id),
            Self::History { .. } => None,
        }
    }
}

impl Block {
    pub(crate) fn is_thinking(&self) -> bool {
        matches!(self, Self::Assistant { streaming: true, text, .. } if text.trim().is_empty())
    }

    pub fn turn_id(&self) -> Option<&TurnId> {
        match self {
            Self::Assistant { key, .. } => key.turn_id(),
            Self::Tool(call) => call.key.turn_id(),
            Self::WebSearch(step) => step.key.request.turn_id(),
            Self::TurnEnd { turn_id, .. } => Some(turn_id),
            Self::Compaction { turn_id, .. } => turn_id.as_ref(),
            _ => None,
        }
    }
}

/// Successful file write operations, not unique paths or changed lines.
pub type ChangeSummary = std::num::NonZeroUsize;
