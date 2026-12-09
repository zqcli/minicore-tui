//! Projection of native Host state, accepted records, and exact output ranges.

mod catalog;
#[cfg(test)]
mod tests;

use minicore_host_core::*;
use minicore_host_protocol::*;
use minicore_host_runtime::model::Usage;
use minicore_host_transport::OutputBuffer;

use super::{App, LiveTurn, NoticeLevel, Scroll, session::Output, tasks::OutputRead};
use crate::transcript::{Block, HistorySource, RequestKey, ToolKey, WebSearchKey};

const OUTPUT_PAGE_BYTES: u64 = 64 * 1024;

impl App {
    pub(super) fn on_session_event(&mut self, epoch: u64, event: ObservationEvent) {
        let Some(session) = self.resident.get(epoch) else {
            return;
        };
        let matches = match event_turn(&event) {
            Some(source) => session.turn_matches(source),
            None => event_session(&event).is_none_or(|source| session.identity_matches(source)),
        };
        if !matches {
            return;
        }
        if let ObservationEvent::Activity(
            ActivityEvent::MessageAccepted { data, .. } | ActivityEvent::MessageBound { data, .. },
        ) = &event
        {
            for association in &data.delegations {
                self.register_delegation(association);
            }
        }
        let restarted = self.observe_output(epoch, &event);
        match event {
            ObservationEvent::State(StateEvent::Host { .. }) => {}
            ObservationEvent::State(StateEvent::Session { source, data }) => {
                self.apply_snapshot(epoch, session_snapshot(source, data))
            }
            ObservationEvent::State(StateEvent::Turn { source, data }) => {
                self.apply_turn_state(epoch, source, data)
            }
            ObservationEvent::State(StateEvent::Toolcall { source, data }) => {
                self.apply_tool_state(epoch, source, &data, None)
            }
            ObservationEvent::Activity(ActivityEvent::MessageAccepted { source, data, .. }) => {
                self.refresh_inputs(epoch);
                if data.source == MessageSource::User
                    && self.sessions().any(|row| {
                        row.agent_id == source.agent_id
                            && row.id == source.session_id
                            && row.first_user_preview.is_none()
                    })
                {
                    self.refresh_catalogs();
                }
            }
            ObservationEvent::Activity(ActivityEvent::MessageBound {
                source,
                message_id,
                data,
            }) => {
                if let (Some(position), Some(recorded_at)) =
                    (data.history_position, data.recorded_at)
                {
                    self.install_records(
                        epoch,
                        &[HistoryRecordData {
                            delegations: data.delegations,
                            position,
                            recorded_at,
                            turn_id: Some(source.turn_id),
                            response_index: None,
                            item: HistoryItemData::User {
                                received_at: Some(data.received_at),
                                text: data.text,
                                message_id: Some(message_id),
                                source: Some(data.source),
                                mode: Some(data.mode),
                                in_reply_to: data.in_reply_to,
                            },
                        }],
                    );
                } else {
                    self.refresh_history(epoch);
                }
                self.refresh_inputs(epoch);
            }
            ObservationEvent::Activity(ActivityEvent::ModelOutput { source, .. }) => {
                self.apply_outputs(epoch, restarted.then_some(&source.turn.turn_id));
            }
            ObservationEvent::Activity(ActivityEvent::WebSearch { source, data }) => {
                let turn_id = source.turn.turn_id.clone();
                let key = WebSearchKey {
                    request: RequestKey::response(turn_id.clone(), source.response_index),
                    id: data.id,
                };
                let session = self.session_mut(epoch);
                let changed = session.transcript.upsert_web_search(
                    key,
                    data.phase,
                    data.action,
                    data.recorded_at,
                );
                if let Some(live) = &mut session.live
                    && live.turn_id == turn_id
                {
                    live.running_search = session
                        .transcript
                        .active_search_label(&turn_id)
                        .map(str::to_owned);
                }
                if changed {
                    session.transcript.regroup(&turn_id);
                }
            }
            ObservationEvent::Activity(ActivityEvent::ToolOutput { source, .. }) => {
                let key = tool_ref(&source);
                if self.session_mut(epoch).transcript.find_tool(&key).is_none() {
                    self.read_tool(epoch, key);
                }
                self.advance_outputs(epoch);
            }
            ObservationEvent::Activity(ActivityEvent::ModelFinished { source, data }) => {
                let turn_id = source.turn.turn_id.clone();
                self.install_records(
                    epoch,
                    &[HistoryRecordData {
                        delegations: Vec::new(),
                        position: data.history_position,
                        recorded_at: data.recorded_at,
                        turn_id: Some(source.turn.turn_id),
                        response_index: Some(source.response_index),
                        item: HistoryItemData::Assistant {
                            response: data.result,
                        },
                    }],
                );
                let session = self.session_mut(epoch);
                if let Some(live) = &mut session.live
                    && live.turn_id == turn_id
                {
                    live.running_search = session
                        .transcript
                        .active_search_label(&turn_id)
                        .map(str::to_owned);
                }
                self.refresh_context_for(epoch);
            }
            ObservationEvent::Activity(ActivityEvent::ToolStarted { source, data }) => {
                let key = tool_ref(&source);
                let session = self.session_mut(epoch);
                let (call, _) = session.transcript.ensure_tool(&key, &data.name);
                let relink = call.name == "agent" || data.name == "agent";
                call.apply_invocation(&data);
                self.regroup_tool(epoch, &key.turn_id, relink);
                self.advance_outputs(epoch);
            }
            ObservationEvent::Activity(ActivityEvent::ToolFinished { source, data }) => {
                let key = tool_ref(&source);
                let invocation = self
                    .session_mut(epoch)
                    .transcript
                    .find_tool(&key)
                    .map(|call| (call.name.clone(), call.response_index));
                if let Some((name, response_index)) = invocation {
                    self.install_records(
                        epoch,
                        &[HistoryRecordData {
                            delegations: Vec::new(),
                            position: data.history_position,
                            recorded_at: data.recorded_at,
                            turn_id: Some(source.turn.turn_id),
                            response_index,
                            item: HistoryItemData::ToolResult {
                                tool_call_id: source.tool_call_id,
                                name,
                                result: data.result,
                            },
                        }],
                    );
                } else {
                    self.read_tool(epoch, key);
                    self.refresh_history(epoch);
                    self.advance_outputs(epoch);
                }
            }
            ObservationEvent::Activity(ActivityEvent::TurnFinished { source, data }) => {
                self.apply_turn_state(epoch, source, data)
            }
            ObservationEvent::Activity(ActivityEvent::SessionClosed { source, data }) => {
                self.apply_snapshot(epoch, session_snapshot(source, data))
            }
            ObservationEvent::Activity(
                ActivityEvent::InteractionRequested { .. }
                | ActivityEvent::InteractionResolved { .. },
            ) => self.refresh_control_for(epoch),
        }
    }

    fn apply_turn_state(&mut self, epoch: u64, source: TurnIdentity, data: TurnStateData) {
        let session = self.session_mut(epoch);
        if !session.turn_matches(&source) {
            return;
        }
        if session
            .turn_revisions
            .get(&source.turn_id)
            .is_some_and(|(load, revision)| {
                load == &source.load_id && *revision >= data.runner_revision
            })
        {
            return;
        }
        session.turn_revisions.insert(
            source.turn_id.clone(),
            (source.load_id.clone(), data.runner_revision),
        );
        if session.state.data.active_turn_id.as_ref() == Some(&source.turn_id)
            && session.state.data.load_id == source.load_id
        {
            match &mut session.live {
                Some(live) if live.turn_id == source.turn_id && live.load_id == source.load_id => {
                    live.state = data.clone();
                    live.interrupting = data.state == TurnState::Cancelling;
                }
                _ => {
                    session.live = Some(LiveTurn {
                        turn_id: source.turn_id.clone(),
                        load_id: source.load_id.clone(),
                        state: data.clone(),
                        started: tokio::time::Instant::now(),
                        running_tool: session
                            .state
                            .data
                            .owned_work
                            .tools
                            .iter()
                            .find(|tool| tool.state == ToolCallState::Running)
                            .map(|tool| tool.name.clone()),
                        running_search: session
                            .transcript
                            .active_search_label(&source.turn_id)
                            .map(str::to_owned),
                        interrupting: data.state == TurnState::Cancelling,
                    })
                }
            }
            if let Some(used) = data.context_used_tokens {
                let window = data.context_window_tokens.filter(|&w| w > 0);
                if let Some(context) = session.context.as_mut()
                    && let Some(active) = context.data.active_turn.as_mut().filter(|turn| {
                        turn.turn_id == source.turn_id
                            && Some(&turn.load_id) == source.load_id.as_ref()
                    })
                {
                    active.context_used_tokens = Some(used);
                    active.context_window_tokens = window.or(active.context_window_tokens);
                    let existing_window = context
                        .data
                        .occupancy
                        .as_ref()
                        .and_then(|occupancy| occupancy.window_tokens)
                        .or(active.context_window_tokens);
                    context.data.occupancy = Some(ContextOccupancy {
                        used_tokens: Some(used),
                        window_tokens: window.or(existing_window),
                        source: ContextOccupancySource::ExternalReported,
                    });
                }
            }
        }
        if data.state != TurnState::Finished {
            return;
        }
        if self
            .cancel_armed
            .as_ref()
            .is_some_and(|(armed_epoch, armed_turn, _)| {
                *armed_epoch == epoch && armed_turn.as_ref() == Some(&source.turn_id)
            })
        {
            self.cancel_armed = None;
        }
        let session = self.session_mut(epoch);
        let fresh = session.completed.insert(source.turn_id.clone());
        if let Some(outcome) = data.outcome {
            if fresh && outcome == TurnOutcome::Failed {
                let target = session.address();
                if let Some(fault) = &data.fault {
                    self.set_last_error(crate::fault::turn_details(
                        &target,
                        &source.turn_id,
                        fault,
                        data.persistence_fault.as_ref(),
                        &data.cleanup_faults,
                    ));
                } else if let Some(save_fault) = &data.persistence_fault {
                    self.set_last_error(crate::fault::turn_details(
                        &target,
                        &source.turn_id,
                        save_fault,
                        None,
                        &data.cleanup_faults,
                    ));
                }
            }
            let record = data
                .history_position
                .zip(data.recorded_at.zip(data.finished_at))
                .map(|(position, (recorded_at, finished_at))| HistoryRecordData {
                    delegations: Vec::new(),
                    position,
                    recorded_at,
                    turn_id: Some(source.turn_id.clone()),
                    response_index: None,
                    item: HistoryItemData::TurnFinished {
                        terminal: TurnTerminalData {
                            finished_at,
                            requests: data.requests,
                            tool_rounds: data.tool_rounds,
                            model_attempts: data.model_attempts.clone(),
                            outcome,
                            reason: data.fault.as_ref().map(|fault| fault.message().to_owned()),
                        },
                    },
                });
            self.install_records_with_finish(
                epoch,
                record.as_slice(),
                Some((&source.turn_id, &data, outcome)),
            );
            if fresh && !self.resident.is_current(epoch) {
                self.background_turn_ended(epoch, outcome);
            }
        }
        if fresh {
            self.read_turn(epoch, source.turn_id);
            self.refresh_history(epoch);
            self.refresh_inputs(epoch);
            self.refresh_session_details_for(epoch);
            self.refresh_workspace_for(epoch);
        }
    }

    fn apply_tool_state(
        &mut self,
        epoch: u64,
        source: ToolCallIdentity,
        data: &ToolCallStateData,
        details: Option<&ToolCallData>,
    ) {
        let key = tool_ref(&source);
        let session = self.session_mut(epoch);
        if !session.turn_matches(&source.turn) {
            return;
        }
        let fresh = session
            .tool_revisions
            .get(&key)
            .is_none_or(|(load, revision)| {
                load != &source.turn.load_id || *revision < data.runner_revision
            });
        if !fresh && details.is_none() {
            return;
        }
        if fresh {
            session
                .tool_revisions
                .insert(key.clone(), (source.turn.load_id, data.runner_revision));
        }

        let (call, added) = session.transcript.ensure_tool(&key, &data.name);
        let state = call.state;
        let relink = call.name == "agent"
            || data.name == "agent"
            || !call.delegations.is_empty()
            || !data.delegations.is_empty();
        let mut regroup = added;
        if let Some(details) = details {
            call.set_arguments(&details.arguments);
            regroup = true;
        }
        if fresh {
            regroup |= call.name != data.name || call.delegations != data.delegations;
            call.apply_state(data);
        }
        if let Some(result) = details.and_then(|details| details.result.as_ref()) {
            call.apply_result(result);
        }
        let needs_arguments = fresh && call.arguments.is_none();
        regroup |= state != call.state;
        if fresh {
            for association in &data.delegations {
                self.register_delegation(association);
            }
        }
        if regroup {
            self.regroup_tool(epoch, &key.turn_id, relink);
        }
        if needs_arguments {
            self.read_tool(epoch, key);
        }
        self.advance_outputs(epoch);
    }

    fn regroup_tool(&mut self, epoch: u64, turn: &TurnId, relink: bool) {
        let transcript = &mut self.session_mut(epoch).transcript;
        if relink {
            transcript.link_delegations();
        }
        transcript.regroup(turn);
    }

    pub(super) fn install_tool(&mut self, epoch: u64, snapshot: ToolCallSnapshot) {
        self.apply_tool_state(
            epoch,
            snapshot.source,
            &snapshot.data.state,
            Some(&snapshot.data),
        );
    }

    /// Explicit user recovery retries reads of their original native objects.
    /// Completed state and all mutation receipts remain untouched.
    pub(super) fn retry_failed_reads(&mut self, epoch: u64) {
        let session = self.session_mut(epoch);
        let turns: Vec<_> = session.failed_turn_reads.keys().cloned().collect();
        let tools: Vec<_> = session.failed_tool_reads.keys().cloned().collect();
        for turn in turns {
            self.read_turn(epoch, turn);
        }
        for tool in tools {
            self.read_tool(epoch, tool);
        }
    }

    pub(super) fn install_turn(&mut self, epoch: u64, result: TurnResultSnapshot) {
        if !self.session_mut(epoch).turn_matches(&result.source) {
            return;
        }
        let turn_id = result.source.turn_id.clone();
        let mut records: Vec<_> = result
            .data
            .history
            .into_iter()
            .map(|record| HistoryRecordData {
                delegations: record.delegations,
                position: record.position,
                recorded_at: record.recorded_at,
                turn_id: Some(turn_id.clone()),
                response_index: record.response_index,
                item: record.item,
            })
            .chain(
                result
                    .data
                    .partials
                    .into_iter()
                    .map(|partial| HistoryRecordData {
                        delegations: Vec::new(),
                        position: partial.position,
                        recorded_at: partial.recorded_at,
                        turn_id: Some(turn_id.clone()),
                        response_index: Some(partial.response_index),
                        item: HistoryItemData::Partial {
                            partial: partial.partial,
                        },
                    }),
            )
            .collect();
        if let Some(saved) = result.data.saved_terminal {
            records.push(HistoryRecordData {
                delegations: Vec::new(),
                position: saved.position,
                recorded_at: saved.recorded_at,
                turn_id: Some(turn_id.clone()),
                response_index: None,
                item: HistoryItemData::TurnFinished {
                    terminal: saved.terminal,
                },
            });
            self.session_mut(epoch).completed.insert(turn_id.clone());
        }
        records.sort_by_key(|record| record.position);
        self.install_records(epoch, &records);
        if let Some(info) = result.data.info {
            self.apply_turn_state(epoch, result.source, info);
        } else {
            let transcript = &mut self.session_mut(epoch).transcript;
            if let Some(at) = transcript.blocks().iter().position(
                |block| matches!(block, Block::TurnEnd { turn_id: known, .. } if known == &turn_id),
            ) && let Some(Block::TurnEnd {
                saving,
                persistence_fault,
                ..
            }) = transcript.block_mut(at)
            {
                *saving = Some(PersistenceState::Persisted);
                *persistence_fault = None;
            }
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
        // The Turn as this terminal watched it run.
        let duration = session
            .live
            .as_ref()
            .filter(|live| &live.turn_id == turn_id)
            .map(|live| live.started.elapsed());
        let changes = crate::transcript::turn_changes(session.transcript.blocks(), turn_id);
        let fault_code = data.fault.as_ref().map(Fault::code);
        let persistence_fault = data.persistence_fault.as_ref().map(crate::fault::summary);
        let transcript = &mut session.transcript;
        let at = transcript.blocks().iter().rposition(
            |block| matches!(block, Block::TurnEnd { turn_id: known, .. } if known == turn_id),
        );
        if let Some(Block::TurnEnd {
            saving,
            fault_code: known_code,
            persistence_fault: known_persistence_fault,
            duration: known_duration,
            changes: known_changes,
            ..
        }) = at.and_then(|at| transcript.block_mut(at))
        {
            let regroup = (known_duration.is_none() && duration.is_some())
                || (known_changes.is_none() && changes.is_some())
                || (known_code.is_none() && fault_code.is_some())
                || (*known_persistence_fault != persistence_fault);
            *saving = Some(data.persistence);
            *known_code = known_code.or(fault_code);
            *known_persistence_fault = persistence_fault;
            *known_duration = known_duration.or(duration);
            *known_changes = known_changes.or(changes);
            regroup
        } else {
            transcript.push(Block::TurnEnd {
                turn_id: turn_id.clone(),
                outcome,
                reason: data.fault.as_ref().map(|fault| fault.message().to_owned()),
                fault_code,
                persistence_fault,
                duration,
                requests: data.requests,
                tool_rounds: data.tool_rounds,
                usage: Usage::default(),
                changes,
                saving: Some(data.persistence),
            });
            true
        }
    }

    pub(super) fn install_records(&mut self, epoch: u64, records: &[HistoryRecordData]) {
        self.install_records_with_finish(epoch, records, None);
    }

    fn install_records_with_finish(
        &mut self,
        epoch: u64,
        records: &[HistoryRecordData],
        finish: Option<(&TurnId, &TurnStateData, TurnOutcome)>,
    ) {
        let mut changed = self.project_records(epoch, records);
        if let Some((turn, data, outcome)) = finish
            && self.set_terminal_facts(epoch, turn, data, outcome)
        {
            changed.insert(turn.clone());
        }
        self.session_mut(epoch).transcript.regroup_turns(changed);
        self.advance_outputs(epoch);
    }

    fn project_records(
        &mut self,
        epoch: u64,
        records: &[HistoryRecordData],
    ) -> std::collections::HashSet<TurnId> {
        if records.is_empty() {
            return Default::default();
        }
        let anchor = match self.scroll_for(epoch) {
            Scroll::Anchor { block, offset } => {
                anchor_for(&self.session_mut(epoch).transcript, block)
                    .map(|anchor| (anchor, offset))
            }
            Scroll::Follow => None,
        };
        let session = self.session_mut(epoch);
        let changed = session
            .transcript
            .install_observed_history(records, session.state.data.active_turn_id.as_ref());
        for record in records {
            if matches!(record.item, HistoryItemData::TurnFinished { .. })
                && let Some(turn) = &record.turn_id
            {
                session.completed.insert(turn.clone());
            }
        }
        if let Some((anchor, offset)) = anchor
            && let Some(block) = find_anchor(&session.transcript, &anchor)
        {
            self.set_scroll_for(epoch, Scroll::Anchor { block, offset });
        }
        self.install_delegation_records(epoch, records);
        changed
    }

    fn output_source_matches(&self, epoch: u64, source: &OutputSource) -> bool {
        self.resident
            .get(epoch)
            .is_some_and(|session| session.turn_matches(output_turn(source)))
    }

    fn output_index(&mut self, epoch: u64, source: &OutputSource, channel: &str) -> usize {
        let session = self.session_mut(epoch);
        if let Some(at) = session
            .outputs
            .iter()
            .position(|output| output.buffer.source() == source && output.channel == channel)
        {
            return at;
        }
        session.outputs.push(Output {
            buffer: OutputBuffer::new(source.clone(), channel.to_owned()),
            channel: channel.to_owned(),
            rendered: 0,
            reading: false,
            failed: false,
            fixed_final: false,
        });
        session.outputs.len() - 1
    }

    fn observe_output(&mut self, epoch: u64, event: &ObservationEvent) -> bool {
        let (source, channels) = match event {
            ObservationEvent::Activity(ActivityEvent::ModelOutput { source, data }) => (
                OutputSource::Model {
                    source: source.clone(),
                },
                vec![data.channel.clone()],
            ),
            ObservationEvent::Activity(ActivityEvent::ToolOutput { source, data }) => (
                OutputSource::Toolcall {
                    source: source.clone(),
                },
                vec![data.channel.clone()],
            ),
            ObservationEvent::Activity(ActivityEvent::ModelFinished { source, data }) => (
                OutputSource::Model {
                    source: source.clone(),
                },
                data.output_positions
                    .iter()
                    .map(|position| position.channel.clone())
                    .collect(),
            ),
            ObservationEvent::Activity(ActivityEvent::ToolFinished { source, data }) => (
                OutputSource::Toolcall {
                    source: source.clone(),
                },
                data.output_positions
                    .iter()
                    .map(|position| position.channel.clone())
                    .collect(),
            ),
            _ => return false,
        };
        // A retry after partial streaming restarts the model output from byte 0;
        // drop the stale buffer and unfinished block text before feeding the new attempt.
        let mut reset = false;
        if let ObservationEvent::Activity(ActivityEvent::ModelOutput {
            source: model,
            data,
        }) = event
            && data.start == 0
        {
            let session = self.session_mut(epoch);
            let restarted = session.outputs.iter().any(|output| {
                output.buffer.source() == &source
                    && output.channel == data.channel
                    && (output.rendered > 0 || !output.buffer.text().is_empty())
            });
            if restarted {
                session.outputs.retain(|output| {
                    !(output.buffer.source() == &source && output.channel == data.channel)
                });
                session
                    .closed_outputs
                    .retain(|closed| !(closed.source == source && closed.channel == data.channel));
                let key = RequestKey::response(model.turn.turn_id.clone(), model.response_index);
                if !session.transcript.has_canonical_response(&key)
                    && let Block::Assistant {
                        reasoning,
                        text,
                        streaming: true,
                        ..
                    } = session.transcript.assistant_mut(&key)
                    && let Some(body) = model_channel(&data.channel, text, reasoning)
                {
                    reset = !body.is_empty();
                    body.clear();
                }
            }
        }
        for channel in channels {
            if self
                .session_mut(epoch)
                .closed_outputs
                .iter()
                .any(|closed| closed.source == source && closed.channel == channel)
            {
                continue;
            }
            let index = self.output_index(epoch, &source, &channel);
            let output = &mut self.session_mut(epoch).outputs[index];
            if let Err(error) = output.buffer.event(event) {
                output.failed = true;
                self.session_mut(epoch).observation_error = Some(error.to_string());
                self.error(error);
            }
        }
        reset
    }

    pub(super) fn output_read_result(
        &mut self,
        epoch: u64,
        source: OutputSource,
        channel: String,
        result: Result<OutputRead, String>,
    ) {
        if !self.output_source_matches(epoch, &source) {
            return;
        }
        let Some(at) = self
            .session_mut(epoch)
            .outputs
            .iter()
            .position(|output| output.buffer.source() == &source && output.channel == channel)
        else {
            return;
        };
        let output = &mut self.session_mut(epoch).outputs[at];
        output.reading = false;
        let result = result.and_then(|read| {
            match read {
                OutputRead::Model(read) => output.buffer.model_read(&read),
                OutputRead::Tool(read) => output.buffer.tool_read(&read),
            }
            .map_err(|error| error.to_string())
        });
        if let Err(error) = result {
            output.failed = true;
            self.session_mut(epoch).observation_error = Some(error.clone());
            self.notice(NoticeLevel::Error, error);
        }
        self.advance_outputs(epoch);
    }

    fn advance_outputs(&mut self, epoch: u64) {
        self.apply_outputs(epoch, None);
    }

    fn apply_outputs(&mut self, epoch: u64, restarted: Option<&TurnId>) {
        let mut regroup = std::collections::HashSet::new();
        regroup.extend(restarted.cloned());
        let session = self.session_mut(epoch);
        let mut reads = Vec::new();
        for output in &mut session.outputs {
            let source = output.buffer.source();
            let text = output.buffer.text();
            if output.rendered < text.len() {
                let delta = &text[output.rendered..];
                match source {
                    OutputSource::Model { source } => {
                        let key = RequestKey::response(
                            source.turn.turn_id.clone(),
                            source.response_index,
                        );
                        if !session.transcript.has_canonical_response(&key)
                            && let Block::Assistant {
                                reasoning, text, ..
                            } = session.transcript.assistant_mut(&key)
                            && let Some(body) = model_channel(&output.channel, text, reasoning)
                        {
                            body.push_str(delta);
                            if !regroup.contains(&source.turn.turn_id)
                                && !session.transcript.refresh_stream_group(&key)
                            {
                                regroup.insert(source.turn.turn_id.clone());
                            }
                        }
                        output.rendered = output.buffer.text().len();
                    }
                    OutputSource::Toolcall { source } => {
                        if let Some(call) = session.transcript.find_tool_mut(&tool_ref(source)) {
                            call.push_output(delta);
                            output.rendered = output.buffer.text().len();
                        }
                    }
                }
            }
            if !output.reading
                && !output.failed
                && let Some(request) = output.buffer.next_read(OUTPUT_PAGE_BYTES)
            {
                output.reading = true;
                reads.push((source.clone(), request));
            }
        }
        session.transcript.regroup_turns(regroup);
        let mut closed = Vec::new();
        session.outputs.retain(|output| {
            let canonical_model = matches!(output.buffer.source(), OutputSource::Model { source } if session.transcript.has_canonical_response(&RequestKey::response(source.turn.turn_id.clone(), source.response_index)));
            let complete = (output.fixed_final || output.buffer.is_complete() || canonical_model)
                && !output.reading && output.buffer.next_read(OUTPUT_PAGE_BYTES).is_none();
            if complete && output.rendered == output.buffer.text().len() {
                closed.push(OutputPosition { source: output.buffer.source().clone(), channel: output.channel.clone(), end: output.buffer.text().len() as u64 });
                false
            } else { true }
        });
        session.closed_outputs.extend(closed);
        for (source, request) in reads {
            self.read_output(epoch, source, request);
        }
    }
}

pub(super) fn session_snapshot(source: SessionIdentity, data: SessionStateData) -> SessionSnapshot {
    SessionSnapshot {
        host_id: source.host_id,
        host_incarnation: source.host_incarnation,
        agent_id: source.agent_id,
        session_id: source.session_id,
        data,
    }
}
fn model_channel<'a>(
    channel: &str,
    text: &'a mut String,
    reasoning: &'a mut String,
) -> Option<&'a mut String> {
    match channel {
        "text" => Some(text),
        "reasoning" => Some(reasoning),
        _ => None,
    }
}
fn tool_ref(source: &ToolCallIdentity) -> ToolCallRef {
    ToolCallRef {
        turn_id: source.turn.turn_id.clone(),
        tool_call_id: source.tool_call_id.clone(),
    }
}
fn output_turn(source: &OutputSource) -> &TurnIdentity {
    match source {
        OutputSource::Model { source } => &source.turn,
        OutputSource::Toolcall { source } => &source.turn,
    }
}
pub(super) fn event_turn(event: &ObservationEvent) -> Option<&TurnIdentity> {
    match event {
        ObservationEvent::State(StateEvent::Turn { source, .. }) => Some(source),
        ObservationEvent::State(StateEvent::Toolcall { source, .. }) => Some(&source.turn),
        ObservationEvent::Activity(
            ActivityEvent::ModelOutput { source, .. }
            | ActivityEvent::WebSearch { source, .. }
            | ActivityEvent::ModelFinished { source, .. },
        ) => Some(&source.turn),
        ObservationEvent::Activity(
            ActivityEvent::ToolOutput { source, .. }
            | ActivityEvent::ToolStarted { source, .. }
            | ActivityEvent::ToolFinished { source, .. }
            | ActivityEvent::InteractionRequested { source, .. }
            | ActivityEvent::InteractionResolved { source, .. },
        ) => Some(&source.turn),
        ObservationEvent::Activity(
            ActivityEvent::MessageBound { source, .. } | ActivityEvent::TurnFinished { source, .. },
        ) => Some(source),
        _ => None,
    }
}
pub(super) fn event_session(event: &ObservationEvent) -> Option<&SessionIdentity> {
    event_turn(event).map(|turn| &turn.session).or(match event {
        ObservationEvent::State(StateEvent::Session { source, .. })
        | ObservationEvent::Activity(
            ActivityEvent::MessageAccepted { source, .. }
            | ActivityEvent::SessionClosed { source, .. },
        ) => Some(source),
        _ => None,
    })
}
enum Anchor {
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

fn source_is_canonical(session: &super::Session, source: &OutputSource) -> bool {
    session.completed.contains(&output_turn(source).turn_id)
        || match source {
            OutputSource::Model { source } => {
                session
                    .transcript
                    .has_canonical_response(&RequestKey::response(
                        source.turn.turn_id.clone(),
                        source.response_index,
                    ))
            }
            OutputSource::Toolcall { source } => session
                .transcript
                .find_tool(&tool_ref(source))
                .is_some_and(|call| call.state.is_terminal()),
        }
}
