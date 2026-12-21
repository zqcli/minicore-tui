//! History preview pagination and baseline/read result installation for delegated agent cards.

use std::collections::{HashMap, HashSet};

use minicore_host::SessionClient;
use minicore_host_core::*;
use minicore_host_protocol::*;

use super::observer::active_for_card;
use super::output::{
    advance_model_floor, eligible_baseline_position, live_positions, output, tool_known_finished,
    tool_ref,
};
use super::{Observer, OutputChannel, Read, agent_card as observer_card, sync_observation_error};
use crate::app::{App, Msg, session::is_session_unavailable};
use crate::history::{HistoryError, HistoryWindow};
use crate::transcript::agent_card::{self, AgentCard, DelegationKey};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Baseline {
    Initial,
    Reconnect,
    Card,
}

impl App {
    pub(super) fn request_agent_history(
        &self,
        key: &DelegationKey,
        observer: &mut Observer,
        card: &AgentCard,
    ) {
        // Legacy completed tasks without an endpoint must not borrow a later task's history.
        if card.history_end().is_none() {
            observer.pending_baseline = None;
            return;
        }
        observer.history_epoch = observer.history_epoch.saturating_add(1);
        observer.pending_baseline = None;
        self.start_agent_history(key, observer, card);
    }

    fn start_agent_history(&self, key: &DelegationKey, observer: &mut Observer, card: &AgentCard) {
        if observer.reading_epoch.is_some() {
            return;
        }
        // Legacy completed tasks without an endpoint must not borrow a later task's history.
        let Some(through) = card.history_end().cloned() else {
            observer.pending_baseline = None;
            return;
        };
        let observer_id = observer.id;
        let epoch = observer.history_epoch;
        observer.reading_epoch = Some(epoch);
        let client = self.host.client.session(&key.child.session_id);
        let key = key.clone();
        let task_message_id = key.task_message_id.clone();
        self.spawn_msg(async move {
            let result = preview_history(&client, &task_message_id, &through).await;
            Msg::AgentCardRead(
                key,
                Box::new(Read::History {
                    observer_id,
                    epoch,
                    through,
                    result,
                }),
            )
        });
    }

    pub(in crate::app) fn agent_card_read(&mut self, key: DelegationKey, read: Read) {
        let Some(observer) = self.agent_cards.observers.get(&key) else {
            return;
        };
        if observer.id != read.observer_id() {
            return;
        }
        if let Read::Baseline {
            epoch,
            generation,
            result,
            ..
        } = read
        {
            if self.resident.get(epoch).is_none() || observer.baseline_generation != generation {
                return;
            }
            let before = (observer.id, observer.history_epoch);
            self.agent_baseline(key, before, result);
            return;
        }
        self.edit_agent_card(&key, |app, observer, card| {
            match read {
                Read::Baseline { .. } => unreachable!("baseline handled above"),
                Read::History {
                    epoch,
                    through,
                    result,
                    ..
                } => {
                    if observer.reading_epoch != Some(epoch) {
                        return;
                    }
                    observer.reading_epoch = None;
                    let latest = epoch == observer.history_epoch;
                    if card.history_end() != Some(&through) {
                        if latest {
                            app.request_agent_history(&key, observer, card);
                        }
                    } else {
                        match result {
                            Ok(window) if window.source.host_incarnation == key.incarnation => {
                                install_history_window(&key, observer, card, &window, &through);
                                if latest {
                                    observer.history_error = None;
                                    card.history_unavailable = false;
                                    observer.synced_epoch = epoch;
                                    if let Some((pending_epoch, positions)) =
                                        observer.pending_baseline.take()
                                        && pending_epoch == epoch
                                    {
                                        apply_baseline_positions(observer, card, positions);
                                    }
                                }
                            }
                            Ok(_) if latest => observer.pending_baseline = None,
                            Err(error) if latest => {
                                // Keep pending positions for an explicit retry of this window.
                                card.history_unavailable = matches!(
                                    &error, HistoryError::Host(call) if is_session_unavailable(call)
                                );
                                observer.history_error =
                                    Some(crate::fault::history_error_details(&error));
                            }
                            _ => {}
                        }
                    }
                    // A terminal update can invalidate a read without moving its endpoint.
                    if !latest {
                        app.start_agent_history(&key, observer, card);
                    }
                }
                Read::Output {
                    source,
                    channel,
                    request_id,
                    result,
                    ..
                } => {
                    if OutputChannel::finish_read(
                        &mut observer.outputs,
                        &source,
                        &channel,
                        request_id,
                        *result,
                    )
                    .is_none()
                    {
                        return;
                    }
                }
            }
            app.sync_agent_card(&key, observer, card, true);
        });
    }

    pub(in crate::app) fn retry_agent_card_reads(&mut self, epoch: u64) {
        let Some(target) = self.resident.get(epoch).map(|session| session.address()) else {
            return;
        };
        let keys: Vec<_> = self
            .agent_cards
            .observers
            .iter()
            .filter_map(|(key, observer)| {
                let matches = observer
                    .location
                    .as_ref()
                    .is_some_and(|(at, _)| *at == epoch)
                    || observer.activity.root == target;
                matches.then(|| key.clone())
            })
            .collect();
        for key in keys {
            self.edit_agent_card(&key, |app, observer, card| {
                let mut retried = OutputChannel::retry(&mut observer.outputs, true);
                if observer.history_error.is_some()
                    && !card.history_unavailable
                    && observer.reading_epoch.is_none()
                {
                    let failed_epoch = observer.history_epoch;
                    let pending = observer.pending_baseline.take();
                    app.request_agent_history(&key, observer, card);
                    if let Some((epoch, positions)) = pending
                        && epoch == failed_epoch
                        && let Some(retry_epoch) = observer.reading_epoch
                    {
                        observer.pending_baseline = Some((retry_epoch, positions));
                    }
                    retried = true;
                }
                if retried {
                    app.sync_agent_card(&key, observer, card, false);
                }
            });
        }
    }

    fn agent_baseline(
        &mut self,
        key: DelegationKey,
        before: (u64, u64),
        result: Result<SubscribeResult<StateEvent>, CallError>,
    ) {
        let baseline = match result {
            Ok(baseline) => baseline,
            Err(error) => {
                self.edit_agent_card(&key, |_, observer, card| {
                    observer.pending_baseline = None;
                    card.history_unavailable = is_session_unavailable(&error);
                    observer.history_error = Some(crate::fault::call_error_details(&error));
                    sync_observation_error(observer, card);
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
        self.sync_agent_baseline(&key, Baseline::Card, Some(before), positions);
    }

    pub(super) fn sync_agent_baseline(
        &mut self,
        key: &DelegationKey,
        origin: Baseline,
        before: Option<(u64, u64)>,
        positions: Vec<OutputPosition>,
    ) {
        let Some(observer) = self.agent_cards.observers.get_mut(key) else {
            return;
        };
        let previous = before.filter(|(id, _)| *id == observer.id);
        let has_positions = !positions.is_empty();
        if origin == Baseline::Card {
            if previous.is_none() {
                return;
            }
        } else if previous.is_some() || has_positions {
            observer.baseline_generation = observer.baseline_generation.saturating_add(1);
        }
        let Some(card) = observer_card(&self.resident, observer) else {
            return;
        };
        let host_recovered = origin != Baseline::Card && observer.host_error.is_some();
        let unchanged = previous == Some((observer.id, observer.history_epoch));
        let idle = observer.reading_epoch.is_none();
        let recovery = (host_recovered || observer.history_error.is_some())
            && !card.history_unavailable
            && (unchanged || idle);
        let initial = observer.history_epoch == 0
            && (card.historical || active_for_card(key, card) || has_positions);
        let refresh = unchanged
            && card.history_end().is_some()
            && (card.outcome().is_none() || has_positions)
            && match origin {
                Baseline::Initial => false,
                Baseline::Reconnect => true,
                Baseline::Card => idle && observer.synced_epoch < observer.history_epoch,
            };
        let request_history = recovery || initial || refresh;
        let retry = origin == Baseline::Reconnect && observer.outputs.iter().any(|out| out.failed);
        if origin != Baseline::Card
            && !host_recovered
            && !has_positions
            && !request_history
            && !retry
        {
            return;
        }
        self.edit_agent_card(key, |app, observer, card| {
            if host_recovered {
                observer.host_error = None;
            }
            if request_history {
                app.request_agent_history(key, observer, card);
            }
            if origin == Baseline::Card
                && observer.history_error.is_some()
                && card.history_end().is_none()
            {
                observer.history_error = None;
                card.history_unavailable = false;
            }
            if has_positions {
                apply_or_stash_baseline(observer, card, positions);
            }
            let retried = retry
                && OutputChannel::retry(
                    &mut observer.outputs,
                    observer.synced_epoch == observer.history_epoch,
                );
            if origin == Baseline::Card || has_positions || retried {
                app.sync_agent_card(key, observer, card, false);
            } else if host_recovered {
                sync_observation_error(observer, card);
            }
        });
    }
}

fn apply_or_stash_baseline(
    observer: &mut Observer,
    card: &AgentCard,
    positions: Vec<OutputPosition>,
) {
    if observer.synced_epoch == observer.history_epoch {
        apply_baseline_positions(observer, card, positions);
        return;
    }
    if observer.reading_epoch.is_none() {
        return;
    }
    for pos in positions {
        if !eligible_baseline_position(observer, card, &pos) {
            continue;
        }
        // Every epoch change clears the previous window's positions.
        let (_, pending) = observer
            .pending_baseline
            .get_or_insert_with(|| (observer.history_epoch, Vec::new()));
        if let Some(current) = pending
            .iter_mut()
            .find(|cur| cur.source == pos.source && cur.channel == pos.channel)
        {
            current.end = current.end.max(pos.end);
        } else {
            pending.push(pos);
        }
    }
}

fn install_history_window(
    key: &DelegationKey,
    observer: &mut Observer,
    card: &mut AgentCard,
    window: &HistoryWindow,
    through: &TurnId,
) {
    let mut finished = HashMap::new();
    let mut has_through = false;
    for record in &window.items {
        if record.turn_id.as_ref() == Some(through) {
            has_through = true;
        }
        if let (Some(turn), Some(response)) = (&record.turn_id, record.response_index)
            && matches!(
                record.item,
                HistoryItemData::Assistant { .. }
                    | HistoryItemData::Partial { .. }
                    | HistoryItemData::ToolResult { .. }
            )
        {
            advance_model_floor(observer, turn, response.saturating_add(1));
        }
        if let (Some(turn), HistoryItemData::TurnFinished { terminal, .. }) =
            (&record.turn_id, &record.item)
        {
            observer.finished_turns.insert(turn.clone());
            finished.insert(turn.clone(), Some(terminal.outcome));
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
    let preserving_tools: HashSet<_> = observer
        .outputs
        .iter()
        .filter_map(|out| match out.buffer.source() {
            OutputSource::Toolcall { source }
                if out.fixed_final
                    || out.request_id.is_some()
                    || out.failed
                    || (out.rendered > 0
                        && !tool_known_finished(
                            observer,
                            &tool_ref(source),
                            &source.turn.load_id,
                        )) =>
            {
                Some(tool_ref(source))
            }
            _ => None,
        })
        .collect();
    card.transcript.install_preview_records_with(
        &window.items,
        &observer.model_floor,
        has_through.then_some(through),
        &preserving_tools,
    );
    if has_through {
        for output in &observer.outputs {
            if let OutputSource::Model { source } = output.buffer.source()
                && &source.turn.turn_id != through
            {
                observer.finished_turns.insert(source.turn.turn_id.clone());
            }
        }
    }
    if !finished.is_empty() {
        card.transcript.settle_turns_streams(&finished);
    }
}

fn apply_baseline_positions(
    observer: &mut Observer,
    card: &AgentCard,
    positions: Vec<OutputPosition>,
) {
    for position in positions {
        if eligible_baseline_position(observer, card, &position) {
            let channel = output(observer, &position.source, &position.channel);
            channel.failed = false;
            channel.buffer.position(&position);
        }
    }
}

pub(in crate::app) async fn preview_history(
    client: &SessionClient,
    task_message_id: &MessageId,
    through: &TurnId,
) -> Result<HistoryWindow, HistoryError> {
    let mut window = HistoryWindow::tail(client, 60).await?;
    let mut records = Vec::new();
    let mut reached_end = false;
    'pages: loop {
        for record in std::mem::take(&mut window.items).into_iter().rev() {
            reached_end |= record.turn_id.as_ref() == Some(through);
            if !reached_end {
                continue;
            }
            let reached_start = matches!(
                &record.item,
                HistoryItemData::User {
                    message_id: Some(id),
                    ..
                } if id == task_message_id
            );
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
