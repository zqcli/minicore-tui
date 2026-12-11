//! Incremental history installation, indexing, and compaction boundary binding.

use std::collections::{HashMap, HashSet};

use minicore_host_core::{HistoryItemData, HistoryRecordData};
use minicore_host_protocol::{Timestamp, ToolCallId, TurnId};

use super::records::append_record;
use crate::transcript::{Block, HistorySource, RequestKey, ToolKey, Transcript, WebSearchKey};

impl Transcript {
    pub(super) fn install_records(
        &mut self,
        records: &[HistoryRecordData],
        preview: bool,
        active_turn: Option<&TurnId>,
    ) -> HashSet<TurnId> {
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
                    let mut changed = false;
                    for source in &mut self.metadata[at].history {
                        if source.position == record.position
                            && source.response_index.is_none()
                            && record.response_index.is_some()
                        {
                            source.response_index = record.response_index;
                            changed = true;
                        }
                    }
                    if changed {
                        if let Block::Tool(call) = &mut self.blocks[at] {
                            call.response_index = record.response_index;
                        }
                        self.bump(at);
                    }
                }
            } else {
                append_record(self, &mut index, record, preview);
                added = true;
                changed.extend(record.turn_id.iter().cloned());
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
    /// The first record seen for each Turn, to time it at its end.
    pub(super) started: HashMap<TurnId, Timestamp>,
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
    ) -> Option<(&'a Block, Option<&'a TurnId>)> {
        let &at = self.positions.get(&position)?.first()?;
        let source = transcript.metadata[at]
            .history
            .iter()
            .find(|source| source.position == position)?;
        Some((&transcript.blocks[at], source.turn_id.as_ref()))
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
            let Some((block, Some(turn))) = self.record_at(transcript, before) else {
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
                self.record_at(transcript, after).and_then(|(_, turn)| turn)
            };
            if next_turn == Some(turn) {
                let turn = turn.clone();
                if let Block::Compaction { turn_id, .. } = &mut transcript.blocks[at] {
                    *turn_id = Some(turn.clone());
                }
                // Grouping (not the ownership hint itself) invalidates rendered rows.
                regroup.insert(turn);
            }
        }
    }
}
