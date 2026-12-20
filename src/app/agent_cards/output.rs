//! Bounded output pumping and streaming preview helpers for delegated agent cards.

pub(super) use crate::app::control::{output_turn, tool_ref};
use minicore_host_core::*;
use minicore_host_protocol::*;

use super::{Observer, OutputChannel, Read, sync_observation_error};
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
            let turn_id = &output_turn(source).turn_id;
            let is_model = matches!(source, OutputSource::Model { .. });
            let orphaned_tool = matches!(
                source,
                OutputSource::Toolcall { source }
                    if output.fixed_final && card.transcript.find_tool(&tool_ref(source)).is_none()
            );
            if retired_model(observer.model_floor.get(turn_id), source)
                || orphaned_tool
                || (is_model
                    && (canonical(card, source) || observer.finished_turns.contains(turn_id)))
                || (!is_model
                    && !output.fixed_final
                    && canonical(card, source)
                    && !tool_preserved(card, source))
            {
                continue;
            }
            let start = output.buffer.start();
            let skipped_prefix = output.rendered < start;
            if skipped_prefix {
                output.rendered = start;
                card.truncated = true;
                if let OutputSource::Toolcall { source } = source
                    && let Some(call) = card.transcript.find_tool_mut(&tool_ref(source))
                {
                    call.truncated = true;
                }
            }
            let delta = output.unread_delta();
            if !delta.is_empty() {
                match source {
                    OutputSource::Model { source } => {
                        let response = RequestKey::response(
                            source.turn.turn_id.clone(),
                            source.response_index,
                        );
                        if observer.finished_turns.contains(&source.turn.turn_id)
                            || retired_model(
                                observer.model_floor.get(&source.turn.turn_id),
                                output.buffer.source(),
                            )
                            || card.transcript.has_canonical_response(&response)
                        {
                            continue;
                        }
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
                        output.rendered = output.buffer.end();
                    }
                    OutputSource::Toolcall { source } => {
                        if let Some(call) = card.transcript.find_tool_mut(&tool_ref(source)) {
                            let text = agent_card::tail(delta, PREVIEW_BYTES);
                            let truncated = skipped_prefix || text.len() < delta.len();
                            call.push_output(text);
                            if truncated {
                                call.truncated = true;
                                card.truncated = true;
                            }
                            output.rendered = output.buffer.end();
                        }
                    }
                }
            }
            output.buffer.retain_tail(PREVIEW_BYTES);
            if let Some(request) = output.next_read(OUTPUT_PAGE_BYTES) {
                let source = output.buffer.source().clone();
                let client = self.host.client.session(&key.child.session_id);
                let observer_id = observer.id;
                let key = key.clone();
                self.spawn_msg(async move {
                    let channel = request.channel.clone();
                    let result = tasks::output(&client, &source, request).await;
                    Msg::AgentCardRead(
                        key,
                        Box::new(Read::Output {
                            observer_id,
                            source,
                            channel,
                            result: Box::new(result),
                        }),
                    )
                });
            }
        }
        retire_agent_outputs(observer, card);
    }
}

pub(super) fn retire_agent_outputs(observer: &mut Observer, card: &mut AgentCard) {
    observer.outputs.retain(|output| {
        let source = output.buffer.source();
        let turn_id = &output_turn(source).turn_id;
        let is_model = matches!(source, OutputSource::Model { .. });
        let is_retired = retired_model(observer.model_floor.get(turn_id), source);
        let orphaned_tool = matches!(
            source,
            OutputSource::Toolcall { source }
                if output.fixed_final && card.transcript.find_tool(&tool_ref(source)).is_none()
        );
        let is_canonical = if is_model {
            canonical(card, source)
        } else {
            !output.fixed_final && canonical(card, source) && !tool_preserved(card, source)
        };
        let retain_failed_tool = matches!(
            source,
            OutputSource::Toolcall { source }
                if output.failed
                    && output.rendered > 0
                    && card.transcript.find_tool(&tool_ref(source)).is_some()
        );
        let settled_tail = (output.fixed_final || output.buffer.is_complete())
            && output.buffer.next_read(OUTPUT_PAGE_BYTES).is_none()
            && output.rendered == output.buffer.end();
        let turn_done = observer.finished_turns.contains(turn_id)
            && (is_model
                || (!output.fixed_final && output.buffer.next_read(OUTPUT_PAGE_BYTES).is_none()));
        let finished = is_canonical
            || is_retired
            || orphaned_tool
            || (!output.failed && settled_tail)
            || (output.failed && card.outcome().is_some() && !retain_failed_tool)
            || (!retain_failed_tool && turn_done);
        if finished && !output.reading {
            if !output.failed || orphaned_tool {
                observer
                    .closed
                    .push((source.clone(), output.channel.clone()));
            }
            false
        } else {
            true
        }
    });
    if observer.closed.len() > 64 {
        observer.closed.drain(..observer.closed.len() - 64);
    }
    sync_observation_error(observer, card);
}

pub(super) fn reset_model_output(
    observer: &mut Observer,
    card: &mut AgentCard,
    source: &ModelOutputIdentity,
    output_source: &OutputSource,
    channel: &str,
) {
    let response = RequestKey::response(source.turn.turn_id.clone(), source.response_index);
    if closed(observer, output_source, channel) || card.transcript.has_committed_response(&response)
    {
        return;
    }
    if !OutputChannel::restart(&mut observer.outputs, output_source, channel) {
        return;
    }
    observer
        .closed
        .retain(|(closed, name)| !(closed == output_source && name == channel));
    if let Block::Assistant {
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
    let live_turns: Vec<_> = baseline
        .initial_states
        .iter()
        .filter_map(|state| match state {
            StateEvent::Turn { source, data } if data.state != TurnState::Finished => Some(source),
            _ => None,
        })
        .collect();
    let live_tools: Vec<_> = baseline
        .initial_states
        .iter()
        .filter_map(|state| match state {
            StateEvent::Toolcall { source, data } if data.state != ToolCallState::Finished => {
                Some(source)
            }
            _ => None,
        })
        .collect();
    baseline
        .output_positions
        .iter()
        .filter(|position| match &position.source {
            OutputSource::Model { source } => live_turns.contains(&&source.turn),
            OutputSource::Toolcall { source } => live_tools.contains(&source),
        })
        .cloned()
        .collect()
}

pub(super) fn eligible_baseline_position(
    observer: &Observer,
    card: &AgentCard,
    position: &OutputPosition,
) -> bool {
    let exists = observer
        .outputs
        .iter()
        .any(|output| output.matches(&position.source, &position.channel));
    if !card.contains_turn(output_turn(&position.source))
        || closed(observer, &position.source, &position.channel)
        || (canonical(card, &position.source)
            && !(exists && tool_preserved(card, &position.source)))
        || (position.end == 0 && !exists)
    {
        return false;
    }
    match &position.source {
        OutputSource::Model { source } => {
            let request = RequestKey::response(source.turn.turn_id.clone(), source.response_index);
            !card.transcript.has_committed_response(&request)
        }
        OutputSource::Toolcall { source } => {
            let tool = tool_ref(source);
            card.transcript.find_tool(&tool).is_some()
                || !tool_known_finished(observer, &tool, &source.turn.load_id)
        }
    }
}

pub(super) fn advance_model_floor(observer: &mut Observer, turn: &TurnId, floor: u64) {
    let current = observer.model_floor.entry(turn.clone()).or_default();
    *current = (*current).max(floor);
}

pub(super) fn retired_model(floor: Option<&u64>, source: &OutputSource) -> bool {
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

pub(super) fn tool_known_finished(
    observer: &Observer,
    tool: &ToolCallRef,
    load: &Option<LoadId>,
) -> bool {
    observer.finished_turns.contains(&tool.turn_id)
        || observer
            .tool_revisions
            .get(tool)
            .is_some_and(|(known, _, finished)| known == load && *finished)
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
    if closed(observer, &source, channel) {
        return;
    }
    let exists = observer
        .outputs
        .iter()
        .any(|output| output.matches(&source, channel));
    if canonical(card, &source) && !(exists && tool_preserved(card, &source)) {
        return;
    }
    if !exists {
        match &source {
            OutputSource::Model { source } => {
                let response =
                    RequestKey::response(source.turn.turn_id.clone(), source.response_index);
                if card.transcript.has_committed_response(&response) {
                    return;
                }
            }
            OutputSource::Toolcall { source } => {
                let tool = tool_ref(source);
                if card.transcript.find_tool(&tool).is_none()
                    && tool_known_finished(observer, &tool, &source.turn.load_id)
                {
                    return;
                }
            }
        }
    }
    let output = output(observer, &source, channel);
    if output.failed {
        return;
    }
    if output.apply_event(event).is_err() {
        sync_observation_error(observer, card);
    }
}

pub(super) fn close_output(observer: &mut Observer, source: OutputSource) {
    observer.outputs.retain(|output| {
        if output.buffer.source() != &source {
            return true;
        }
        if !output.failed {
            observer
                .closed
                .push((source.clone(), output.channel.clone()));
        }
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

fn tool_preserved(card: &AgentCard, source: &OutputSource) -> bool {
    matches!(
        source,
        OutputSource::Toolcall { source }
            if card
                .transcript
                .find_tool(&tool_ref(source))
                .is_some_and(|call| !call.output.is_empty() && !call.is_output_from_result())
    )
}
