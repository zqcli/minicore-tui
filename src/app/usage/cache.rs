//! Scoped Host `usage.query` cache storage, invalidation, and event-boundary refresh.

use std::collections::HashMap;

use minicore_host_core::{ActivityEvent, ObservationEvent, UsageQueryResult, UsageQuotaResult};
use minicore_host_protocol::{SessionIdentity, SessionRef};

use super::{OverallScope, SubagentUsageMeta, UsageSessionTarget, UsageTargetKey};
use crate::app::{App, Overlay};
use crate::ui::views::usage::UsageLayout;
use crate::usage::UsageTab;

pub(crate) enum UsageQueryState {
    Loading,
    Ready(Box<UsageQueryResult>),
    Failed,
}

pub(crate) enum UsageQuotaState {
    Loading,
    Ready(Box<UsageQuotaResult>),
    Failed(String),
}

pub(crate) struct SessionUsage {
    pub(crate) source: Option<SessionIdentity>,
    pub(crate) state: UsageQueryState,
}

pub(super) enum SessionTreeState {
    Loading,
    Ready,
    Failed,
}

pub(super) struct SessionTreeUsage {
    pub(super) root: SessionRef,
    pub(super) state: SessionTreeState,
    // A previous successful response may still supply navigation labels.
    // Only Ready authorizes displaying its totals.
    pub(super) snapshot: Option<Box<UsageQueryResult>>,
}

/// Scoped Host `usage.query` snapshots,
/// laid-out `/usage` body cache, and cancellable background query handles.
#[derive(Default)]
pub struct UsageCache {
    pub(crate) sessions: HashMap<SessionRef, SessionUsage>,
    pub(super) overall: Option<(OverallScope, UsageQueryState)>,
    pub(super) quota: Option<UsageQuotaState>,
    pub(super) session_tree: Option<SessionTreeUsage>,
    pub subagent_meta: HashMap<SessionRef, SubagentUsageMeta>,
    pub generation: u64,
    pub revision: u64,
    pub(super) session_task: Option<(SessionRef, u64, tokio::task::AbortHandle)>,
    pub(super) session_dirty: bool,
    pub(super) scan_dirty: bool,
    /// Identity captured with the visible tab hit rectangles, not the latest task order.
    pub(super) target_hits: Vec<UsageTargetKey>,
    pub layout: UsageLayout,
    pub scan_task: Option<tokio::task::AbortHandle>,
    pub quota_task: Option<tokio::task::AbortHandle>,
    #[cfg(test)]
    pub clock_override: Option<(jiff::Timestamp, jiff::tz::TimeZone)>,
}

impl UsageCache {
    pub(super) fn bump(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }
}

impl Drop for UsageCache {
    fn drop(&mut self) {
        if let Some((_, _, task)) = self.session_task.take() {
            task.abort();
        }
        if let Some(task) = self.scan_task.take() {
            task.abort();
        }
        if let Some(task) = self.quota_task.take() {
            task.abort();
        }
    }
}

impl App {
    pub(in crate::app) fn abort_usage_scan(&mut self) {
        self.abort_session_usage();
        // An already queued completion cannot be cancelled by AbortHandle.
        self.usage_cache.generation = self.usage_cache.generation.wrapping_add(1);
        if let Some(task) = self.usage_cache.scan_task.take() {
            task.abort();
        }
        if let Some(task) = self.usage_cache.quota_task.take() {
            task.abort();
        }
        self.usage_cache.overall = None;
        self.usage_cache.quota = None;
        self.usage_cache.scan_dirty = false;
    }

    pub(super) fn abort_session_usage(&mut self) {
        if let Some((_, _, task)) = self.usage_cache.session_task.take() {
            task.abort();
        }
        self.usage_cache.session_dirty = false;
    }

    pub(super) fn session_tree_usage(&self) -> Option<&SessionTreeUsage> {
        let session = self.resident.current()?;
        self.usage_cache.session_tree.as_ref().filter(|query| {
            query.root.agent_id == session.info.agent_id && query.root.session_id == session.info.id
        })
    }

    pub(crate) fn session_usage_state(&self, target: &SessionRef) -> Option<&UsageQueryState> {
        let cached = self.usage_cache.sessions.get(target)?;
        if let (Some(source), Some(session)) = (&cached.source, self.resident.find(target))
            && !session.identity_matches(source)
        {
            return None;
        }
        Some(&cached.state)
    }

    pub(crate) fn session_usage_result(&self, target: &SessionRef) -> Option<&UsageQueryResult> {
        match self.session_usage_state(target)? {
            UsageQueryState::Ready(result) => Some(result),
            _ => None,
        }
    }

    pub(crate) fn usage_complete(&self, target: &SessionRef) -> bool {
        self.session_usage_result(target).is_some()
    }

    pub(crate) fn usage_reading(&self, target: &SessionRef) -> bool {
        self.usage_cache
            .session_task
            .as_ref()
            .is_some_and(|(pending, _, _)| pending == target)
    }

    pub(super) fn overall_usage_state(&self) -> Option<&UsageQueryState> {
        let Overlay::Usage(state) = &self.overlay else {
            return None;
        };
        let (scope, snapshot) = self.usage_cache.overall.as_ref()?;
        (state.tab == UsageTab::Overall && *scope == state.overall_scope()).then_some(snapshot)
    }

    pub(in crate::app) fn overall_usage_result(&self) -> Option<&UsageQueryResult> {
        match self.overall_usage_state()? {
            UsageQueryState::Ready(snapshot) => Some(snapshot),
            _ => None,
        }
    }

    /// Refresh at response and Turn completion; compaction settles via Session state and Context.
    pub(in crate::app) fn observe_usage_event(&mut self, event: &ObservationEvent) {
        if !matches!(
            event,
            ObservationEvent::Activity(
                ActivityEvent::ModelFinished { .. } | ActivityEvent::TurnFinished { .. }
            )
        ) {
            return;
        }
        let Some(source) = crate::app::control::event_session(event) else {
            return;
        };
        let initial = self.host.client.initial_info();
        if source.host_id != initial.host_id || source.host_incarnation != initial.host_incarnation
        {
            return;
        }
        self.refresh_usage_for(&SessionRef {
            agent_id: source.agent_id.clone(),
            session_id: source.session_id.clone(),
        });
    }

    pub(super) fn usage_session_visible(&self, target: &SessionRef) -> bool {
        let Overlay::Usage(u) = &self.overlay else {
            return false;
        };
        u.tab == UsageTab::Session
            && match &u.selected_target {
                UsageTargetKey::Main => self.current_ref().as_ref() == Some(target),
                UsageTargetKey::Session(selected) => selected == target,
                UsageTargetKey::Combined => false,
            }
    }

    /// Invalidate at a usage boundary and refresh affected views through Host queries.
    /// Settled utility work can be billable regardless of outcome; only the Host
    /// ledger knows what was committed.
    pub(in crate::app) fn refresh_usage_for(&mut self, target: &SessionRef) {
        let visible = (self.is_tasks_sidebar_visible()
            && self
                .tasks_sidebar()
                .and_then(|tb| tb.selected_target.as_ref())
                == Some(target))
            || (self.is_sessions_sidebar_visible()
                && self
                    .selected_session()
                    .is_some_and(|s| crate::app::overlay::session_target(s) == *target))
            || self.usage_session_visible(target);
        if visible {
            self.load_session_usage(target.clone(), true);
        } else {
            self.usage_cache.sessions.remove(target);
        }
        let refresh_scope = match &self.overlay {
            Overlay::Usage(u) if u.tab == UsageTab::Overall => true,
            Overlay::Usage(u)
                if matches!(
                    u.selected_target,
                    UsageTargetKey::Main | UsageTargetKey::Combined
                ) =>
            {
                self.session_usage_targets()
                    .iter()
                    .any(|candidate| match candidate {
                        UsageSessionTarget::Main => self
                            .resident
                            .current()
                            .is_some_and(|s| s.address() == *target),
                        UsageSessionTarget::Subagent { target: child, .. } => child == target,
                        UsageSessionTarget::Combined { .. } => false,
                    })
            }
            _ => false,
        };
        if refresh_scope {
            if self.usage_cache.scan_task.is_some() {
                self.usage_cache.scan_dirty = true;
            } else {
                self.refresh_usage_scope();
            }
        }
    }

    pub(super) fn refresh_usage_scope(&mut self) {
        match &self.overlay {
            Overlay::Usage(u) if u.tab == UsageTab::Overall => self.start_overall_usage_scan(false),
            Overlay::Usage(u)
                if matches!(
                    u.selected_target,
                    UsageTargetKey::Main | UsageTargetKey::Combined
                ) =>
            {
                if let Some(root) = self.resident.current().map(|s| s.address()) {
                    self.spawn_session_tree_query(self.usage_cache.generation, root);
                }
            }
            _ => {}
        }
    }

    pub(super) fn usage_clock(&self) -> (jiff::Timestamp, jiff::tz::TimeZone) {
        #[cfg(test)]
        if let Some((now, tz)) = &self.usage_cache.clock_override {
            return (*now, tz.clone());
        }
        (jiff::Timestamp::now(), jiff::tz::TimeZone::system())
    }

    pub(super) fn usage_tz_offset_minutes(&self) -> i32 {
        let (now, tz) = self.usage_clock();
        now.to_zoned(tz).offset().seconds() / 60
    }
}
