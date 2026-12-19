//! Projection of native Host state, accepted records, and exact output ranges.

mod catalog;
mod events;
mod output;
pub(super) use output::OutputChannel;
mod records;
#[cfg(test)]
mod tests;

use minicore_host_core::*;
use minicore_host_protocol::*;
#[cfg(test)]
use minicore_host_runtime::model::Usage;

#[cfg(test)]
use super::{App, tasks::OutputRead};
#[cfg(test)]
use crate::transcript::Block;
use crate::transcript::RequestKey;

pub(super) fn session_snapshot(source: SessionIdentity, data: SessionStateData) -> SessionSnapshot {
    SessionSnapshot {
        binding_revision: data.binding_revision,
        host_id: source.host_id,
        host_incarnation: source.host_incarnation,
        agent_id: source.agent_id,
        session_id: source.session_id,
        data,
    }
}

pub(super) fn tool_ref(source: &ToolCallIdentity) -> ToolCallRef {
    ToolCallRef {
        turn_id: source.turn.turn_id.clone(),
        tool_call_id: source.tool_call_id.clone(),
    }
}

pub(super) fn output_turn(source: &OutputSource) -> &TurnIdentity {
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
            ActivityEvent::ModelOutput { source, .. }
            | ActivityEvent::WebSearch { source, .. }
            | ActivityEvent::ModelFinished { source, .. },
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
