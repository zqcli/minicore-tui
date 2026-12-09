//! Presentation blocks and the per-block layout cache.

pub mod agent_card;
pub mod block;
mod history;
pub mod layout;
mod tool_call;
pub mod web_search;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use minicore_host_protocol::{MessageId, Timestamp, ToolCallRef, TurnId};
use minicore_host_runtime::model::{WebSearchAction, WebSearchPhase};
use serde_json::Value;

pub use agent_card::ParentActions;
pub use block::{Block, ChangeSummary, RequestKey, UserKind};
pub use history::{LatestResponseMetrics, TokenTotals, to_markdown, write_markdown};
pub use tool_call::{EXPANDED_ROWS, ToolCall, ToolKey, ToolState};
pub use web_search::{WebSearchKey, WebSearchPhaseEntry, WebSearchStep};

/// Wall time between two Host timestamps; none if the clock went backwards.
pub fn elapsed(start: Timestamp, end: Timestamp) -> Option<std::time::Duration> {
    let start = crate::ui::blocks::timestamp(start);
    let end = crate::ui::blocks::timestamp(end);
    std::time::Duration::try_from(end.duration_since(start)).ok()
}

/// The files a Turn's successful file tools changed, with line counts when
/// every change is countable. Arbitrary shell edits are not attributed.
pub fn turn_changes(blocks: &[Block], turn: &TurnId) -> Option<ChangeSummary> {
    let mut files = std::collections::HashSet::new();
    let mut lines = (0, 0);
    let mut counted = true;
    for block in blocks {
        let Block::Tool(call) = block else { continue };
        if call.key.turn_id() != Some(turn)
            || call.state != ToolState::Succeeded
            || !matches!(call.name.as_str(), "write" | "edit" | "apply_patch")
        {
            continue;
        }
        if let Some(path) = call
            .arguments
            .as_ref()
            .and_then(|arguments| arguments["path"].as_str())
        {
            files.insert(path.to_owned());
        }
        match call.line_changes() {
            Some((added, removed)) => {
                lines.0 += added;
                lines.1 += removed;
            }
            None => counted = false,
        }
    }
    (!files.is_empty()).then(|| ChangeSummary {
        files: files.len(),
        lines: counted.then_some(lines),
    })
}

fn next_revision() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Debug, Default)]
pub struct Transcript {
    blocks: Vec<Block>,
    metadata: Vec<BlockMeta>,
    tokens: TokenTotals,
    usage_positions: std::collections::HashSet<u64>,
    last_preview_usage: Option<u64>,
    latest_response: Option<LatestResponseMetrics>,
    latest_compaction_position: Option<u64>,
}

#[derive(Clone, Debug)]
struct BlockMeta {
    revision: u64,
    history: Vec<HistorySource>,
    user: Option<UserIdentity>,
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
            history: Vec::new(),
            user: None,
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

/// `Worked 2m 14s · 18 tools · 3 files changed (+142 −37) · 1 failed`, and the
/// newest step for the row under it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GroupSummary {
    /// Still running: `Working` instead of `Worked`.
    pub live: bool,
    /// The newest step is still actively streaming thinking.
    pub thinking: bool,
    pub duration: Option<std::time::Duration>,
    pub tools: usize,
    pub searches: usize,
    pub failed: usize,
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

/// Usage reported by the responses in a run. Each count sums its known values
/// while tracking whether any counted step omitted that field.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RunUsage {
    pub prompt: Option<u64>,
    pub generated: Option<u64>,
    pub cache_read: Option<u64>,
    pub provider_total: Option<u64>,
    pub prompt_incomplete: bool,
    pub generated_incomplete: bool,
    pub cache_read_incomplete: bool,
}

impl RunUsage {
    pub fn cache_hit_pct(self) -> Option<f64> {
        if self.prompt_incomplete || self.cache_read_incomplete {
            return None;
        }
        let prompt = self.prompt?;
        let read = self.cache_read?;
        (prompt > 0 && read <= prompt).then(|| (read as f64 / prompt as f64) * 100.0)
    }

    fn add(self, other: Self) -> Self {
        fn sum(a: Option<u64>, b: Option<u64>) -> Option<u64> {
            match (a, b) {
                (Some(a), Some(b)) => Some(a.saturating_add(b)),
                _ => a.or(b),
            }
        }
        Self {
            prompt: sum(self.prompt, other.prompt),
            generated: sum(self.generated, other.generated),
            cache_read: sum(self.cache_read, other.cache_read),
            provider_total: sum(self.provider_total, other.provider_total),
            prompt_incomplete: self.prompt_incomplete
                || other.prompt_incomplete
                || (self.prompt.is_some() != other.prompt.is_some()),
            generated_incomplete: self.generated_incomplete
                || other.generated_incomplete
                || (self.generated.is_some() != other.generated.is_some()),
            cache_read_incomplete: self.cache_read_incomplete
                || other.cache_read_incomplete
                || (self.cache_read.is_some() != other.cache_read.is_some())
                || (self.prompt.is_some() && self.cache_read.is_none())
                || (other.prompt.is_some() && other.cache_read.is_none()),
        }
    }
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

fn failed(call: &ToolCall) -> bool {
    matches!(call.state, ToolState::Failed)
        || call.result_error.is_some()
        || call.exit_code.is_some_and(|code| code != 0)
}

/// A line worth showing alone: markup stripped, with at least one word.
fn readable(line: &str) -> Option<String> {
    let line = line
        .trim()
        .trim_start_matches(['#', '-', '*', '>', '|', '`'])
        .trim_end_matches(['|', '`'])
        .replace("**", "")
        .replace('`', "")
        .trim()
        .to_owned();
    line.chars().any(char::is_alphanumeric).then_some(line)
}

/// The newest step as one line: its kind and `name subject`, a heading or the
/// newest readable line of a note.
fn latest(block: &Block) -> Option<(StepKind, String)> {
    let first = |text: &str| text.lines().find_map(readable).unwrap_or_default();
    match block {
        Block::Tool(call) if call.agent_card.is_some() => {
            let card = call.agent_card.as_deref().expect("checked");
            let kind = match card.outcome() {
                None => StepKind::Running,
                Some(minicore_host_protocol::TurnOutcome::Completed) => StepKind::Done,
                Some(minicore_host_protocol::TurnOutcome::Failed) => StepKind::Failed,
                Some(minicore_host_protocol::TurnOutcome::Cancelled) => StepKind::Stopped,
            };
            Some((
                kind,
                format!("agent {}", first(&card.task)).trim_end().to_owned(),
            ))
        }
        Block::Tool(call) => {
            let kind = match call.state {
                ToolState::Pending | ToolState::Running => StepKind::Running,
                ToolState::Denied | ToolState::Cancelled => StepKind::Stopped,
                _ if failed(call) => StepKind::Failed,
                _ => StepKind::Done,
            };
            let detail = call.header_detail();
            let subject = first(detail.trim_start_matches("$ "));
            Some((
                kind,
                format!("{} {subject}", call.name).trim_end().to_owned(),
            ))
        }
        Block::WebSearch(step) => {
            let kind = match step.phase {
                WebSearchPhase::InProgress | WebSearchPhase::Searching => StepKind::Running,
                WebSearchPhase::Completed => StepKind::Done,
                WebSearchPhase::Failed => StepKind::Failed,
                WebSearchPhase::Incomplete => StepKind::Stopped,
            };
            let subject = first(&step.header_subject());
            Some((kind, format!("search {subject}").trim_end().to_owned()))
        }
        Block::AgentMessage { source, text, .. } => {
            let sender = crate::ui::blocks::agent_sender_label(source);
            let preview = first(text);
            let line = if preview.is_empty() {
                format!("agent {sender}")
            } else {
                format!("agent {sender} · {preview}")
            };
            Some((StepKind::Note, line))
        }
        Block::User {
            kind: UserKind::Delegated,
            text,
            ..
        } => {
            let summary = crate::ui::delegated::summary(text)?;
            let kind = if summary.outcome == "failed" || summary.fault.is_some() {
                StepKind::Failed
            } else if matches!(summary.outcome.as_str(), "cancelled" | "not executed") {
                StepKind::Stopped
            } else {
                StepKind::Done
            };
            Some((
                kind,
                format!("agent {}", crate::ui::delegated::step_subject(&summary)),
            ))
        }
        Block::Assistant {
            text, reasoning, ..
        } if text.trim().is_empty() => {
            // Thinking that has not written a heading yet still says so.
            let heading = reasoning
                .lines()
                .rev()
                .find_map(readable)
                .unwrap_or_else(|| "thinking…".to_owned());
            Some((StepKind::Thinking, heading))
        }
        Block::Compaction { .. } => Some((StepKind::Note, "Context compacted".into())),
        // The newest line, so streaming text moves the row along.
        Block::Assistant { text, .. } => {
            let line = text
                .lines()
                .rev()
                .find_map(readable)
                .unwrap_or_else(|| "responding…".to_owned());
            Some((StepKind::Note, line))
        }
        _ => None,
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HistorySource {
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

    /// Whether the block is shown inside an Agent card rather than on its own.
    pub fn absorbed(&self, index: usize) -> bool {
        self.metadata.get(index).is_some_and(|meta| meta.absorbed)
    }

    /// One card per delegation: later sends into a child and the result it
    /// delivers belong to the card of the call that started it, when that card
    /// is loaded. Otherwise they keep their own blocks.
    pub fn link_delegations(&mut self) {
        use std::collections::{HashMap, HashSet};
        let mut by_session: HashMap<String, usize> = HashMap::new();
        let mut by_member: HashMap<String, usize> = HashMap::new();
        // A task message names its card only within the same child Session.
        let mut by_task: HashMap<(String, String), usize> = HashMap::new();
        let mut by_turn: HashMap<TurnId, Vec<usize>> = HashMap::new();
        let mut all_cards: Vec<usize> = Vec::new();
        let mut settled: HashSet<usize> = HashSet::new();
        let mut parent: HashMap<usize, ParentActions> = HashMap::new();
        let mut results: HashMap<usize, String> = HashMap::new();
        let mut absorbed = vec![false; self.blocks.len()];
        for (index, block) in self.blocks.iter().enumerate() {
            match block {
                Block::Tool(call) if call.agent_card.is_some() => {
                    let card = call.agent_card.as_deref().expect("checked");
                    let session = card.key.child.session_id.to_string();
                    by_task.insert(
                        (session.clone(), card.key.task_message_id.to_string()),
                        index,
                    );
                    by_session.insert(session, index);
                    if let Some(member) = card
                        .association
                        .name
                        .as_deref()
                        .or_else(|| {
                            call.arguments
                                .as_ref()
                                .and_then(|args| args.get("member"))
                                .and_then(serde_json::Value::as_str)
                        })
                        .map(str::trim)
                        .filter(|member| !member.is_empty())
                    {
                        by_member.insert(member.to_owned(), index);
                    }
                    all_cards.push(index);
                    if let Some(turn) = call.key.turn_id() {
                        by_turn.entry(turn.clone()).or_default().push(index);
                    }
                }
                Block::Tool(call) if call.is_delegation_receipt() => {
                    let Some(card) = call
                        .delegations
                        .first()
                        .and_then(|first| by_session.get(&first.child.session_id.to_string()))
                        .copied()
                    else {
                        continue;
                    };
                    // `agent send` stays visible as a first-class tool row in the
                    // sender's transcript rather than being absorbed into the card.
                    settled.remove(&card);
                    parent.entry(card).or_default().sends += 1;
                    for association in &call.delegations {
                        by_task.insert(
                            (
                                association.child.session_id.to_string(),
                                association.task_message_id.to_string(),
                            ),
                            card,
                        );
                    }
                }
                // The parent's other dealings with a child: shown in its card
                // when they worked, as their own rows when they failed.
                Block::Tool(call) if call.name == "agent" && call.delegations.is_empty() => {
                    let Some(arguments) = call.arguments.as_ref() else {
                        continue;
                    };
                    if matches!(
                        call.state,
                        ToolState::Failed | ToolState::Denied | ToolState::Cancelled
                    ) || call.result_error.is_some()
                    {
                        continue;
                    }
                    let action = arguments.get("action").and_then(|value| value.as_str());
                    let target_kind = arguments
                        .pointer("/target/kind")
                        .and_then(|value| value.as_str());
                    let target = arguments
                        .pointer("/target/session_id")
                        .and_then(|value| value.as_str())
                        .and_then(|session| by_session.get(session))
                        .or_else(|| {
                            arguments
                                .pointer("/target/member")
                                .and_then(|value| value.as_str())
                                .and_then(|member| by_member.get(member))
                        })
                        .copied();
                    match (action, target, target_kind) {
                        (Some("wait"), _, _) => {
                            let explicit_members: Vec<usize> = arguments
                                .get("members")
                                .and_then(|value| value.as_array())
                                .map(|items| {
                                    items
                                        .iter()
                                        .filter_map(|item| {
                                            item.as_str().and_then(|m| by_member.get(m)).copied()
                                        })
                                        .collect()
                                })
                                .unwrap_or_default();
                            let targets: Vec<usize> = if !explicit_members.is_empty() {
                                explicit_members
                            } else if let Some(cards) =
                                call.key.turn_id().and_then(|turn| by_turn.get(turn))
                            {
                                let active: Vec<usize> = cards
                                    .iter()
                                    .copied()
                                    .filter(|card| !settled.contains(card))
                                    .collect();
                                if active.is_empty() {
                                    cards.clone()
                                } else {
                                    active
                                }
                            } else {
                                continue;
                            };
                            absorbed[index] = true;
                            let waiting =
                                matches!(call.state, ToolState::Pending | ToolState::Running);
                            for card in targets {
                                let actions = parent.entry(card).or_default();
                                if waiting {
                                    actions.waiting = true;
                                } else {
                                    actions.waits += 1;
                                    actions.waited += call.duration.unwrap_or_default();
                                }
                            }
                        }
                        (
                            Some(action @ ("send" | "inspect" | "update" | "control")),
                            Some(card),
                            _,
                        ) => {
                            // `agent send` and `agent inspect` stay visible as
                            // first-class tool rows; update/control still fold into
                            // the delegation card.
                            if matches!(action, "update" | "control") {
                                absorbed[index] = true;
                            }
                            let actions = parent.entry(card).or_default();
                            match action {
                                "send" => {
                                    settled.remove(&card);
                                    actions.sends += 1;
                                }
                                "inspect" => actions.inspections += 1,
                                _ => actions.changes += 1,
                            }
                        }
                        (Some(action @ ("send" | "inspect")), None, Some("children"))
                            if !all_cards.is_empty() =>
                        {
                            let active: Vec<usize> = all_cards
                                .iter()
                                .copied()
                                .filter(|card| !settled.contains(card))
                                .collect();
                            let targets = if active.is_empty() {
                                all_cards.as_slice()
                            } else {
                                active.as_slice()
                            };
                            for &card in targets {
                                let actions = parent.entry(card).or_default();
                                if action == "send" {
                                    settled.remove(&card);
                                    actions.sends += 1;
                                } else {
                                    actions.inspections += 1;
                                }
                            }
                        }
                        _ => {}
                    }
                }
                Block::User {
                    kind: UserKind::Delegated,
                    text,
                    ..
                } => {
                    // Delegated child final results render inline as tool-style steps
                    // inside the parent's Working/Worked tool list so users can observe
                    // them directly, while also attaching to their AgentCard for Ctrl+B.
                    let Some(summary) = crate::ui::delegated::summary(text) else {
                        continue;
                    };
                    let card = summary
                        .task_message_id
                        .and_then(|task| by_task.get(&(summary.session_id.clone(), task)))
                        .or_else(|| by_session.get(&summary.session_id));
                    if let Some(&card) = card {
                        settled.insert(card);
                        results.insert(card, text.clone());
                    }
                }
                _ => {}
            }
        }
        for (index, absorbed) in absorbed.into_iter().enumerate() {
            let mut changed = self.metadata[index].absorbed != absorbed;
            self.metadata[index].absorbed = absorbed;
            if let Block::Tool(call) = &mut self.blocks[index]
                && let Some(card) = call.agent_card.as_deref_mut()
            {
                let actions = parent.remove(&index).unwrap_or_default();
                let result = results.remove(&index);
                if card.parent != actions || card.result != result {
                    card.parent = actions;
                    card.result = result;
                    changed = true;
                }
            }
            if changed {
                self.bump(index);
            }
        }
    }

    pub fn grouping(&self, index: usize) -> &Grouping {
        self.metadata
            .get(index)
            .map_or(&Grouping::None, |meta| &meta.grouping)
    }

    /// Folds each run of a Turn's work under one summary row, live or done. A
    /// run without a tool, or with a single step, keeps its rows: a summary
    /// would not be shorter.
    pub fn regroup(&mut self, turn: &TurnId) {
        let mut members = (0..self.blocks.len()).filter(|&index| self.turn_of(index) == Some(turn));
        if let Some(first) = members.next() {
            let last = members.next_back().unwrap_or(first);
            self.regroup_range(turn, first, last);
        }
    }

    /// Appending to an already-grouped live tail changes its preview, not its
    /// membership. New blocks, restarts and out-of-order edits regroup normally.
    pub(crate) fn refresh_stream_group(&mut self, key: &RequestKey) -> bool {
        let Some(
            block @ Block::Assistant {
                key: current,
                text,
                streaming: true,
                ..
            },
        ) = self.blocks.last()
        else {
            return false;
        };
        let Some(group) = self.metadata.last().and_then(|meta| meta.grouping.key()) else {
            return false;
        };
        if current != key || key.turn_id() != Some(group.0) {
            return false;
        }
        let Some(head) = self.metadata.iter().rposition(|meta| {
            matches!(&meta.grouping, Grouping::Head { summary, .. } if summary.live)
                && meta.grouping.key() == Some(group)
        }) else {
            return false;
        };
        let newest = latest(block);
        let thinking = text.trim().is_empty();
        let Grouping::Head { summary, .. } = &mut self.metadata[head].grouping else {
            unreachable!("matched live group head");
        };
        if summary.latest != newest || summary.thinking != thinking {
            summary.latest = newest;
            summary.thinking = thinking;
            self.bump(head);
        }
        true
    }

    /// Recover the affected ranges together when a history page adds several Turns.
    pub(crate) fn regroup_turns(&mut self, turns: HashSet<TurnId>) {
        if turns.len() <= 1 {
            if let Some(turn) = turns.iter().next() {
                self.regroup(turn);
            }
            return;
        }
        let mut ranges: HashMap<_, Option<(usize, usize)>> =
            turns.into_iter().map(|turn| (turn, None)).collect();
        for index in 0..self.blocks.len() {
            if let Some(range) = self.turn_of(index).and_then(|turn| ranges.get_mut(turn)) {
                range.get_or_insert((index, index)).1 = index;
            }
        }
        for (turn, range) in ranges {
            if let Some((first, last)) = range {
                self.regroup_range(&turn, first, last);
            }
        }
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

    // Human inputs (prompts, steering, follow-ups) and a child Session's
    // initial delegated task start a new work run. Inter-agent exchanges
    // (outgoing `agent send`, incoming `AgentMessage`, and settled `[final]`
    // results) stay inside the Turn's unified `Working`/`Worked` group so
    // mid-Turn child messages never chop `Working`/`Worked`.
    fn starts_run(&self, index: usize) -> bool {
        if self.metadata[index].absorbed {
            return false;
        }
        match &self.blocks[index] {
            Block::User { kind, .. } => *kind != UserKind::Delegated,
            Block::AgentMessage {
                source:
                    minicore_host_protocol::MessageSource::Agent {
                        message_kind: Some(minicore_host_protocol::AgentMessageKind::Task),
                        ..
                    },
                ..
            } => true,
            _ => false,
        }
    }

    fn regroup_range(&mut self, turn: &TurnId, first: usize, last: usize) {
        let end = self.blocks[first..=last]
            .iter()
            .rev()
            .find_map(|block| match block {
                Block::TurnEnd {
                    turn_id,
                    duration,
                    changes,
                    ..
                } if turn_id == turn => Some((*duration, *changes)),
                _ => None,
            });
        let mut segments: Vec<Vec<usize>> = vec![Vec::new()];
        for index in first..=last {
            if self.starts_run(index) {
                if self.metadata[index].grouping != Grouping::None {
                    self.metadata[index].grouping = Grouping::None;
                    self.bump(index);
                }
                if !segments.last().is_some_and(Vec::is_empty) {
                    segments.push(Vec::new());
                }
            } else if self.turn_of(index) == Some(turn) && !self.metadata[index].absorbed {
                segments.last_mut().expect("one segment").push(index);
            }
        }
        let count = segments.len();
        for (segment, blocks) in segments.into_iter().enumerate() {
            let final_run = segment + 1 == count;
            let live = end.is_none() && final_run;
            // While a run goes on everything in it folds, Agent dispatch cards
            // and notes included. Once it is done, only the final assistant
            // answer stays outside; all earlier steps, notes and thinking
            // (including any thinking on that final response) fold into Worked.
            let is_tool_step = |block: &Block| matches!(block, Block::Tool(_));
            let is_search_step = |block: &Block| matches!(block, Block::WebSearch(_));
            let is_agent_step = |block: &Block| {
                matches!(
                    block,
                    Block::AgentMessage { .. }
                        | Block::User {
                            kind: UserKind::Delegated,
                            ..
                        }
                )
            };
            let is_work_step = |block: &Block| {
                is_tool_step(block) || is_search_step(block) || is_agent_step(block)
            };
            let tail_block = (!live)
                .then(|| {
                    // The last answer is only final for this run if no later tool,
                    // web search, or compaction step followed it.
                    blocks
                        .iter()
                        .copied()
                        .rev()
                        .find(|&index| match &self.blocks[index] {
                            Block::Assistant { text, .. } => !text.trim().is_empty(),
                            block => {
                                is_work_step(block) || matches!(block, Block::Compaction { .. })
                            }
                        })
                        .filter(|&index| matches!(self.blocks[index], Block::Assistant { .. }))
                })
                .flatten();
            let steps: Vec<usize> = blocks
                .iter()
                .copied()
                .filter(|&index| match &self.blocks[index] {
                    Block::Assistant {
                        text, reasoning, ..
                    } => {
                        Some(index) != tail_block
                            && (!text.trim().is_empty() || !reasoning.trim().is_empty())
                    }
                    block => is_work_step(block) || matches!(block, Block::Compaction { .. }),
                })
                .collect();
            let tools = steps
                .iter()
                .filter(|&&index| is_tool_step(&self.blocks[index]))
                .count();
            let searches = steps
                .iter()
                .filter(|&&index| is_search_step(&self.blocks[index]))
                .count();
            let agent_steps = steps
                .iter()
                .filter(|&&index| is_agent_step(&self.blocks[index]))
                .count();
            // Live, the run folds from its very first step (thinking, text,
            // search, tool or inter-agent exchange) so Working tracks progress
            // immediately. Done, a run folds when it has multiple work steps
            // or any thinking on the final answer.
            let has_reasoning = |index: usize| matches!(&self.blocks[index], Block::Assistant { reasoning, .. } if !reasoning.trim().is_empty());
            let tail_thinking = tail_block.is_some_and(has_reasoning);
            let has_thinking = tail_thinking || steps.iter().copied().any(has_reasoning);
            let grouped = if live {
                !steps.is_empty()
            } else {
                (steps.len() >= 2 && (tools > 0 || searches > 0 || agent_steps > 0))
                    || has_thinking
                    || steps
                        .iter()
                        .any(|&index| matches!(self.blocks[index], Block::Compaction { .. }))
            };
            let head_index = steps
                .first()
                .copied()
                .or(tail_block.filter(|_| tail_thinking));
            // Older pages can add a run or its missing head. Preserve the fold
            // from a loaded member instead of tying it to a changing ordinal.
            let open = blocks
                .iter()
                .find_map(|&index| {
                    let current = &self.metadata[index].grouping;
                    current
                        .key()
                        .filter(|(owner, _)| *owner == turn)
                        .map(|_| current.is_open())
                })
                .unwrap_or(false);
            // One run is the whole Turn; a run a steer cut is timed from the
            // message that opened it to the message or end that closed it.
            let mut summary = grouped.then(|| {
                let duration = match (blocks.first(), blocks.last()) {
                    _ if live => None,
                    _ if count == 1 => end.and_then(|(duration, _)| duration),
                    (Some(&from), Some(&to)) => {
                        let opened = (0..from).rev().find(|&at| self.starts_run(at));
                        // The run's own blocks include the Turn's end.
                        let closed = (to..self.blocks.len()).find(|&at| {
                            self.starts_run(at) || matches!(self.blocks[at], Block::TurnEnd { .. })
                        });
                        opened
                            .zip(closed)
                            .and_then(|(opened, closed)| self.elapsed(opened, closed))
                    }
                    _ => None,
                };
                Box::new(GroupSummary {
                    live,
                    thinking: steps.last().is_some_and(|&index| {
                        matches!(
                            &self.blocks[index],
                            Block::Assistant {
                                text,
                                streaming: true,
                                ..
                            } if text.trim().is_empty()
                        )
                    }),
                    duration,
                    tools,
                    searches,
                    failed: steps
                        .iter()
                        .filter(|&&index| match &self.blocks[index] {
                            Block::Tool(call) => failed(call),
                            Block::WebSearch(step) => step.phase == WebSearchPhase::Failed,
                            Block::User {
                                kind: UserKind::Delegated,
                                text,
                                ..
                            } => crate::ui::delegated::summary(text)
                                .is_some_and(|s| s.outcome == "failed" || s.fault.is_some()),
                            _ => false,
                        })
                        .count(),
                    changes: end.filter(|_| final_run).and_then(|(_, changes)| changes),
                    latest: steps.last().and_then(|&index| latest(&self.blocks[index])),
                    run_usage: blocks
                        .iter()
                        .filter_map(|&index| self.metadata[index].usage)
                        .reduce(RunUsage::add),
                    waiting_on_tasks: live && self.waiting_on_tasks(turn).is_some(),
                })
            });
            let mut members = steps.iter().copied().peekable();
            for &index in &blocks {
                let grouping = match grouped && members.next_if_eq(&index).is_some() {
                    true if Some(index) == head_index => Grouping::Head {
                        turn: turn.clone(),
                        segment,
                        summary: summary.take().expect("group summary"),
                        open,
                    },
                    true => Grouping::Member {
                        turn: turn.clone(),
                        segment,
                        open,
                    },
                    _ if grouped && tail_thinking && Some(index) == tail_block => Grouping::Tail {
                        turn: turn.clone(),
                        segment,
                        summary: steps
                            .is_empty()
                            .then(|| summary.take().expect("group summary")),
                        open,
                    },
                    _ => Grouping::None,
                };
                if self.metadata[index].grouping != grouping {
                    self.metadata[index].grouping = grouping;
                    self.bump(index);
                }
            }
        }
    }

    /// Recorded time from block `from` to block `to`, when both are saved.
    fn elapsed(&self, from: usize, to: usize) -> Option<std::time::Duration> {
        let at = |index: usize| {
            self.metadata[index]
                .history
                .first()
                .map(|source| crate::ui::blocks::timestamp(source.recorded_at))
        };
        let span = at(to)?.duration_since(at(from)?);
        std::time::Duration::try_from(span).ok()
    }

    /// Clears manual inversions when the global view changes.
    pub fn reset_group_overrides(&mut self) {
        for meta in &mut self.metadata {
            match &mut meta.grouping {
                Grouping::Head { open, .. }
                | Grouping::Member { open, .. }
                | Grouping::Tail { open, .. }
                    if *open =>
                {
                    *open = false;
                    meta.revision = next_revision();
                }
                _ => {}
            }
        }
    }

    /// Opens the group the step at `index` belongs to, if it is closed.
    pub fn open_group(&mut self, index: usize, default_open: bool) -> bool {
        if self.grouping(index).is_open() ^ default_open {
            return false;
        }
        self.toggle_group(index)
    }

    /// Opens or closes the group the step at `index` belongs to.
    pub fn toggle_group(&mut self, index: usize) -> bool {
        let Some((turn, segment)) = self
            .grouping(index)
            .key()
            .map(|(turn, segment)| (turn.clone(), segment))
        else {
            return false;
        };
        for at in 0..self.metadata.len() {
            if self.metadata[at].grouping.key() == Some((&turn, segment)) {
                match &mut self.metadata[at].grouping {
                    Grouping::Head { open, .. }
                    | Grouping::Member { open, .. }
                    | Grouping::Tail { open, .. } => *open = !*open,
                    Grouping::None => {}
                }
                self.metadata[at].revision = next_revision();
            }
        }
        true
    }

    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }

    pub fn retain_recent(&mut self, count: usize) -> bool {
        let dropped = self.blocks.len().saturating_sub(count);
        self.blocks.drain(..dropped);
        self.metadata.drain(..dropped);
        dropped > 0
    }

    fn bump(&mut self, index: usize) {
        self.metadata[index].revision = next_revision();
    }

    /// Invalidates block 0's cached rows when header chrome (e.g. earlier-history
    /// status above block 0) changes without modifying the block itself.
    pub fn bump_first(&mut self) {
        if !self.metadata.is_empty() {
            self.bump(0);
        }
    }

    pub fn push(&mut self, block: Block) -> usize {
        self.blocks.push(block);
        self.metadata.push(BlockMeta::default());
        self.blocks.len() - 1
    }

    #[cfg(test)]
    pub fn insert(&mut self, index: usize, block: Block) {
        self.blocks.insert(index, block);
        self.metadata.insert(index, BlockMeta::default());
    }

    pub fn block_mut(&mut self, index: usize) -> Option<&mut Block> {
        if index >= self.blocks.len() {
            return None;
        }
        self.bump(index);
        self.blocks.get_mut(index)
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

    pub fn identify_user(
        &mut self,
        index: usize,
        turn_id: Option<TurnId>,
        message_id: Option<MessageId>,
    ) {
        self.metadata[index].user = Some(UserIdentity {
            turn_id,
            message_id,
        });
    }

    pub fn user_identity(&self, index: usize) -> Option<&UserIdentity> {
        self.metadata[index].user.as_ref()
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

    pub(crate) fn ensure_tool(&mut self, key: &ToolCallRef, name: &str) -> (&mut ToolCall, bool) {
        let at = self.tool_index(key);
        let index = at
            .unwrap_or_else(|| self.push(Block::Tool(Box::new(ToolCall::new(key.clone(), name)))));
        self.bump(index);
        let Block::Tool(call) = &mut self.blocks[index] else {
            unreachable!()
        };
        (call, at.is_none())
    }

    fn tool_index(&self, key: &ToolCallRef) -> Option<usize> {
        self.blocks.iter().rposition(
            |block| matches!(block, Block::Tool(call) if call.key.call_ref() == Some(key)),
        )
    }

    pub fn find_tool_mut(&mut self, key: &ToolCallRef) -> Option<&mut ToolCall> {
        let at = self.tool_index(key)?;
        self.bump(at);
        match &mut self.blocks[at] {
            Block::Tool(call) => Some(call),
            _ => unreachable!(),
        }
    }

    /// Move the observer-owned card without invalidating its immutable dispatch
    /// row unless the edit changes that row's visible facts.
    pub(crate) fn swap_agent_card(
        &mut self,
        key: &ToolCallRef,
        card: Option<Box<agent_card::AgentCard>>,
        visible_change: bool,
    ) -> Option<Box<agent_card::AgentCard>> {
        let at = self.tool_index(key)?;
        if visible_change {
            self.bump(at);
        }
        let Block::Tool(call) = &mut self.blocks[at] else {
            unreachable!()
        };
        std::mem::replace(&mut call.agent_card, card)
    }

    pub fn assistant_mut(&mut self, key: &RequestKey) -> &mut Block {
        let at = self
            .blocks
            .iter()
            .rposition(|block| matches!(block, Block::Assistant { key: known, .. } if known == key))
            .unwrap_or_else(|| {
                self.push(Block::Assistant {
                    key: key.clone(),
                    reasoning: String::new(),
                    text: String::new(),
                    streaming: true,
                    partial: false,
                    expanded: None,
                })
            });
        self.bump(at);
        &mut self.blocks[at]
    }

    /// Upserts a live provider-hosted web search step in chronological order
    /// before its response's final assistant reply, preserving user fold state.
    pub(crate) fn upsert_web_search(
        &mut self,
        key: WebSearchKey,
        phase: WebSearchPhase,
        action: Option<WebSearchAction>,
        recorded_at: Timestamp,
    ) -> bool {
        if let Some(at) = self
            .blocks
            .iter()
            .rposition(|block| matches!(block, Block::WebSearch(step) if step.key == key))
        {
            let Block::WebSearch(step) = &mut self.blocks[at] else {
                unreachable!()
            };
            let changed = step.apply_live_update(phase, action, recorded_at);
            if changed {
                self.bump(at);
            }
            return changed;
        }
        let step = Box::new(WebSearchStep::new_live(
            key.clone(),
            phase,
            action,
            recorded_at,
        ));
        // Insert before any streaming Assistant block of the same response so
        // search steps sit above the synthesized reply during live streaming
        // just as they do after history reconciliation.
        let insert_at = self.blocks.iter().rposition(
            |block| matches!(block, Block::Assistant { key: req, .. } if req == &key.request),
        );
        match insert_at {
            Some(at) => {
                self.blocks.insert(at, Block::WebSearch(step));
                self.metadata.insert(at, BlockMeta::default());
            }
            None => {
                self.push(Block::WebSearch(step));
            }
        }
        true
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

    /// If the latest step in the group owned by `index` is a live `WebSearch`,
    /// expands it in place so clicking a closed `Working` preview opens directly
    /// into live search status.
    pub(crate) fn expand_group_latest_web_search(&mut self, index: usize) {
        let Some((turn, segment)) = self
            .grouping(index)
            .key()
            .map(|(turn, segment)| (turn.clone(), segment))
        else {
            return;
        };
        let target = (0..self.blocks.len()).rev().find(|&at| {
            self.metadata[at].grouping.key() == Some((&turn, segment))
                && matches!(self.blocks[at], Block::WebSearch(_))
        });
        if let Some(at) = target
            && let Some(Block::WebSearch(step)) = self.block_mut(at)
        {
            step.expanded = Some(true);
        }
    }

    pub fn has_canonical_response(&self, key: &RequestKey) -> bool {
        self.blocks
            .iter()
            .zip(&self.metadata)
            .rev()
            .find(|(block, _)| matches!(block, Block::Assistant { key: known, .. } if known == key))
            .is_some_and(|(block, meta)| {
                matches!(
                    block,
                    Block::Assistant {
                        streaming: false,
                        ..
                    }
                ) && !meta.history.is_empty()
            })
    }

    pub fn last_answer(&self) -> Option<&str> {
        self.blocks.iter().rev().find_map(|block| match block {
            Block::Assistant { text, .. } if !text.is_empty() => Some(text.as_str()),
            _ => None,
        })
    }

    fn add_history_source(&mut self, at: usize, source: HistorySource) {
        let sources = &mut self.metadata[at].history;
        if !sources.contains(&source) {
            sources.push(source);
            sources.sort_by_key(|source| (source.position, source.part));
        }
        self.bump(at);
    }

    fn sort_history(&mut self) {
        let key = |at: usize| {
            self.metadata[at]
                .history
                .first()
                .map(|source| (source.position, source.part))
                .unwrap_or((u64::MAX, at))
        };
        if (0..self.blocks.len()).map(key).is_sorted() {
            return;
        }
        let mut order: Vec<_> = (0..self.blocks.len()).collect();
        order.sort_by_key(|&at| key(at));
        let mut blocks: Vec<_> = std::mem::take(&mut self.blocks)
            .into_iter()
            .map(Some)
            .collect();
        let mut metadata: Vec<_> = std::mem::take(&mut self.metadata)
            .into_iter()
            .map(Some)
            .collect();
        for at in order {
            self.blocks.push(blocks[at].take().expect("permutation"));
            self.metadata
                .push(metadata[at].take().expect("permutation"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_turns_changes_count_its_successful_file_tools_only() {
        let turn: TurnId = "00000000000000000001".parse().unwrap();
        let tool = |id: &str, name: &str, arguments: serde_json::Value, state| {
            let mut call = ToolCall::new(
                ToolCallRef {
                    turn_id: turn.clone(),
                    tool_call_id: id.to_owned().into(),
                },
                name,
            );
            call.set_arguments(&arguments);
            call.set_state(state);
            Block::Tool(Box::new(call))
        };
        let blocks = [
            tool(
                "w",
                "write",
                serde_json::json!({"path":"a.rs","content":"1\n2\n"}),
                ToolState::Succeeded,
            ),
            tool(
                "e",
                "edit",
                serde_json::json!({"path":"a.rs","old_text":"1","new_text":"one"}),
                ToolState::Succeeded,
            ),
            tool(
                "f",
                "edit",
                serde_json::json!({"path":"b.rs","old_text":"x","new_text":"y"}),
                ToolState::Failed,
            ),
            tool(
                "r",
                "read",
                serde_json::json!({"path":"c.rs"}),
                ToolState::Succeeded,
            ),
        ];
        assert_eq!(
            turn_changes(&blocks, &turn),
            Some(ChangeSummary {
                files: 1,
                lines: Some((3, 1))
            })
        );
        let other: TurnId = "00000000000000000002".parse().unwrap();
        assert_eq!(turn_changes(&blocks, &other), None);
    }

    #[test]
    fn each_run_of_work_folds_with_its_notes_and_failures_and_keeps_its_answer() {
        let turn: TurnId = "00000000000000000001".parse().unwrap();
        let mut transcript = Transcript::default();
        let tool = |id: &str, state| {
            let mut call = ToolCall::new(
                ToolCallRef {
                    turn_id: turn.clone(),
                    tool_call_id: id.to_owned().into(),
                },
                "read",
            );
            call.set_state(state);
            Block::Tool(Box::new(call))
        };
        let text = |index: u64, text: &str| Block::Assistant {
            key: RequestKey::response(turn.clone(), index),
            reasoning: String::new(),
            text: text.into(),
            streaming: false,
            partial: false,
            expanded: None,
        };
        let user = |text: &str| Block::User {
            text: text.into(),
            kind: UserKind::Steering,
            at: None,
            expanded: None,
        };
        transcript.push(user("go"));
        transcript.push(tool("a", ToolState::Succeeded)); // 1
        transcript.push(text(1, "read a, now b")); // 2: a note
        transcript.push(tool("b", ToolState::Failed)); // 3
        transcript.push(user("also c")); // 4: a steer
        transcript.push(tool("c", ToolState::Running)); // 5
        transcript.push(tool("d", ToolState::Pending)); // 6
        transcript.push(text(3, "the answer so far")); // 7

        // Live: both runs fold, and the running one folds its text too.
        transcript.regroup(&turn);
        let Grouping::Head {
            summary,
            open: false,
            segment: 0,
            ..
        } = transcript.grouping(1).clone()
        else {
            panic!("{:?}", transcript.grouping(1))
        };
        assert_eq!((summary.tools, summary.failed, summary.live), (2, 1, false));
        assert_eq!(summary.latest, Some((StepKind::Failed, "read".into())));
        assert!(
            matches!(transcript.grouping(2), Grouping::Member { segment: 0, .. }),
            "a note"
        );
        assert!(
            matches!(transcript.grouping(3), Grouping::Member { .. }),
            "a failure"
        );
        let Grouping::Head {
            summary,
            segment: 1,
            ..
        } = transcript.grouping(5).clone()
        else {
            panic!("{:?}", transcript.grouping(5))
        };
        assert!(summary.live, "the run still going is Working");
        assert_eq!(
            summary.latest,
            Some((StepKind::Note, "the answer so far".into()))
        );
        assert!(
            matches!(transcript.grouping(7), Grouping::Member { .. }),
            "live text folds"
        );

        // Opening one run leaves the other closed, and survives a regroup.
        assert!(transcript.toggle_group(3));
        transcript.push(Block::TurnEnd {
            turn_id: turn.clone(),
            outcome: minicore_host_protocol::TurnOutcome::Completed,
            reason: None,
            fault_code: None,
            persistence_fault: None,
            duration: None,
            requests: 2,
            tool_rounds: 3,
            usage: Default::default(),
            changes: None,
            saving: None,
        });
        transcript.regroup(&turn);
        assert!(transcript.grouping(1).is_open());
        assert!(matches!(
            transcript.grouping(5),
            Grouping::Head {
                open: false,
                summary,
                ..
            } if !summary.live
        ));
        assert_eq!(
            transcript.grouping(7),
            &Grouping::None,
            "done, the answer is out"
        );

        // A run with a single step keeps its row.
        let mut short = Transcript::default();
        short.push(user("one"));
        short.push(tool("e", ToolState::Succeeded));
        short.push(text(0, "done"));
        short.push(transcript.blocks().last().unwrap().clone());
        short.regroup(&turn);
        assert_eq!(short.grouping(1), &Grouping::None);
    }

    #[test]
    fn live_run_folds_from_the_first_thinking_step_and_finishes_into_worked() {
        let turn: TurnId = "00000000000000000001".parse().unwrap();
        let mut transcript = Transcript::default();
        transcript.push(Block::User {
            text: "explain".into(),
            kind: UserKind::Prompt,
            at: None,
            expanded: None,
        });
        transcript.push(Block::Assistant {
            key: RequestKey::response(turn.clone(), 0),
            reasoning: "**Planning answer**\nChecking details".into(),
            text: String::new(),
            streaming: true,
            partial: false,
            expanded: None,
        });

        // Live: even a single thinking block with zero tools starts Working immediately.
        transcript.regroup(&turn);
        let Grouping::Head { summary, open, .. } = transcript.grouping(1).clone() else {
            panic!("expected Working head, got {:?}", transcript.grouping(1));
        };
        assert!(summary.live);
        assert!(!open);
        assert_eq!(summary.tools, 0);
        assert_eq!(
            summary.latest,
            Some((StepKind::Thinking, "Checking details".into()))
        );

        // Once the answer arrives and the Turn finishes, thinking folds into Worked
        // on the Tail block and only the final answer remains outside.
        if let Some(Block::Assistant {
            text, streaming, ..
        }) = transcript.block_mut(1)
        {
            *text = "Here is the answer.".into();
            *streaming = false;
        }
        transcript.push(Block::TurnEnd {
            turn_id: turn.clone(),
            outcome: minicore_host_protocol::TurnOutcome::Completed,
            reason: None,
            fault_code: None,
            persistence_fault: None,
            duration: Some(std::time::Duration::from_secs(4)),
            requests: 1,
            tool_rounds: 0,
            usage: Default::default(),
            changes: None,
            saving: None,
        });
        transcript.regroup(&turn);
        let Grouping::Tail {
            summary: Some(summary),
            open: false,
            ..
        } = transcript.grouping(1).clone()
        else {
            panic!(
                "expected thinking-only Worked tail, got {:?}",
                transcript.grouping(1)
            );
        };
        assert!(!summary.live);
        assert_eq!(summary.duration, Some(std::time::Duration::from_secs(4)));
        assert!(transcript.toggle_group(1));
        assert!(transcript.grouping(1).is_open());
    }

    #[test]
    fn a_working_fold_survives_an_older_run_and_head_being_prepended() {
        let turn: TurnId = "00000000000000000001".parse().unwrap();
        let tool = |id: &str| {
            Block::Tool(Box::new(ToolCall::new(
                ToolCallRef {
                    turn_id: turn.clone(),
                    tool_call_id: id.to_owned().into(),
                },
                "read",
            )))
        };
        let mut transcript = Transcript::default();
        transcript.push(tool("loaded tail"));
        transcript.regroup(&turn);
        transcript.toggle_group(0);

        // Paging adds both another run and a previously missing head of this run.
        let steer = Block::User {
            text: "steer".into(),
            kind: UserKind::Steering,
            at: None,
            expanded: None,
        };
        for block in [
            tool("missing head"),
            steer,
            tool("earlier b"),
            tool("earlier a"),
        ] {
            transcript.insert(0, block);
        }
        transcript.regroup(&turn);
        assert!(matches!(
            transcript.grouping(0),
            Grouping::Head {
                open: false,
                segment: 0,
                ..
            }
        ));
        assert!(matches!(
            transcript.grouping(3),
            Grouping::Head {
                open: true,
                segment: 1,
                ..
            }
        ));
        assert!(transcript.grouping(4).is_open());
        transcript.toggle_group(4);
        assert!(!transcript.grouping(3).is_open());
        assert!(!transcript.grouping(4).is_open());
        assert!(!transcript.grouping(0).is_open());
    }

    #[test]
    fn inter_agent_messages_fold_inside_work_groups_while_human_steer_and_child_task_split() {
        use minicore_host_protocol::{
            AgentId, AgentMessageKind, AgentMessageRelation, AgentSenderContext, MessageMode,
            MessageSource, SessionId, SessionRef,
        };

        let turn: TurnId = "00000000000000000001".parse().unwrap();
        let tool = |id: &str| {
            let mut call = ToolCall::new(
                ToolCallRef {
                    turn_id: turn.clone(),
                    tool_call_id: id.to_owned().into(),
                },
                "read",
            );
            call.set_state(ToolState::Succeeded);
            Block::Tool(Box::new(call))
        };
        let mut send = ToolCall::new(
            ToolCallRef {
                turn_id: turn.clone(),
                tool_call_id: "send-1".to_owned().into(),
            },
            "agent",
        );
        send.set_arguments(&serde_json::json!({
            "action": "send",
            "target": {"kind": "member", "member": "worker"},
            "mode": "steer",
            "text": "check cache"
        }));
        send.set_state(ToolState::Succeeded);

        let child_ref = SessionRef {
            agent_id: "00000000000000000002".parse::<AgentId>().unwrap(),
            session_id: "00000000000000000003".parse::<SessionId>().unwrap(),
        };
        let child_msg_source = MessageSource::agent_with(
            child_ref.clone(),
            AgentSenderContext {
                member: Some("worker".into()),
                agent_name: Some("Coder".into()),
                role: None,
                relation: Some(AgentMessageRelation::Child),
                message_kind: Some(AgentMessageKind::Message),
            },
        );

        let mut transcript = Transcript::default();
        transcript.push(Block::User {
            text: "go".into(),
            kind: UserKind::Prompt,
            at: None,
            expanded: None,
        });
        transcript.push(tool("a1"));
        transcript.push(tool("a2"));
        transcript.push(Block::Tool(Box::new(send)));
        let incoming = transcript.push(Block::AgentMessage {
            text: "partial progress".into(),
            source: child_msg_source,
            mode: Some(MessageMode::Steer),
            at: None,
            expanded: None,
        });
        transcript.identify_user(incoming, Some(turn.clone()), None);
        let delegated = transcript.push(Block::User {
            text: "[delegation result] member=worker outcome=completed session=00000000000000000003\n\ndone"
                .into(),
            kind: UserKind::Delegated,
            at: None,
            expanded: None,
        });
        transcript.identify_user(delegated, Some(turn.clone()), None);
        transcript.push(tool("b"));
        // A human steer still splits a new run.
        let human_steer = transcript.push(Block::User {
            text: "also run tests".into(),
            kind: UserKind::Steering,
            at: None,
            expanded: None,
        });
        transcript.identify_user(human_steer, Some(turn.clone()), None);
        transcript.push(tool("c"));
        transcript.regroup(&turn);

        // Segment 0 folds a1, a2, send, incoming AgentMessage, delegated result, and b together.
        assert!(matches!(
            transcript.grouping(1),
            Grouping::Head {
                segment: 0,
                summary,
                ..
            } if summary.tools == 4 && !summary.live
        ));
        assert!(matches!(
            transcript.grouping(3),
            Grouping::Member { segment: 0, .. }
        ));
        assert!(matches!(
            transcript.grouping(4),
            Grouping::Member { segment: 0, .. }
        ));
        assert!(matches!(
            transcript.grouping(5),
            Grouping::Member { segment: 0, .. }
        ));
        assert!(matches!(
            transcript.grouping(6),
            Grouping::Member { segment: 0, .. }
        ));
        // Human steering stays outside and opens segment 1.
        assert_eq!(transcript.grouping(7), &Grouping::None);
        assert!(matches!(
            transcript.grouping(8),
            Grouping::Head {
                segment: 1,
                summary,
                ..
            } if summary.tools == 1 && summary.live
        ));

        // A child Session's initial delegated Task prompt stays outside Working/Worked.
        let child_task_source = MessageSource::agent_with(
            child_ref,
            AgentSenderContext {
                member: None,
                agent_name: Some("Main".into()),
                role: None,
                relation: Some(AgentMessageRelation::Parent),
                message_kind: Some(AgentMessageKind::Task),
            },
        );
        let mut child_transcript = Transcript::default();
        let task_idx = child_transcript.push(Block::AgentMessage {
            text: "audit cache".into(),
            source: child_task_source,
            mode: None,
            at: None,
            expanded: None,
        });
        child_transcript.identify_user(task_idx, Some(turn.clone()), None);
        child_transcript.push(tool("child-1"));
        child_transcript.regroup(&turn);
        assert_eq!(child_transcript.grouping(0), &Grouping::None);
        assert!(matches!(
            child_transcript.grouping(1),
            Grouping::Head { segment: 0, .. }
        ));
    }

    #[test]
    fn independent_transcripts_never_share_cache_revisions() {
        let user = || Block::User {
            text: "same".into(),
            kind: UserKind::Prompt,
            at: None,
            expanded: None,
        };
        let mut first = Transcript::default();
        let mut second = Transcript::default();
        first.push(user());
        second.push(user());
        assert_ne!(first.revisions().next(), second.revisions().next());
        first.block_mut(0);
        assert_ne!(first.revisions().next(), second.revisions().next());
    }

    #[test]
    fn member_and_children_actions_link_into_their_agent_cards() {
        use minicore_host_core::DelegationAssociation;
        use minicore_host_protocol::{AgentId, HostIncarnation, MessageId, SessionId, SessionRef};
        use serde_json::json;

        let turn: TurnId = "00000000000000000001".parse().unwrap();
        let parent_ref = SessionRef {
            agent_id: "00000000000000000002".parse::<AgentId>().unwrap(),
            session_id: "00000000000000000003".parse::<SessionId>().unwrap(),
        };
        let make_card = |call_id: &str, session_id: &str, member: &str| {
            let origin = ToolCallRef {
                turn_id: turn.clone(),
                tool_call_id: call_id.to_owned().into(),
            };
            let child = SessionRef {
                agent_id: parent_ref.agent_id.clone(),
                session_id: session_id.parse::<SessionId>().unwrap(),
            };
            let task_message_id: MessageId = "00000000000000000009".parse().unwrap();
            let association = DelegationAssociation {
                root: Some(parent_ref.clone()),
                parent: parent_ref.clone(),
                origin: origin.clone(),
                child,
                name: Some(member.into()),
                task_message_id: task_message_id.clone(),
                accepted_message_ids: vec![task_message_id],
                inputs: Vec::new(),
                completion: None,
            };
            let mut call = ToolCall::new(origin, "agent");
            call.set_arguments(&json!({"action":"create","member":member,"text":"work"}));
            call.set_state(ToolState::Succeeded);
            call.agent_card = Some(Box::new(agent_card::AgentCard::new(
                "00000000000000000000".parse::<HostIncarnation>().unwrap(),
                association,
            )));
            Block::Tool(Box::new(call))
        };
        let make_call = |call_id: &str, args: serde_json::Value| {
            let mut call = ToolCall::new(
                ToolCallRef {
                    turn_id: turn.clone(),
                    tool_call_id: call_id.to_owned().into(),
                },
                "agent",
            );
            call.set_arguments(&args);
            call.set_state(ToolState::Succeeded);
            Block::Tool(Box::new(call))
        };

        let mut transcript = Transcript::default();
        transcript.push(make_card("c1", "00000000000000000011", "auth-api"));
        transcript.push(make_card("c2", "00000000000000000012", "auth-ui"));
        transcript.push(make_call(
            "s1",
            json!({"action":"send","target":{"kind":"member","member":"auth-api"},"text":"clarify"}),
        ));
        transcript.push(make_call(
            "sb",
            json!({"action":"send","target":{"kind":"children"},"text":"broadcast"}),
        ));
        transcript.push(make_call(
            "i1",
            json!({"action":"inspect","target":{"kind":"member","member":"auth-ui"}}),
        ));
        transcript.push(make_call(
            "w1",
            json!({"action":"wait","members":["auth-api"]}),
        ));
        transcript.push(make_call(
            "k1",
            json!({"action":"control","operation":"cancel_session","target":{"member":"auth-ui"}}),
        ));
        transcript.link_delegations();

        let Block::Tool(api_call) = &transcript.blocks[0] else {
            panic!("expected api tool block");
        };
        let Block::Tool(ui_call) = &transcript.blocks[1] else {
            panic!("expected ui tool block");
        };
        let api_parent = api_call.agent_card.as_deref().unwrap().parent;
        let ui_parent = ui_call.agent_card.as_deref().unwrap().parent;
        assert_eq!(api_parent.sends, 2);
        assert_eq!(api_parent.waits, 1);
        assert_eq!(api_parent.inspections, 0);
        assert_eq!(ui_parent.sends, 1);
        assert_eq!(ui_parent.inspections, 1);
        assert_eq!(ui_parent.changes, 1);
        assert_eq!(ui_parent.waits, 0);
        // `send` and `inspect` remain visible first-class tool rows; `wait` and `control` fold.
        for (offset, meta) in transcript.metadata[2..=4].iter().enumerate() {
            assert!(
                !meta.absorbed,
                "send/inspect row {} should remain visible",
                offset + 2
            );
        }
        for (offset, meta) in transcript.metadata[5..=6].iter().enumerate() {
            assert!(meta.absorbed, "wait/control row {} should fold", offset + 5);
        }
    }
}
