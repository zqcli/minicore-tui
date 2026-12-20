//! Host-level state events, subscription baselines, snapshot application, and
//! catalog lifecycle projection.

use std::collections::{HashMap, HashSet};

use minicore_host_core::*;
use minicore_host_protocol::*;

use super::{baseline_terminal_sources, session_snapshot, tool_ref};
use crate::app::{App, NoticeLevel, Overlay, Scroll, ops::compaction_key, session};
use crate::transcript::RequestKey;

impl App {
    pub(in crate::app) fn observe_delegation_origin(
        &mut self,
        child: &SessionRef,
        parent: Option<&SessionRef>,
        root: Option<&SessionRef>,
        trigger_catalog_refresh: bool,
    ) -> bool {
        let (_, became_delegated) = self.catalog.note_delegation(child, parent, root);
        if became_delegated {
            self.sync_sessions_catalog();
            if trigger_catalog_refresh {
                self.refresh_catalogs();
            }
        }
        if let Some(epoch) = self.resident.find_exact_mut(child).and_then(|session| {
            crate::app::state::merge_delegation_origin(
                &mut session.info.delegated_by,
                &mut session.info.delegation_root,
                parent,
                root,
            )
            .then_some(session.epoch)
        }) {
            self.refresh_session_info_for(epoch);
        }
        became_delegated
    }

    pub(in crate::app) fn install_info(
        &mut self,
        epoch: u64,
        generation: u64,
        controller: ControllerRevision,
        mut info: SessionInfo,
    ) {
        let session = self.session_mut(epoch);
        if info.id == session.info.id && info.binding_revision > session.binding_revision() {
            self.refresh_control_for(epoch);
            return;
        }
        if info.id == session.info.id
            && info.binding_revision == session.binding_revision()
            && info.agent_id == session.info.agent_id
            && info.config_revision >= session.info.config_revision
        {
            let workspace_changed = session.info.config.workspace != info.config.workspace;
            if generation == session.info_generation
                && controller == session.state.data.controller_revision
            {
                session.sync_reconcile(info.pending_reconcile_operation_id.clone());
            } else {
                info.pending_reconcile_operation_id
                    .clone_from(&session.info.pending_reconcile_operation_id);
            }
            crate::app::state::merge_delegation_origin(
                &mut info.delegated_by,
                &mut info.delegation_root,
                session.info.delegated_by.as_ref(),
                session.info.delegation_root.as_ref(),
            );
            session.info = info;
            if workspace_changed {
                session.branch = None;
                session.transcript.bump_first();
            }
            let new_workspace = session
                .info
                .config
                .workspace
                .as_ref()
                .map(|ws| std::path::PathBuf::from(&ws.path));
            if workspace_changed || (session.workspace_gate.due && !session.workspace_gate.loading)
            {
                session.workspace_gate.clear();
                self.refresh_workspace_for(epoch);
            }
            if workspace_changed
                && self.resident.is_current(epoch)
                && let Some(path) = new_workspace
            {
                self.nav.workspace = path;
            }
        }
    }
    pub(in crate::app) fn install_catalog_bindings(&mut self, mut agents: Vec<AgentSummary>) {
        let mut known: HashMap<_, _> = self
            .catalog
            .sessions()
            .map(|row| (row.id.clone(), row.binding_revision))
            .collect();
        for state in self
            .nav
            .pending_states
            .values()
            .chain(self.resident.iter().map(|s| &s.state))
        {
            let revision = known.entry(state.session_id.clone()).or_default();
            *revision = (*revision).max(state.binding_revision);
        }
        for agent in &mut agents {
            agent.sessions.retain(|row| {
                if known
                    .get(&row.id)
                    .is_some_and(|&rev| rev > row.binding_revision)
                {
                    return false;
                }
                if row.binding_revision > 0
                    && (known.get(&row.id) != Some(&row.binding_revision)
                        || self
                            .resident
                            .find(&crate::app::overlay::session_target(row))
                            .is_some_and(|s| s.binding_revision() < row.binding_revision))
                {
                    self.observe_binding(
                        &crate::app::overlay::session_target(row),
                        row.binding_revision,
                    );
                }
                true
            });
        }
        self.catalog.agents = agents;
        self.reconcile_inbox_confirmation();
    }
    fn on_membership(&mut self, event: SessionMembershipChanged) {
        let initial = self.host.client.initial_info();
        if initial.host_id != event.host_id || initial.host_incarnation != event.host_incarnation {
            return;
        }
        let agent_id = match event.change {
            SessionMembershipChangeKind::Entered { .. } => event.agent_id,
            SessionMembershipChangeKind::Left { to_agent_id } => to_agent_id,
        };
        let target = SessionRef {
            agent_id,
            session_id: event.session_id,
        };
        if self
            .target_revision(&target)
            .is_some_and(|rev| rev > event.binding_revision)
        {
            return;
        }
        self.observe_binding(&target, event.binding_revision);
        if let Some(mut row) = self.catalog.agents.iter_mut().find_map(|agent| {
            let i = agent.sessions.iter().position(|row| {
                row.id == target.session_id && row.binding_revision < event.binding_revision
            })?;
            Some(agent.sessions.remove(i))
        }) && let Some(agent) = self
            .catalog
            .agents
            .iter_mut()
            .find(|a| a.id == target.agent_id)
        {
            row.agent_id = target.agent_id;
            row.binding_revision = event.binding_revision;
            agent.sessions.push(row);
        }
        self.sync_sessions_catalog();
        self.refresh_catalogs();
    }
    pub(in crate::app) fn on_host_state(&mut self, event: StateEvent) {
        self.on_host_state_with(event, false);
    }

    pub(in crate::app) fn on_host_state_with(
        &mut self,
        event: StateEvent,
        deferred_delegated: bool,
    ) {
        match event {
            StateEvent::Membership(event) => self.on_membership(event),
            StateEvent::Host {
                host_id,
                host_incarnation,
                data,
            } => {
                let initial = self.host.client.initial_info();
                if host_id != initial.host_id || host_incarnation != initial.host_incarnation {
                    return;
                }
                let previous_fault = self
                    .host
                    .host_state
                    .as_ref()
                    .and_then(|state| state.shutdown_fault.as_ref());
                if let Some(fault) = &data.shutdown_fault
                    && previous_fault != Some(fault)
                {
                    let summary = crate::fault::summary(fault);
                    let detail = crate::fault::details(fault);
                    self.notice(NoticeLevel::Error, summary);
                    self.set_last_error(detail);
                }
                self.host.host_state = Some(data);
            }
            StateEvent::Session { source, data } => {
                let initial = self.host.client.initial_info();
                if source.host_id != initial.host_id
                    || source.host_incarnation != initial.host_incarnation
                {
                    return;
                }
                let target = SessionRef {
                    agent_id: source.agent_id.clone(),
                    session_id: source.session_id.clone(),
                };
                let snapshot = session_snapshot(source, *data);
                if let Some(epoch) = self.resident.find(&target).map(|session| session.epoch) {
                    self.apply_snapshot_with(epoch, snapshot, deferred_delegated);
                } else {
                    let previous = self.nav.pending_states.get(&target);
                    let old_catalog = previous.map(catalog_facts);
                    let previous_compaction = previous.and_then(active_compaction_key);
                    let changed = match self.nav.pending_states.get_mut(&target) {
                        Some(current) => session::merge_snapshot(current, snapshot),
                        None => {
                            self.nav.pending_states.insert(target.clone(), snapshot);
                            true
                        }
                    };
                    if changed {
                        let snapshot = self.nav.pending_states[&target].clone();
                        if snapshot.binding_revision > 0
                            && self
                                .target_revision(&target)
                                .is_none_or(|known| known < snapshot.binding_revision)
                        {
                            self.invalidate_binding(
                                &target.session_id,
                                snapshot.binding_revision,
                                &target.agent_id,
                            );
                            self.catalog.agents.iter_mut().for_each(|agent| {
                                agent.sessions.retain(|row| {
                                    row.id != target.session_id
                                        || row.binding_revision >= snapshot.binding_revision
                                })
                            });
                        }
                        if settled_compaction_key(previous_compaction, &snapshot).is_some() {
                            self.refresh_usage_for(&target);
                        }
                        let became_delegated = !is_removed(&snapshot.data)
                            && snapshot
                                .data
                                .delegation
                                .as_deref()
                                .is_some_and(|delegation| {
                                    self.observe_delegation_origin(
                                        &target,
                                        Some(&delegation.parent),
                                        delegation.root.as_ref(),
                                        false,
                                    )
                                });
                        let delegated = deferred_delegated || became_delegated;
                        self.project_catalog_state_inner(&snapshot, delegated);
                        if delegated
                            || old_catalog.as_ref() != Some(&catalog_facts(&snapshot))
                            || !self.sessions().any(|session| {
                                session.agent_id == target.agent_id
                                    && session.id == target.session_id
                            })
                        {
                            self.refresh_catalogs();
                        }
                    } else if deferred_delegated {
                        self.refresh_catalogs();
                    }
                }
            }
            StateEvent::Turn { ref source, .. } => {
                let target = SessionRef {
                    agent_id: source.session.agent_id.clone(),
                    session_id: source.session.session_id.clone(),
                };
                if let Some(epoch) = self.resident.find(&target).map(|session| session.epoch) {
                    self.on_session_event(epoch, ObservationEvent::State(event));
                }
            }
            StateEvent::Toolcall {
                ref source,
                ref data,
            } => {
                let initial = self.host.client.initial_info();
                if source.turn.session.host_id != initial.host_id
                    || source.turn.session.host_incarnation != initial.host_incarnation
                {
                    return;
                }
                for association in &data.delegations {
                    self.observe_delegation_origin(
                        &association.child,
                        Some(&association.parent),
                        association.root.as_ref(),
                        true,
                    );
                }
                let target = SessionRef {
                    agent_id: source.turn.session.agent_id.clone(),
                    session_id: source.turn.session.session_id.clone(),
                };
                if let Some(epoch) = self.resident.find(&target).map(|session| session.epoch) {
                    self.on_session_event(epoch, ObservationEvent::State(event));
                }
            }
        }
    }

    pub(in crate::app) fn install_baseline(
        &mut self,
        epoch: u64,
        is_resubscribe: bool,
        baseline: SubscribeResult<StateEvent>,
    ) {
        let (generation, floor) = {
            let session = self.session_mut(epoch);
            session.observation_error = None;
            session.pending_tool_outputs = None;
            (
                session.subscription_generation,
                session.loaded_history_floor(),
            )
        };
        let (baseline_finished_turns, baseline_finished_tools) =
            baseline_terminal_sources(&baseline.initial_states);
        let out_of_window_turns: HashSet<TurnId> = floor.map_or_else(HashSet::new, |floor| {
            baseline
                .initial_states
                .iter()
                .filter_map(|state| match state {
                    StateEvent::Turn { source, data }
                        if data.state == TurnState::Finished
                            && data.history_position.is_some_and(|pos| pos < floor) =>
                    {
                        Some(source.turn_id.clone())
                    }
                    _ => None,
                })
                .collect()
        });
        for state in baseline.initial_states {
            self.on_session_event(epoch, ObservationEvent::State(state));
        }
        let mut pending_tools = Vec::new();
        for position in baseline.output_positions {
            if !self.output_source_matches(epoch, &position.source) {
                continue;
            }
            let session = self.session_mut(epoch);
            if session.closed_outputs.iter().any(|closed| {
                closed.source == position.source
                    && closed.channel == position.channel
                    && closed.end >= position.end
            }) {
                continue;
            }
            let has_buffer = session
                .outputs
                .iter()
                .any(|output| output.matches(&position.source, &position.channel));
            match &position.source {
                OutputSource::Model { source } => {
                    let key =
                        RequestKey::response(source.turn.turn_id.clone(), source.response_index);
                    if session.completed.contains(&source.turn.turn_id)
                        || session.transcript.has_committed_response(&key)
                        || (!has_buffer && position.end == 0)
                    {
                        continue;
                    }
                    let baseline_final = baseline_finished_turns.contains(&source.turn.turn_id);
                    let index = self.output_index(epoch, &position.source, &position.channel);
                    let output = &mut self.session_mut(epoch).outputs[index];
                    output.fixed_final |= baseline_final;
                    output.failed = false;
                    output.buffer.position(&position);
                }
                OutputSource::Toolcall { source } => {
                    let tool = tool_ref(source);
                    let baseline_final = baseline_finished_tools.contains(&tool)
                        || baseline_finished_turns.contains(&tool.turn_id);
                    if session.transcript.find_tool(&tool).is_some() {
                        if baseline_final && position.end == 0 && !has_buffer {
                            continue;
                        }
                        let index = self.output_index(epoch, &position.source, &position.channel);
                        let output = &mut self.session_mut(epoch).outputs[index];
                        output.fixed_final |= baseline_final;
                        output.failed = false;
                        output.buffer.position(&position);
                    } else if is_resubscribe
                        && !out_of_window_turns.contains(&tool.turn_id)
                        && !(baseline_final && position.end == 0 && !has_buffer)
                    {
                        pending_tools.push((position, baseline_final));
                    }
                }
            }
        }
        if !pending_tools.is_empty() {
            self.session_mut(epoch).pending_tool_outputs = Some((generation, pending_tools));
        }
        self.advance_outputs(epoch);
    }

    pub(in crate::app) fn apply_pending_tool_outputs(&mut self, epoch: u64, generation: u64) {
        let pending = {
            let session = self.session_mut(epoch);
            if generation != session.subscription_generation {
                return;
            }
            match session.pending_tool_outputs.as_ref() {
                Some((pending_gen, _)) if *pending_gen == generation => {
                    session.pending_tool_outputs.take().map(|(_, items)| items)
                }
                _ => return,
            }
        };
        let Some(pending) = pending else {
            return;
        };
        let mut applied = false;
        for (position, baseline_final) in pending {
            if !matches!(&position.source, OutputSource::Toolcall { .. })
                || !self.output_source_matches(epoch, &position.source)
            {
                continue;
            }
            let OutputSource::Toolcall { source } = &position.source else {
                unreachable!();
            };
            let tool = tool_ref(source);
            let session = self.session_mut(epoch);
            if session.transcript.find_tool(&tool).is_none() {
                continue;
            }
            if session.closed_outputs.iter().any(|closed| {
                closed.source == position.source
                    && closed.channel == position.channel
                    && closed.end >= position.end
            }) {
                continue;
            }
            let has_buffer = session
                .outputs
                .iter()
                .any(|output| output.matches(&position.source, &position.channel));
            if baseline_final && position.end == 0 && !has_buffer {
                continue;
            }
            let index = self.output_index(epoch, &position.source, &position.channel);
            let output = &mut self.session_mut(epoch).outputs[index];
            output.fixed_final |= baseline_final;
            output.failed = false;
            output.buffer.position(&position);
            applied = true;
        }
        if applied {
            self.advance_outputs(epoch);
        }
    }

    pub(in crate::app) fn apply_snapshot(&mut self, epoch: u64, snapshot: SessionSnapshot) {
        self.apply_snapshot_with(epoch, snapshot, false);
    }

    fn apply_snapshot_with(
        &mut self,
        epoch: u64,
        snapshot: SessionSnapshot,
        deferred_delegated: bool,
    ) {
        let previous = self.resident.get(epoch).map(|session| &session.state);
        let old_catalog = previous.map(catalog_facts);
        let old_binding = previous.map(|state| state.binding_revision);
        let old_revision = previous.map(|state| state.data.controller_revision);
        let previous_compaction_key = previous.and_then(active_compaction_key);
        let previous_interaction = self
            .resident
            .get(epoch)
            .and_then(|session| session.interaction.as_ref())
            .map(|pending| pending.data.interaction_id.clone());
        let previous_compaction = previous.and_then(|s| s.data.owned_work.compaction.clone());
        let old_delegation = self.resident.get(epoch).map(|session| {
            (
                session.info.delegated_by.clone(),
                session.info.delegation_root.clone(),
            )
        });
        if !self.session_mut(epoch).apply_state(snapshot) {
            if deferred_delegated {
                self.refresh_catalogs();
            }
            return;
        }
        let (snapshot, info_delegation_changed) = {
            let session = self.session_mut(epoch);
            let changed = old_delegation.as_ref().is_some_and(|(by, root)| {
                session.info.delegated_by != *by || session.info.delegation_root != *root
            });
            (session.state.clone(), changed)
        };
        let mut refresh_catalog = false;
        if old_binding != Some(snapshot.binding_revision) {
            self.invalidate_binding(
                &snapshot.session_id,
                snapshot.binding_revision,
                &snapshot.agent_id,
            );
            if self.resident.is_current(epoch) {
                self.catalog.selected_agent = Some(snapshot.agent_id.clone());
            }
            self.refresh_session_details_for(epoch);
            refresh_catalog = true;
        } else if info_delegation_changed {
            self.refresh_session_info_for(epoch);
        }
        let target = SessionRef {
            agent_id: snapshot.agent_id.clone(),
            session_id: snapshot.session_id.clone(),
        };
        let became_delegated = !is_removed(&snapshot.data)
            && snapshot
                .data
                .delegation
                .as_deref()
                .is_some_and(|delegation| {
                    self.observe_delegation_origin(
                        &target,
                        Some(&delegation.parent),
                        delegation.root.as_ref(),
                        false,
                    )
                });
        let delegated = deferred_delegated || became_delegated;
        if let Some(key) = settled_compaction_key(previous_compaction_key, &snapshot)
            && self.session_mut(epoch).reported_compaction.as_ref() != Some(&key)
        {
            // Context only shows the latest compaction and can miss this completion.
            let target = self.session_mut(epoch).address();
            self.refresh_usage_for(&target);
        }
        self.project_catalog_state_inner(&snapshot, delegated);
        if refresh_catalog || delegated || old_catalog.as_ref() != Some(&catalog_facts(&snapshot)) {
            self.refresh_catalogs();
        }
        if self.session_mut(epoch).is_reclaimed_memory() {
            if snapshot.data.next_step.is_empty()
                && snapshot.data.next_turn.is_empty()
                && snapshot.data.agent_next_step.is_empty()
                && snapshot.data.agent_next_turn.is_empty()
                && let Some(queue) = self.session_mut(epoch).queue.as_mut()
            {
                queue.next_step.clear();
                queue.next_turn.clear();
                queue.agent_next_step.clear();
                queue.agent_next_turn.clear();
                queue.controller_revision = snapshot.data.controller_revision;
            }
            return;
        }
        let controller_changed = old_revision != Some(snapshot.data.controller_revision);
        if controller_changed {
            self.refresh_inputs(epoch);
        }
        let current_interaction = self
            .session_mut(epoch)
            .interaction
            .as_ref()
            .map(|pending| pending.data.interaction_id.clone());
        if current_interaction.is_some()
            && current_interaction != previous_interaction
            && !self.resident.is_current(epoch)
        {
            self.background_approval(epoch);
        }
        let compaction_changed = snapshot.data.owned_work.compaction != previous_compaction;
        if controller_changed || compaction_changed {
            self.refresh_context_for(epoch);
        }
        if compaction_changed {
            self.refresh_history(epoch);
        }
        if let Some(result) = snapshot.data.last_result
            && result.session_id == self.session_mut(epoch).info.id
            && !self.session_mut(epoch).completed.contains(&result.turn_id)
        {
            self.read_turn(epoch, result.turn_id);
        }
    }

    pub(in crate::app) fn project_catalog_state(&mut self, snapshot: &SessionSnapshot) {
        self.project_catalog_state_inner(snapshot, false);
    }

    fn project_catalog_state_inner(
        &mut self,
        snapshot: &SessionSnapshot,
        already_synced_sidebar: bool,
    ) {
        let sessions = self
            .catalog
            .agents
            .iter_mut()
            .find(|agent| agent.id == snapshot.agent_id)
            .map(|agent| &mut agent.sessions);
        if is_removed(&snapshot.data) {
            let target = SessionRef {
                agent_id: snapshot.agent_id.clone(),
                session_id: snapshot.session_id.clone(),
            };
            self.dock.inbox_floors.remove(&target);
            self.dock.inbox_queues.remove(&target);
            self.dock.inbox_reads.remove(&target);
            self.dock.inbox_waiting.remove(&target);
            if let Some(sessions) = sessions {
                sessions.retain(|row| row.id != snapshot.session_id);
            }
            if let Some(sb) = self.sessions_sidebar_mut() {
                let removed = |target: &SessionRef| {
                    target.agent_id == snapshot.agent_id && target.session_id == snapshot.session_id
                };
                sb.rows.retain(|row| !removed(row));
                sb.renaming.take_if(|(target, _)| removed(&target.session));
                sb.selected_target.take_if(|target| removed(target));
            }
        } else if let Some(row) = sessions.and_then(|sessions| {
            sessions
                .iter_mut()
                .find(|row| row.id == snapshot.session_id)
        }) {
            project_summary(row, &snapshot.data);
        }
        self.reconcile_inbox_confirmation();
        if !already_synced_sidebar {
            self.reconcile_sessions_sidebar();
        }
    }

    pub(in crate::app) fn project_catalog_batch(&mut self) {
        let mut states = HashMap::new();
        for snapshot in self
            .nav
            .pending_states
            .values()
            .chain(self.resident.iter().map(|session| &session.state))
        {
            states
                .entry((&snapshot.agent_id, &snapshot.session_id))
                .and_modify(|state: &mut &SessionStateData| {
                    if !is_removed(state) {
                        *state = &snapshot.data;
                    }
                })
                .or_insert(&snapshot.data);
        }
        for agent in &mut self.catalog.agents {
            agent.sessions.retain_mut(|row| {
                let Some(state) = states.get(&(&row.agent_id, &row.id)) else {
                    return true;
                };
                if is_removed(state) {
                    return false;
                }
                project_summary(row, state);
                true
            });
        }
        if let Some(crate::app::overlay::Sidebar::Sessions(sb)) = &mut self.sidebar {
            let removed = |target: &SessionRef| {
                states
                    .get(&(&target.agent_id, &target.session_id))
                    .is_some_and(|state| is_removed(state))
            };
            sb.renaming.take_if(|(target, _)| removed(&target.session));
            sb.selected_target.take_if(|target| removed(target));
        }
    }

    /// Run after one complete message reduction, so a final baseline can finish
    /// installing before its observation tasks and resident view are dropped.
    pub(in crate::app) fn retire_removed_sessions(&mut self) {
        let removed: Vec<_> = self
            .resident
            .iter()
            .filter(|session| is_removed(&session.state.data))
            .map(|session| (session.epoch, session.address(), session.state.clone()))
            .collect();
        let observers_may_be_orphaned = !removed.is_empty();
        for (epoch, target, snapshot) in removed {
            let current = self.resident.is_current(epoch);
            if current {
                let _ = self.suspend_inbox_edit();
            }
            let recovered = self.session_mut(epoch).take_draft();
            self.dock.draft.append_text(recovered.text());
            if (current || self.resident.current().is_none()) && !self.dock.draft.text().is_empty()
            {
                let recovered = std::mem::take(&mut self.dock.draft);
                if self.composer.is_empty() {
                    self.composer.restore_submission(recovered);
                } else {
                    self.composer
                        .place_cursor(self.composer.text().len(), false);
                    self.composer.insert(&format!("\n\n{}", recovered.text()));
                }
            }
            if current {
                // The composer keeps its existing text, paste tokens, and undo
                // history. Local sends remain in local_inputs with their
                // original immutable target, independent of this view.
                self.resident.select(None);
                self.view.scroll = Scroll::Follow;
                self.view.layout.clear();
                self.view.selection = None;
                if !matches!(
                    self.overlay,
                    Overlay::Unconfirmed { .. }
                        | Overlay::Agents(_)
                        | Overlay::Help(_)
                        | Overlay::Error { .. }
                        | Overlay::Usage(crate::app::usage::UsageOverlay {
                            tab: crate::usage::UsageTab::Overall,
                            ..
                        })
                ) {
                    if matches!(self.overlay, Overlay::Usage(_)) {
                        self.close_usage();
                    } else {
                        self.overlay = Overlay::None;
                    }
                }
            }
            self.project_catalog_state(&snapshot);
            self.nav.pending_states.insert(target.clone(), snapshot);
            self.resident.remove(&target);
            if let Some(tb) = self.tasks_sidebar() {
                if tb.root == target {
                    self.sidebar = None;
                } else if tb.selected_target.as_ref() == Some(&target) {
                    let root = tb.root.clone();
                    if let Some(tb) = self.tasks_sidebar_mut() {
                        tb.fallback.unavailable_target = Some(target.clone());
                        if tb.focus == crate::app::TaskFocus::Composer {
                            tb.focus = crate::app::TaskFocus::List;
                        }
                    }
                    if self.resident.current().is_none()
                        && let Some(root_epoch) = self.resident.find(&root).map(|s| s.epoch)
                    {
                        self.select_session(Some(root_epoch));
                    }
                }
            }
            self.notice(
                NoticeLevel::Info,
                format!("Session {} was removed", target.session_id),
            );
        }
        if observers_may_be_orphaned {
            self.retire_agent_observers();
        }
    }
}

fn is_removed(state: &SessionStateData) -> bool {
    state
        .deletion
        .as_ref()
        .is_some_and(|deletion| deletion.data.removed())
}

fn project_summary(row: &mut SessionSummary, state: &SessionStateData) {
    row.lifecycle = state.lifecycle;
    row.status = state.status;
    row.last_outcome = state.last_outcome;
    row.scheduling = state.scheduling;
    row.pause_reasons.clone_from(&state.pause_reasons);
    row.residency = state.residency;
    row.active_turn_id.clone_from(&state.active_turn_id);
    row.next_step = state.next_step.len();
    row.next_turn = state.next_turn.len();
    row.agent_next_step = state.agent_next_step.len();
    row.agent_next_turn = state.agent_next_turn.len();
    row.pending_interactions = state.pending_interactions.len();
    row.owned_work.clone_from(&state.owned_work);
    row.block_reason.clone_from(&state.block_reason);
    row.end_reason.clone_from(&state.end_reason);
    row.deletion = state
        .deletion
        .as_ref()
        .map(|deletion| deletion.data.clone());
    if let Some(delegation) = state.delegation.as_deref() {
        crate::app::state::merge_delegation_origin(
            &mut row.delegated_by,
            &mut row.delegation_root,
            Some(&delegation.parent),
            delegation.root.as_ref(),
        );
    }
}

fn active_compaction_key(snapshot: &SessionSnapshot) -> Option<String> {
    snapshot
        .data
        .owned_work
        .compaction
        .as_ref()
        .filter(|work| !work.state.finished())
        .map(|work| compaction_key(&work.source))
}

// A settled operation leaves the Host's active work after its ledger append has
// been handled. A newer operation can already own the slot in the next snapshot.
fn settled_compaction_key(previous: Option<String>, snapshot: &SessionSnapshot) -> Option<String> {
    previous.filter(|key| active_compaction_key(snapshot).as_ref() != Some(key))
}

fn catalog_facts(
    snapshot: &SessionSnapshot,
) -> (
    SessionLifecycle,
    Scheduling,
    Vec<PauseReason>,
    Option<SessionDeletionState>,
) {
    (
        snapshot.data.lifecycle,
        snapshot.data.scheduling,
        snapshot.data.pause_reasons.clone(),
        snapshot.data.deletion.clone(),
    )
}
