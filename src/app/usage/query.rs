//! `/usage` target discovery and native Host `usage.query` / `usage.quota` RPC tasks.

use std::collections::{HashMap, HashSet};

use minicore_host_core::{
    SessionContextSnapshot, SessionInfo, UsageQueryRequest, UsageQueryResult, UsageQuotaRequest,
    UsageQuotaResult,
};
use minicore_host_protocol::{CallOptions, SessionRef};

use super::{
    SessionTreeState, SessionTreeUsage, SessionUsage, SubagentUsageMeta, UsageOverlay,
    UsageQueryState, UsageQuotaState, UsageSessionTarget, UsageTargetKey,
};
use crate::app::{App, Msg, NoticeLevel, Overlay};
use crate::usage::UsageTab;

fn label_or_short_id(candidate: Option<&str>, session_id: &str) -> String {
    candidate
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| crate::wrap::sanitize(s).into_owned())
        .unwrap_or_else(|| format!("#{}", crate::app::overlay::short_session_id(session_id)))
}

impl App {
    pub fn open_usage(&mut self, requested: UsageTab) {
        self.open_usage_with_target(requested, None);
    }

    pub fn open_usage_with_target(&mut self, requested: UsageTab, subagent: Option<SessionRef>) {
        let tab = if requested == UsageTab::Session && self.resident.current().is_none() {
            UsageTab::Overall
        } else {
            requested
        };
        let mut usage = UsageOverlay::new(tab);
        if tab == UsageTab::Session
            && let Some(target) = subagent
        {
            usage.selected_target = UsageTargetKey::Session(target);
        }
        self.overlay = Overlay::Usage(usage);
        self.refresh_context();
        match tab {
            UsageTab::Session => self.start_session_usage_scan(),
            UsageTab::Overall => self.start_overall_usage_scan(false),
        }
    }

    pub fn close_usage(&mut self) {
        self.abort_usage_scan();
        self.usage_cache.layout.clear();
        self.usage_cache.target_hits.clear();
        if matches!(self.overlay, Overlay::Usage(_)) {
            self.close_overlay();
            if let Some(target) = self.tasks_selected_live_target()
                && self.current_ref().as_ref() == Some(&target)
                && !matches!(
                    self.session_usage_state(&target),
                    Some(UsageQueryState::Failed)
                )
            {
                self.load_session_usage(target, false);
            }
        }
    }

    /// Returns the ordered selectable targets on `/usage` `Session` tab:
    /// `[Main]` when no delegated subagents exist, or
    /// `[Main, subagent_1, ..., subagent_N, All (+N)]` when subagents exist.
    pub fn session_usage_targets(&self) -> Vec<UsageSessionTarget> {
        let Some(current) = self.resident.current() else {
            return Vec::new();
        };
        let root = current.address();
        let mut seen = HashSet::new();
        seen.insert(root.clone());

        let mut raw_children: Vec<(SessionRef, String, bool)> = Vec::new();

        // 1. Live & historical delegated tasks observed in the current conversation.
        for item in crate::app::overlay::async_tasks_for(self, &root) {
            if let Some((target, unavailable)) = item.open_target()
                && seen.insert(target.clone())
            {
                let label = item
                    .task_name()
                    .map(|name| crate::wrap::sanitize(name).into_owned())
                    .or_else(|| item.agent_name(self))
                    .unwrap_or_else(|| format!("#{}", item.short_id()));
                let ephemeral = unavailable
                    || self.resident.find(&target).is_some_and(|s| {
                        s.info.mode == minicore_host_protocol::StorageMode::Memory
                    });
                raw_children.push((target, label, ephemeral));
            }
        }

        // 2. Catalog sessions attributed to this main session.
        for summary in self.sessions() {
            let belongs = summary.delegation_root.as_ref() == Some(&root)
                || summary.delegated_by.as_ref() == Some(&root);
            if !belongs {
                continue;
            }
            let target = crate::app::overlay::session_target(summary);
            if seen.insert(target.clone()) {
                let label = label_or_short_id(summary.title.as_deref(), summary.id.as_str());
                let ephemeral = summary.mode == minicore_host_protocol::StorageMode::Memory;
                raw_children.push((target, label, ephemeral));
            }
        }

        // 3. Reclaimed ephemeral (Memory) and historical children from Host's native usage ledger.
        if let Some(tree) = self
            .session_tree_usage()
            .and_then(|query| query.snapshot.as_deref())
        {
            for row in &tree.top_sessions {
                if !row.is_delegated {
                    continue;
                }
                let target = SessionRef {
                    agent_id: row.agent_id.clone(),
                    session_id: row.session_id.clone(),
                };
                if seen.insert(target.clone()) {
                    let label = label_or_short_id(
                        row.member_name.as_deref().or(row.title.as_deref()),
                        row.session_id.as_str(),
                    );
                    raw_children.push((target, label, row.ephemeral));
                }
            }
        }

        // Disambiguate duplicate labels with short session id suffix.
        let mut label_counts: HashMap<String, usize> = HashMap::new();
        for (_, label, _) in &raw_children {
            *label_counts.entry(label.to_lowercase()).or_default() += 1;
        }

        let mut targets = Vec::with_capacity(raw_children.len() + 2);
        targets.push(UsageSessionTarget::Main);
        for (target, label, ephemeral) in raw_children {
            let final_label = if label_counts
                .get(&label.to_lowercase())
                .copied()
                .unwrap_or(0)
                > 1
            {
                format!(
                    "{label} #{}",
                    crate::app::overlay::short_session_id(target.session_id.as_str())
                )
            } else {
                label
            };
            targets.push(UsageSessionTarget::Subagent {
                target,
                label: final_label,
                ephemeral,
            });
        }
        let subagents = targets.len().saturating_sub(1);
        if subagents > 0 {
            targets.push(UsageSessionTarget::Combined { subagents });
        }
        targets
    }

    pub(super) fn selected_usage_target(&self) -> (Vec<UsageSessionTarget>, usize) {
        let targets = self.session_usage_targets();
        let idx = match &self.overlay {
            Overlay::Usage(u) => u.selected_target.index(&targets),
            _ => 0,
        };
        (targets, idx)
    }

    pub(super) fn select_usage_target(&mut self, index: usize) {
        let Some(target) = self
            .session_usage_targets()
            .get(index)
            .map(UsageSessionTarget::key)
        else {
            return;
        };
        self.select_usage_target_key(target);
    }

    pub(super) fn select_usage_target_key(&mut self, target: UsageTargetKey) {
        if let Overlay::Usage(u) = &mut self.overlay
            && u.selected_target != target
        {
            u.selected_target = target;
            u.scroll = 0;
            self.scan_selected_session_target();
        }
    }

    pub(super) fn scan_selected_session_target(&mut self) {
        let (targets, idx) = self.selected_usage_target();
        match targets.get(idx).cloned() {
            Some(UsageSessionTarget::Main) | None => self.start_session_usage_scan(),
            Some(UsageSessionTarget::Subagent { target, .. }) => {
                self.start_subagent_usage_scan(target);
            }
            Some(UsageSessionTarget::Combined { .. }) => {
                if let Some(root) = self.resident.current().map(|s| s.address()) {
                    self.abort_usage_scan();
                    let generation = self.usage_cache.generation;
                    self.spawn_session_tree_query(generation, root);
                }
            }
        }
    }

    pub(super) fn spawn_session_tree_query(&mut self, generation: u64, root: SessionRef) {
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
            root_session: Some(root.clone()),
            session: None,
        };
        let client = self.host.client.clone();
        let tx = self.host.tx.clone();
        let handle = tokio::spawn(async move {
            let result = client
                .usage_query(request, CallOptions::default())
                .await
                .map(Box::new)
                .map_err(|error| crate::fault::call_error_details(&error));
            let _ = tx
                .send(Msg::UsageSessionTreeLoaded {
                    generation,
                    root,
                    result,
                })
                .await;
        })
        .abort_handle();
        self.usage_cache.scan_task = Some(handle);
    }

    fn start_subagent_usage_scan(&mut self, target: SessionRef) {
        self.abort_usage_scan();
        self.load_session_usage(target, true);
    }

    fn start_session_usage_scan(&mut self) {
        self.abort_usage_scan();
        if let Some(target) = self.resident.current().map(|s| s.address()) {
            // The tree discovers retained task labels; exact totals use the same
            // typed query as every other single-session view.
            self.spawn_session_tree_query(self.usage_cache.generation, target.clone());
            self.load_session_usage(target, true);
        }
    }

    /// A visible Session/Tasks target has one query. Committed events during it
    /// request one follow-up instead of launching concurrent scans.
    pub(in crate::app) fn load_session_usage(&mut self, target: SessionRef, refresh: bool) {
        if self.usage_reading(&target) {
            self.usage_cache.session_dirty |= refresh;
            return;
        }
        if !refresh && self.usage_complete(&target) {
            return;
        }
        self.abort_session_usage();
        let source = self
            .resident
            .find(&target)
            .map(|session| session.identity());
        self.usage_cache.sessions.insert(
            target.clone(),
            SessionUsage {
                source,
                state: UsageQueryState::Loading,
            },
        );
        self.usage_cache.bump();
        let read = self.next_operation();
        let client = self.host.client.clone();
        let tx = self.host.tx.clone();
        let dest = target.clone();
        let needs_metadata = self.resident.find(&target).is_none();
        let task = tokio::spawn(async move {
            let session = client.session(dest.clone());
            let query = client.usage_query(
                UsageQueryRequest {
                    range: minicore_host_core::UsageRangeKind::AllTime,
                    session: Some(dest.clone()),
                    top_sessions_limit: Some(1),
                    ..UsageQueryRequest::default()
                },
                CallOptions::default(),
            );
            let (result, (info, context)) = tokio::join!(query, async {
                if needs_metadata {
                    let (info, context) = tokio::join!(
                        session.info(CallOptions::default()),
                        session.context(CallOptions::default()),
                    );
                    (info.ok().map(Box::new), context.ok().map(Box::new))
                } else {
                    (None, None)
                }
            });
            let _ = tx
                .send(Msg::UsageSessionLoaded {
                    read,
                    target: dest,
                    result: result
                        .map(Box::new)
                        .map_err(|error| crate::fault::call_error_details(&error)),
                    info,
                    context,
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
        info: Option<SessionInfo>,
        context: Option<SessionContextSnapshot>,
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
        let stale = self
            .usage_cache
            .sessions
            .get(&target)
            .and_then(|cached| cached.source.as_ref())
            .zip(self.resident.find(&target))
            .is_some_and(|(source, session)| !session.identity_matches(source));
        if stale || std::mem::take(&mut self.usage_cache.session_dirty) {
            self.load_session_usage(target, true);
            return;
        }
        let state = match result {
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
        if self.resident.find(&target).is_none() {
            self.usage_cache
                .subagent_meta
                .insert(target, SubagentUsageMeta { info, context });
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

    pub(super) fn start_overall_usage_scan(&mut self, force_quota: bool) {
        let Overlay::Usage(state) = &self.overlay else {
            return;
        };
        let scope = state.overall_scope();
        self.abort_usage_scan();
        let request = UsageQueryRequest {
            range: scope.range.to_host_kind(),
            model: None,
            key_profile: None,
            include_delegated: scope.include_delegated,
            tz_offset_minutes: self.usage_tz_offset_minutes(),
            date: None,
            top_sessions_limit: Some(12),
            root_session: None,
            session: None,
        };

        let generation = self.usage_cache.generation;
        self.usage_cache.overall = Some((scope, UsageQueryState::Loading));
        self.usage_cache.layout.clear();
        let client = self.host.client.clone();
        let tx = self.host.tx.clone();
        let handle = tokio::spawn(async move {
            let result = client
                .usage_query(request, CallOptions::default())
                .await
                .map(Box::new)
                .map_err(|error| crate::fault::call_error_details(&error));
            let _ = tx
                .send(Msg::UsageOverallLoaded { generation, result })
                .await;
        })
        .abort_handle();
        self.usage_cache.scan_task = Some(handle);
        self.start_usage_quota_scan(generation, force_quota);
    }

    fn start_usage_quota_scan(&mut self, generation: u64, force: bool) {
        if !self.has_quota_capable_external_agents() {
            self.usage_cache.quota = None;
            return;
        }
        self.usage_cache.quota = Some(UsageQuotaState::Loading);
        let client = self.host.client.clone();
        let tx = self.host.tx.clone();
        let handle = tokio::spawn(async move {
            let result = client
                .usage_quota(
                    UsageQuotaRequest {
                        force,
                        profile: None,
                    },
                    CallOptions::default(),
                )
                .await
                .map(Box::new)
                .map_err(|error| crate::fault::call_error_details(&error));
            let _ = tx.send(Msg::UsageQuotaLoaded { generation, result }).await;
        })
        .abort_handle();
        self.usage_cache.quota_task = Some(handle);
    }

    pub(in crate::app) fn on_usage_quota_loaded(
        &mut self,
        generation: u64,
        result: Result<Box<UsageQuotaResult>, String>,
    ) {
        if generation != self.usage_cache.generation {
            return;
        }
        self.usage_cache.quota_task = None;
        self.usage_cache.quota = Some(match result {
            Ok(snapshot) => UsageQuotaState::Ready(snapshot),
            Err(error) => UsageQuotaState::Failed(error),
        });
        self.usage_cache.layout.clear();
    }

    pub(in crate::app) fn on_usage_overall_loaded(
        &mut self,
        generation: u64,
        result: Result<Box<UsageQueryResult>, String>,
    ) {
        if generation != self.usage_cache.generation
            || !matches!(self.overall_usage_state(), Some(UsageQueryState::Loading))
        {
            return;
        }
        self.usage_cache.scan_task = None;
        if std::mem::take(&mut self.usage_cache.scan_dirty) {
            self.refresh_usage_scope();
            return;
        }
        let state = match result {
            Ok(snapshot) => UsageQueryState::Ready(snapshot),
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

    pub(in crate::app) fn on_usage_session_tree_loaded(
        &mut self,
        generation: u64,
        root: SessionRef,
        result: Result<Box<UsageQueryResult>, String>,
    ) {
        if generation != self.usage_cache.generation
            || !self.session_tree_usage().is_some_and(|query| {
                query.root == root && matches!(query.state, SessionTreeState::Loading)
            })
        {
            return;
        }
        self.usage_cache.scan_task = None;
        if std::mem::take(&mut self.usage_cache.scan_dirty) {
            self.refresh_usage_scope();
            return;
        }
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
    }
}
