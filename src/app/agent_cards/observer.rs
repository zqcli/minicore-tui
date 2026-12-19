//! Live Host event observation for delegated agent cards.

use std::collections::HashMap;

use minicore_host_core::*;
use minicore_host_protocol::*;

use super::output::{
    advance_model_floor, canonical, close_output, closed, ensure_tool, live_positions,
    mark_streaming_partial, observe_output, output, output_turn, reset_model_output, tool_ref,
};
use super::{Observer, agent_card as observer_card};
use crate::app::App;
use crate::transcript::agent_card::{self, AgentCard, DelegationKey};
use crate::transcript::{RequestKey, WebSearchKey};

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
        let card_output = self.observe_agent_event(&event);
        match event {
            // Only child cards consume Host-wide output. Resident Sessions
            // receive their own output through their Session subscriptions.
            ObservationEvent::Activity(
                ActivityEvent::ModelOutput { .. }
                | ActivityEvent::WebSearch { .. }
                | ActivityEvent::ToolOutput { .. },
            ) => return card_output,
            ObservationEvent::State(state) => self.on_host_state(state),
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
        for state in baseline.initial_states {
            self.host_observed(ObservationEvent::State(state));
        }
        for position in positions {
            let source = output_turn(&position.source);
            let Some(key) = self.agent_key(source) else {
                continue;
            };
            self.edit_agent_card(&key, |app, observer, card| {
                if !closed(observer, &position.source, &position.channel)
                    && !canonical(card, &position.source)
                {
                    output(observer, &position.source, &position.channel)
                        .buffer
                        .position(&position);
                }
                app.sync_agent_card(&key, observer, card, false);
            });
        }
        let recovery: Vec<_> = self
            .agent_cards
            .observers
            .iter()
            .filter_map(|(key, observer)| {
                let card = observer_card(&self.resident, observer)?;
                (card.observation_error.is_some() && !card.history_unavailable).then(|| key.clone())
            })
            .collect();
        for key in recovery {
            self.edit_agent_card(&key, |app, observer, card| {
                app.read_agent_history(&key, observer, card);
            });
        }
        self.feedback.ready = true;
    }

    fn observe_agent_event(&mut self, event: &ObservationEvent) -> bool {
        if let ObservationEvent::State(StateEvent::Session { source, data }) = event {
            if let Some(association) = &data.delegation {
                self.register_delegation(association);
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
                self.edit_agent_card(&key, |_, _, card| {
                    card.historical = false;
                    card.history_unavailable = false;
                    match &mut card.state {
                        Some(current) => {
                            crate::app::session::merge_snapshot(current, snapshot);
                        }
                        None => card.state = Some(snapshot),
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
            return false;
        };
        self.edit_agent_card(&key, |app, observer, card| {
            match event {
                ObservationEvent::State(StateEvent::Turn { source, data })
                | ObservationEvent::Activity(ActivityEvent::TurnFinished { source, data }) => {
                    if data.state == TurnState::Finished
                        && !observer.finished_turns.contains(&source.turn_id)
                    {
                        observer.finished_turns.push(source.turn_id.clone());
                    }
                    if newer(
                        &mut observer.turn_revisions,
                        source.turn_id.clone(),
                        &source.load_id,
                        data.runner_revision,
                    ) {
                        if let Some(last) = data.requests.checked_sub(1) {
                            advance_model_floor(observer, &source.turn_id, last);
                        }
                        card.turn = Some((source.clone(), data.as_ref().clone()));
                        if data.state == TurnState::Finished {
                            if data.outcome != Some(TurnOutcome::Completed) {
                                mark_streaming_partial(card, &source.turn_id);
                            }
                            app.read_agent_history(&key, observer, card);
                        }
                    }
                }
                ObservationEvent::State(StateEvent::Toolcall { source, data }) => {
                    let tool = tool_ref(source);
                    if newer(
                        &mut observer.tool_revisions,
                        tool.clone(),
                        &source.turn.load_id,
                        data.runner_revision,
                    ) && (data.state != ToolCallState::Finished
                        || card.transcript.find_tool(&tool).is_some())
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
                    let call = ensure_tool(card, &tool_ref(source), &data.name);
                    call.set_preview_arguments(&data.arguments);
                    call.set_state(crate::transcript::ToolState::Running);
                }
                ObservationEvent::Activity(ActivityEvent::WebSearch { source, data }) => {
                    let key = WebSearchKey {
                        request: RequestKey::response(
                            source.turn.turn_id.clone(),
                            source.response_index,
                        ),
                        id: data.id.clone(),
                    };
                    card.transcript.upsert_web_search(
                        key,
                        data.phase,
                        data.action.clone(),
                        data.recorded_at,
                    );
                }
                ObservationEvent::Activity(ActivityEvent::ModelFinished { source, data }) => {
                    advance_model_floor(
                        observer,
                        &source.turn.turn_id,
                        source.response_index.saturating_add(1),
                    );
                    card.transcript.install_preview_response(source, data);
                }
                ObservationEvent::Activity(ActivityEvent::ToolFinished { source, data }) => {
                    let call = ensure_tool(card, &tool_ref(source), "tool");
                    call.apply_preview_result(&data.result);
                    close_output(
                        observer,
                        OutputSource::Toolcall {
                            source: source.clone(),
                        },
                    );
                }
                ObservationEvent::Activity(ActivityEvent::ModelOutput { source, data }) => {
                    let output_source = OutputSource::Model {
                        source: source.clone(),
                    };
                    if data.start == 0 {
                        reset_model_output(observer, card, source, &output_source, &data.channel);
                    }
                    observe_output(observer, card, output_source, &data.channel, event);
                }
                ObservationEvent::Activity(ActivityEvent::ToolOutput { source, data }) => {
                    let key = tool_ref(source);
                    ensure_tool(card, &key, "tool");
                    let source = OutputSource::Toolcall {
                        source: source.clone(),
                    };
                    observe_output(observer, card, source, &data.channel, event);
                }
                _ => {}
            }
            app.sync_agent_card(&key, observer, card, true);
        });
        true
    }

    pub(super) fn sync_agent_card(
        &self,
        key: &DelegationKey,
        observer: &mut Observer,
        card: &mut AgentCard,
        trim: bool,
    ) {
        let active_for_card = card
            .state
            .as_ref()
            .and_then(|state| state.data.delegation.as_deref())
            .is_some_and(|delegation| delegation.task_message_id == key.task_message_id)
            && card.turn.is_some();
        if !observer.history_loaded && (card.historical || active_for_card) {
            self.read_agent_history(key, observer, card);
        }
        self.advance_agent_outputs(key, observer, card);
        if trim {
            card.trim();
        }
    }
}

fn newer<K: Eq + std::hash::Hash>(
    revisions: &mut HashMap<K, (Option<LoadId>, u64)>,
    key: K,
    load: &Option<LoadId>,
    revision: u64,
) -> bool {
    if revisions
        .get(&key)
        .is_some_and(|(known, old)| known == load && *old >= revision)
    {
        return false;
    }
    revisions.insert(key, (load.clone(), revision));
    true
}
