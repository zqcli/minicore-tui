//! A bounded view of actual delegated Session activity.

use minicore_host_core::{DelegationAssociation, SessionSnapshot, TurnStateData};
use minicore_host_protocol::{
    HostIncarnation, MessageId, SessionRef, SessionStatus, ToolCallRef, TurnId, TurnIdentity,
    TurnOutcome,
};

use super::Transcript;

pub const PREVIEW_BYTES: usize = 8 * 1024;
pub const PREVIEW_BLOCKS: usize = 24;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct DelegationKey {
    pub incarnation: HostIncarnation,
    pub child: SessionRef,
    pub task_message_id: MessageId,
}

#[derive(Clone, Debug)]
pub struct AgentCard {
    pub key: DelegationKey,
    pub association: DelegationAssociation,
    pub agent_name: Option<String>,
    pub role_name: Option<String>,
    pub task: String,
    pub state: Option<SessionSnapshot>,
    pub turn: Option<(TurnIdentity, TurnStateData)>,
    pub transcript: Transcript,
    pub history_unavailable: bool,
    pub observation_error: Option<String>,
    pub truncated: bool,
    pub historical: bool,
    /// The settled result notification delivered to the parent, once it is
    /// in the parent's transcript; the card shows it instead of a second card.
    pub result: Option<String>,
    /// What the parent did with this child after starting it.
    pub parent: ParentActions,
}

/// The parent's later calls about one child, drawn in its card.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ParentActions {
    pub sends: usize,
    pub inspections: usize,
    pub changes: usize,
    pub waits: usize,
    pub waited: std::time::Duration,
    pub waiting: bool,
}

impl AgentCard {
    pub fn new(incarnation: HostIncarnation, association: DelegationAssociation) -> Self {
        Self {
            key: DelegationKey {
                incarnation,
                child: association.child.clone(),
                task_message_id: association.task_message_id.clone(),
            },
            association,
            agent_name: None,
            role_name: None,
            task: String::new(),
            state: None,
            turn: None,
            transcript: Transcript::default(),
            history_unavailable: false,
            observation_error: None,
            truncated: false,
            historical: false,
            result: None,
            parent: ParentActions::default(),
        }
    }

    pub fn origin(&self) -> &ToolCallRef {
        &self.association.origin
    }

    pub fn merge(&mut self, newer: &DelegationAssociation) {
        if self.association.root.is_none() {
            self.association.root.clone_from(&newer.root);
        }
        if self.association.name.is_none() {
            self.association.name.clone_from(&newer.name);
        }
        if self.association.outcome.is_none() || newer.terminal_turn_id.is_some() {
            self.association.outcome = newer.outcome;
        }
        if newer.terminal_turn_id.is_some() {
            self.association
                .terminal_turn_id
                .clone_from(&newer.terminal_turn_id);
        }
    }

    /// Bound each preview by a settled endpoint or a Turn actually observed for this task.
    pub fn history_end(&self) -> Option<&TurnId> {
        self.association.terminal_turn_id.as_ref().or_else(|| {
            let state = self.state.as_ref()?;
            let delegation = state.data.delegation.as_ref()?;
            let (turn, _) = self.turn.as_ref()?;
            (delegation.task_message_id == self.key.task_message_id
                && state.data.active_turn_id.as_ref() == Some(&turn.turn_id))
            .then_some(&turn.turn_id)
        })
    }

    pub fn contains_turn(&self, source: &TurnIdentity) -> bool {
        if source.session.host_incarnation != self.key.incarnation
            || source.session.agent_id != self.key.child.agent_id
            || source.session.session_id != self.key.child.session_id
        {
            return false;
        }
        let load_ok = self.state.as_ref().is_none_or(|state| {
            state.data.active_turn_id.as_ref() != Some(&source.turn_id)
                || source.load_id.is_none()
                || state.data.load_id == source.load_id
        });
        if !load_ok {
            return false;
        }
        if self
            .turn
            .as_ref()
            .is_some_and(|(turn, _)| turn.turn_id == source.turn_id)
            || self.association.terminal_turn_id.as_ref() == Some(&source.turn_id)
        {
            return true;
        }
        if let Some(delegation) = self
            .state
            .as_ref()
            .and_then(|state| state.data.delegation.as_deref())
        {
            return delegation.task_message_id == self.key.task_message_id
                && self.state.as_ref().is_some_and(|state| {
                    state.data.active_turn_id.as_ref() == Some(&source.turn_id)
                });
        }
        false
    }

    pub fn outcome(&self) -> Option<TurnOutcome> {
        self.association.outcome
    }

    /// Authoritative unified lifecycle status for this delegated child Session,
    /// returning `None` when the child Session was released/evicted or is unavailable.
    pub fn live_status(&self) -> Option<SessionStatus> {
        if self.history_unavailable {
            return None;
        }
        if let Some(state) = &self.state {
            return Some(state.data.status);
        }
        if self.outcome().is_some() {
            return Some(SessionStatus::Idle);
        }
        if self.historical {
            return None;
        }
        Some(SessionStatus::Running)
    }

    /// Orthogonal outcome of the child Session's most recently settled Turn.
    pub fn last_outcome(&self) -> Option<TurnOutcome> {
        self.state
            .as_ref()
            .and_then(|state| state.data.last_outcome)
            .or_else(|| self.outcome())
    }

    pub fn fault(&self) -> Option<&str> {
        self.turn
            .as_ref()
            .and_then(|(_, turn)| turn.fault.as_ref())
            .map(|fault| fault.message())
    }

    pub fn trim(&mut self) {
        self.truncated |= self.transcript.retain_recent(PREVIEW_BLOCKS);
    }
}

pub fn head(text: &str, bytes: usize) -> &str {
    let mut end = bytes.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

pub fn tail(text: &str, bytes: usize) -> &str {
    let mut start = text.len().saturating_sub(bytes);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    &text[start..]
}

pub fn append(target: &mut String, delta: &str) -> bool {
    let dropped = target.len() + delta.len() > PREVIEW_BYTES;
    if delta.len() >= PREVIEW_BYTES {
        target.clear();
        target.push_str(tail(delta, PREVIEW_BYTES));
    } else {
        let keep = PREVIEW_BYTES - delta.len();
        let retained = tail(target, keep).len();
        target.drain(..target.len() - retained);
        target.push_str(delta);
    }
    dropped
}
