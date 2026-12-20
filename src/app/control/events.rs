//! Live session observation event dispatch and turn/tool state projection.

use minicore_host_core::*;
use minicore_host_protocol::*;

use super::{
    event_session, event_turn, mark_tool_finished, record_tool_revision, session_snapshot,
    tool_known_finished, tool_ref,
};
use crate::app::{App, LiveTurn};
use crate::transcript::{Block, RequestKey, WebSearchKey};

impl App {
    pub(in crate::app) fn on_session_event(&mut self, epoch: u64, event: ObservationEvent) {
        let Some(session) = self.resident.get(epoch) else {
            return;
        };
        let matches = match event_turn(&event) {
            Some(source) => session.turn_matches(source),
            None if matches!(&event,ObservationEvent::State(StateEvent::Session{source,..}) if source.session_id==session.info.id) => {
                true
            }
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
        match event {
            ObservationEvent::State(event @ StateEvent::Membership(_)) => self.on_host_state(event),
            ObservationEvent::State(StateEvent::Host { .. }) => {}
            ObservationEvent::State(StateEvent::Session { source, data }) => {
                self.apply_snapshot(epoch, session_snapshot(source, *data))
            }
            ObservationEvent::State(StateEvent::Turn { source, data }) => {
                self.apply_turn_state(epoch, source, *data)
            }
            ObservationEvent::State(StateEvent::Toolcall { source, data }) => {
                self.apply_tool_state(epoch, source, &data, None)
            }
            ObservationEvent::Activity(ActivityEvent::MessageAccepted { source, data, .. }) => {
                self.refresh_inputs(epoch);
                if data.source == (MessageSource::User {})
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
                            execution: None,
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
            ObservationEvent::Activity(ActivityEvent::ModelOutput { .. }) => {
                let restarted = self.observe_output(epoch, &event);
                let ObservationEvent::Activity(ActivityEvent::ModelOutput { source, .. }) = event
                else {
                    unreachable!();
                };
                self.apply_outputs(epoch, restarted.then_some(&source.turn.turn_id));
            }
            ObservationEvent::Activity(ActivityEvent::WebSearch { source, data }) => {
                let turn_id = source.turn.turn_id.clone();
                let request_key = RequestKey::response(turn_id.clone(), source.response_index);
                let key = WebSearchKey {
                    request: request_key.clone(),
                    id: data.id,
                };
                let session = self.session_mut(epoch);
                if session.transcript.has_committed_response(&request_key) {
                    return;
                }
                if session.completed.contains(&turn_id) {
                    let has_step =
                        session.transcript.blocks().iter().any(
                            |block| matches!(block, Block::WebSearch(step) if step.key == key),
                        );
                    if !has_step || !data.phase.is_terminal() {
                        return;
                    }
                }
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
            ObservationEvent::Activity(ActivityEvent::ToolOutput { .. }) => {
                let ObservationEvent::Activity(ActivityEvent::ToolOutput { source, .. }) = &event
                else {
                    unreachable!();
                };
                let key = tool_ref(source);
                let (has_tool, finished) = {
                    let session = self.session_mut(epoch);
                    (
                        session.transcript.find_tool(&key).is_some(),
                        tool_known_finished(&session.completed, &session.tool_revisions, &key),
                    )
                };
                if !has_tool && finished {
                    return;
                }
                self.observe_output(epoch, &event);
                if !has_tool {
                    self.read_tool(epoch, key);
                }
                self.advance_outputs(epoch);
            }
            ObservationEvent::Activity(ActivityEvent::ModelFinished { .. }) => {
                let ObservationEvent::Activity(ActivityEvent::ModelFinished { source, data }) =
                    &event
                else {
                    unreachable!();
                };
                let turn_id = source.turn.turn_id.clone();
                let response_index = source.response_index;
                let below_floor = self
                    .session_mut(epoch)
                    .loaded_history_floor()
                    .is_some_and(|floor| data.history_position < floor);
                if below_floor {
                    let anchor = self
                        .resident
                        .is_current(epoch)
                        .then(|| self.capture_anchor(epoch))
                        .flatten();
                    let key = RequestKey::response(turn_id.clone(), response_index);
                    let removed = {
                        let session = self.session_mut(epoch);
                        let removed = session.transcript.remove_unpositioned_response(&key);
                        let mut closed = Vec::new();
                        session.outputs.retain(|output| {
                            let matches = matches!(
                                output.buffer.source(),
                                OutputSource::Model { source: model }
                                    if model.turn.turn_id == turn_id
                                        && model.response_index == response_index
                            );
                            if matches {
                                closed.push(OutputPosition {
                                    source: output.buffer.source().clone(),
                                    channel: output.channel.clone(),
                                    end: output.buffer.end(),
                                });
                                false
                            } else {
                                true
                            }
                        });
                        session.closed_outputs.extend(closed);
                        if let Some(live) = &mut session.live
                            && live.turn_id == turn_id
                        {
                            live.running_search = session
                                .transcript
                                .active_search_label(&turn_id)
                                .map(str::to_owned);
                        }
                        removed
                    };
                    if removed {
                        self.restore_anchor(epoch, anchor);
                    }
                    return;
                }
                self.observe_output(epoch, &event);
                let ObservationEvent::Activity(ActivityEvent::ModelFinished { source, data }) =
                    event
                else {
                    unreachable!();
                };
                self.install_records(
                    epoch,
                    &[HistoryRecordData {
                        execution: None,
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
                if session.transcript.find_tool(&key).is_none()
                    && tool_known_finished(&session.completed, &session.tool_revisions, &key)
                {
                    return;
                }
                let (call, _) = session.transcript.ensure_tool(&key, &data.name);
                let relink = call.name == "agent" || data.name == "agent";
                call.apply_invocation(&data);
                self.regroup_tool(epoch, &key.turn_id, relink);
                self.advance_outputs(epoch);
            }
            ObservationEvent::Activity(ActivityEvent::ToolFinished { .. }) => {
                let ObservationEvent::Activity(ActivityEvent::ToolFinished { source, data }) =
                    &event
                else {
                    unreachable!();
                };
                let key = tool_ref(source);
                let (floor, invocation) = {
                    let session = self.session_mut(epoch);
                    mark_tool_finished(
                        &mut session.tool_revisions,
                        &key,
                        source.turn.load_id.as_ref(),
                    );
                    let floor = session.loaded_history_floor();
                    let invocation = session
                        .transcript
                        .find_tool(&key)
                        .map(|call| (call.name.clone(), call.response_index));
                    (floor, invocation)
                };
                if floor.is_some_and(|f| data.history_position < f) {
                    self.discard_unpositioned_tool(epoch, &key);
                } else if let Some((name, response_index)) = invocation {
                    self.observe_output(epoch, &event);
                    let ObservationEvent::Activity(ActivityEvent::ToolFinished { source, data }) =
                        event
                    else {
                        unreachable!();
                    };
                    self.install_records(
                        epoch,
                        &[HistoryRecordData {
                            execution: None,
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
                    self.refresh_history(epoch);
                }
            }
            ObservationEvent::Activity(ActivityEvent::TurnFinished { source, data }) => {
                self.apply_turn_state(epoch, source, *data)
            }
            ObservationEvent::Activity(ActivityEvent::SessionClosed { source, data }) => {
                self.apply_snapshot(epoch, session_snapshot(source, *data))
            }
            ObservationEvent::Activity(
                ActivityEvent::InteractionRequested { .. }
                | ActivityEvent::InteractionResolved { .. },
            ) => self.refresh_control_for(epoch),
        }
    }

    pub(super) fn apply_turn_state(
        &mut self,
        epoch: u64,
        source: TurnIdentity,
        data: TurnStateData,
    ) {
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
                        bound_at: session.transcript.turn_started_at(&source.turn_id),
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
        let session = self.session_mut(epoch);
        let fresh = session.completed.insert(source.turn_id.clone());
        if data
            .history_position
            .is_some_and(|pos| session.loaded_history_floor().is_some_and(|f| pos < f))
        {
            self.discard_out_of_window_turn(epoch, &source.turn_id, data.outcome);
            return;
        }
        if let Some(outcome) = data.outcome {
            if fresh
                && outcome == TurnOutcome::Failed
                && let Some(fault) = &data.fault
            {
                let target = session.address();
                self.set_last_error(crate::fault::turn_details(
                    &target,
                    &source.turn_id,
                    fault,
                    &data.cleanup_faults,
                ));
            }
            let record = data
                .history_position
                .zip(data.recorded_at.zip(data.finished_at))
                .map(|(position, (recorded_at, finished_at))| HistoryRecordData {
                    execution: None,
                    delegations: Vec::new(),
                    position,
                    recorded_at,
                    turn_id: Some(source.turn_id.clone()),
                    response_index: None,
                    item: HistoryItemData::TurnFinished {
                        remote_delivery: None,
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
        if !self.session_mut(epoch).turn_matches(&source.turn) {
            return;
        }
        for association in &data.delegations {
            self.observe_delegation_origin(
                &association.child,
                Some(&association.parent),
                association.root.as_ref(),
                true,
            );
        }
        let session = self.session_mut(epoch);
        let fresh = record_tool_revision(
            &mut session.tool_revisions,
            &key,
            source.turn.load_id.clone(),
            data.runner_revision,
            data.state == ToolCallState::Finished,
        );
        if !fresh && details.is_none() {
            return;
        }
        if session.transcript.find_tool(&key).is_none()
            && (data.state == ToolCallState::Finished
                || tool_known_finished(&session.completed, &session.tool_revisions, &key))
        {
            return;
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

    pub(in crate::app) fn install_tool(&mut self, epoch: u64, snapshot: ToolCallSnapshot) {
        self.apply_tool_state(
            epoch,
            snapshot.source,
            &snapshot.data.state,
            Some(&snapshot.data),
        );
    }

    fn discard_unpositioned_tool(&mut self, epoch: u64, tool: &ToolCallRef) {
        let anchor = if self.resident.is_current(epoch) {
            self.capture_anchor(epoch)
        } else {
            None
        };
        if let Some(maybe_card) = self
            .session_mut(epoch)
            .transcript
            .remove_unpositioned_tool(tool)
        {
            if let Some(card) = maybe_card {
                self.detach_agent_card(epoch, tool, card);
            }
            self.session_mut(epoch).transcript.regroup(&tool.turn_id);
            self.restore_anchor(epoch, anchor);
        }
        self.session_mut(epoch).outputs.retain(|output| {
            !matches!(
                output.buffer.source(),
                OutputSource::Toolcall { source } if &tool_ref(source) == tool
            )
        });
    }

    /// Explicit user recovery retries reads of their original native objects.
    /// Completed state and all mutation receipts remain untouched.
    pub(in crate::app) fn retry_failed_reads(&mut self, epoch: u64) {
        let session = self.session_mut(epoch);
        let turns: Vec<_> = session.failed_turn_reads.keys().cloned().collect();
        let tools: Vec<_> = session.failed_tool_reads.keys().cloned().collect();
        let mut retry_outputs = false;
        for output in &mut session.outputs {
            if output.failed {
                output.failed = false;
                retry_outputs = true;
            }
        }
        for turn in turns {
            self.read_turn(epoch, turn);
        }
        for tool in tools {
            self.read_tool(epoch, tool);
        }
        if retry_outputs {
            self.advance_outputs(epoch);
        }
        self.retry_agent_card_reads(epoch);
    }
}
