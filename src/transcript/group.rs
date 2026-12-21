//! Work-run grouping, summaries, and fold toggles.

use std::collections::{HashMap, HashSet};

use minicore_host_protocol::{AgentMessageKind, MessageSource, Timestamp, TurnId};
use minicore_host_runtime::model::WebSearchPhase;

use super::{
    Block, GroupSummary, Grouping, RequestKey, RunUsage, StepKind, ToolCall, ToolState, Transcript,
    UserKind,
};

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
fn latest(transcript: &Transcript, index: usize) -> Option<(StepKind, String)> {
    let first = |text: &str| text.lines().find_map(readable).unwrap_or_default();
    let block = &transcript.blocks[index];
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
                ToolState::Denied | ToolState::Cancelled | ToolState::Interrupted => {
                    StepKind::Stopped
                }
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
        Block::AgentMessage { source, text, .. }
            if transcript.metadata[index].delegated.is_none() =>
        {
            let sender = crate::ui::blocks::agent_sender_label(source);
            let prefix = if source.is_agent() { "agent " } else { "" };
            let preview = first(text);
            let line = if preview.is_empty() {
                format!("{prefix}{sender}")
            } else {
                format!("{prefix}{sender} · {preview}")
            };
            Some((StepKind::Note, line))
        }
        Block::AgentMessage { .. }
        | Block::User {
            kind: UserKind::Delegated,
            ..
        } => {
            let summary = transcript.delegated_summary(index)?;
            let kind = match summary.outcome {
                "failed" => StepKind::Failed,
                "cancelled" | "not executed" => StepKind::Stopped,
                "completed" => StepKind::Done,
                _ => StepKind::Note,
            };
            Some((
                kind,
                format!("agent {}", crate::delegated::step_subject(&summary)),
            ))
        }
        Block::Assistant {
            text, reasoning, ..
        } if text.trim().is_empty() => {
            // Thinking that has not written a heading yet still says so.
            let mut headings = reasoning.lines().map(str::trim).filter(|s| !s.is_empty());
            let heading = if block.is_thinking() {
                headings.next_back()
            } else {
                headings.next()
            }
            .unwrap_or("thinking…");
            let heading = readable(heading).unwrap_or_else(|| heading.to_owned());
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

impl Transcript {
    /// The first bound input, not the first visible steer on a partial history page.
    pub(crate) fn turn_started_at(&self, turn: &TurnId) -> Option<Timestamp> {
        let first = (0..self.len())
            .rev()
            .take_while(|&at| !matches!(self.blocks[at], Block::TurnEnd { .. }))
            .filter(|&at| self.turn_of(at) == Some(turn))
            .last()?;
        self.metadata[first].user.as_ref()?;
        let input = self.history_source(first)?;
        let mut position = input.position;
        for at in (0..first).rev() {
            let previous = self.history_sources(at).last()?;
            if previous.position.checked_add(1) != Some(position) {
                return None;
            }
            if !matches!(self.blocks[at], Block::Compaction { .. }) {
                return Some(input.recorded_at);
            }
            position = previous.position;
        }
        (position == 0).then_some(input.recorded_at)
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
        let newest = latest(self, self.len() - 1);
        let thinking = block.is_thinking();
        let Grouping::Head { summary, .. } = &mut self.metadata[head].grouping else {
            unreachable!("matched live group head");
        };
        if summary.latest != newest || summary.thinking != thinking {
            summary.latest = newest;
            summary.thinking = thinking;
            self.mark_mutated();
            self.metadata[head].preview_revision = self.mutation_epoch;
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

    // User and Automation inputs (prompts, steering, follow-ups) and a child Session's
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
                    MessageSource::Automation { .. }
                    | MessageSource::Agent {
                        message_kind: Some(AgentMessageKind::Task),
                        ..
                    },
                ..
            } => true,
            _ => false,
        }
    }

    /// A fetched tail covers every position up to its bound within the loaded
    /// window. Live observations beyond that bound do not prove a missing result.
    pub(crate) fn history_projection(
        &mut self,
        active: Option<&TurnId>,
        upper_bound: u64,
        records: &[minicore_host_core::HistoryRecordData],
    ) -> HashSet<TurnId> {
        let next = (active.cloned(), upper_bound);
        if self.history_projection.as_ref() == Some(&next) {
            return HashSet::new();
        }
        let previous = self.history_projection.replace(next);
        let old_bound = previous.as_ref().map_or(0, |(_, bound)| *bound);
        previous
            .and_then(|(turn, _)| turn)
            .into_iter()
            .chain(active.cloned())
            .chain(
                records
                    .iter()
                    .filter(|record| (old_bound..upper_bound).contains(&record.position))
                    .filter_map(|record| record.turn_id.clone()),
            )
            .collect()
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
        let inactive_bound = self
            .history_projection
            .as_ref()
            .and_then(|(active, bound)| (active.as_ref() != Some(turn)).then_some(*bound));
        let interrupted = end.is_none()
            && inactive_bound.is_some_and(|bound| {
                (first..=last).any(|index| {
                    self.turn_of(index) == Some(turn)
                        && self
                            .history_source(index)
                            .is_some_and(|source| source.position < bound)
                })
            });
        for index in first..=last {
            if self.turn_of(index) != Some(turn) {
                continue;
            }
            let can_project = inactive_bound.is_some_and(|bound| {
                self.history_source(index)
                    .is_some_and(|source| source.position < bound)
            });
            let Block::Tool(call) = &mut self.blocks[index] else {
                continue;
            };
            match (call.state, can_project) {
                (ToolState::Pending | ToolState::Running, true) => {
                    call.state = ToolState::Interrupted
                }
                (ToolState::Interrupted, false) => call.state = ToolState::Pending,
                _ => continue,
            }
            self.bump(index);
        }
        let mut segments = Vec::new();
        let mut opened = None;
        let mut blocks = Vec::new();
        for index in first..=last {
            let same_turn = match self.turn_of(index) {
                Some(other) if other != turn => continue,
                Some(_) => true,
                None => false,
            };
            let starts_run = self.starts_run(index);
            if starts_run {
                if self.metadata[index].grouping != Grouping::None {
                    self.metadata[index].grouping = Grouping::None;
                    self.bump(index);
                }
                if !blocks.is_empty() {
                    segments.push((opened, std::mem::take(&mut blocks)));
                }
                opened = same_turn
                    .then(|| self.history_source(index).map(|source| source.recorded_at))
                    .flatten();
            } else if same_turn && !self.metadata[index].absorbed {
                blocks.push(index);
                if index == first && self.metadata[index].user.is_some() {
                    opened = self.history_source(index).map(|source| source.recorded_at);
                }
            } else if index == first && self.metadata[index].user.is_some() {
                opened = self.history_source(index).map(|source| source.recorded_at);
            }
        }
        segments.push((opened, blocks));
        let count = segments.len();
        for (segment, (started_at, blocks)) in segments.into_iter().enumerate() {
            let final_run = segment + 1 == count;
            let live = end.is_none() && !interrupted && final_run;
            // While a run goes on everything in it folds, Agent dispatch cards
            // and notes included. Once it is done, only the final assistant
            // answer stays outside; all earlier steps, notes and thinking
            // (including any thinking on that final response) fold into Worked.
            let is_tool_step = |block: &Block| matches!(block, Block::Tool(_));
            let is_search_step = |block: &Block| matches!(block, Block::WebSearch(_));
            let is_agent_step = |block: &Block| {
                matches!(
                    block,
                    Block::AgentMessage {
                        source: MessageSource::Agent { .. },
                        ..
                    } | Block::User {
                        kind: UserKind::Delegated,
                        ..
                    }
                )
            };
            let is_work_step = |block: &Block| {
                is_tool_step(block) || is_search_step(block) || is_agent_step(block)
            };
            let tail_block = (!live && !interrupted)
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
            let grouped = if live || interrupted {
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
                let duration = match blocks.last() {
                    _ if live => None,
                    _ if count == 1 => end.and_then(|(duration, _)| duration),
                    Some(&to) => {
                        // The run's own blocks include the Turn's end.
                        let closed = (to..=last).find(|&at| {
                            self.turn_of(at) == Some(turn)
                                && (self.starts_run(at)
                                    || matches!(self.blocks[at], Block::TurnEnd { .. }))
                        });
                        started_at
                            .zip(closed.and_then(|at| self.history_source(at)))
                            .and_then(|(start, end)| super::elapsed(start, end.recorded_at))
                    }
                    _ => None,
                };
                let newest = steps.last().filter(|_| live).copied();
                Box::new(GroupSummary {
                    live,
                    interrupted,
                    thinking: newest.is_some_and(|index| self.blocks[index].is_thinking()),
                    started_at,
                    duration,
                    tools,
                    searches,
                    changes: end.filter(|_| final_run).and_then(|(_, changes)| changes),
                    latest: newest.and_then(|index| latest(self, index)),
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

    /// Clears manual inversions when the global view changes.
    pub fn reset_group_overrides(&mut self) {
        for index in 0..self.metadata.len() {
            match &mut self.metadata[index].grouping {
                Grouping::Head { open, .. }
                | Grouping::Member { open, .. }
                | Grouping::Tail { open, .. }
                    if *open =>
                {
                    *open = false;
                    self.bump(index);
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
                self.bump(at);
            }
        }
        true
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
}
