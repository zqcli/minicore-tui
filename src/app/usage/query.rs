//! Native Host `usage.query` RPC tasks.

use minicore_host_core::{UsageQueryRequest, UsageQueryResult};
use minicore_host_protocol::{CallOptions, SessionRef};

use super::{
    ScanScope, SessionTreeState, SessionTreeUsage, SessionUsage, UsageOverlay, UsageQueryState,
    UsageTargetKey,
};
use crate::app::{App, Msg, NoticeLevel, Overlay};
use crate::usage::UsageTab;

impl App {
    pub fn open_usage(&mut self, requested: UsageTab) {
        self.refresh_usage_time_zone();
        let tab = if requested == UsageTab::Session && self.resident.current().is_none() {
            UsageTab::Overall
        } else {
            requested
        };
        self.overlay = Overlay::Usage(UsageOverlay::new(tab));
        self.sync_usage_targets();
        self.refresh_context();
        match tab {
            UsageTab::Session => self.start_session_usage_scan(),
            UsageTab::Overall => self.start_overall_usage_scan(),
        }
    }

    pub fn close_usage(&mut self) {
        if matches!(self.overlay, Overlay::Usage(_)) {
            self.close_overlay();
        } else {
            self.abort_usage_scan();
            self.usage_cache.layout.clear();
            self.hits.usage_hit = Default::default();
        }
    }

    /// Shared teardown whenever leaving `Overlay::Usage` via `Esc`, `F8`, `Ctrl+R`, or `Ctrl+B`.
    pub(in crate::app) fn leave_usage(&mut self) {
        self.abort_usage_scan();
        self.usage_cache.session_tree = None;
        self.usage_cache.layout.clear();
        self.hits.usage_hit = Default::default();
        self.usage_cache.targets.clear();
        self.usage_cache.sessions.retain(|id, entry| {
            if let UsageQueryState::Ready(snapshot) = &entry.state {
                entry.state = UsageQueryState::Summary(snapshot.tokens.into());
            }
            self.resident.find(id).is_some()
        });
        self.refresh_visible_sidebar_usage();
    }

    fn spawn_usage_query(&mut self, scope: ScanScope, request: UsageQueryRequest) {
        let generation = self.usage_cache.generation;
        let client = self.host.client.clone();
        let tx = self.host.tx.clone();
        let handle = tokio::spawn(async move {
            let result = client
                .usage_query(request, CallOptions::default())
                .await
                .map(Box::new)
                .map_err(|error| crate::fault::call_error_details(&error));
            let _ = tx
                .send(Msg::UsageScanLoaded {
                    generation,
                    scope,
                    result,
                })
                .await;
        })
        .abort_handle();
        self.usage_cache.scan_task = Some(handle);
    }

    pub(super) fn spawn_session_tree_query(&mut self, root: SessionRef) {
        self.refresh_usage_time_zone();
        let snapshot = self
            .usage_cache
            .session_tree
            .take()
            .filter(|query| query.root == root)
            .and_then(|query| query.snapshot);
        self.usage_cache.session_tree = Some(SessionTreeUsage {
            root: root.clone(),
            state: SessionTreeState::Loading,
            snapshot,
        });
        self.usage_cache.layout.clear();
        let request = UsageQueryRequest {
            range: minicore_host_core::UsageRangeKind::AllTime,
            model: None,
            key_profile: None,
            include_delegated: true,
            tz_offset_minutes: self.usage_tz_offset_minutes(),
            date: None,
            top_sessions_limit: Some(200),
            root_session: Some(root.session_id.clone()),
            session: None,
        };
        self.spawn_usage_query(ScanScope::Tree(root), request);
    }

    pub(super) fn start_session_usage_scan(&mut self) {
        self.abort_usage_scan();
        if let Some(target) = self.resident.current().map(|s| s.address()) {
            // The tree discovers retained task labels; exact totals use the same
            // typed query as every other single-session view.
            self.spawn_session_tree_query(target.clone());
            self.load_session_usage(target, true);
        }
    }

    /// A visible Session/Tasks target has one query. Committed events during it
    /// request one follow-up instead of launching concurrent scans.
    pub(in crate::app) fn load_session_usage(&mut self, target: SessionRef, refresh: bool) {
        self.query_session_usage(target, refresh, false);
    }

    pub(super) fn query_session_usage(&mut self, target: SessionRef, refresh: bool, sidebar: bool) {
        if self.usage_reading(&target) {
            if !sidebar
                && let Some(SessionUsage {
                    state: UsageQueryState::Reading { summary_only, .. },
                    ..
                }) = self.usage_cache.sessions.get_mut(&target)
            {
                *summary_only = false;
            }
            self.usage_cache.session_dirty |= refresh;
            return;
        }
        if !refresh
            && (self.usage_complete(&target)
                || (sidebar
                    && matches!(
                        self.session_usage_state(&target),
                        Some(UsageQueryState::Summary(_))
                    )))
        {
            return;
        }
        self.abort_session_usage();
        // A nonresident target has no sidebar lifetime beyond its active read/view.
        self.usage_cache
            .sessions
            .retain(|id, _| self.resident.find(id).is_some());
        let source = self
            .resident
            .find(&target)
            .map(|session| session.identity());
        let read = self.next_operation();
        self.usage_cache.sessions.insert(
            target.clone(),
            SessionUsage {
                source,
                state: UsageQueryState::Reading {
                    read,
                    summary_only: sidebar,
                },
            },
        );
        self.usage_cache.bump();
        let client = self.host.client.clone();
        let tx = self.host.tx.clone();
        let dest = target.clone();
        let task = tokio::spawn(async move {
            let result = client
                .usage_query(
                    UsageQueryRequest {
                        range: minicore_host_core::UsageRangeKind::AllTime,
                        session: Some(dest.session_id.clone()),
                        top_sessions_limit: Some(1),
                        ..UsageQueryRequest::default()
                    },
                    CallOptions::default(),
                )
                .await;
            let _ = tx
                .send(Msg::UsageSessionLoaded {
                    read,
                    target: dest,
                    result: result
                        .map(Box::new)
                        .map_err(|error| crate::fault::call_error_details(&error)),
                })
                .await;
        })
        .abort_handle();
        self.usage_cache.session_task = Some((target, read, task));
    }

    pub(in crate::app) fn on_usage_session_loaded(
        &mut self,
        read: u64,
        target: SessionRef,
        result: Result<Box<UsageQueryResult>, String>,
    ) {
        if !self
            .usage_cache
            .session_task
            .as_ref()
            .is_some_and(|(pending, active, _)| pending == &target && *active == read)
        {
            return;
        }
        self.usage_cache.session_task = None;
        let Some(cached) = self.usage_cache.sessions.get(&target) else {
            return;
        };
        let UsageQueryState::Reading {
            read: pending,
            summary_only,
        } = cached.state
        else {
            return;
        };
        if pending != read {
            return;
        }
        let stale = cached
            .source
            .as_ref()
            .zip(self.resident.find(&target))
            .is_some_and(|(source, session)| !session.identity_matches(source));
        if std::mem::take(&mut self.usage_cache.session_dirty) || stale {
            self.query_session_usage(target, true, summary_only);
            return;
        }
        let state = match result {
            Ok(result) if summary_only => UsageQueryState::Summary(result.tokens.into()),
            Ok(result) => UsageQueryState::Ready(result),
            Err(error) => {
                let detail = format!("Usage query failed: {error}");
                self.usage_failure(&target, detail, self.usage_session_visible(&target));
                UsageQueryState::Failed
            }
        };
        if let Some(cached) = self.usage_cache.sessions.get_mut(&target) {
            cached.state = state;
        }
        self.usage_cache.bump();
    }

    fn usage_failure(&mut self, target: &SessionRef, detail: String, foreground: bool) {
        if foreground {
            self.notice(NoticeLevel::Error, detail);
        } else {
            // Background statistics must not replace a foreground diagnostic or
            // reset the scroll position in an open /error view.
            self.feedback
                .last_error
                .get_or_insert_with(|| crate::app::tasks::session_error(target, detail));
        }
    }

    pub(super) fn start_overall_usage_scan(&mut self) {
        self.refresh_usage_time_zone();
        let Overlay::Usage(state) = &self.overlay else {
            return;
        };
        let scope = state.overall_scope();
        self.abort_usage_scan();
        let request = UsageQueryRequest {
            range: scope.range,
            model: None,
            key_profile: None,
            include_delegated: scope.include_delegated,
            tz_offset_minutes: self.usage_tz_offset_minutes(),
            date: None,
            top_sessions_limit: Some(12),
            root_session: None,
            session: None,
        };

        self.usage_cache.overall = Some((scope, UsageQueryState::Loading));
        self.usage_cache.layout.clear();
        self.spawn_usage_query(ScanScope::Overall(scope), request);
    }

    pub(in crate::app) fn on_usage_scan_loaded(
        &mut self,
        generation: u64,
        scope: ScanScope,
        result: Result<Box<UsageQueryResult>, String>,
    ) {
        if generation != self.usage_cache.generation {
            return;
        }
        let active = match &scope {
            ScanScope::Overall(expected) => {
                matches!(&self.overlay, Overlay::Usage(u) if u.tab == UsageTab::Overall && u.overall_scope() == *expected)
                    && matches!(self.overall_usage_state(), Some(UsageQueryState::Loading))
            }
            ScanScope::Tree(root) => {
                matches!(&self.overlay, Overlay::Usage(_))
                    && self.session_tree_usage().is_some_and(|query| {
                        query.root == *root && matches!(query.state, SessionTreeState::Loading)
                    })
            }
        };
        if !active {
            return;
        }
        self.usage_cache.scan_task = None;
        if std::mem::take(&mut self.usage_cache.scan_dirty) {
            self.refresh_usage_scope();
            return;
        }
        match scope {
            ScanScope::Overall(_) => {
                let state = match result {
                    Ok(snapshot) => {
                        if let Overlay::Usage(u) = &mut self.overlay {
                            u.selected_session = u
                                .selected_session
                                .min(snapshot.top_sessions.len().min(8).saturating_sub(1));
                        }
                        UsageQueryState::Ready(snapshot)
                    }
                    Err(error) => {
                        self.notice(NoticeLevel::Error, format!("Usage query failed: {error}"));
                        UsageQueryState::Failed
                    }
                };
                if let Some((_, pending)) = &mut self.usage_cache.overall {
                    *pending = state;
                }
                self.usage_cache.layout.clear();
            }
            ScanScope::Tree(root) => {
                let query = self
                    .usage_cache
                    .session_tree
                    .as_mut()
                    .expect("matching Usage query");
                match result {
                    Ok(snapshot) => {
                        query.snapshot = Some(snapshot);
                        query.state = SessionTreeState::Ready;
                    }
                    Err(error) => {
                        query.state = SessionTreeState::Failed;
                        // Main also requests this tree to discover child labels.
                        let combined = matches!(&self.overlay, Overlay::Usage(u)
                            if u.tab == UsageTab::Session && u.selected_target == UsageTargetKey::Combined);
                        let detail = format!("Combined usage query failed: {error}");
                        self.usage_failure(&root, detail, combined);
                    }
                }
                self.usage_cache.bump();
                self.sync_usage_targets();
            }
        }
    }
}
