//! Projection of native Host state, accepted records, and exact output ranges.

mod catalog;
mod events;
mod output;
pub(super) use output::{OutputChannel, model_channel};
mod records;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};

use minicore_host_core::*;
use minicore_host_protocol::*;
#[cfg(test)]
use minicore_host_runtime::model::Usage;

#[cfg(test)]
use super::{App, tasks::OutputRead};
#[cfg(test)]
use crate::transcript::Block;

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

/// Collects terminal turns and tools present in one subscription baseline snapshot.
pub(super) fn baseline_terminal_sources(
    initial_states: &[StateEvent],
) -> (HashSet<TurnId>, HashSet<ToolCallRef>) {
    let mut finished_turns = HashSet::new();
    let mut finished_tools = HashSet::new();
    for state in initial_states {
        match state {
            StateEvent::Turn { source, data } if data.state == TurnState::Finished => {
                finished_turns.insert(source.turn_id.clone());
            }
            StateEvent::Toolcall { source, data } if data.state == ToolCallState::Finished => {
                finished_tools.insert(tool_ref(source));
            }
            _ => {}
        }
    }
    (finished_turns, finished_tools)
}

pub(super) fn record_turn_revision(
    revisions: &mut HashMap<TurnId, (Option<LoadId>, u64)>,
    source: &TurnIdentity,
    revision: u64,
) -> bool {
    if revisions
        .get(&source.turn_id)
        .is_some_and(|(load, old)| load == &source.load_id && *old >= revision)
    {
        return false;
    }
    revisions.insert(source.turn_id.clone(), (source.load_id.clone(), revision));
    true
}

pub(super) fn tool_known_finished(
    completed: &HashSet<TurnId>,
    tool_revisions: &HashMap<ToolCallRef, (Option<LoadId>, u64, bool)>,
    tool: &ToolCallRef,
) -> bool {
    completed.contains(&tool.turn_id)
        || tool_revisions
            .get(tool)
            .is_some_and(|(_, _, finished)| *finished)
}

/// Records a tool revision and keeps `finished` monotonic within one `load_id`.
/// Returns `true` when `revision` is strictly newer or belongs to a new load.
pub(super) fn record_tool_revision(
    revisions: &mut HashMap<ToolCallRef, (Option<LoadId>, u64, bool)>,
    tool: &ToolCallRef,
    load_id: Option<LoadId>,
    revision: u64,
    finished: bool,
) -> bool {
    match revisions.get_mut(tool) {
        Some((known_load, known_revision, known_finished)) if *known_load == load_id => {
            *known_finished |= finished;
            if revision > *known_revision {
                *known_revision = revision;
                true
            } else {
                false
            }
        }
        _ => {
            revisions.insert(tool.clone(), (load_id, revision, finished));
            true
        }
    }
}

pub(super) fn mark_tool_finished(
    revisions: &mut HashMap<ToolCallRef, (Option<LoadId>, u64, bool)>,
    tool: &ToolCallRef,
    load_id: Option<&LoadId>,
) {
    record_tool_revision(revisions, tool, load_id.cloned(), 0, true);
}
