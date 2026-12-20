//! Live Host event observation for delegated agent cards.

use std::collections::HashMap;

use minicore_host_core::*;
use minicore_host_protocol::*;

use super::history::apply_or_stash_baseline;
use super::output::{
    advance_model_floor, close_output, closed, ensure_tool, live_positions, observe_output, output,
    output_turn, reset_model_output, retire_agent_outputs, tool_known_finished, tool_ref,
};
use super::{Observer, agent_card as observer_card, sync_observation_error};
use crate::app::App;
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
        let reconnect = self.feedback.ready;
        let before_epochs: HashMap<_, _> = self
            .agent_cards
            .observers
            .iter()
            .map(|(key, observer)| (key.clone(), observer.history_epoch))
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
        for (key, observer) in &mut self.agent_cards.observers {
            if before_epochs.contains_key(key) || grouped.contains_key(key) {
                observer.baseline_generation = observer.baseline_generation.saturating_add(1);
            }
        }
        let retry_failed: Vec<_> = if reconnect {
            self.agent_cards
                .observers
                .iter()
                .filter(|(_, observer)| observer.outputs.iter().any(|out| out.failed))
                .map(|(key, _)| key.clone())
                .collect()
        } else {
            Vec::new()
        };
        let host_recovered: Vec<_> = self
            .agent_cards
            .observers
            .iter()
            .filter(|(_, observer)| observer.host_error.is_some())
            .map(|(key, _)| key.clone())
            .collect();
        let invalidate: Vec<_> = self
            .agent_cards
            .observers
            .iter()
            .filter_map(|(key, observer)| {
                let card = observer_card(&self.resident, observer)?;
                let has_positions = grouped.contains_key(key);
                let unchanged = before_epochs.get(key) == Some(&observer.history_epoch);
                let recovery = (observer.host_error.is_some() || observer.history_error.is_some())
                    && !card.history_unavailable
                    && (unchanged || observer.reading_epoch.is_none());
                let initial = observer.history_epoch == 0
                    && (card.historical || active_for_card(key, card) || has_positions);
                let refresh = reconnect
                    && unchanged
                    && card.history_end().is_some()
                    && (card.outcome().is_none() || has_positions);
                (recovery || initial || refresh).then(|| key.clone())
            })
            .collect();
        for key in host_recovered {
            self.edit_agent_card(&key, |_, observer, card| {
                observer.host_error = None;
                sync_observation_error(observer, card);
            });
        }
        for key in invalidate {
            self.edit_agent_card(&key, |app, observer, card| {
                app.request_agent_history(&key, observer, card);
            });
        }
        for (key, card_positions) in grouped {
            self.edit_agent_card(&key, |app, observer, card| {
                apply_or_stash_baseline(observer, card, card_positions);
                app.sync_agent_card(&key, observer, card, false);
            });
        }
        for key in retry_failed {
            self.edit_agent_card(&key, |app, observer, card| {
                let history_synced = observer.synced_epoch == observer.history_epoch;
                let mut retried = false;
                for out in &mut observer.outputs {
                    if out.failed
                        && (history_synced
                            || matches!(out.buffer.source(), OutputSource::Toolcall { .. }))
                    {
                        out.failed = false;
                        retried = true;
                    }
                }
                if retried {
                    app.sync_agent_card(&key, observer, card, false);
                }
            });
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
                        if card.history_end().is_some() {
                            app.request_agent_history(&key, observer, card);
                        } else {
                            observer.pending_baseline = None;
                        }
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
                        let previous_end = card.history_end().cloned();
                        card.turn = Some((source.clone(), data.as_ref().clone()));
                        let end_changed = card.history_end() != previous_end.as_ref();
                        if data.state == TurnState::Finished {
                            let finished = HashMap::from([(source.turn_id.clone(), data.outcome)]);
                            card.transcript.settle_turns_streams(&finished);
                            app.request_agent_history(&key, observer, card);
                        } else if end_changed {
                            if card.history_end().is_some() {
                                app.request_agent_history(&key, observer, card);
                            } else {
                                observer.pending_baseline = None;
                            }
                        }
                    }
                }
                ObservationEvent::State(StateEvent::Toolcall { source, data }) => {
                    let tool = tool_ref(source);
                    let is_finished = data.state == ToolCallState::Finished;
                    if newer_tool(
                        &mut observer.tool_revisions,
                        tool.clone(),
                        &source.turn.load_id,
                        data.runner_revision,
                        is_finished,
                    ) && (card.transcript.find_tool(&tool).is_some()
                        || (!is_finished
                            && !tool_known_finished(observer, &tool, &source.turn.load_id)))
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
                        tool.clone(),
                        &source.turn.load_id,
                    );
                    let output_source = OutputSource::Toolcall {
                        source: source.clone(),
                    };
                    if hosted || !was_finished {
                        for position in &data.output_positions {
                            if !closed(observer, &output_source, &position.channel)
                                && !(position.end == 0
                                    && !observer
                                        .outputs
                                        .iter()
                                        .any(|out| out.matches(&output_source, &position.channel)))
                            {
                                output(observer, &output_source, &position.channel);
                            }
                        }
                        for out in &mut observer.outputs {
                            if out.buffer.source() == &output_source {
                                out.fixed_final = true;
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
                    if data.start == 0 {
                        reset_model_output(observer, card, source, &output_source, &data.channel);
                    }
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

fn newer_tool(
    revisions: &mut HashMap<ToolCallRef, (Option<LoadId>, u64, bool)>,
    key: ToolCallRef,
    load: &Option<LoadId>,
    revision: u64,
    finished: bool,
) -> bool {
    if let Some((known, old, was_finished)) = revisions.get_mut(&key)
        && known == load
    {
        *was_finished |= finished;
        if *old >= revision {
            return false;
        }
        *old = revision;
        return true;
    }
    revisions.insert(key, (load.clone(), revision, finished));
    true
}

fn mark_tool_finished(
    revisions: &mut HashMap<ToolCallRef, (Option<LoadId>, u64, bool)>,
    key: ToolCallRef,
    load: &Option<LoadId>,
) {
    if let Some((known, _, finished)) = revisions.get_mut(&key)
        && known == load
    {
        *finished = true;
    } else {
        revisions.insert(key, (load.clone(), 0, true));
    }
}
