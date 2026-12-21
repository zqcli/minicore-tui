//! Presentation blocks and the per-block layout cache.

pub mod agent_card;
pub mod block;
mod group;
mod history;
mod insert;
pub mod layout;
#[cfg(test)]
mod tests;
mod tokens;
mod tool_call;
pub mod web_search;

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use minicore_host_protocol::{MessageId, Timestamp, ToolCallRef, TurnId};
use minicore_host_runtime::model::WebSearchPhase;
use serde_json::Value;

pub use agent_card::ParentActions;
pub use block::{Block, ChangeSummary, RequestKey, UserKind};
pub use history::{to_markdown, write_markdown};
pub use tokens::{LatestResponseMetrics, RunUsage, TokenTotals};
pub use tool_call::{EXPANDED_ROWS, ToolCall, ToolKey, ToolState};
pub use web_search::{WebSearchKey, WebSearchPhaseEntry, WebSearchStep};

/// Wall time between two Host timestamps; none if the clock went backwards.
pub fn elapsed(start: Timestamp, end: Timestamp) -> Option<std::time::Duration> {
    let start = crate::ui::blocks::timestamp(start);
    let end = crate::ui::blocks::timestamp(end);
    std::time::Duration::try_from(end.duration_since(start)).ok()
}

/// Tool inputs describe intent. Only `changes.diff` compares the actual bytes.
pub fn turn_changes<'a>(
    blocks: impl IntoIterator<Item = &'a Block>,
    turn: &TurnId,
) -> Option<ChangeSummary> {
    let writes = blocks
        .into_iter()
        .filter(|block| {
            matches!(block, Block::Tool(call)
            if call.key.turn_id() == Some(turn)
                && call.state == ToolState::Succeeded
                && call.result_error.is_none()
                && call.is_file_write())
        })
        .count();
    ChangeSummary::new(writes)
}

fn next_revision() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Debug, Default)]
pub struct Transcript {
    /// Globally unique on mutation, including across diverging transcript clones.
    mutation_epoch: u64,
    blocks: Vec<Block>,
    metadata: Vec<BlockMeta>,
    tokens: TokenTotals,
    usage_positions: std::collections::HashSet<u64>,
    last_preview_usage: Option<u64>,
    latest_response: Option<LatestResponseMetrics>,
    latest_compaction_position: Option<u64>,
    history_projection: Option<(Option<TurnId>, u64)>,
}

#[derive(Clone, Debug)]
struct BlockMeta {
    revision: u64,
    preview_revision: u64,
    history: Vec<HistorySource>,
    user: Option<UserIdentity>,
    delegated: Option<Box<crate::delegated::Provenance>>,
    grouping: Grouping,
    /// Drawn inside an Agent card: a later send into its child or its result.
    absorbed: bool,
    /// Reported usage associated with this assistant block.
    usage: Option<RunUsage>,
}

impl Default for BlockMeta {
    fn default() -> Self {
        Self {
            revision: next_revision(),
            preview_revision: 0,
            history: Vec::new(),
            user: None,
            delegated: None,
            grouping: Grouping::None,
            absorbed: false,
            usage: None,
        }
    }
}

/// How a Turn's work folds. Each run of work between two user messages (a
/// steer splits a Turn) is one group: its tools, thinking and the notes the
/// model wrote between tool calls. The text that ends the run is its answer
/// and stays outside.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Grouping {
    #[default]
    None,
    /// The group's first step: draws the summary row and, closed, the latest
    /// step under it; open, itself.
    Head {
        turn: TurnId,
        segment: usize,
        summary: Box<GroupSummary>,
        open: bool,
    },
    /// A later step: draws nothing while the group is closed.
    Member {
        turn: TurnId,
        segment: usize,
        open: bool,
    },
    /// The final assistant message of a finished grouped run when it carries
    /// thinking: its thinking folds inside the group while its answer stays out.
    /// When the run had no earlier steps (thinking-only Turn), `summary` carries
    /// the `Worked` row directly on this block.
    Tail {
        turn: TurnId,
        segment: usize,
        summary: Option<Box<GroupSummary>>,
        open: bool,
    },
}

impl Grouping {
    pub fn is_open(&self) -> bool {
        match self {
            Self::None => true,
            Self::Head { open, .. } | Self::Member { open, .. } | Self::Tail { open, .. } => *open,
        }
    }

    fn key(&self) -> Option<(&TurnId, usize)> {
        match self {
            Self::None => None,
            Self::Head { turn, segment, .. }
            | Self::Member { turn, segment, .. }
            | Self::Tail { turn, segment, .. } => Some((turn, *segment)),
        }
    }
}

/// Work counters and, only while live, the newest step for the preview row.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GroupSummary {
    /// Still running: `Working` instead of `Worked`.
    pub live: bool,
    pub interrupted: bool,
    /// The newest step is still actively streaming thinking.
    pub thinking: bool,
    pub started_at: Option<Timestamp>,
    pub duration: Option<std::time::Duration>,
    pub tools: usize,
    pub searches: usize,
    pub changes: Option<ChangeSummary>,
    pub latest: Option<(StepKind, String)>,
    pub run_usage: Option<RunUsage>,
    /// True when the active Turn is passively blocked only on `agent(wait)`.
    pub waiting_on_tasks: bool,
}

/// Passive wait state when the active Turn is blocked only on `agent(wait)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WaitingOnTasks {
    pub members: Vec<String>,
    pub started_at: Option<Instant>,
}

/// What the newest step of a group is, for its glyph.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepKind {
    Running,
    Done,
    Failed,
    Stopped,
    Thinking,
    Note,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HistorySource {
    pub execution: Option<minicore_host_protocol::HistoryExecutionOrigin>,
    pub remote_delivery: Option<minicore_host_protocol::RemoteDeliveryState>,
    pub position: u64,
    pub recorded_at: Timestamp,
    pub turn_id: Option<TurnId>,
    pub response_index: Option<u64>,
    pub part: usize,
}

#[derive(Clone, Debug)]
pub struct UserIdentity {
    pub turn_id: Option<TurnId>,
    pub message_id: Option<MessageId>,
}

impl Transcript {
    pub fn blocks(&self) -> &[Block] {
        &self.blocks
    }

    pub fn revisions(&self) -> impl ExactSizeIterator<Item = u64> + DoubleEndedIterator + Clone {
        self.metadata.iter().map(|meta| meta.revision)
    }

    pub fn len(&self) -> usize {
        self.blocks.len()
    }

    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }

    /// Whether the block is shown inside an Agent card rather than on its own.
    pub fn absorbed(&self, index: usize) -> bool {
        self.metadata.get(index).is_some_and(|meta| meta.absorbed)
    }

    pub fn grouping(&self, index: usize) -> &Grouping {
        self.metadata
            .get(index)
            .map_or(&Grouping::None, |meta| &meta.grouping)
    }

    fn turn_of(&self, index: usize) -> Option<&TurnId> {
        let meta = &self.metadata[index];
        self.blocks[index]
            .turn_id()
            .or_else(|| meta.user.as_ref().and_then(|user| user.turn_id.as_ref()))
            .or_else(|| {
                meta.history
                    .iter()
                    .find_map(|source| source.turn_id.as_ref())
            })
    }

    fn mark_mutated(&mut self) {
        self.mutation_epoch = next_revision();
    }

    fn bump(&mut self, index: usize) {
        self.mark_mutated();
        self.metadata[index].revision = self.mutation_epoch;
    }

    /// Invalidates block 0's cached rows when header chrome (e.g. earlier-history
    /// status above block 0) changes without modifying the block itself.
    pub fn bump_first(&mut self) {
        if !self.metadata.is_empty() {
            self.bump(0);
        }
    }

    pub fn history_source(&self, index: usize) -> Option<&HistorySource> {
        self.metadata.get(index)?.history.first()
    }

    pub fn history_sources(&self, index: usize) -> &[HistorySource] {
        &self.metadata[index].history
    }

    pub fn find_history_source(&self, source: &HistorySource) -> Option<usize> {
        self.metadata.iter().position(|meta| {
            meta.history
                .iter()
                .any(|known| known.position == source.position && known.part == source.part)
        })
    }

    pub fn matches_history_anchor(
        &self,
        position: u64,
        recorded_at: Timestamp,
        turn_id: Option<&TurnId>,
    ) -> bool {
        for meta in &self.metadata {
            for src in &meta.history {
                if src.position == position
                    && (src.recorded_at != recorded_at || src.turn_id.as_ref() != turn_id)
                {
                    return false;
                }
            }
        }
        true
    }

    /// Returns `Some` when `turn` has at least one running `agent(wait)` call
    /// and no other active model stream, search, or non-wait tool call.
    pub fn waiting_on_tasks(&self, turn: &TurnId) -> Option<WaitingOnTasks> {
        let mut saw_wait = false;
        let mut members = Vec::new();
        let mut started_at: Option<Instant> = None;
        for (index, block) in self.blocks.iter().enumerate() {
            if self.turn_of(index) != Some(turn) {
                continue;
            }
            match block {
                Block::Assistant {
                    streaming: true, ..
                } => return None,
                Block::WebSearch(step)
                    if matches!(
                        step.phase,
                        WebSearchPhase::InProgress | WebSearchPhase::Searching
                    ) =>
                {
                    return None;
                }
                Block::Tool(call)
                    if matches!(call.state, ToolState::Pending | ToolState::Running) =>
                {
                    if call.agent_action() != Some("wait") {
                        return None;
                    }
                    saw_wait = true;
                    if let Some(started) = call.started_at {
                        started_at = Some(match started_at {
                            Some(prev) => prev.min(started),
                            None => started,
                        });
                    }
                    if let Some(list) = call
                        .arguments
                        .as_ref()
                        .and_then(|args| args.get("members"))
                        .and_then(Value::as_array)
                    {
                        for item in list {
                            if let Some(member) =
                                item.as_str().map(str::trim).filter(|s| !s.is_empty())
                                && !members.iter().any(|existing| existing == member)
                            {
                                members.push(member.to_owned());
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        saw_wait.then_some(WaitingOnTasks {
            members,
            started_at,
        })
    }

    pub(crate) fn delegated_summary(&self, index: usize) -> Option<crate::delegated::Summary<'_>> {
        let facts = self.metadata.get(index)?.delegated.as_deref()?;
        let text = match &self.blocks[index] {
            Block::User {
                text,
                kind: UserKind::Delegated,
                ..
            }
            | Block::AgentMessage { text, .. } => text,
            _ => return None,
        };
        crate::delegated::sourced_summary(text, &facts.sender, &facts.association)
    }

    pub(crate) fn delegated_session(&self, index: usize) -> Option<&str> {
        self.metadata
            .get(index)?
            .delegated
            .as_deref()
            .map(|facts| facts.child().session_id.as_str())
    }

    #[cfg(test)]
    pub(crate) fn set_delegated_provenance(
        &mut self,
        index: usize,
        sender: minicore_host_protocol::MessageSource,
        association: minicore_host_protocol::DelegationAssociation,
    ) {
        self.metadata[index].delegated = Some(Box::new(crate::delegated::Provenance {
            sender,
            association,
        }));
    }

    pub fn tool_calls(&self) -> impl DoubleEndedIterator<Item = &ToolCall> {
        self.blocks.iter().filter_map(|block| match block {
            Block::Tool(call) => Some(call.as_ref()),
            _ => None,
        })
    }

    pub fn find_tool(&self, key: &ToolCallRef) -> Option<&ToolCall> {
        match &self.blocks[self.tool_index(key)?] {
            Block::Tool(call) => Some(call),
            _ => unreachable!(),
        }
    }

    fn tool_index(&self, key: &ToolCallRef) -> Option<usize> {
        self.blocks.iter().rposition(
            |block| matches!(block, Block::Tool(call) if call.key.call_ref() == Some(key)),
        )
    }

    /// Active activity-line label when a hosted web search is still running in `turn`.
    pub(crate) fn active_search_label(&self, turn: &TurnId) -> Option<&'static str> {
        self.blocks.iter().rev().find_map(|block| match block {
            Block::WebSearch(step)
                if step.is_live() && step.key.request.turn_id() == Some(turn) =>
            {
                Some(step.activity_label())
            }
            _ => None,
        })
    }

    fn is_canonical_assistant(block: &Block, meta: &BlockMeta) -> bool {
        matches!(
            block,
            Block::Assistant {
                streaming: false,
                ..
            }
        ) && !meta.history.is_empty()
    }

    pub fn has_canonical_response(&self, key: &RequestKey) -> bool {
        self.blocks
            .iter()
            .zip(&self.metadata)
            .rev()
            .find(|(block, _)| matches!(block, Block::Assistant { key: known, .. } if known == key))
            .is_some_and(|(block, meta)| Self::is_canonical_assistant(block, meta))
    }

    /// True when `key` itself is canonically positioned, or (for response keys)
    /// when a positioned non-partial assistant or tool history record already
    /// proves the same or a later response in the turn has committed.
    pub fn has_committed_response(&self, key: &RequestKey) -> bool {
        let RequestKey::Response {
            turn_id,
            response_index,
        } = key
        else {
            return self.has_canonical_response(key);
        };
        let mut saw_key = false;
        self.blocks
            .iter()
            .zip(&self.metadata)
            .rev()
            .any(|(block, meta)| {
                if !saw_key && matches!(block, Block::Assistant { key: known, .. } if known == key)
                {
                    saw_key = true;
                    if Self::is_canonical_assistant(block, meta) {
                        return true;
                    }
                }
                !meta.history.is_empty()
                    && matches!(
                        block,
                        Block::Assistant {
                            streaming: false,
                            partial: false,
                            ..
                        } | Block::Tool(_)
                    )
                    && meta.history.iter().any(|source| {
                        source.turn_id.as_ref() == Some(turn_id)
                            && source
                                .response_index
                                .is_some_and(|ri| ri >= *response_index)
                    })
            })
    }

    pub fn last_answer(&self) -> Option<&str> {
        self.blocks.iter().rev().find_map(|block| match block {
            Block::Assistant { text, .. } if !text.is_empty() => Some(text.as_str()),
            _ => None,
        })
    }
}
