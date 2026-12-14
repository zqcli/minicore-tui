//! Native child observation without terminal navigation or a second execution owner.

mod history;
mod observer;
mod output;

use std::collections::{HashMap, VecDeque};

use minicore_host::OutputBuffer;
use minicore_host_core::*;
use minicore_host_protocol::*;

use super::{
    App, Msg,
    resident::Sessions,
    tasks::{self, OutputRead},
};
use crate::history::{HistoryError, HistoryWindow};
use crate::transcript::Block;
use crate::transcript::agent_card::{self, AgentCard, DelegationKey};

#[cfg(test)]
pub(super) use history::preview_history;

const PENDING_CARDS: usize = 32;

#[derive(Default)]
pub(crate) struct Cards {
    pub(super) observers: HashMap<DelegationKey, Observer>,
    pub(super) pending: VecDeque<DelegationKey>,
    pub(super) location: Option<(SessionRef, ToolCallRef)>,
}

impl Cards {
    /// Root-scoped cards outside `root`'s own transcript, including cards
    /// attached to a resident child or still pending attachment. The caller
    /// already reads cards attached to `root`'s transcript directly.
    pub(crate) fn cards_for_root<'a>(
        &'a self,
        root: SessionRef,
        resident: &'a Sessions,
    ) -> impl Iterator<Item = &'a AgentCard> + 'a {
        let root_epoch = resident.find(&root).map(|session| session.epoch);
        self.observers
            .values()
            .filter(move |observer| {
                observer
                    .location
                    .as_ref()
                    .is_none_or(|(epoch, _)| Some(*epoch) != root_epoch)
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

pub(super) struct Observer {
    pub(super) activity: CardActivity,
    pub(super) location: Option<(u64, ToolCallRef)>,
    pub(super) card: Option<Box<AgentCard>>,
    pub(super) outputs: Vec<Output>,
    pub(super) closed: Vec<(OutputSource, String)>,
    pub(super) history_reading: bool,
    pub(super) history_loaded: bool,
    pub(super) history_due: bool,
    // One native response watermark per Turn survives preview body clipping.
    pub(super) model_floor: HashMap<TurnId, u64>,
    pub(super) turn_revisions: HashMap<TurnId, (Option<LoadId>, u64)>,
    pub(super) tool_revisions: HashMap<ToolCallRef, (Option<LoadId>, u64)>,
    pub(super) finished_turns: Vec<TurnId>,
}

impl Observer {
    fn new(card: AgentCard) -> Self {
        Self {
            activity: CardActivity {
                root: card
                    .association
                    .root
                    .as_ref()
                    .unwrap_or(&card.association.parent)
                    .clone(),
                observed: card.state.as_ref().map(|state| state.data.status),
                fallback: card.live_status(),
                unavailable: card.history_unavailable,
            },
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
        }
    }
}

/// A render-wake hint kept in step with the observer's card, so the timer
/// check never has to find an attached card in the historical transcript.
pub(super) struct CardActivity {
    pub(super) root: SessionRef,
    pub(super) observed: Option<SessionStatus>,
    pub(super) fallback: Option<SessionStatus>,
    pub(super) unavailable: bool,
}

pub(super) struct Output {
    pub(super) buffer: OutputBuffer,
    pub(super) channel: String,
    pub(super) rendered: u64,
    pub(super) reading: bool,
    pub(super) failed: bool,
}

pub enum Read {
    Baseline(u64, Result<SubscribeResult<StateEvent>, CallError>),
    History {
        through: TurnId,
        result: Result<HistoryWindow, HistoryError>,
    },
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

pub(super) fn agent_card<'a>(
    resident: &'a Sessions,
    observer: &'a Observer,
) -> Option<&'a AgentCard> {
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

impl App {
    fn catalog_agent_identity(&self, child: &SessionRef) -> (Option<String>, Option<String>) {
        let agent = self
            .catalog
            .agents
            .iter()
            .find(|agent| agent.id == child.agent_id);
        let name = agent
            .map(|agent| agent.name.clone())
            .filter(|name| !name.is_empty());
        let role = self
            .session_summary(child)
            .map(|session| session.role.clone())
            .filter(|role| !role.is_empty())
            .or_else(|| {
                agent
                    .map(|agent| agent.role.clone())
                    .filter(|role| !role.is_empty())
            });
        (name, role)
    }

    pub(super) fn refresh_agent_names(&mut self) {
        let changed: Vec<_> = self
            .agent_cards
            .observers
            .iter()
            .filter_map(|(key, observer)| {
                let card = agent_card(&self.resident, observer)?;
                let (name, role) = self.catalog_agent_identity(&key.child);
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
                if card.outcome().is_none()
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
        self.agent_cards.location = Some((parent, origin));
        self.resolve_agent_location();
    }

    pub(super) fn resolve_agent_location(&mut self) {
        if self.nav.loading_session {
            return;
        }
        let Some((target, origin)) = self.agent_cards.location.clone() else {
            return;
        };
        let Some(session) = self.resident.current() else {
            self.agent_cards.location = None;
            return;
        };
        if session.address() != target {
            self.agent_cards.location = None;
            return;
        }
        if let Some(block) = session.transcript.blocks().iter().position(
            |block| matches!(block, Block::Tool(call) if call.key.call_ref() == Some(&origin)),
        ) {
            self.view.scroll = super::Scroll::Anchor { block, offset: 0 };
            self.view.selection = None;
            self.agent_cards.location = None;
        } else if !session.loading_older {
            if session
                .history
                .as_ref()
                .is_some_and(HistoryWindow::has_more)
            {
                self.load_older();
            } else {
                self.agent_cards.location = None;
                self.notice(
                    super::NoticeLevel::Info,
                    "The original Agent card is unavailable in this Session's retained history",
                );
            }
        }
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
            incarnation: self.host.client.initial_info().host_incarnation.clone(),
            child: association.child.clone(),
            task_message_id: association.task_message_id.clone(),
        };
        if !self.agent_cards.observers.contains_key(&key) {
            if let Some(tb) = self.tasks_sidebar_mut().filter(|tb| &tb.root == root) {
                let rank = tb.ranks.len();
                tb.ranks
                    .entry(key.child.session_id.to_string())
                    .or_insert(rank);
            }
            let mut card = AgentCard::new(key.incarnation.clone(), association.clone());
            if let Some(snapshot) = self.nav.pending_states.get(&key.child)
                && let Some(current) = &snapshot.data.delegation
                && current.task_message_id == key.task_message_id
                && current.parent == association.parent
            {
                card.merge(current);
                card.state = Some(snapshot.clone());
            }
            self.agent_cards
                .observers
                .insert(key.clone(), Observer::new(card));
            if direct_epoch.is_some() {
                self.agent_cards.pending.push_back(key.clone());
            }
            let client = self.host.client.clone();
            let target = key.child.clone();
            let read_key = key.clone();
            self.spawn_msg(async move {
                let result = tasks::native_session_subscription(&client, target)
                    .await
                    .map(|subscription| subscription.result().clone());
                Msg::AgentCardRead(read_key, Box::new(Read::Baseline(epoch, result)))
            });
        }
        // The child may be gone (a released temporary Agent/Session) or its
        // invocation record may arrive on an earlier history page; backfill
        // task and fallback agent name whenever the origin arguments appear.
        let (catalog_name, catalog_role) = self.catalog_agent_identity(&key.child);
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
            let was_complete = card.outcome().is_some();
            let had_endpoint = card.association.terminal_turn_id.is_some();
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
            if card.outcome().is_some()
                && (!observer.history_loaded
                    || !was_complete
                    || (!had_endpoint && card.association.terminal_turn_id.is_some()))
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
        let mut fallback = None;
        for (key, observer) in &self.agent_cards.observers {
            if key.child.agent_id != source.session.agent_id
                || key.child.session_id != source.session.session_id
            {
                continue;
            }
            let Some(card) = agent_card(&self.resident, observer) else {
                continue;
            };
            if card
                .turn
                .as_ref()
                .is_some_and(|(turn, _)| turn.turn_id == source.turn_id)
            {
                return Some(key.clone());
            }
            if card.contains_turn(source) {
                if card.outcome().is_none() {
                    return Some(key.clone());
                }
                fallback.get_or_insert_with(|| key.clone());
            }
        }
        fallback
    }

    pub(super) fn edit_agent_card(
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
        let root = card
            .association
            .root
            .as_ref()
            .unwrap_or(&card.association.parent);
        if observer.activity.root != *root {
            observer.activity.root.clone_from(root);
        }
        observer.activity.observed = card.state.as_ref().map(|state| state.data.status);
        observer.activity.fallback = card.live_status();
        observer.activity.unavailable = card.history_unavailable;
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

    pub(super) fn evict_idle_sessions(&mut self, keep: &[&SessionRef], limit: usize) {
        let before = self.resident.len();
        self.resident.evict_idle_except(keep, limit);
        if self.resident.len() != before {
            self.retire_agent_observers();
        }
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
