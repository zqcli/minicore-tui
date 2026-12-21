//! Positioned history record installation, turn completion facts, and scroll anchors.

use std::collections::{HashMap, HashSet};

use minicore_host_core::*;
use minicore_host_protocol::*;

use super::output_turn;
use crate::app::{App, Scroll, session::TurnDelivery};
use crate::transcript::{Block, HistorySource, RequestKey, ToolKey, WebSearchKey};

impl App {
    pub(super) fn discard_out_of_window_turn(
        &mut self,
        epoch: u64,
        turn: &TurnId,
        outcome: Option<TurnOutcome>,
    ) {
        let anchor = self
            .resident
            .is_current(epoch)
            .then(|| self.capture_anchor(epoch))
            .flatten();
        let (removed, detached) = {
            let session = self.session_mut(epoch);
            session.completed.insert(turn.clone());
            let recovered = session.failed_turn_reads.remove(turn);
            session.clear_read_error(recovered);
            let removed_detached = session.transcript.remove_unpositioned_turn(turn);
            let finished = HashMap::from([(turn.clone(), outcome)]);
            let affected = session.transcript.settle_turns_streams(&finished);
            session.transcript.regroup_turns(affected);
            session
                .outputs
                .retain(|output| &output_turn(output.buffer.source()).turn_id != turn);
            if let Some((_, positions)) = session.pending_tool_outputs.as_mut() {
                positions.retain(|(pos, _)| &output_turn(&pos.source).turn_id != turn);
            }
            removed_detached
        };
        for (tool, card) in detached {
            self.detach_agent_card(epoch, &tool, card);
        }
        if removed {
            self.restore_anchor(epoch, anchor);
        }
    }

    pub(in crate::app) fn install_turn(
        &mut self,
        epoch: u64,
        turn: &TurnId,
        result: TurnResultSnapshot,
    ) {
        let source = result.identity();
        let session = self.session_mut(epoch);
        if &source.turn_id != turn || !session.turn_matches(&source) {
            return;
        }
        let (position, outcome) = match &result.origin {
            TurnResultOrigin::Retained { info, .. } => (info.history_position, info.outcome),
            TurnResultOrigin::Saved { terminal, .. } => {
                (Some(terminal.position), Some(terminal.outcome))
            }
        };
        if position
            .zip(session.loaded_history_floor())
            .is_some_and(|(pos, floor)| pos < floor)
        {
            self.discard_out_of_window_turn(epoch, turn, outcome);
            return;
        }
        let recovered = session.failed_turn_reads.remove(turn);
        session.clear_read_error(recovered);
        let project = |record| match record {
            TurnRecordData::Item(record) => HistoryRecordData {
                execution: None,
                delegations: record.delegations,
                position: record.position,
                recorded_at: record.recorded_at,
                turn_id: Some(turn.clone()),
                response_index: record.response_index,
                item: record.item,
            },
            TurnRecordData::Partial(partial) => HistoryRecordData {
                execution: None,
                delegations: Vec::new(),
                position: partial.position,
                recorded_at: partial.recorded_at,
                turn_id: Some(turn.clone()),
                response_index: Some(partial.response_index),
                item: HistoryItemData::Partial {
                    partial: partial.partial,
                },
            },
        };
        let (records, info, terminal) = match result.origin {
            TurnResultOrigin::Retained { info, records, .. } => (records, Some(info), None),
            TurnResultOrigin::Saved {
                terminal: saved,
                records,
            } => {
                let terminal = HistoryRecordData {
                    execution: None,
                    delegations: Vec::new(),
                    position: saved.position,
                    recorded_at: saved.recorded_at,
                    turn_id: Some(result.turn_id),
                    response_index: None,
                    item: HistoryItemData::TurnFinished {
                        remote_delivery: None,
                        terminal: saved.terminal,
                    },
                };
                (records, None, Some(terminal))
            }
        };
        let records: Vec<_> = records.into_iter().map(project).chain(terminal).collect();
        self.install_records(epoch, &records);
        if let Some(info) = info {
            self.apply_turn_state(epoch, source, *info);
        }
    }

    fn set_terminal_facts(
        &mut self,
        epoch: u64,
        turn_id: &TurnId,
        data: &TurnStateData,
        outcome: TurnOutcome,
    ) -> bool {
        let session = self.session_mut(epoch);
        let fault_code = data.fault.as_ref().map(Fault::code);
        let transcript = &mut session.transcript;
        let at = transcript.blocks().iter().rposition(
            |block| matches!(block, Block::TurnEnd { turn_id: known, .. } if known == turn_id),
        );
        // Only use live observations until the Host supplies its saved Turn.
        let (duration, changes) = if at.is_some_and(|at| transcript.history_source(at).is_some()) {
            (None, None)
        } else {
            let duration = session
                .live
                .as_ref()
                .filter(|live| &live.turn_id == turn_id)
                .map(|live| live.started.elapsed());
            (
                duration,
                crate::transcript::turn_changes(transcript.blocks(), turn_id),
            )
        };
        if let Some(Block::TurnEnd {
            fault_code: known_code,
            finished_at,
            duration: known_duration,
            changes: known_changes,
            ..
        }) = at.and_then(|at| transcript.block_mut(at))
        {
            let regroup = (known_duration.is_none() && duration.is_some())
                || (finished_at.is_none() && data.finished_at.is_some())
                || (known_changes.is_none() && changes.is_some())
                || (known_code.is_none() && fault_code.is_some());
            *known_code = known_code.or(fault_code);
            *finished_at = finished_at.or(data.finished_at);
            *known_duration = known_duration.or(duration);
            *known_changes = known_changes.or(changes);
            regroup
        } else {
            transcript.push(Block::TurnEnd {
                turn_id: turn_id.clone(),
                outcome,
                finished_at: data.finished_at,
                reason: data.fault.as_ref().map(|fault| fault.message().to_owned()),
                fault_code,
                duration,
                requests: data.requests,
                tool_rounds: data.tool_rounds,
                changes,
            });
            true
        }
    }

    pub(in crate::app) fn install_records(&mut self, epoch: u64, records: &[HistoryRecordData]) {
        self.install_records_with_finish(epoch, records, None);
    }

    pub(super) fn install_records_with_finish(
        &mut self,
        epoch: u64,
        records: &[HistoryRecordData],
        finish: Option<(&TurnId, &TurnStateData, TurnOutcome)>,
    ) {
        // Host pages and Turn results are ordered by native position.
        let start = self
            .session_mut(epoch)
            .loaded_history_floor()
            .map_or(0, |floor| {
                records.partition_point(|record| record.position < floor)
            });
        let records = &records[start..];
        let anchor = self.capture_anchor(epoch);
        let session = self.session_mut(epoch);
        let mut changed = session
            .transcript
            .install_observed_history(records, session.state.data.active_turn_id.as_ref());
        changed.extend(session.transcript.history_projection(
            session.state.data.active_turn_id.as_ref(),
            session.history_upper_bound,
            records,
        ));
        if let Some(live) = &mut session.live
            && live.bound_at.is_none()
            && changed.contains(&live.turn_id)
        {
            live.bound_at = session.transcript.turn_started_at(&live.turn_id);
        }
        let mut finished = HashMap::new();
        let mut responses = HashSet::new();
        for record in records {
            let Some(turn) = &record.turn_id else {
                continue;
            };
            match (&record.item, record.response_index) {
                (
                    HistoryItemData::TurnFinished {
                        terminal,
                        remote_delivery,
                    },
                    _,
                ) => {
                    session.completed.insert(turn.clone());
                    finished.insert(turn.clone(), Some(terminal.outcome));
                    if let Some(state) = *remote_delivery
                        && state != RemoteDeliveryState::NotDispatched
                        && session.last_external_delivery.as_ref().is_none_or(|last| {
                            record.position > last.position
                                || (record.position == last.position
                                    && turn == &last.turn_id
                                    && state == RemoteDeliveryState::Delivered)
                        })
                    {
                        session.last_external_delivery = Some(TurnDelivery {
                            position: record.position,
                            turn_id: turn.clone(),
                            state,
                        });
                    }
                }
                (
                    HistoryItemData::Assistant { .. } | HistoryItemData::Partial { .. },
                    Some(index),
                ) if !session.outputs.is_empty() => {
                    responses.insert((turn, index));
                }
                _ => {}
            }
        }
        if !records.is_empty() {
            self.restore_anchor(epoch, anchor);
            self.install_delegation_records(epoch, records);
        }
        if let Some((turn, data, outcome)) = finish {
            finished.insert(turn.clone(), Some(outcome));
            if self.set_terminal_facts(epoch, turn, data, outcome) {
                changed.insert(turn.clone());
            }
        }
        let session = self.session_mut(epoch);
        changed.extend(session.transcript.settle_turns_streams(&finished));
        // Tool-only responses can lack an assistant block. Retire failed channels too.
        if !finished.is_empty() || !responses.is_empty() {
            session.outputs.retain(|output| {
                let OutputSource::Model { source } = output.buffer.source() else {
                    return true;
                };
                let done = finished.contains_key(&source.turn.turn_id)
                    || responses.contains(&(&source.turn.turn_id, source.response_index));
                if done {
                    session.closed_outputs.push(output.position());
                }
                !done
            });
        }
        session.transcript.regroup_turns(changed);
        self.advance_outputs(epoch);
    }

    pub(super) fn capture_anchor(&self, epoch: u64) -> Option<(Anchor, u16)> {
        match self.scroll_for(epoch) {
            Scroll::Anchor { block, offset } => {
                let session = self.resident.get(epoch)?;
                anchor_for(&session.transcript, block).map(|anchor| (anchor, offset))
            }
            Scroll::Follow => None,
        }
    }

    pub(super) fn restore_anchor(&mut self, epoch: u64, anchor: Option<(Anchor, u16)>) {
        if let Some((anchor, offset)) = anchor
            && let Some(block) = find_anchor(&self.session_mut(epoch).transcript, &anchor)
        {
            self.set_scroll_for(epoch, Scroll::Anchor { block, offset });
        }
    }
}

pub(super) enum Anchor {
    History(HistorySource),
    Response(RequestKey),
    WebSearch(WebSearchKey),
    Tool(ToolKey),
    Turn(TurnId),
}

fn anchor_for(transcript: &crate::transcript::Transcript, at: usize) -> Option<Anchor> {
    if let Some(source) = transcript.history_source(at) {
        return Some(Anchor::History(source.clone()));
    }
    match transcript.blocks().get(at)? {
        Block::Assistant { key, .. } => Some(Anchor::Response(key.clone())),
        Block::WebSearch(step) => Some(Anchor::WebSearch(step.key.clone())),
        Block::Tool(call) => Some(Anchor::Tool(call.key.clone())),
        Block::TurnEnd { turn_id, .. } => Some(Anchor::Turn(turn_id.clone())),
        _ => None,
    }
}

fn find_anchor(transcript: &crate::transcript::Transcript, anchor: &Anchor) -> Option<usize> {
    match anchor {
        Anchor::History(source) => transcript.find_history_source(source),
        Anchor::Response(key) => transcript
            .blocks()
            .iter()
            .position(|block| matches!(block, Block::Assistant { key: known, .. } if known == key)),
        Anchor::WebSearch(key) => transcript
            .blocks()
            .iter()
            .position(|block| matches!(block, Block::WebSearch(step) if &step.key == key)),
        Anchor::Tool(key) => transcript
            .blocks()
            .iter()
            .position(|block| matches!(block, Block::Tool(call) if &call.key == key)),
        Anchor::Turn(turn) => transcript
            .blocks()
            .iter()
            .position(|block| matches!(block, Block::TurnEnd { turn_id, .. } if turn_id == turn)),
    }
}
