//! Live Host event observation for delegated agent cards.

use std::collections::HashMap;

use minicore_host_core::*;
use minicore_host_protocol::*;

use super::Observer;
use super::history::Baseline;
use super::output::{
    advance_model_floor, close_output, closed, ensure_tool, live_positions, observe_output, output,
    output_turn, retire_agent_outputs, tool_known_finished, tool_ref,
};
use crate::app::{
    App,
    control::{mark_tool_finished, record_tool_revision, record_turn_revision},
};
use crate::transcript::agent_card::{self, AgentCard, DelegationKey};
use crate::transcript::{Block, RequestKey, WebSearchKey};

impl App {
    pub(in crate::app) fn host_observed(&mut self, event: ObservationEvent) -> bool {
        let initial = self.host.client.initial_info();
        if let Some(source) = crate::app::control::event_session(&event)
            && (source.host_id != initial.host_id
                || source.host_incarnation != initial.host_incarnation)
        {
            return false;
        }
        self.observe_usage_event(&event);
        let (card_output, became_delegated) = self.observe_agent_event(&event);
        match event {
            // Only child cards consume Host-wide output. Resident Sessions
            // receive their own output through their Session subscriptions.
            ObservationEvent::Activity(
                ActivityEvent::ModelOutput { .. }
                | ActivityEvent::WebSearch { .. }
                | ActivityEvent::ToolOutput { .. },
            ) => return card_output,
            ObservationEvent::State(state) => self.on_host_state_with(state, became_delegated),
            ObservationEvent::Activity(ActivityEvent::MessageAccepted { source, data, .. }) => {
                self.catalog.note_activity(source, data.received_at);
            }
            ObservationEvent::Activity(ActivityEvent::TurnFinished { source, data }) => {
                if let Some(at) = data.recorded_at {
                    self.catalog.note_activity(source.session, at);
                }
            }
            _ => {}
        }
        true
    }

    pub(in crate::app) fn host_baseline(&mut self, baseline: SubscribeResult<StateEvent>) {
        let positions = live_positions(&baseline);
        let origin = if self.feedback.ready {
            Baseline::Reconnect
        } else {
            Baseline::Initial
        };
        let before_epochs: HashMap<_, _> = self
            .agent_cards
            .observers
            .iter()
            .map(|(key, observer)| (key.clone(), (observer.id, observer.history_epoch)))
            .collect();
        for state in baseline.initial_states {
            self.host_observed(ObservationEvent::State(state));
        }
        let mut grouped: HashMap<DelegationKey, Vec<OutputPosition>> = HashMap::new();
        for position in positions {
            let Some(key) = self.agent_key(output_turn(&position.source)) else {
                continue;
            };
            grouped.entry(key).or_default().push(position);
        }
        let keys: Vec<_> = self.agent_cards.observers.keys().cloned().collect();
        for key in keys {
            let before = before_epochs.get(&key).copied();
            let positions = grouped.remove(&key).unwrap_or_default();
            self.sync_agent_baseline(&key, origin, before, positions);
        }
        self.feedback.ready = true;
    }

    fn observe_agent_event(&mut self, event: &ObservationEvent) -> (bool, bool) {
        let mut became_delegated = false;
        if let ObservationEvent::State(StateEvent::Session { source, data }) = event {
            if let Some(association) = &data.delegation {
                became_delegated = self.register_delegation_with(association, false);
            }
            let target = SessionRef {
                agent_id: source.agent_id.clone(),
                session_id: source.session_id.clone(),
            };
            let matching_keys: Vec<DelegationKey> = self
                .agent_cards
                .observers
                .keys()
                .filter(|key| key.child == target && key.incarnation == source.host_incarnation)
                .cloned()
                .collect();
            for key in matching_keys {
                let snapshot =
                    crate::app::control::session_snapshot(source.clone(), data.as_ref().clone());
                self.edit_agent_card(&key, |app, observer, card| {
                    let previous_end = card.history_end().cloned();
                    card.historical = false;
                    card.history_unavailable = false;
                    match &mut card.state {
                        Some(current) => {
                            crate::app::session::merge_snapshot(current, snapshot);
                        }
                        None => card.state = Some(snapshot),
                    }
                    if card.history_end() != previous_end.as_ref() {
                        app.request_agent_history(&key, observer, card);
                    }
                });
            }
        }
        if let ObservationEvent::Activity(
            ActivityEvent::MessageAccepted { data, .. } | ActivityEvent::MessageBound { data, .. },
        ) = event
        {
            for association in &data.delegations {
                self.register_delegation(association);
            }
        }
        let Some(key) =
            crate::app::control::event_turn(event).and_then(|turn| self.agent_key(turn))
        else {
            return (false, became_delegated);
        };
        self.edit_agent_card(&key, |app, observer, card| {
            match event {
                ObservationEvent::State(StateEvent::Turn { source, data })
                | ObservationEvent::Activity(ActivityEvent::TurnFinished { source, data }) => {
                    if data.state == TurnState::Finished {
                        observer.finished_turns.insert(source.turn_id.clone());
                    }
                    if record_turn_revision(
                        &mut observer.turn_revisions,
                        source,
                        data.runner_revision,
                    ) {
                        let previous_end = card.history_end().cloned();
                        card.turn = Some((source.clone(), data.as_ref().clone()));
                        let end_changed = card.history_end() != previous_end.as_ref();
                        if data.state == TurnState::Finished {
                            let finished = HashMap::from([(source.turn_id.clone(), data.outcome)]);
                            card.transcript.settle_turns_streams(&finished);
                        }
                        if end_changed || data.state == TurnState::Finished {
                            app.request_agent_history(&key, observer, card);
                        }
                    }
                }
                ObservationEvent::State(StateEvent::Toolcall { source, data }) => {
                    let tool = tool_ref(source);
                    let is_finished = data.state == ToolCallState::Finished;
                    if record_tool_revision(
                        &mut observer.tool_revisions,
                        &tool,
                        source.turn.load_id.clone(),
                        data.runner_revision,
                        is_finished,
                    ) && (card.transcript.find_tool(&tool).is_some()
                        || !tool_known_finished(observer, &tool, &source.turn.load_id))
                    {
                        ensure_tool(card, &tool, &data.name).apply_state(data);
                    }
                }
                ObservationEvent::Activity(ActivityEvent::MessageBound {
                    message_id,
                    data,
                    ..
                }) => {
                    if message_id == &key.task_message_id && card.task.is_empty() {
                        card.task = agent_card::head(&data.text, 512).to_owned();
                    }
                }
                ObservationEvent::Activity(ActivityEvent::ToolStarted { source, data }) => {
                    let tool = tool_ref(source);
                    if card.transcript.find_tool(&tool).is_some()
                        || !tool_known_finished(observer, &tool, &source.turn.load_id)
                    {
                        let call = ensure_tool(card, &tool, &data.name);
                        call.set_preview_arguments(&data.arguments);
                        call.set_state(crate::transcript::ToolState::Running);
                    }
                }
                ObservationEvent::Activity(ActivityEvent::WebSearch { source, data }) => {
                    let key = WebSearchKey {
                        request: RequestKey::response(
                            source.turn.turn_id.clone(),
                            source.response_index,
                        ),
                        id: data.id.clone(),
                    };
                    let floored = observer
                        .model_floor
                        .get(&source.turn.turn_id)
                        .is_some_and(|floor| source.response_index < *floor);
                    let allow = !floored
                        && !card.transcript.has_committed_response(&key.request)
                        && (!observer.finished_turns.contains(&source.turn.turn_id)
                            || (data.phase.is_terminal()
                                && card.transcript.blocks().iter().any(|block| {
                                    matches!(block, Block::WebSearch(step) if step.key == key)
                                })));
                    if allow {
                        card.transcript.upsert_web_search(
                            key,
                            data.phase,
                            data.action.clone(),
                            data.recorded_at,
                        );
                    }
                }
                ObservationEvent::Activity(ActivityEvent::ModelFinished { source, data }) => {
                    advance_model_floor(
                        observer,
                        &source.turn.turn_id,
                        source.response_index.saturating_add(1),
                    );
                    card.transcript.install_preview_response(source, data);
                    card.transcript
                        .retire_unpositioned_responses(&observer.model_floor, None);
                }
                ObservationEvent::Activity(ActivityEvent::ToolFinished { source, data }) => {
                    let tool = tool_ref(source);
                    let hosted = card.transcript.find_tool(&tool).is_some();
                    let was_finished = tool_known_finished(observer, &tool, &source.turn.load_id);
                    mark_tool_finished(
                        &mut observer.tool_revisions,
                        &tool,
                        source.turn.load_id.as_ref(),
                    );
                    let output_source = OutputSource::Toolcall {
                        source: source.clone(),
                    };
                    if hosted || !was_finished {
                        for position in &data.output_positions {
                            if position.end > 0
                                && !closed(observer, &output_source, &position.channel)
                            {
                                output(observer, &output_source, &position.channel);
                            }
                        }
                        for out in &mut observer.outputs {
                            if out.buffer.source() == &output_source {
                                let _ = out.apply_event(event);
                            }
                        }
                        let call = ensure_tool(card, &tool, "tool");
                        if !call.output.is_empty() && !call.is_output_from_result() {
                            call.apply_preview_result_preserving_output(&data.result);
                        } else {
                            call.apply_preview_result(&data.result);
                        }
                    } else {
                        close_output(observer, output_source);
                    }
                }
                ObservationEvent::Activity(ActivityEvent::ModelOutput { source, data }) => {
                    let output_source = OutputSource::Model {
                        source: source.clone(),
                    };
                    observe_output(observer, card, output_source, &data.channel, event);
                }
                ObservationEvent::Activity(ActivityEvent::ToolOutput { source, data }) => {
                    let tool = tool_ref(source);
                    if card.transcript.find_tool(&tool).is_some()
                        || !tool_known_finished(observer, &tool, &source.turn.load_id)
                    {
                        ensure_tool(card, &tool, "tool");
                        let output_source = OutputSource::Toolcall {
                            source: source.clone(),
                        };
                        observe_output(observer, card, output_source, &data.channel, event);
                    }
                }
                _ => {}
            }
            app.sync_agent_card(&key, observer, card, true);
        });
        (true, became_delegated)
    }

    pub(super) fn sync_agent_card(
        &self,
        key: &DelegationKey,
        observer: &mut Observer,
        card: &mut AgentCard,
        trim: bool,
    ) {
        if observer.history_epoch == 0 && (card.historical || active_for_card(key, card)) {
            self.request_agent_history(key, observer, card);
        }
        self.advance_agent_outputs(key, observer, card);
        if trim {
            let before = card.transcript.blocks().len();
            card.trim();
            if card.transcript.blocks().len() < before {
                retire_agent_outputs(observer, card);
            }
        }
    }
}

pub(super) fn active_for_card(key: &DelegationKey, card: &AgentCard) -> bool {
    card.state
        .as_ref()
        .and_then(|state| state.data.delegation.as_deref())
        .is_some_and(|delegation| delegation.task_message_id == key.task_message_id)
        && card.turn.is_some()
}
