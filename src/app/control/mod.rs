//! Projection of native Host state, accepted records, and exact output ranges.

mod catalog;
#[cfg(test)]
mod tests;

use minicore_host_core::*;
use minicore_host_protocol::*;
use minicore_host_runtime::model::Usage;
use minicore_host_transport::OutputBuffer;

use super::{App, LiveTurn, NoticeLevel, Scroll, session::Output, tasks::OutputRead};
use crate::transcript::{Block, HistorySource, RequestKey, ToolCall, ToolKey};

const OUTPUT_PAGE_BYTES: u64 = 64 * 1024;

impl App {
    pub(super) fn on_session_event(&mut self, epoch: u64, event: ObservationEvent) {
        if let Some(source) = event_session(&event)
            && !self
                .resident
                .get(epoch)
                .is_some_and(|session| session.identity_matches(source))
        {
            return;
        }
        if let Some(source) = event_turn(&event)
            && !self
                .resident
                .get(epoch)
                .is_some_and(|session| session.turn_matches(source))
        {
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
        // Output bytes change the body, not parent/child associations. Linking
        // every delta scans all historical agent calls for no structural change.
        let relink = !matches!(
            &event,
            ObservationEvent::Activity(
                ActivityEvent::ModelOutput { .. } | ActivityEvent::ToolOutput { .. }
            )
        );
        self.observe_output(epoch, &event);
        match event {
            ObservationEvent::State(StateEvent::Host { .. }) => {}
            ObservationEvent::State(StateEvent::Session { source, data }) => {
                self.apply_snapshot(epoch, session_snapshot(source, data))
            }
            ObservationEvent::State(StateEvent::Turn { source, data }) => {
                self.apply_turn_state(epoch, source, data)
            }
            ObservationEvent::State(StateEvent::Toolcall { source, data }) => {
                self.apply_tool_state(epoch, source, data)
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
            ObservationEvent::Activity(ActivityEvent::ModelOutput { .. }) => {}
            ObservationEvent::Activity(ActivityEvent::ToolOutput { source, .. }) => {
                let key = tool_ref(&source);
                if self.session_mut(epoch).transcript.find_tool(&key).is_none() {
                    self.read_tool(epoch, key);
                }
            }
            ObservationEvent::Activity(ActivityEvent::ModelFinished { source, data }) => {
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
                self.refresh_context_for(epoch);
            }
            ObservationEvent::Activity(ActivityEvent::ToolStarted { source, data }) => {
                let key = tool_ref(&source);
                let session = self.session_mut(epoch);
                if session.transcript.find_tool(&key).is_none() {
                    session.transcript.push(Block::Tool(Box::new(ToolCall::new(
                        key.clone(),
                        &data.name,
                    ))));
                }
                session
                    .transcript
                    .find_tool_mut(&key)
                    .expect("tool card inserted")
                    .apply_invocation(&data);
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
        self.advance_outputs(epoch);
        // The live run folds as it goes, and the parent's dealings with a
        // child join its card first so they never count as steps. Unchanged
        // results bump nothing.
        if let Some(session) = self.resident.get_mut(epoch)
            && let Some(turn) = session.live.as_ref().map(|live| live.turn_id.clone())
        {
            if relink {
                session.transcript.link_delegations();
            }
            session.transcript.regroup(&turn);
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
                        interrupting: data.state == TurnState::Cancelling,
                    })
                }
            }
        }
        if data.state != TurnState::Finished {
            return;
        }
        let fresh = session.completed.insert(source.turn_id.clone());
        if let Some(outcome) = data.outcome {
            if let (Some(position), Some(recorded_at), Some(finished_at)) =
                (data.history_position, data.recorded_at, data.finished_at)
            {
                self.install_records(
                    epoch,
                    &[HistoryRecordData {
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
                    }],
                );
            }
            self.set_terminal_facts(epoch, &source.turn_id, &data);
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

    fn apply_tool_state(&mut self, epoch: u64, source: ToolCallIdentity, data: ToolCallStateData) {
        let key = tool_ref(&source);
        let session = self.session_mut(epoch);
        if !session.turn_matches(&source.turn) {
            return;
        }
        if session
            .tool_revisions
            .get(&key)
            .is_some_and(|(load, revision)| {
                load == &source.turn.load_id && *revision >= data.runner_revision
            })
        {
            return;
        }
        session
            .tool_revisions
            .insert(key.clone(), (source.turn.load_id, data.runner_revision));
        if session.transcript.find_tool(&key).is_none() {
            session.transcript.push(Block::Tool(Box::new(ToolCall::new(
                key.clone(),
                &data.name,
            ))));
        }
        let call = session
            .transcript
            .find_tool_mut(&key)
            .expect("tool card inserted");
        call.apply_state(&data);
        let needs_arguments = call.arguments.is_none();
        for association in &data.delegations {
            self.register_delegation(association);
        }
        if needs_arguments {
            self.read_tool(epoch, key);
        }
    }

    pub(super) fn install_tool(&mut self, epoch: u64, snapshot: ToolCallSnapshot) {
        if !self.session_mut(epoch).turn_matches(&snapshot.source.turn) {
            return;
        }
        let key = tool_ref(&snapshot.source);
        if self.session_mut(epoch).transcript.find_tool(&key).is_none() {
            self.session_mut(epoch)
                .transcript
                .push(Block::Tool(Box::new(ToolCall::new(
                    key.clone(),
                    &snapshot.data.state.name,
                ))));
        }
        self.session_mut(epoch)
            .transcript
            .find_tool_mut(&key)
            .expect("tool card inserted")
            .set_arguments(&snapshot.data.arguments);
        self.apply_tool_state(epoch, snapshot.source, snapshot.data.state.clone());
        if let Some(result) = &snapshot.data.result
            && let Some(call) = self.session_mut(epoch).transcript.find_tool_mut(&key)
        {
            call.apply_result(result);
        }
        self.advance_outputs(epoch);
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
            ) && let Some(Block::TurnEnd { saving, .. }) = transcript.block_mut(at)
            {
                *saving = Some(PersistenceState::Persisted);
            }
        }
        self.advance_outputs(epoch);
    }

    fn set_terminal_facts(&mut self, epoch: u64, turn_id: &TurnId, data: &TurnStateData) {
        let Some(outcome) = data.outcome else { return };
        let session = self.session_mut(epoch);
        // The Turn as this terminal watched it run.
        let duration = session
            .live
            .as_ref()
            .filter(|live| &live.turn_id == turn_id)
            .map(|live| live.started.elapsed());
        let changes = crate::transcript::turn_changes(session.transcript.blocks(), turn_id);
        let transcript = &mut session.transcript;
        let at = transcript.blocks().iter().position(
            |block| matches!(block, Block::TurnEnd { turn_id: known, .. } if known == turn_id),
        );
        if let Some(at) = at {
            if let Some(Block::TurnEnd {
                saving,
                duration: known_duration,
                changes: known_changes,
                ..
            }) = transcript.block_mut(at)
            {
                *saving = Some(data.persistence);
                *known_duration = known_duration.or(duration);
                *known_changes = known_changes.or(changes);
            }
        } else {
            transcript.push(Block::TurnEnd {
                turn_id: turn_id.clone(),
                outcome,
                reason: data.fault.as_ref().map(|fault| fault.message().to_owned()),
                duration,
                requests: data.requests,
                tool_rounds: data.tool_rounds,
                usage: Usage::default(),
                changes,
                saving: Some(data.persistence),
            });
        }
        transcript.regroup(turn_id);
    }

    pub(super) fn install_records(&mut self, epoch: u64, records: &[HistoryRecordData]) {
        let anchor = match self.scroll_for(epoch) {
            Scroll::Anchor { block, offset } => {
                anchor_for(&self.session_mut(epoch).transcript, block)
                    .map(|anchor| (anchor, offset))
            }
            Scroll::Follow => None,
        };
        let session = self.session_mut(epoch);
        session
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
        self.ingest_usage_records(epoch, records);
        self.advance_outputs(epoch);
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

    fn observe_output(&mut self, epoch: u64, event: &ObservationEvent) {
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
            _ => return,
        };
        // A retry after partial streaming restarts the model output from byte 0;
        // drop the stale buffer and unfinished block text before feeding the new attempt.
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
                {
                    match data.channel.as_str() {
                        "text" => text.clear(),
                        "reasoning" => reasoning.clear(),
                        _ => {}
                    }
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
        self.session_mut(epoch)
            .transcript
            .regroup(&output_turn(&source).turn_id);
    }

    fn advance_outputs(&mut self, epoch: u64) {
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
                        {
                            match output.channel.as_str() {
                                "text" => text.push_str(delta),
                                "reasoning" => reasoning.push_str(delta),
                                _ => {}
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
            ActivityEvent::ModelOutput { source, .. } | ActivityEvent::ModelFinished { source, .. },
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
    Tool(ToolKey),
    Turn(TurnId),
}
fn anchor_for(transcript: &crate::transcript::Transcript, at: usize) -> Option<Anchor> {
    if let Some(source) = transcript.history_source(at) {
        return Some(Anchor::History(source.clone()));
    }
    match transcript.blocks().get(at)? {
        Block::Assistant { key, .. } => Some(Anchor::Response(key.clone())),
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
