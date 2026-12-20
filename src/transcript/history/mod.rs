//! Native accepted records as blocks and streaming Markdown.

mod export;
mod merge;
mod records;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};

use minicore_host_core::{
    HistoryItemData, HistoryRecordData, ModelFinishedData, ModelResponseData,
};
use minicore_host_protocol::{ModelOutputIdentity, ToolCallId, ToolCallRef, TurnId};

pub use export::{to_markdown, write_markdown};

use self::merge::HistoryIndex;
use self::records::append_response;
use super::{HistorySource, RequestKey, ToolKey, Transcript};

impl Transcript {
    #[cfg(test)]
    pub fn from_history(records: &[HistoryRecordData]) -> Self {
        let mut transcript = Self::default();
        transcript.install_history_records(records);
        transcript
    }

    /// Installs accepted records by position without rebuilding streamed bodies.
    pub fn install_history_records(&mut self, records: &[HistoryRecordData]) {
        let changed = self.install_observed_history(records, None);
        self.regroup_turns(changed);
    }

    pub(crate) fn install_observed_history(
        &mut self,
        records: &[HistoryRecordData],
        active_turn: Option<&TurnId>,
    ) -> HashSet<TurnId> {
        self.install_records(records, false, active_turn, None)
    }

    pub fn install_preview_records(&mut self, records: &[HistoryRecordData]) {
        let start = records
            .len()
            .saturating_sub(super::agent_card::PREVIEW_BLOCKS);
        self.install_records(&records[start..], true, None, None);
        self.retain_recent(super::agent_card::PREVIEW_BLOCKS);
    }

    pub(crate) fn install_preview_records_with(
        &mut self,
        records: &[HistoryRecordData],
        floors: &HashMap<TurnId, u64>,
        active_turn: Option<&TurnId>,
        preserving_tools: &HashSet<ToolCallRef>,
    ) {
        let start = records
            .len()
            .saturating_sub(super::agent_card::PREVIEW_BLOCKS);
        self.install_records(&records[start..], true, None, Some(preserving_tools));
        self.retire_unpositioned_responses(floors, active_turn);
        self.retain_recent(super::agent_card::PREVIEW_BLOCKS);
    }

    pub fn install_preview_response(
        &mut self,
        source: &ModelOutputIdentity,
        data: &ModelFinishedData,
    ) {
        let record = HistoryRecordData {
            execution: None,
            position: data.history_position,
            recorded_at: data.recorded_at,
            turn_id: Some(source.turn.turn_id.clone()),
            response_index: Some(source.response_index),
            delegations: Vec::new(),
            item: HistoryItemData::Assistant {
                response: ModelResponseData {
                    model: data.result.model.clone(),
                    content: Vec::new(),
                    finish_reason: data.result.finish_reason,
                    usage: data.result.usage,
                    usage_scope: data.result.usage_scope,
                    prompt_tokens: data.result.prompt_tokens,
                    generated_tokens: data.result.generated_tokens,
                    timing: data.result.timing,
                },
            },
        };
        let mut index = HistoryIndex::new(self);
        if !index.positions.contains_key(&record.position) {
            append_response(self, &mut index, &record, &data.result.content, false, true);
            self.sort_history();
        }
    }
}

fn source(record: &HistoryRecordData, part: usize) -> HistorySource {
    HistorySource {
        execution: record.execution.clone(),
        remote_delivery: match &record.item {
            HistoryItemData::TurnFinished {
                remote_delivery, ..
            } => *remote_delivery,
            _ => None,
        },
        position: record.position,
        recorded_at: record.recorded_at,
        turn_id: record.turn_id.clone(),
        response_index: record.response_index,
        part,
    }
}

fn request_key(record: &HistoryRecordData) -> RequestKey {
    match (&record.turn_id, record.response_index) {
        (Some(turn_id), Some(response_index)) => {
            RequestKey::response(turn_id.clone(), response_index)
        }
        _ => RequestKey::History {
            position: record.position,
        },
    }
}

fn tool_key(record: &HistoryRecordData, tool_call_id: ToolCallId) -> ToolKey {
    match &record.turn_id {
        Some(turn_id) => ToolKey::Call(ToolCallRef {
            turn_id: turn_id.clone(),
            tool_call_id,
        }),
        None => ToolKey::History {
            position: record.position,
            tool_call_id,
        },
    }
}
