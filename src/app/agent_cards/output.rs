//! Bounded output pumping and streaming preview helpers for delegated agent cards.

pub(super) use crate::app::control::{output_turn, tool_ref};
use minicore_host_core::*;
use minicore_host_protocol::*;

use super::{Observer, OutputChannel, Read};
use crate::app::{App, Msg, tasks};
use crate::transcript::agent_card::{self, AgentCard, DelegationKey, PREVIEW_BYTES};
use crate::transcript::{Block, RequestKey, ToolCall};

const OUTPUT_PAGE_BYTES: u64 = 16 * 1024;

impl App {
    pub(super) fn advance_agent_outputs(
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
            let start = output.buffer.start();
            if output.rendered < start {
                output.rendered = start;
                card.truncated = true;
            }
            let delta = output.unread_delta();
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
            if let Some(request) = output.next_read(OUTPUT_PAGE_BYTES) {
                let source = output.buffer.source().clone();
                let client = self.host.client.session(&key.child.session_id);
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
                || (output.failed && card.outcome().is_some())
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
}

pub(super) fn mark_streaming_partial(card: &mut AgentCard, turn_id: &TurnId) {
    for index in 0..card.transcript.len() {
        if matches!(
            &card.transcript.blocks()[index],
            Block::Assistant { key, streaming: true, .. } if key.turn_id() == Some(turn_id)
        ) && let Some(Block::Assistant {
            streaming, partial, ..
        }) = card.transcript.block_mut(index)
        {
            *streaming = false;
            *partial = true;
        }
    }
}

pub(super) fn reset_model_output(
    observer: &mut Observer,
    card: &mut AgentCard,
    source: &ModelOutputIdentity,
    output_source: &OutputSource,
    channel: &str,
) {
    if !OutputChannel::restart(&mut observer.outputs, output_source, channel) {
        return;
    }
    observer
        .closed
        .retain(|(closed, name)| !(closed == output_source && name == channel));
    let response = RequestKey::response(source.turn.turn_id.clone(), source.response_index);
    if !card.transcript.has_canonical_response(&response)
        && let Block::Assistant {
            reasoning,
            text,
            streaming: true,
            ..
        } = card.transcript.assistant_mut(&response)
    {
        match channel {
            "text" => text.clear(),
            "reasoning" => reasoning.clear(),
            _ => {}
        }
    }
}

// Completed sources are recovered from positioned history, never replayed as
// fresh streaming blocks after their bounded preview has been discarded.
pub(super) fn live_positions(baseline: &SubscribeResult<StateEvent>) -> Vec<OutputPosition> {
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

pub(super) fn advance_model_floor(observer: &mut Observer, turn: &TurnId, floor: u64) {
    let current = observer.model_floor.entry(turn.clone()).or_default();
    *current = (*current).max(floor);
}

fn retired_model(floor: Option<&u64>, source: &OutputSource) -> bool {
    matches!(source, OutputSource::Model { source }
        if floor.is_some_and(|floor| source.response_index < *floor))
}

pub(super) fn closed(observer: &Observer, source: &OutputSource, channel: &str) -> bool {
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

pub(super) fn ensure_tool<'a>(
    card: &'a mut AgentCard,
    key: &ToolCallRef,
    name: &str,
) -> &'a mut ToolCall {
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

pub(super) fn output<'a>(
    observer: &'a mut Observer,
    source: &OutputSource,
    channel: &str,
) -> &'a mut OutputChannel {
    let at = OutputChannel::get_or_insert(&mut observer.outputs, source, channel);
    &mut observer.outputs[at]
}

pub(super) fn observe_output(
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
    if let Err(error) = output.apply_event(event) {
        card.observation_error = Some(error);
    }
}

pub(super) fn close_output(observer: &mut Observer, source: OutputSource) {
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

pub(super) fn canonical(card: &AgentCard, source: &OutputSource) -> bool {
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
