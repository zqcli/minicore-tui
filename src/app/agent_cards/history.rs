//! History preview pagination and baseline/read result installation for delegated agent cards.

use minicore_host::SessionClient;
use minicore_host_core::*;
use minicore_host_protocol::*;

use super::output::{advance_model_floor, canonical, closed, live_positions, output, output_turn};
use super::{Observer, Read};
use crate::app::{App, Msg, tasks::OutputRead};
use crate::history::{HistoryError, HistoryWindow};
use crate::transcript::agent_card::{self, AgentCard, DelegationKey};

impl App {
    pub(super) fn read_agent_history(
        &self,
        key: &DelegationKey,
        observer: &mut Observer,
        card: &AgentCard,
    ) {
        if observer.history_reading {
            observer.history_due = true;
            return;
        }
        observer.history_loaded = true;
        // Legacy completed tasks without an endpoint must not borrow a later task's history.
        let Some(through) = card.history_end().cloned() else {
            return;
        };
        observer.history_reading = true;
        let client = self.host.client.session(key.child.clone());
        let key = key.clone();
        let task_message_id = key.task_message_id.clone();
        self.spawn_msg(async move {
            let result = preview_history(&client, &task_message_id, &through).await;
            Msg::AgentCardRead(key, Box::new(Read::History { through, result }))
        });
    }

    pub(in crate::app) fn agent_card_read(&mut self, key: DelegationKey, read: Read) {
        if !self.agent_cards.observers.contains_key(&key) {
            return;
        }
        if let Read::Baseline(epoch, result) = read {
            if self.resident.get(epoch).is_none() {
                return;
            }
            self.agent_baseline(key, result);
            return;
        }
        self.edit_agent_card(&key, |app, observer, card| {
            match read {
                Read::Baseline(..) => unreachable!("baseline handled above"),
                Read::History { through, result } => {
                    observer.history_reading = false;
                    if card.history_end() != Some(&through) {
                        observer.history_due = false;
                        app.read_agent_history(&key, observer, card);
                        return;
                    }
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
                                    advance_model_floor(observer, turn, response.saturating_add(1));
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
                            card.history_unavailable = matches!(
                                &error,
                                HistoryError::Host(call) if is_session_unavailable(call)
                            );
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
                    if let Some(output) = observer.outputs.iter_mut().find(|output| {
                        output.buffer.source() == &source && output.channel == channel
                    }) {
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
            app.sync_agent_card(&key, observer, card, true);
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
                    card.history_unavailable = is_session_unavailable(&error);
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
            app.sync_agent_card(&key, observer, card, false);
        });
    }
}

fn is_session_unavailable(error: &CallError) -> bool {
    matches!(
        error,
        CallError::Business(fault)
            if matches!(
                fault.kind(),
                Some(FaultKind::AgentSessionNotFound | FaultKind::HostAgentNotFound)
            )
    )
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
