//! Native child observation without terminal navigation or a second execution owner.

use std::collections::{HashMap, VecDeque};

use minicore_host_core::*;
use minicore_host_protocol::*;
use minicore_host_transport::{OutputBuffer, SessionClient};

use super::{
    App, Msg,
    resident::Sessions,
    tasks::{self, OutputRead},
};
use crate::history::{HistoryError, HistoryWindow};
use crate::transcript::agent_card::{self, AgentCard, DelegationKey, PREVIEW_BYTES};
use crate::transcript::{Block, RequestKey, ToolCall, WebSearchKey};

const PENDING_CARDS: usize = 32;
const OUTPUT_PAGE_BYTES: u64 = 16 * 1024;

#[derive(Default)]
pub(crate) struct Cards {
    observers: HashMap<DelegationKey, Observer>,
    pending: VecDeque<DelegationKey>,
}

impl Cards {
    /// Root-scoped cards outside the current transcript, including cards attached
    /// to a resident child. The caller already reads current-transcript cards.
    pub(crate) fn cards_for_root<'a>(
        &'a self,
        root: SessionRef,
        resident: &'a Sessions,
    ) -> impl Iterator<Item = &'a AgentCard> + 'a {
        self.observers
            .values()
            .filter(move |observer| {
                observer
                    .location
                    .as_ref()
                    .is_none_or(|(epoch, _)| !resident.is_current(*epoch))
            })
            .filter_map(move |observer| agent_card(resident, observer))
            .filter(move |card| {
                card.association
                    .root
                    .as_ref()
                    .unwrap_or(&card.association.parent)
                    == &root
            })
    }
}

struct Observer {
    location: Option<(u64, ToolCallRef)>,
    card: Option<Box<AgentCard>>,
    outputs: Vec<Output>,
    closed: Vec<(OutputSource, String)>,
    history_reading: bool,
    history_loaded: bool,
    history_due: bool,
    // One native response watermark per Turn survives preview body clipping.
    model_floor: HashMap<TurnId, u64>,
    turn_revisions: HashMap<TurnId, (Option<LoadId>, u64)>,
    tool_revisions: HashMap<ToolCallRef, (Option<LoadId>, u64)>,
    finished_turns: Vec<TurnId>,
}

struct Output {
    buffer: OutputBuffer,
    channel: String,
    rendered: u64,
    reading: bool,
    failed: bool,
}

pub enum Read {
    Baseline(Result<SubscribeResult<StateEvent>, CallError>),
    History(Result<HistoryWindow, HistoryError>),
    Output {
        source: OutputSource,
        channel: String,
        result: Box<Result<OutputRead, String>>,
    },
}

#[cfg(test)]
impl Cards {
    pub(super) fn is_reading(&self) -> bool {
        self.observers.values().any(|observer| {
            observer.history_reading || observer.outputs.iter().any(|output| output.reading)
        })
    }

    pub(super) fn buffered_outputs(&self) -> usize {
        self.observers
            .values()
            .map(|observer| observer.outputs.len())
            .sum()
    }
}

impl App {
    pub(super) fn refresh_agent_names(&mut self) {
        let changed: Vec<_> = self
            .agent_cards
            .observers
            .iter()
            .filter_map(|(key, observer)| {
                let card = agent_card(&self.resident, observer)?;
                let agent = self
                    .agents
                    .iter()
                    .find(|agent| agent.id == key.child.agent_id)?;
                let name = (!agent.name.is_empty()).then(|| agent.name.clone());
                let role = self
                    .session_summary(&key.child)
                    .map(|session| session.role.clone())
                    .filter(|role| !role.is_empty())
                    .or_else(|| (!agent.role.is_empty()).then(|| agent.role.clone()));
                let name_diff = name.is_some() && card.agent_name != name;
                let role_diff = role.is_some() && card.role_name != role;
                (name_diff || role_diff).then(|| (key.clone(), name, role))
            })
            .collect();
        for (key, name, role) in changed {
            self.edit_agent_card(&key, |_, _, card| {
                if let Some(name) = name {
                    card.agent_name = Some(name);
                }
                if let Some(role) = role {
                    card.role_name = Some(role);
                }
            });
        }
    }

    pub(super) fn agent_observation_error(&mut self, error: String) {
        let keys: Vec<_> = self.agent_cards.observers.keys().cloned().collect();
        for key in keys {
            self.edit_agent_card(&key, |_, observer, card| {
                if card.association.completion.is_none()
                    || !observer.outputs.is_empty()
                    || observer.history_reading
                {
                    card.observation_error = Some(error.clone());
                }
            });
        }
        self.notice(super::NoticeLevel::Error, error);
    }

    pub(super) fn locate_agent_card(&mut self, parent: SessionRef, origin: ToolCallRef) {
        self.open_session(parent.clone());
        self.agent_location = Some((parent, origin));
        self.resolve_agent_location();
    }

    pub(super) fn resolve_agent_location(&mut self) {
        if self.loading_session {
            return;
        }
        let Some((target, origin)) = self.agent_location.clone() else {
            return;
        };
        let Some(session) = self.resident.current() else {
            self.agent_location = None;
            return;
        };
        if session.address() != target {
            self.agent_location = None;
            return;
        }
        if let Some(block) = session.transcript.blocks().iter().position(
            |block| matches!(block, Block::Tool(call) if call.key.call_ref() == Some(&origin)),
        ) {
            self.scroll = super::Scroll::Anchor { block, offset: 0 };
            self.selection = None;
            self.agent_location = None;
        } else if !session.loading_older {
            if session
                .history
                .as_ref()
                .is_some_and(HistoryWindow::has_more)
            {
                self.load_older();
            } else {
                self.agent_location = None;
                self.notice(
                    super::NoticeLevel::Info,
                    "The original Agent card is unavailable in this Session's retained history",
                );
            }
        }
    }

    pub(super) fn host_observed(&mut self, event: ObservationEvent) {
        self.observe_usage_event(&event);
        self.observe_agent_event(&event);
        if let ObservationEvent::State(state) = event {
            self.on_host_state(state);
        }
    }

    pub(super) fn host_baseline(&mut self, baseline: SubscribeResult<StateEvent>) {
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
                app.advance_agent_outputs(&key, observer, card);
            });
        }
        let recovery: Vec<_> = self
            .agent_cards
            .observers
            .iter()
            .filter_map(|(key, observer)| {
                let card = agent_card(&self.resident, observer)?;
                (card.observation_error.is_some()
                    && !card.history_unavailable
                    && !card.association.inputs.is_empty())
                .then(|| key.clone())
            })
            .collect();
        for key in recovery {
            self.edit_agent_card(&key, |app, observer, card| {
                app.read_agent_history(&key, observer, card);
            });
        }
        self.ready = true;
    }

    fn origin_arguments<'a>(
        &'a self,
        parent: &SessionRef,
        origin: &ToolCallRef,
    ) -> Option<&'a serde_json::Value> {
        let session = self.resident.find(parent)?;
        session
            .transcript
            .find_tool(origin)
            .or_else(|| {
                session
                    .transcript
                    .tool_calls()
                    .find(|call| call.key.tool_call_id() == &origin.tool_call_id)
            })
            .and_then(|call| call.arguments.as_ref())
    }

    pub(super) fn register_delegation(&mut self, association: &DelegationAssociation) {
        let root = association.root.as_ref().unwrap_or(&association.parent);
        let direct_epoch = self
            .resident
            .find(&association.parent)
            .map(|session| session.epoch);
        let Some(epoch) = direct_epoch.or_else(|| self.resident.find(root).map(|s| s.epoch)) else {
            return;
        };
        let key = DelegationKey {
            incarnation: self.client.initial_info().host_incarnation.clone(),
            child: association.child.clone(),
            task_message_id: association.task_message_id.clone(),
        };
        if !self.agent_cards.observers.contains_key(&key) {
            let mut card = AgentCard::new(key.incarnation.clone(), association.clone());
            if let Some(snapshot) = self.pending_states.get(&key.child)
                && let Some(current) = &snapshot.data.delegation
                && current.task_message_id == key.task_message_id
                && current.parent == association.parent
            {
                card.merge(current);
                card.state = Some(snapshot.clone());
            }
            self.agent_cards.observers.insert(
                key.clone(),
                Observer {
                    location: None,
                    card: Some(Box::new(card)),
                    outputs: Vec::new(),
                    closed: Vec::new(),
                    history_reading: false,
                    history_loaded: false,
                    history_due: false,
                    model_floor: HashMap::new(),
                    turn_revisions: HashMap::new(),
                    tool_revisions: HashMap::new(),
                    finished_turns: Vec::new(),
                },
            );
            if direct_epoch.is_some() {
                self.agent_cards.pending.push_back(key.clone());
            }
            let client = self.client.clone();
            let target = key.child.clone();
            let read_key = key.clone();
            self.spawn_msg(async move {
                let result = tasks::native_session_subscription(&client, target)
                    .await
                    .map(|subscription| subscription.result().clone());
                Msg::AgentCardRead(read_key, Box::new(Read::Baseline(result)))
            });
        }
        // The child may be gone (a released temporary Agent/Session) or its
        // invocation record may arrive on an earlier history page; backfill
        // task and fallback agent name whenever the origin arguments appear.
        let catalog_agent = self
            .agents
            .iter()
            .find(|agent| agent.id == key.child.agent_id);
        let catalog_name = catalog_agent
            .map(|agent| agent.name.clone())
            .filter(|name| !name.is_empty());
        let catalog_role = self
            .session_summary(&key.child)
            .map(|session| session.role.clone())
            .filter(|role| !role.is_empty())
            .or_else(|| {
                catalog_agent
                    .map(|agent| agent.role.clone())
                    .filter(|role| !role.is_empty())
            });
        let origin_args = self
            .origin_arguments(&association.parent, &association.origin)
            .cloned();
        self.edit_agent_card(&key, |app, observer, card| {
            if let Some(name) = catalog_name {
                card.agent_name = Some(name);
            } else if card.agent_name.is_none()
                && let Some(name) = origin_args
                    .as_ref()
                    .and_then(|args| {
                        args.get("agent")
                            .or_else(|| args.get("name"))
                            .and_then(serde_json::Value::as_str)
                    })
                    .filter(|name| !name.trim().is_empty())
            {
                card.agent_name = Some(name.trim().to_owned());
            }
            if let Some(role) = catalog_role {
                card.role_name = Some(role);
            } else if card.role_name.is_none()
                && let Some(role) = origin_args
                    .as_ref()
                    .and_then(|args| args.pointer("/settings/role/name"))
                    .and_then(serde_json::Value::as_str)
                    .filter(|role| !role.trim().is_empty())
            {
                card.role_name = Some(role.trim().to_owned());
            }
            if card.association.name.is_none()
                && let Some(member) = origin_args
                    .as_ref()
                    .and_then(|args| args.get("member")?.as_str())
                    .filter(|member| !member.trim().is_empty())
            {
                card.association.name = Some(member.trim().to_owned());
            }
            // The optional display name is not the task prompt.
            if card.task.is_empty()
                && let Some(text) = origin_args
                    .as_ref()
                    .and_then(|args| args.get("text")?.as_str())
            {
                card.task = agent_card::head(text, 512).to_owned();
            }
            let was_complete = card.association.completion.is_some();
            card.merge(association);
            if direct_epoch.is_some()
                && app
                    .session_mut(epoch)
                    .transcript
                    .find_tool(&association.origin)
                    .is_some()
            {
                observer.location = Some((epoch, association.origin.clone()));
                app.agent_cards.pending.retain(|pending| pending != &key);
            }
            if !card.association.inputs.is_empty()
                && (!observer.history_loaded
                    || (!was_complete && card.association.completion.is_some()))
            {
                app.read_agent_history(&key, observer, card);
            }
        });
        while self.agent_cards.pending.len() > PENDING_CARDS {
            if let Some(expired) = self.agent_cards.pending.pop_front() {
                self.agent_cards.observers.remove(&expired);
            }
        }
    }

    pub(super) fn install_delegation_records(&mut self, epoch: u64, records: &[HistoryRecordData]) {
        let parent = self.session_mut(epoch).address();
        let mut changed_turns = Vec::new();
        for association in records.iter().flat_map(|record| &record.delegations) {
            if association.parent != parent {
                continue;
            }
            if let Some(call) = self
                .session_mut(epoch)
                .transcript
                .find_tool_mut(&association.origin)
                && !call.delegations.iter().any(|known| {
                    known.child == association.child
                        && known.task_message_id == association.task_message_id
                })
            {
                call.delegations.push(association.clone());
                if !changed_turns.contains(&association.origin.turn_id) {
                    changed_turns.push(association.origin.turn_id.clone());
                }
            }
            self.register_delegation(association);
        }
        // A later native notification may have arrived before the original page.
        let pending: Vec<_> = self
            .agent_cards
            .pending
            .iter()
            .filter_map(|key| {
                let card = self.agent_cards.observers.get(key)?.card.as_ref()?;
                (card.association.parent == parent).then(|| card.association.clone())
            })
            .collect();
        for association in pending {
            self.register_delegation(&association);
        }
        if !changed_turns.is_empty() {
            let transcript = &mut self.session_mut(epoch).transcript;
            transcript.link_delegations();
            for turn in changed_turns {
                transcript.regroup(&turn);
            }
        }
    }

    pub(super) fn agent_key(&self, source: &TurnIdentity) -> Option<DelegationKey> {
        self.agent_cards
            .observers
            .iter()
            .find_map(|(key, observer)| {
                if key.child.agent_id != source.session.agent_id
                    || key.child.session_id != source.session.session_id
                {
                    return None;
                }
                let card = agent_card(&self.resident, observer)?;
                card.contains_turn(source).then(|| key.clone())
            })
    }

    fn edit_agent_card(
        &mut self,
        key: &DelegationKey,
        edit: impl FnOnce(&mut Self, &mut Observer, &mut AgentCard),
    ) {
        let Some(mut observer) = self.agent_cards.observers.remove(key) else {
            return;
        };
        let card = match &observer.location {
            Some((epoch, origin)) => self
                .resident
                .get_mut(*epoch)
                .and_then(|session| session.transcript.swap_agent_card(origin, None, false)),
            None => observer.card.take(),
        };
        let Some(mut card) = card else {
            return;
        };
        let location = observer.location.clone();
        let step = (
            card.task.clone(),
            card.outcome(),
            card.live_status(),
            card.last_outcome(),
        );
        let label = (card.agent_name.clone(), card.association.name.clone());
        let rounds = card.turn.as_ref().map(|(_, turn)| turn.tool_rounds);
        edit(self, &mut observer, &mut card);
        let regroup = step.0 != card.task || step.1 != card.outcome();
        let visible_change = step.0 != card.task
            || step.2 != card.live_status()
            || step.3 != card.last_outcome()
            || label.0 != card.agent_name
            || label.1 != card.association.name
            || rounds != card.turn.as_ref().map(|(_, turn)| turn.tool_rounds);
        match &observer.location {
            Some((epoch, origin)) => {
                let Some(session) = self.resident.get_mut(*epoch) else {
                    return;
                };
                // Parent actions and delivered results only need relinking when
                // a card attaches; child tokens do not change those relationships.
                let attached = location != observer.location;
                session
                    .transcript
                    .swap_agent_card(origin, Some(card), attached || visible_change);
                if attached {
                    session.transcript.link_delegations();
                }
                if attached || regroup {
                    session.transcript.regroup(&origin.turn_id);
                }
            }
            None => observer.card = Some(card),
        }
        self.agent_cards.observers.insert(key.clone(), observer);
    }

    fn observe_agent_event(&mut self, event: &ObservationEvent) {
        let initial = self.client.initial_info();
        if let Some(source) = super::control::event_session(event)
            && (source.host_id != initial.host_id
                || source.host_incarnation != initial.host_incarnation)
        {
            return;
        }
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
                let snapshot = super::control::session_snapshot(source.clone(), data.clone());
                self.edit_agent_card(&key, |_, _, card| {
                    card.historical = false;
                    card.history_unavailable = false;
                    match &mut card.state {
                        Some(current) => {
                            super::session::merge_snapshot(current, snapshot);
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
        let Some(source) = super::control::event_turn(event) else {
            return;
        };
        let Some(key) = self.agent_key(source) else {
            return;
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
                        card.turn = Some((source.clone(), data.clone()));
                        if data.state == TurnState::Finished {
                            if data.outcome != Some(TurnOutcome::Completed) {
                                for index in 0..card.transcript.len() {
                                    if matches!(&card.transcript.blocks()[index], Block::Assistant { key, streaming: true, .. } if key.turn_id() == Some(&source.turn_id))
                                        && let Some(Block::Assistant {
                                            streaming, partial, ..
                                        }) = card.transcript.block_mut(index)
                                    {
                                        *streaming = false;
                                        *partial = true;
                                    }
                                }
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
                    message_id, data, ..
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
                    if data.start == 0
                        && observer.outputs.iter().any(|output| {
                            output.buffer.source() == &output_source
                                && output.channel == data.channel
                                && (output.rendered > 0 || !output.buffer.text().is_empty())
                        })
                    {
                        observer.outputs.retain(|output| {
                            !(output.buffer.source() == &output_source
                                && output.channel == data.channel)
                        });
                        observer.closed.retain(|(closed, channel)| {
                            !(closed == &output_source && channel == &data.channel)
                        });
                        let response =
                            RequestKey::response(source.turn.turn_id.clone(), source.response_index);
                        if !card.transcript.has_canonical_response(&response)
                            && let Block::Assistant {
                                reasoning,
                                text,
                                streaming: true,
                                ..
                            } = card.transcript.assistant_mut(&response)
                        {
                            match data.channel.as_str() {
                                "text" => text.clear(),
                                "reasoning" => reasoning.clear(),
                                _ => {}
                            }
                        }
                    }
                    observe_output(
                        observer,
                        card,
                        output_source,
                        &data.channel,
                        event,
                    );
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
            app.advance_agent_outputs(&key, observer, card);
            card.trim();
        });
    }

    fn advance_agent_outputs(
        &self,
        key: &DelegationKey,
        observer: &mut Observer,
        card: &mut AgentCard,
    ) {
        for output in &mut observer.outputs {
            let source = output.buffer.source();
            if retired_model(
                observer.model_floor.get(&output_turn(source).turn_id),
                source,
            ) || canonical(card, source)
            {
                continue;
            }
            let start = output.buffer.end() - output.buffer.text().len() as u64;
            if output.rendered < start {
                output.rendered = start;
                card.truncated = true;
            }
            let delta = &output.buffer.text()[(output.rendered - start) as usize..];
            if !delta.is_empty() {
                match source {
                    OutputSource::Model { source } => {
                        let response = RequestKey::response(
                            source.turn.turn_id.clone(),
                            source.response_index,
                        );
                        if let Block::Assistant {
                            reasoning, text, ..
                        } = card.transcript.assistant_mut(&response)
                        {
                            card.truncated |= match output.channel.as_str() {
                                "text" => agent_card::append(text, delta),
                                "reasoning" => agent_card::append(reasoning, delta),
                                _ => false,
                            };
                        }
                    }
                    OutputSource::Toolcall { source } => {
                        if let Some(call) = card.transcript.find_tool_mut(&tool_ref(source)) {
                            call.push_output(delta);
                        }
                    }
                }
                output.rendered = output.buffer.end();
            }
            output.buffer.retain_tail(PREVIEW_BYTES);
            if !output.reading
                && !output.failed
                && let Some(request) = output.buffer.next_read(OUTPUT_PAGE_BYTES)
            {
                output.reading = true;
                let source = output.buffer.source().clone();
                let client = self.client.session(key.child.clone());
                let key = key.clone();
                self.spawn_msg(async move {
                    let channel = request.channel.clone();
                    let result = tasks::output(&client, &source, request).await;
                    Msg::AgentCardRead(
                        key,
                        Box::new(Read::Output {
                            source,
                            channel,
                            result: Box::new(result),
                        }),
                    )
                });
            }
        }
        observer.outputs.retain(|output| {
            let finished = canonical(card, output.buffer.source())
                || retired_model(
                    observer
                        .model_floor
                        .get(&output_turn(output.buffer.source()).turn_id),
                    output.buffer.source(),
                )
                || output.buffer.is_complete()
                || (output.failed && card.association.completion.is_some())
                || (observer
                    .finished_turns
                    .contains(&output_turn(output.buffer.source()).turn_id)
                    && output.buffer.next_read(OUTPUT_PAGE_BYTES).is_none());
            if finished && !output.reading {
                observer
                    .closed
                    .push((output.buffer.source().clone(), output.channel.clone()));
                false
            } else {
                true
            }
        });
        if observer.closed.len() > 64 {
            observer.closed.drain(..observer.closed.len() - 64);
        }
    }

    fn read_agent_history(&self, key: &DelegationKey, observer: &mut Observer, card: &AgentCard) {
        if observer.history_reading {
            observer.history_due = true;
            return;
        }
        observer.history_reading = true;
        observer.history_loaded = true;
        let client = self.client.session(key.child.clone());
        let key = key.clone();
        let turns: Vec<_> = card
            .association
            .inputs
            .iter()
            .map(|range| range.turn.turn_id.clone())
            .collect();
        let first_input = card
            .association
            .inputs
            .first()
            .and_then(|range| range.message_ids.first())
            .cloned();
        self.spawn_msg(async move {
            Msg::AgentCardRead(
                key,
                Box::new(Read::History(
                    preview_history(&client, &turns, first_input.as_ref()).await,
                )),
            )
        });
    }

    pub(super) fn agent_card_read(&mut self, key: DelegationKey, read: Read) {
        if let Read::Baseline(result) = read {
            self.agent_baseline(key, result);
            return;
        }
        self.edit_agent_card(&key, |app, observer, card| {
            match read {
                Read::Baseline(_) => unreachable!("baseline handled above"),
                Read::History(result) => {
                    observer.history_reading = false;
                    match result {
                        Ok(window) if window.source.host_incarnation == key.incarnation => {
                            if !window.items.is_empty()
                                && observer
                                    .outputs
                                    .iter()
                                    .all(|output| canonical(card, output.buffer.source()))
                            {
                                card.observation_error = None;
                                card.history_unavailable = false;
                            }
                            for record in &window.items {
                                if let (Some(turn), Some(response)) =
                                    (&record.turn_id, record.response_index)
                                    && matches!(
                                        record.item,
                                        HistoryItemData::Assistant { .. }
                                            | HistoryItemData::Partial { .. }
                                            | HistoryItemData::ToolResult { .. }
                                    )
                                {
                                    advance_model_floor(
                                        observer,
                                        turn,
                                        response.saturating_add(1),
                                    );
                                }
                                if let HistoryItemData::User {
                                    message_id: Some(message_id),
                                    text,
                                    ..
                                } = &record.item
                                    && message_id == &key.task_message_id
                                    && card.task.is_empty()
                                {
                                    card.task = agent_card::head(text, 512).to_owned();
                                }
                            }
                            card.transcript.install_preview_records(&window.items);
                        }
                        Ok(_) => {}
                        Err(error) => {
                            card.history_unavailable = matches!(&error, HistoryError::Host(CallError::Business(fault)) if fault.kind() == Some(FaultKind::AgentSessionNotFound));
                            card.observation_error = Some(error.to_string());
                        }
                    }
                    if std::mem::take(&mut observer.history_due) {
                        app.read_agent_history(&key, observer, card);
                    }
                }
                Read::Output {
                    source,
                    channel,
                    result,
                } => {
                    if let Some(output) = observer
                        .outputs
                        .iter_mut()
                        .find(|output| output.buffer.source() == &source && output.channel == channel)
                    {
                        output.reading = false;
                        let result = (*result).and_then(|read| {
                            match read {
                                OutputRead::Model(read) => output.buffer.model_read(&read),
                                OutputRead::Tool(read) => output.buffer.tool_read(&read),
                            }
                            .map_err(|error| error.to_string())
                        });
                        if let Err(error) = result {
                            output.failed = true;
                            card.observation_error = Some(error);
                        }
                    }
                }
            }
            app.advance_agent_outputs(&key, observer, card);
            card.trim();
        });
    }

    fn agent_baseline(
        &mut self,
        key: DelegationKey,
        result: Result<SubscribeResult<StateEvent>, CallError>,
    ) {
        let baseline = match result {
            Ok(baseline) => baseline,
            Err(error) => {
                self.edit_agent_card(&key, |_, _, card| {
                    card.history_unavailable = matches!(&error, CallError::Business(fault) if fault.kind() == Some(FaultKind::AgentSessionNotFound));
                    card.observation_error = Some(error.to_string());
                });
                return;
            }
        };
        self.edit_agent_card(&key, |_, _, card| {
            card.historical = !baseline.initial_states.iter().any(|event| {
                matches!(
                    event,
                    StateEvent::Session { source, .. }
                        if source.agent_id == key.child.agent_id
                            && source.session_id == key.child.session_id
                )
            });
        });
        let positions = live_positions(&baseline);
        for state in baseline.initial_states {
            self.host_observed(ObservationEvent::State(state));
        }
        self.edit_agent_card(&key, |app, observer, card| {
            for position in positions {
                if card.contains_turn(output_turn(&position.source))
                    && !closed(observer, &position.source, &position.channel)
                    && !canonical(card, &position.source)
                {
                    output(observer, &position.source, &position.channel)
                        .buffer
                        .position(&position);
                }
            }
            app.advance_agent_outputs(&key, observer, card);
        });
    }

    pub(super) fn retire_agent_observers(&mut self) {
        let resident = &self.resident;
        self.agent_cards
            .observers
            .retain(|_, observer| match &observer.location {
                Some((epoch, key)) => resident
                    .get(*epoch)
                    .is_some_and(|session| session.transcript.find_tool(key).is_some()),
                None => observer.card.as_ref().is_some_and(|card| {
                    let root = card
                        .association
                        .root
                        .as_ref()
                        .unwrap_or(&card.association.parent);
                    resident.find(&card.association.parent).is_some()
                        || resident.find(root).is_some()
                }),
            });
        self.agent_cards
            .pending
            .retain(|key| self.agent_cards.observers.contains_key(key));
    }
}

fn agent_card<'a>(resident: &'a Sessions, observer: &'a Observer) -> Option<&'a AgentCard> {
    match &observer.location {
        Some((epoch, key)) => resident
            .get(*epoch)?
            .transcript
            .find_tool(key)?
            .agent_card
            .as_deref(),
        None => observer.card.as_deref(),
    }
}

// Completed sources are recovered from positioned history, never replayed as
// fresh streaming blocks after their bounded preview has been discarded.
fn live_positions(baseline: &SubscribeResult<StateEvent>) -> Vec<OutputPosition> {
    let sources: Vec<_> = baseline
        .initial_states
        .iter()
        .filter_map(|state| match state {
            StateEvent::Turn { source, data }
                if data.state != TurnState::Finished && data.phase == Some(TurnPhase::Model) =>
            {
                data.requests
                    .checked_sub(1)
                    .map(|response_index| OutputSource::Model {
                        source: ModelOutputIdentity {
                            turn: source.clone(),
                            response_index,
                        },
                    })
            }
            StateEvent::Toolcall { source, data } if data.state != ToolCallState::Finished => {
                Some(OutputSource::Toolcall {
                    source: source.clone(),
                })
            }
            _ => None,
        })
        .collect();
    baseline
        .output_positions
        .iter()
        .filter(|position| sources.contains(&position.source))
        .cloned()
        .collect()
}

fn advance_model_floor(observer: &mut Observer, turn: &TurnId, floor: u64) {
    let current = observer.model_floor.entry(turn.clone()).or_default();
    *current = (*current).max(floor);
}

fn retired_model(floor: Option<&u64>, source: &OutputSource) -> bool {
    matches!(source, OutputSource::Model { source }
        if floor.is_some_and(|floor| source.response_index < *floor))
}

fn closed(observer: &Observer, source: &OutputSource, channel: &str) -> bool {
    observer
        .finished_turns
        .contains(&output_turn(source).turn_id)
        || retired_model(
            observer.model_floor.get(&output_turn(source).turn_id),
            source,
        )
        || observer
            .closed
            .iter()
            .any(|(known, name)| known == source && name == channel)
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

fn ensure_tool<'a>(card: &'a mut AgentCard, key: &ToolCallRef, name: &str) -> &'a mut ToolCall {
    if card.transcript.find_tool(key).is_none() {
        card.transcript
            .push(Block::Tool(Box::new(ToolCall::new(key.clone(), name))));
    }
    let tool = card
        .transcript
        .find_tool_mut(key)
        .expect("preview tool inserted");
    if name != "tool" {
        tool.name = name.to_owned();
    }
    tool
}

fn output<'a>(observer: &'a mut Observer, source: &OutputSource, channel: &str) -> &'a mut Output {
    let at = observer
        .outputs
        .iter()
        .position(|output| output.buffer.source() == source && output.channel == channel)
        .unwrap_or_else(|| {
            observer.outputs.push(Output {
                buffer: OutputBuffer::new(source.clone(), channel.into()),
                channel: channel.into(),
                rendered: 0,
                reading: false,
                failed: false,
            });
            observer.outputs.len() - 1
        });
    &mut observer.outputs[at]
}

fn observe_output(
    observer: &mut Observer,
    card: &mut AgentCard,
    source: OutputSource,
    channel: &str,
    event: &ObservationEvent,
) {
    if canonical(card, &source) || closed(observer, &source, channel) {
        return;
    }
    let output = output(observer, &source, channel);
    if output.failed {
        return;
    }
    if let Err(error) = output.buffer.event(event) {
        output.failed = true;
        card.observation_error = Some(error.to_string());
    }
}

fn close_output(observer: &mut Observer, source: OutputSource) {
    observer.outputs.retain(|output| {
        if output.buffer.source() != &source {
            return true;
        }
        observer
            .closed
            .push((source.clone(), output.channel.clone()));
        false
    });
}

fn canonical(card: &AgentCard, source: &OutputSource) -> bool {
    match source {
        OutputSource::Model { source } => {
            card.transcript
                .has_canonical_response(&RequestKey::response(
                    source.turn.turn_id.clone(),
                    source.response_index,
                ))
        }
        OutputSource::Toolcall { source } => card
            .transcript
            .find_tool(&tool_ref(source))
            .is_some_and(ToolCall::has_result),
    }
}

fn output_turn(source: &OutputSource) -> &TurnIdentity {
    match source {
        OutputSource::Model { source } => &source.turn,
        OutputSource::Toolcall { source } => &source.turn,
    }
}

fn tool_ref(source: &ToolCallIdentity) -> ToolCallRef {
    ToolCallRef {
        turn_id: source.turn.turn_id.clone(),
        tool_call_id: source.tool_call_id.clone(),
    }
}

pub(super) async fn preview_history(
    client: &SessionClient,
    turns: &[TurnId],
    first_input: Option<&MessageId>,
) -> Result<HistoryWindow, HistoryError> {
    let mut window = HistoryWindow::tail(client, 60).await?;
    let mut records = Vec::new();
    'pages: loop {
        for record in std::mem::take(&mut window.items).into_iter().rev() {
            let Some(turn) = record.turn_id.as_ref().filter(|turn| turns.contains(turn)) else {
                continue;
            };
            // The first bound input of the earliest associated Turn marks its
            // beginning. The delegated prompt itself may be a later steer.
            let reached_start = Some(turn) == turns.first()
                && matches!(&record.item, HistoryItemData::User { message_id: Some(id), .. }
                    if Some(id) == first_input);
            records.push(record);
            if reached_start || records.len() == agent_card::PREVIEW_BLOCKS {
                break 'pages;
            }
        }
        if !window.has_more() {
            break;
        }
        window.items = window.older(client, 60).await?;
    }
    records.reverse();
    window.items = records;
    Ok(window)
}
