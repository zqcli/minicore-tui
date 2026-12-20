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
use super::{Observer, Read, sync_observation_error};
use crate::app::{App, Msg, session::is_session_unavailable};
use crate::history::{HistoryError, HistoryWindow};
use crate::transcript::agent_card::{self, AgentCard, DelegationKey};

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
        if observer.reading_epoch.is_some() {
            return;
        }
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
        let Some((observer_id, baseline_generation)) = self
            .agent_cards
            .observers
            .get(&key)
            .map(|observer| (observer.id, observer.baseline_generation))
        else {
            return;
        };
        if observer_id != read.observer_id() {
            return;
        }
        if let Read::Baseline {
            epoch,
            generation,
            result,
            ..
        } = read
        {
            if self.resident.get(epoch).is_none() || baseline_generation != generation {
                return;
            }
            self.agent_baseline(key, result);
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
                    let end_matches = card.history_end() == Some(&through);
                    if epoch < observer.history_epoch {
                        if end_matches
                            && let Ok(window) = result
                            && window.source.host_incarnation == key.incarnation
                        {
                            install_history_window(&key, observer, card, &window, &through, false);
                        }
                        app.start_agent_history(&key, observer, card);
                    } else if epoch == observer.history_epoch {
                        if !end_matches {
                            observer.pending_baseline = None;
                            if card.history_end().is_some() {
                                app.request_agent_history(&key, observer, card);
                            }
                        } else {
                            match result {
                                Ok(window) if window.source.host_incarnation == key.incarnation => {
                                    install_history_window(
                                        &key, observer, card, &window, &through, true,
                                    );
                                    observer.synced_epoch = epoch;
                                    if let Some((pending_epoch, positions)) =
                                        observer.pending_baseline.take()
                                        && pending_epoch == epoch
                                    {
                                        apply_baseline_positions(observer, card, positions);
                                    }
                                }
                                Ok(_) => {
                                    observer.pending_baseline = None;
                                }
                                Err(error) => {
                                    observer.pending_baseline = None;
                                    card.history_unavailable = matches!(
                                        &error,
                                        HistoryError::Host(call) if is_session_unavailable(call)
                                    );
                                    observer.history_error = Some(error.to_string());
                                    sync_observation_error(observer, card);
                                }
                            }
                        }
                    }
                }
                Read::Output {
                    source,
                    channel,
                    result,
                    ..
                } => {
                    if let Some(output) = observer
                        .outputs
                        .iter_mut()
                        .find(|output| output.matches(&source, &channel))
                    {
                        let _ = output.finish_read(*result);
                        sync_observation_error(observer, card);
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
                let mut retried = false;
                for output in &mut observer.outputs {
                    if output.failed {
                        output.failed = false;
                        retried = true;
                    }
                }
                if observer.history_error.is_some()
                    && !card.history_unavailable
                    && observer.reading_epoch.is_none()
                {
                    app.request_agent_history(&key, observer, card);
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
        result: Result<SubscribeResult<StateEvent>, CallError>,
    ) {
        let baseline = match result {
            Ok(baseline) => baseline,
            Err(error) => {
                self.edit_agent_card(&key, |_, observer, card| {
                    observer.pending_baseline = None;
                    card.history_unavailable = is_session_unavailable(&error);
                    observer.history_error = Some(error.to_string());
                    sync_observation_error(observer, card);
                });
                return;
            }
        };
        let mut before_epoch = None;
        self.edit_agent_card(&key, |_, observer, card| {
            before_epoch = Some(observer.history_epoch);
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
            let unchanged = before_epoch == Some(observer.history_epoch);
            let recovery = observer.history_error.is_some()
                && !card.history_unavailable
                && (unchanged || observer.reading_epoch.is_none());
            let initial = observer.history_epoch == 0
                && (card.historical || active_for_card(&key, card) || !positions.is_empty());
            let refresh = unchanged
                && observer.history_epoch > 0
                && observer.synced_epoch < observer.history_epoch
                && observer.reading_epoch.is_none()
                && card.history_end().is_some()
                && (card.outcome().is_none() || !positions.is_empty());
            if recovery || initial || refresh {
                app.request_agent_history(&key, observer, card);
            }
            if observer.history_error.is_some() && card.history_end().is_none() {
                observer.history_error = None;
                card.history_unavailable = false;
                sync_observation_error(observer, card);
            }
            apply_or_stash_baseline(observer, card, positions);
            app.sync_agent_card(&key, observer, card, false);
        });
    }
}

pub(super) fn apply_or_stash_baseline(
    observer: &mut Observer,
    card: &AgentCard,
    positions: Vec<OutputPosition>,
) {
    let eligible: Vec<_> = positions
        .into_iter()
        .filter(|position| eligible_baseline_position(observer, card, position))
        .collect();
    if observer.synced_epoch < observer.history_epoch {
        if observer.reading_epoch.is_none() {
            observer.pending_baseline = None;
            return;
        }
        if eligible.is_empty() {
            if observer
                .pending_baseline
                .as_ref()
                .is_some_and(|(epoch, _)| *epoch != observer.history_epoch)
            {
                observer.pending_baseline = None;
            }
            return;
        }
        match &mut observer.pending_baseline {
            Some((epoch, existing)) if *epoch == observer.history_epoch => {
                for pos in eligible {
                    if let Some(current) = existing
                        .iter_mut()
                        .find(|cur| cur.source == pos.source && cur.channel == pos.channel)
                    {
                        current.end = current.end.max(pos.end);
                    } else {
                        existing.push(pos);
                    }
                }
            }
            slot => *slot = Some((observer.history_epoch, eligible)),
        }
    } else {
        apply_baseline_positions(observer, card, eligible);
    }
}

fn install_history_window(
    key: &DelegationKey,
    observer: &mut Observer,
    card: &mut AgentCard,
    window: &HistoryWindow,
    through: &TurnId,
    latest_epoch: bool,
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
            if !observer.finished_turns.contains(turn) {
                observer.finished_turns.push(turn.clone());
            }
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
                    || out.reading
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
                && !observer.finished_turns.contains(&source.turn.turn_id)
            {
                observer.finished_turns.push(source.turn.turn_id.clone());
            }
        }
    }
    if !finished.is_empty() {
        card.transcript.settle_turns_streams(&finished);
    }
    if latest_epoch {
        observer.history_error = None;
        card.history_unavailable = false;
    }
    sync_observation_error(observer, card);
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
