//! Resident terminal views, with immutable operation addresses.

use super::{Action, App, NoticeLevel, Overlay, Session};
use minicore_host_protocol::{
    BindingExpectation, BindingRevision, ExternalContinuity, HostId, HostIncarnation, SessionId,
    SessionRef,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub session: SessionRef,
    pub binding_revision: BindingRevision,
    pub host_id: HostId,
    pub incarnation: HostIncarnation,
    /// Only for results tied to the original resident view.
    pub epoch: Option<u64>,
}
impl App {
    pub(super) fn observe_binding(&mut self, target: &SessionRef, revision: BindingRevision) {
        if let Some(session) = self.resident.find_mut(target) {
            if session.binding_revision() > revision {
                return;
            }
            if session.binding_revision() < revision {
                session.install_binding(target.agent_id.clone(), revision);
                let epoch = session.epoch;
                if self.resident.is_current(epoch) {
                    self.catalog.selected_agent = Some(target.agent_id.clone());
                }
                self.refresh_session_details_for(epoch);
                self.refresh_control_for(epoch);
                self.refresh_inputs(epoch);
            }
        }
        self.invalidate_binding(&target.session_id, revision, &target.agent_id);
        self.nav.pending_states.retain(|key, state| {
            key.session_id != target.session_id || state.binding_revision >= revision
        });
    }

    /// Invalidate decisions taken under the previous binding, including A → B → A.
    pub(super) fn invalidate_binding(
        &mut self,
        id: &SessionId,
        revision: BindingRevision,
        agent: &minicore_host_protocol::AgentId,
    ) {
        let stale = |t: &Target| &t.session.session_id == id && t.binding_revision < revision;
        let changed = |addr: &SessionRef| &addr.session_id == id && &addr.agent_id != agent;
        self.dock.inbox_queues.retain(|address, cached| {
            &address.session_id != id || (cached.binding_revision >= revision && !changed(address))
        });
        self.dock.inbox_reads.retain(|address, (binding, _)| {
            &address.session_id != id || (*binding >= revision && !changed(address))
        });
        self.dock.inbox_floors.retain(|address, (binding, _)| {
            &address.session_id != id || (*binding >= revision && !changed(address))
        });
        self.catalog
            .pending_updates
            .retain(|address, _| !changed(address));
        let mut cancelled = self
            .sessions_sidebar_mut()
            .is_some_and(|sb| sb.renaming.take_if(|(target, _)| stale(target)).is_some());
        if self
            .nav
            .workspace_target
            .take_if(|target| stale(target))
            .is_some()
        {
            let request = self.next_operation();
            self.nav.workspace_requests.begin(request);
            cancelled = true;
        }
        let close = match &mut self.overlay {
            Overlay::Confirm {
                action:
                    Action::CloseSession(target)
                    | Action::DeleteSession(target)
                    | Action::RenameSession { target, .. },
                ..
            } => stale(target),
            Overlay::Workspace(picker) => picker.target.as_ref().is_some_and(stale),
            Overlay::Tree(tree) => tree.frozen.iter().chain(tree.origin.iter()).any(stale),
            Overlay::Inbox {
                target_scope,
                confirm_delete,
                ..
            } => {
                if confirm_delete
                    .take_if(|key| {
                        &key.target.session_id == id
                            && (changed(&key.target)
                                || key.binding_revision.is_none_or(|old| old < revision))
                    })
                    .is_some()
                {
                    cancelled = true;
                }
                target_scope.as_ref().is_some_and(|(address, _, old)| {
                    changed(address)
                        || (&address.session_id == id && old.is_some_and(|old| old < revision))
                })
            }
            Overlay::AgentRebind(panel)
                if &panel.session_id == id
                    && !panel.submitting
                    && panel
                        .preview
                        .as_ref()
                        .is_some_and(|p| p.binding_revision < revision) =>
            {
                cancelled = cancelled || panel.confirm_retire;
                panel.current_agent_id = agent.clone();
                self.refresh_preview(Some(
                    "Session binding changed · review the new preview".into(),
                ));
                false
            }
            _ => false,
        };
        if close {
            self.close_overlay();
        }
        if close || cancelled {
            self.notice(
                NoticeLevel::Error,
                "Session binding changed · action cancelled",
            );
        }
    }

    pub(super) fn take_send_options(
        &mut self,
        target: &Target,
    ) -> (
        Option<minicore_host_protocol::HistoryScope>,
        Option<minicore_host_protocol::BootstrapFitPolicy>,
    ) {
        self.resident
            .find_exact_mut(&target.session)
            .filter(|session| session.binding_revision() == target.binding_revision)
            .map(|s| {
                (
                    s.pending_history_scope.take(),
                    s.pending_bootstrap_fit.take(),
                )
            })
            .unwrap_or_default()
    }

    pub(super) fn target_revision(&self, target: &SessionRef) -> Option<BindingRevision> {
        self.resident
            .find(target)
            .map(Session::binding_revision)
            .or_else(|| {
                self.catalog
                    .sessions()
                    .find(|s| s.id == target.session_id)
                    .map(|s| s.binding_revision)
            })
    }
    /// Address-bound operations must not follow a Session to a different Agent.
    pub(crate) fn capture_target(&self, address: &SessionRef) -> Option<Target> {
        if let Some(session) = self.resident.find(address) {
            return (session.info.agent_id == address.agent_id).then(|| session.target());
        }
        let host = self.host.client.initial_info();
        let row = self.catalog.session_summary(address)?;
        Some(Target {
            session: address.clone(),
            binding_revision: row.binding_revision,
            host_id: host.host_id.clone(),
            incarnation: host.host_incarnation.clone(),
            epoch: None,
        })
    }

    pub(super) fn target_matches(&self, target: &Target) -> bool {
        let host = self.host.client.initial_info();
        host.host_id == target.host_id
            && host.host_incarnation == target.incarnation
            && self.capture_target(&target.session).is_some_and(|now| {
                now.binding_revision == target.binding_revision
                    && (target.epoch.is_none() || now.epoch == target.epoch)
            })
    }

    pub(super) fn require_target(&mut self, target: &Target) -> bool {
        if !self.require_control() {
            return false;
        }
        if !self.target_matches(target) {
            self.error(format!(
                "Session {} binding changed or unavailable · action cancelled",
                target.session.session_id
            ));
            return false;
        }
        true
    }
}
impl Target {
    pub(super) fn binding(&self) -> BindingExpectation {
        BindingExpectation::Revision {
            binding_revision: self.binding_revision,
        }
    }
}
impl Session {
    pub(super) fn binding(&self) -> BindingExpectation {
        BindingExpectation::Revision {
            binding_revision: self.binding_revision(),
        }
    }

    pub fn target(&self) -> Target {
        Target {
            session: self.address(),
            binding_revision: self.binding_revision(),
            host_id: self.state.host_id.clone(),
            incarnation: self.state.host_incarnation.clone(),
            epoch: Some(self.epoch),
        }
    }
}
#[derive(Default)]
pub struct Sessions {
    items: Vec<Session>,
    selected: Option<u64>,
}
impl Sessions {
    pub(crate) fn agy_bound(&self, target: &SessionRef) -> bool {
        self.find_exact(target).is_some_and(|session| {
            matches!(
                &session.state.data.external_continuity,
                ExternalContinuity::Confirmed { reference, .. }
                    if reference.external_agent.as_str() == "agy"
            )
        })
    }

    pub fn current(&self) -> Option<&Session> {
        self.selected.and_then(|epoch| self.get(epoch))
    }
    pub fn current_mut(&mut self) -> Option<&mut Session> {
        self.selected.and_then(|epoch| self.get_mut(epoch))
    }
    pub fn is_current(&self, epoch: u64) -> bool {
        self.selected == Some(epoch)
    }
    pub fn get(&self, epoch: u64) -> Option<&Session> {
        self.items.iter().find(|session| session.epoch == epoch)
    }
    pub fn get_mut(&mut self, epoch: u64) -> Option<&mut Session> {
        self.items.iter_mut().find(|session| session.epoch == epoch)
    }
    pub fn find(&self, target: &SessionRef) -> Option<&Session> {
        self.find_by_id(&target.session_id)
    }
    pub(super) fn find_by_id(&self, id: &SessionId) -> Option<&Session> {
        self.items.iter().find(|session| &session.info.id == id)
    }
    pub(super) fn find_exact(&self, target: &SessionRef) -> Option<&Session> {
        self.find(target)
            .filter(|session| session.info.agent_id == target.agent_id)
    }
    pub fn iter(&self) -> impl Iterator<Item = &Session> {
        self.items.iter()
    }
    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut Session> {
        self.items.iter_mut()
    }
    pub fn others(&self) -> impl Iterator<Item = &Session> {
        self.items
            .iter()
            .filter(|session| !self.is_current(session.epoch))
    }
    pub fn len(&self) -> usize {
        self.items.len()
    }
    pub fn find_mut(&mut self, target: &SessionRef) -> Option<&mut Session> {
        self.items
            .iter_mut()
            .find(|session| session.info.id == target.session_id)
    }
    pub(super) fn find_exact_mut(&mut self, target: &SessionRef) -> Option<&mut Session> {
        self.find_mut(target)
            .filter(|session| session.info.agent_id == target.agent_id)
    }
    /// Drops oldest idle non-current, non-kept resident sessions when above `limit`.
    pub fn evict_idle_except(&mut self, keep: &[&SessionRef], limit: usize) {
        while self.items.len() > limit {
            let candidate = self.items.iter().rposition(|session| {
                !self.is_current(session.epoch)
                    && !keep
                        .iter()
                        .any(|target| session.info.id == target.session_id)
                    && !session.is_busy()
                    && !session.compacting()
                    && session.interaction.is_none()
                    && session.draft.text().is_empty()
                    && session.returned.is_empty()
                    && session.pending_reconcile.is_none()
                    && !session.binding_pending
            });
            let Some(index) = candidate else {
                break;
            };
            self.items.remove(index);
        }
    }
    pub fn insert(&mut self, session: Session) {
        if self.find_by_id(&session.info.id).is_none() {
            self.items.push(session);
        }
    }
    pub fn remove(&mut self, target: &SessionRef) {
        self.items
            .retain(|session| session.info.id != target.session_id);
        if self.selected.is_some_and(|epoch| self.get(epoch).is_none()) {
            self.selected = None;
        }
    }
    pub fn select(&mut self, epoch: Option<u64>) {
        if let Some(epoch) = epoch {
            let at = self
                .items
                .iter()
                .position(|session| session.epoch == epoch)
                .expect("resident selection");
            self.items[..=at].rotate_right(1);
        }
        self.selected = epoch;
    }
}
