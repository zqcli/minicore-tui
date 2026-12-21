//! Incremental history installation, indexing, and compaction boundary binding.

use std::collections::{HashMap, HashSet};

use minicore_host_core::{HistoryItemData, HistoryRecordData};
use minicore_host_protocol::{RemoteDeliveryState, ToolCallId, ToolCallRef, TurnId};

use super::records::append_record;
use crate::transcript::{
    Block, HistorySource, RequestKey, ToolKey, Transcript, WebSearchKey, elapsed, turn_changes,
};

impl Transcript {
    pub(super) fn install_records(
        &mut self,
        records: &[HistoryRecordData],
        active_turn: Option<&TurnId>,
        preview_tools: Option<&HashSet<ToolCallRef>>,
    ) -> HashSet<TurnId> {
        // Even an empty set selects preview mode: no live outputs need preserving.
        let preview = preview_tools.is_some();
        let mut changed = HashSet::new();
        if records.is_empty() {
            return changed;
        }
        let mut index = HistoryIndex::new(self);
        let mut added = false;
        let mut associations_changed = false;
        for record in records {
            if preview
                && !matches!(
                    record.item,
                    HistoryItemData::Assistant { .. }
                        | HistoryItemData::Partial { .. }
                        | HistoryItemData::ToolResult { .. }
                )
            {
                continue;
            }
            if let Some(blocks) = index.positions.get(&record.position) {
                for &at in blocks {
                    let mut enriched = false;
                    let mut matched_source = false;
                    for source in &mut self.metadata[at].history {
                        if source.position != record.position
                            || source.turn_id != record.turn_id
                            || source.recorded_at != record.recorded_at
                            || source
                                .response_index
                                .zip(record.response_index)
                                .is_some_and(|(a, b)| a != b)
                        {
                            continue;
                        }
                        matched_source = true;
                        if source.response_index.is_none() && record.response_index.is_some() {
                            source.response_index = record.response_index;
                            if let Block::Tool(call) = &mut self.blocks[at] {
                                call.response_index = record.response_index;
                            }
                            enriched = true;
                        }
                        // Live observations can lack provenance and delivery. A
                        // repeated projection must never erase a saved fact.
                        if source.execution.is_none() && record.execution.is_some() {
                            source.execution.clone_from(&record.execution);
                            enriched = true;
                        }
                        if let HistoryItemData::TurnFinished {
                            remote_delivery: Some(delivery),
                            ..
                        } = &record.item
                            && matches!(self.blocks[at], Block::TurnEnd { .. })
                            && matches!(
                                source.remote_delivery,
                                None | Some(RemoteDeliveryState::UncertainOrInterrupted)
                            )
                            && source.remote_delivery != Some(*delivery)
                        {
                            source.remote_delivery = Some(*delivery);
                            enriched = true;
                        }
                    }
                    if matched_source
                        && let Some(tools) = preview_tools
                        && let HistoryItemData::ToolResult {
                            tool_call_id,
                            result,
                            ..
                        } = &record.item
                        && let Block::Tool(call) = &mut self.blocks[at]
                        && call.key.tool_call_id() == tool_call_id
                        && !call.output.is_empty()
                        && !call.is_output_from_result()
                        && !call.key.call_ref().is_some_and(|key| tools.contains(key))
                    {
                        call.apply_preview_result(result);
                        enriched = true;
                    }
                    if enriched {
                        self.bump(at);
                    }
                }
            } else {
                append_record(self, &mut index, record, preview_tools);
                added = true;
                changed.extend(record.turn_id.iter().cloned());
                // Filling the gap just before a loaded Turn can prove its start.
                if let Some((_, next)) = index.record_at(self, record.position + 1) {
                    changed.extend(next.turn_id.iter().cloned());
                }
            }
            if let HistoryItemData::ToolResult { .. } = record.item {
                for &at in index.positions.get(&record.position).into_iter().flatten() {
                    let Block::Tool(call) = &mut self.blocks[at] else {
                        continue;
                    };
                    let before = call.delegations.len();
                    for association in &record.delegations {
                        if !call.delegations.iter().any(|known| {
                            known.parent == association.parent
                                && known.origin == association.origin
                                && known.child == association.child
                                && known.task_message_id == association.task_message_id
                        }) {
                            call.delegations.push(association.clone());
                        }
                    }
                    if call.delegations.len() != before {
                        associations_changed = true;
                        changed.extend(record.turn_id.iter().cloned());
                        self.bump(at);
                    }
                }
            }
        }
        if !preview {
            index.bind_compactions(self, active_turn, &mut changed);
            if added {
                for turn in &changed {
                    index.backfill_turn(self, turn);
                }
            }
        }
        if added {
            self.sort_history();
        }
        // Released child previews render the retained result, not Working groups.
        if !preview && (added || associations_changed) {
            self.link_delegations();
        }
        changed
    }
}

// Block indices are stable until the batch's final reorder.
#[derive(Default)]
pub(super) struct HistoryIndex {
    pub(super) positions: HashMap<u64, Vec<usize>>,
    last_position: u64,
    pub(super) responses: HashMap<RequestKey, usize>,
    pub(super) web_searches: HashMap<WebSearchKey, usize>,
    pub(super) tools: HashMap<ToolKey, usize>,
    pub(super) seed_tools: HashMap<ToolCallId, usize>,
    pub(super) turns: HashMap<TurnId, usize>,
    unbound_compactions: Vec<(u64, usize)>,
}

impl HistoryIndex {
    pub(super) fn new(transcript: &Transcript) -> Self {
        let mut index = Self::default();
        for (at, (block, meta)) in transcript
            .blocks
            .iter()
            .zip(&transcript.metadata)
            .enumerate()
        {
            for source in &meta.history {
                index.index_source(at, block, source.position);
            }
            match block {
                Block::Assistant { key, .. } => {
                    index.responses.insert(key.clone(), at);
                }
                Block::WebSearch(step) => {
                    index.web_searches.insert(step.key.clone(), at);
                }
                Block::Tool(call) => index.tool(call.key.clone(), at),
                Block::TurnEnd { turn_id, .. } => {
                    index.turns.entry(turn_id.clone()).or_insert(at);
                }
                _ => {}
            }
        }
        index
    }

    pub(super) fn tool(&mut self, key: ToolKey, at: usize) {
        if key.turn_id().is_none() {
            self.seed_tools.insert(key.tool_call_id().clone(), at);
        }
        self.tools.insert(key, at);
    }

    fn index_source(&mut self, at: usize, block: &Block, position: u64) {
        self.positions.entry(position).or_default().push(at);
        self.last_position = self.last_position.max(position);
        if matches!(block, Block::Compaction { turn_id: None, .. }) {
            self.unbound_compactions.push((position, at));
        }
    }

    pub(super) fn source(&mut self, transcript: &mut Transcript, at: usize, source: HistorySource) {
        self.index_source(at, &transcript.blocks[at], source.position);
        transcript.add_history_source(at, source);
    }

    fn record_at<'a>(
        &self,
        transcript: &'a Transcript,
        position: u64,
    ) -> Option<(&'a Block, &'a HistorySource)> {
        let &at = self.positions.get(&position)?.first()?;
        let source = transcript.metadata[at]
            .history
            .iter()
            .find(|source| source.position == position)?;
        Some((&transcript.blocks[at], source))
    }

    /// A page can start mid-Turn, even on a steering message. Only summarize
    /// a contiguous run back to position zero or a known preceding boundary.
    fn backfill_turn(&self, transcript: &mut Transcript, turn: &TurnId) {
        let Some(&at) = self.turns.get(turn) else {
            return;
        };
        let Some(end) = transcript.history_source(at) else {
            return;
        };
        let mut first = None;
        for position in (0..end.position).rev() {
            let Some((block, source)) = self.record_at(transcript, position) else {
                return;
            };
            if source.turn_id.as_ref() == Some(turn) {
                first = Some(source);
            } else if !matches!(block, Block::Compaction { .. }) {
                break;
            }
        }
        let Some(first) = first else { return };
        let duration = elapsed(first.recorded_at, end.recorded_at);
        // Each result has its own position; the tool call also appears as
        // a secondary block of the assistant record, not a second write.
        let blocks = (first.position..end.position)
            .filter_map(|position| self.record_at(transcript, position).map(|(block, _)| block));
        let changes = turn_changes(blocks, turn);
        if let Block::TurnEnd {
            duration: old_duration,
            changes: old_changes,
            ..
        } = &mut transcript.blocks[at]
            && (*old_duration, *old_changes) != (duration, changes)
        {
            *old_duration = duration;
            *old_changes = changes;
            transcript.bump(at);
        }
    }

    /// Host records automatic markers before their Turn's finish and admits
    /// manual compaction only without an active Turn. Bind from adjacent
    /// records, never across a page gap or a finished Turn. Live history may
    /// not have the next record yet; the active Turn then proves the boundary.
    fn bind_compactions(
        &self,
        transcript: &mut Transcript,
        active_turn: Option<&TurnId>,
        regroup: &mut HashSet<TurnId>,
    ) {
        for &(position, at) in &self.unbound_compactions {
            let marker = |pos| {
                matches!(
                    self.record_at(transcript, pos),
                    Some((Block::Compaction { .. }, _))
                )
            };
            let Some(before) = (0..position).rev().find(|&pos| !marker(pos)) else {
                continue;
            };
            let Some((
                block,
                HistorySource {
                    turn_id: Some(turn),
                    ..
                },
            )) = self.record_at(transcript, before)
            else {
                continue;
            };
            if matches!(block, Block::TurnEnd { .. }) {
                continue;
            }
            let after = (position + 1..)
                .find(|&pos| !marker(pos))
                .expect("finite history");
            let next_turn = if after > self.last_position {
                active_turn
            } else {
                self.record_at(transcript, after)
                    .and_then(|(_, source)| source.turn_id.as_ref())
            };
            if next_turn == Some(turn) {
                let turn = turn.clone();
                if let Block::Compaction { turn_id, .. } = &mut transcript.blocks[at] {
                    *turn_id = Some(turn.clone());
                    transcript.mark_mutated();
                }
                // Grouping (not the ownership hint itself) invalidates rendered rows.
                regroup.insert(turn);
            }
        }
    }
}
