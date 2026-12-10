//! `/usage` full-screen view state, native `HostClient::usage_query` loading,
//! scoped query caching, and keyboard/mouse input handlers.

use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};

use crossterm::event::{KeyCode, KeyEvent};
use minicore_host_core::{
    ActivityEvent, ContextOccupancySource, ObservationEvent, SessionContextSnapshot, SessionInfo,
    UsageQueryRequest, UsageQueryResult, UsageQuotaRequest, UsageQuotaResult,
};
use minicore_host_protocol::{CallOptions, SessionIdentity, SessionRef};
use ratatui::Frame;
use ratatui::layout::{Position, Rect};
use ratatui::text::Line;

use super::{App, Msg, NoticeLevel, Overlay};
use crate::ui::theme::Styles;
use crate::ui::views::usage::{
    OverallRender, UsageChrome, UsageLayout, UsageLayoutKey, body_metrics, build_overall_lines,
    build_session_lines_scoped, heatmap_weeks_for_area, render_lines,
};
use crate::usage::{
    ContextUsage, OverallPane, OverallStats, SessionFeatures, SessionStats, UsageMetric,
    UsageRange, UsageTab, format_overall_summary_text, format_session_summary_text_scoped,
    overall_stats_from_host, session_stats_from_host,
};

/// Selectable target inside the `/usage` `Session` tab when delegated subagents exist.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum UsageSessionTarget {
    /// Current foreground main session (default).
    Main,
    /// One specific delegated subagent belonging to the current main session.
    Subagent {
        target: SessionRef,
        label: String,
        ephemeral: bool,
    },
    /// Combined rollup of main + all delegated subagents.
    Combined { subagents: usize },
}

impl UsageSessionTarget {
    fn key(&self) -> UsageTargetKey {
        match self {
            Self::Main => UsageTargetKey::Main,
            Self::Subagent { target, .. } => UsageTargetKey::Session(target.clone()),
            Self::Combined { .. } => UsageTargetKey::Combined,
        }
    }

    pub fn chip_label(&self) -> String {
        match self {
            Self::Main => "Main".to_owned(),
            Self::Subagent { label, .. } => label.clone(),
            Self::Combined { subagents } => format!("All (+{subagents})"),
        }
    }
}

/// Selection follows identity when task status changes reorder the target strip.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum UsageTargetKey {
    #[default]
    Main,
    Session(SessionRef),
    Combined,
}

impl UsageTargetKey {
    fn index(&self, targets: &[UsageSessionTarget]) -> usize {
        targets
            .iter()
            .position(|target| target.key() == *self)
            .unwrap_or(0)
    }
}

/// Optional context/configuration for a nonresident usage target.
#[derive(Default)]
pub struct SubagentUsageMeta {
    pub info: Option<SessionInfo>,
    pub context: Option<SessionContextSnapshot>,
}

/// State owned by `Overlay::Usage`.
#[derive(Clone, Debug)]
pub struct UsageOverlay {
    pub tab: UsageTab,
    pub metric: UsageMetric,
    pub range: UsageRange,
    pub pane: OverallPane,
    pub include_delegated: bool,
    pub selected_session: usize,
    selected_target: UsageTargetKey,
    pub scroll: usize,
}

impl UsageOverlay {
    pub fn new(tab: UsageTab) -> Self {
        Self {
            tab,
            metric: UsageMetric::Tokens,
            range: UsageRange::AllTime,
            pane: OverallPane::Models,
            include_delegated: true,
            selected_session: 0,
            selected_target: UsageTargetKey::Main,
            scroll: 0,
        }
    }

    fn overall_scope(&self) -> OverallScope {
        OverallScope {
            range: self.range,
            include_delegated: self.include_delegated,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct OverallScope {
    range: UsageRange,
    include_delegated: bool,
}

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

enum SessionTreeState {
    Loading,
    Ready,
    Failed,
}

struct SessionTreeUsage {
    root: SessionRef,
    state: SessionTreeState,
    // A previous successful response may still supply navigation labels.
    // Only Ready authorizes displaying its totals.
    snapshot: Option<Box<UsageQueryResult>>,
}

/// Scoped Host `usage.query` snapshots,
/// laid-out `/usage` body cache, and cancellable background query handles.
#[derive(Default)]
pub struct UsageCache {
    pub(crate) sessions: HashMap<SessionRef, SessionUsage>,
    overall: Option<(OverallScope, UsageQueryState)>,
    quota: Option<UsageQuotaState>,
    session_tree: Option<SessionTreeUsage>,
    pub subagent_meta: HashMap<SessionRef, SubagentUsageMeta>,
    pub generation: u64,
    pub revision: u64,
    session_task: Option<(SessionRef, u64, tokio::task::AbortHandle)>,
    session_dirty: bool,
    scan_dirty: bool,
    /// Identity captured with the visible tab hit rectangles, not the latest task order.
    target_hits: Vec<UsageTargetKey>,
    pub layout: UsageLayout,
    pub scan_task: Option<tokio::task::AbortHandle>,
    pub quota_task: Option<tokio::task::AbortHandle>,
    #[cfg(test)]
    pub clock_override: Option<(jiff::Timestamp, jiff::tz::TimeZone)>,
}

impl UsageCache {
    fn bump(&mut self) {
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
            UsageTab::Overall => self.start_overall_usage_scan(),
        }
    }

    pub fn close_usage(&mut self) {
        self.abort_usage_scan();
        self.usage_cache.layout.clear();
        self.usage_cache.target_hits.clear();
        if matches!(self.overlay, Overlay::Usage(_)) {
            self.close_overlay();
        }
    }

    pub(super) fn abort_usage_scan(&mut self) {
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
        for item in super::overlay::async_tasks_for(self, &root) {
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
            let target = super::overlay::session_target(summary);
            if seen.insert(target.clone()) {
                let label = summary
                    .title
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|s| crate::wrap::sanitize(s).into_owned())
                    .unwrap_or_else(|| {
                        format!("#{}", super::overlay::short_session_id(summary.id.as_str()))
                    });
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
                    let label = row
                        .member_name
                        .as_deref()
                        .or(row.title.as_deref())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(|s| crate::wrap::sanitize(s).into_owned())
                        .unwrap_or_else(|| {
                            format!(
                                "#{}",
                                super::overlay::short_session_id(row.session_id.as_str())
                            )
                        });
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
                    super::overlay::short_session_id(target.session_id.as_str())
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

    fn selected_usage_target(&self) -> (Vec<UsageSessionTarget>, usize) {
        let targets = self.session_usage_targets();
        let idx = match &self.overlay {
            Overlay::Usage(u) => u.selected_target.index(&targets),
            _ => 0,
        };
        (targets, idx)
    }

    fn select_usage_target(&mut self, index: usize) {
        let Some(target) = self
            .session_usage_targets()
            .get(index)
            .map(UsageSessionTarget::key)
        else {
            return;
        };
        self.select_usage_target_key(target);
    }

    fn select_usage_target_key(&mut self, target: UsageTargetKey) {
        if let Overlay::Usage(u) = &mut self.overlay
            && u.selected_target != target
        {
            u.selected_target = target;
            u.scroll = 0;
            self.scan_selected_session_target();
        }
    }

    fn scan_selected_session_target(&mut self) {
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

    fn session_tree_usage(&self) -> Option<&SessionTreeUsage> {
        let session = self.resident.current()?;
        self.usage_cache.session_tree.as_ref().filter(|query| {
            query.root.agent_id == session.info.agent_id && query.root.session_id == session.info.id
        })
    }

    fn spawn_session_tree_query(&mut self, generation: u64, root: SessionRef) {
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
        let (now, tz) = self.usage_clock();
        let tz_offset_minutes = now.to_zoned(tz).offset().seconds() / 60;
        let request = UsageQueryRequest {
            range: minicore_host_core::UsageRangeKind::AllTime,
            model: None,
            key_profile: None,
            include_delegated: true,
            tz_offset_minutes,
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

    fn abort_session_usage(&mut self) {
        if let Some((_, _, task)) = self.usage_cache.session_task.take() {
            task.abort();
        }
        self.usage_cache.session_dirty = false;
    }

    pub(crate) fn session_usage_result(&self, target: &SessionRef) -> Option<&UsageQueryResult> {
        let cached = self.usage_cache.sessions.get(target)?;
        if let (Some(source), Some(session)) = (&cached.source, self.resident.find(target))
            && !session.identity_matches(source)
        {
            return None;
        }
        match &cached.state {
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

    /// A visible Session/Tasks target has one query. Committed events during it
    /// request one follow-up instead of launching concurrent scans.
    pub(super) fn load_session_usage(&mut self, target: SessionRef, refresh: bool) {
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

    pub(super) fn on_usage_session_loaded(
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
                self.notice(NoticeLevel::Error, format!("Usage query failed: {error}"));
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

    /// Refresh only at committed usage boundaries, not for streaming tokens.
    pub(super) fn observe_usage_event(&mut self, event: &ObservationEvent) {
        if !matches!(
            event,
            ObservationEvent::Activity(
                ActivityEvent::ModelFinished { .. } | ActivityEvent::TurnFinished { .. }
            )
        ) {
            return;
        }
        let Some(source) = super::control::event_session(event) else {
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

    pub(super) fn refresh_usage_for(&mut self, target: &SessionRef) {
        let visible = (self.is_tasks_sidebar_visible()
            && self
                .tasks_sidebar()
                .and_then(|tb| tb.selected_target.as_ref())
                == Some(target))
            || (self.is_sessions_sidebar_visible()
                && self
                    .selected_session()
                    .is_some_and(|s| super::overlay::session_target(s) == *target))
            || matches!(&self.overlay, Overlay::Usage(u) if u.tab == UsageTab::Session && match &u.selected_target {
                UsageTargetKey::Main => self.resident.current().is_some_and(|s| s.address() == *target),
                UsageTargetKey::Session(selected) => selected == target,
                UsageTargetKey::Combined => false,
            });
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

    fn refresh_usage_scope(&mut self) {
        match &self.overlay {
            Overlay::Usage(u) if u.tab == UsageTab::Overall => self.start_overall_usage_scan(),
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

    fn overall_usage_state(&self) -> Option<&UsageQueryState> {
        let Overlay::Usage(state) = &self.overlay else {
            return None;
        };
        let (scope, snapshot) = self.usage_cache.overall.as_ref()?;
        (state.tab == UsageTab::Overall && *scope == state.overall_scope()).then_some(snapshot)
    }

    pub(super) fn overall_usage_result(&self) -> Option<&UsageQueryResult> {
        match self.overall_usage_state()? {
            UsageQueryState::Ready(snapshot) => Some(snapshot),
            _ => None,
        }
    }

    fn start_overall_usage_scan(&mut self) {
        self.start_overall_usage_scan_inner(false);
    }

    fn start_overall_usage_scan_inner(&mut self, force_quota: bool) {
        let Overlay::Usage(state) = &self.overlay else {
            return;
        };
        let scope = state.overall_scope();
        self.abort_usage_scan();
        let (now, tz) = self.usage_clock();
        let tz_offset_minutes = now.to_zoned(tz).offset().seconds() / 60;
        let request = UsageQueryRequest {
            range: scope.range.to_host_kind(),
            model: None,
            key_profile: None,
            include_delegated: scope.include_delegated,
            tz_offset_minutes,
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
        if !self.has_external_harness_agents() {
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

    pub(super) fn on_usage_quota_loaded(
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

    pub(super) fn on_usage_overall_loaded(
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

    pub(super) fn on_usage_session_tree_loaded(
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
                self.notice(
                    NoticeLevel::Error,
                    format!("Combined usage query failed: {error}"),
                );
            }
        }
        self.usage_cache.bump();
    }

    pub(super) fn on_usage_key(&mut self, key: KeyEvent) {
        let ctrl = super::keys::is_ctrl(key);
        let plain = super::keys::is_plain(key);
        let code = super::keys::ascii_key(key.code);
        let (session_targets_len, target_index) = if matches!(
            &self.overlay,
            Overlay::Usage(u) if u.tab == UsageTab::Session
        ) {
            let (targets, index) = self.selected_usage_target();
            (targets.len(), index)
        } else {
            (0, 0)
        };
        match code {
            KeyCode::Esc => self.close_usage(),
            KeyCode::Char('q') if plain => self.close_usage(),
            KeyCode::Char('c') if ctrl => self.close_usage(),
            KeyCode::Tab | KeyCode::BackTab if !ctrl => {
                let next_tab = if let Overlay::Usage(u) = &mut self.overlay {
                    u.tab = u.tab.toggle();
                    u.scroll = 0;
                    Some(u.tab)
                } else {
                    None
                };
                if let Some(tab) = next_tab {
                    match tab {
                        UsageTab::Session => self.scan_selected_session_target(),
                        UsageTab::Overall => self.start_overall_usage_scan_inner(true),
                    }
                }
            }
            KeyCode::Left | KeyCode::Char('[') if plain && session_targets_len > 1 => {
                self.select_usage_target(
                    (target_index + session_targets_len - 1) % session_targets_len,
                );
            }
            KeyCode::Right | KeyCode::Char(']') if plain && session_targets_len > 1 => {
                self.select_usage_target((target_index + 1) % session_targets_len);
            }
            KeyCode::Left | KeyCode::Right if plain => {
                let next_tab = if let Overlay::Usage(u) = &mut self.overlay {
                    u.tab = u.tab.toggle();
                    u.scroll = 0;
                    Some(u.tab)
                } else {
                    None
                };
                if let Some(tab) = next_tab {
                    match tab {
                        UsageTab::Session => self.scan_selected_session_target(),
                        UsageTab::Overall => self.start_overall_usage_scan_inner(true),
                    }
                }
            }
            KeyCode::Char('a') if plain && session_targets_len > 1 => {
                let all = session_targets_len - 1;
                self.select_usage_target(if target_index == all { 0 } else { all });
            }
            KeyCode::Char(ch @ '0'..='9') if plain && session_targets_len > 1 => {
                self.select_usage_target((ch as u8 - b'0') as usize);
            }
            KeyCode::Char('m') if plain => {
                if let Overlay::Usage(u) = &mut self.overlay
                    && u.tab == UsageTab::Overall
                {
                    u.metric = u.metric.next();
                }
            }
            KeyCode::Char('t') if plain => {
                let changed = if let Overlay::Usage(u) = &mut self.overlay
                    && u.tab == UsageTab::Overall
                {
                    u.range = u.range.next();
                    u.selected_session = 0;
                    true
                } else {
                    false
                };
                if changed {
                    self.start_overall_usage_scan();
                }
            }
            KeyCode::Char(ch @ '1'..='5') if plain => {
                let target_range = match ch {
                    '1' => UsageRange::Days7,
                    '2' => UsageRange::Days30,
                    '3' => UsageRange::Days90,
                    '4' => UsageRange::Year1,
                    _ => UsageRange::AllTime,
                };
                let changed = if let Overlay::Usage(u) = &mut self.overlay
                    && u.tab == UsageTab::Overall
                {
                    if u.range != target_range {
                        u.range = target_range;
                        u.selected_session = 0;
                        true
                    } else {
                        false
                    }
                } else {
                    false
                };
                if changed {
                    self.start_overall_usage_scan();
                }
            }
            KeyCode::Char('k') if plain => {
                if let Overlay::Usage(u) = &mut self.overlay
                    && u.tab == UsageTab::Overall
                {
                    u.pane = u.pane.next();
                    u.selected_session = 0;
                }
            }
            KeyCode::Char('d') if plain => {
                let changed = if let Overlay::Usage(u) = &mut self.overlay
                    && u.tab == UsageTab::Overall
                {
                    u.include_delegated = !u.include_delegated;
                    u.selected_session = 0;
                    true
                } else {
                    false
                };
                if changed {
                    self.start_overall_usage_scan();
                }
            }
            KeyCode::Char('r') if plain => {
                let tab = match &self.overlay {
                    Overlay::Usage(u) => Some(u.tab),
                    _ => None,
                };
                if let Some(tab) = tab {
                    match tab {
                        UsageTab::Session => self.scan_selected_session_target(),
                        UsageTab::Overall => self.start_overall_usage_scan_inner(true),
                    }
                }
            }
            KeyCode::Char('c') if plain => self.copy_usage_summary(),
            KeyCode::Enter if plain => self.open_selected_usage_session(),
            KeyCode::Up => {
                let sessions_mode = matches!(
                    &self.overlay,
                    Overlay::Usage(u)
                        if u.tab == UsageTab::Overall && u.pane == OverallPane::Sessions
                );
                if sessions_mode {
                    if let Overlay::Usage(u) = &mut self.overlay {
                        u.selected_session = u.selected_session.saturating_sub(1);
                    }
                } else if let Overlay::Usage(u) = &mut self.overlay {
                    u.scroll = u.scroll.saturating_sub(1);
                }
            }
            KeyCode::Down => {
                let sessions_mode = matches!(
                    &self.overlay,
                    Overlay::Usage(u)
                        if u.tab == UsageTab::Overall && u.pane == OverallPane::Sessions
                );
                if sessions_mode {
                    let count = self
                        .overall_usage_result()
                        .map_or(0, |h| h.top_sessions.len().min(8));
                    if let Overlay::Usage(u) = &mut self.overlay
                        && count > 0
                    {
                        u.selected_session = (u.selected_session + 1).min(count - 1);
                    }
                } else if let Overlay::Usage(u) = &mut self.overlay {
                    u.scroll = u.scroll.saturating_add(1);
                }
            }
            KeyCode::PageUp => {
                if let Overlay::Usage(u) = &mut self.overlay {
                    u.scroll = u.scroll.saturating_sub(8);
                }
            }
            KeyCode::PageDown => {
                if let Overlay::Usage(u) = &mut self.overlay {
                    u.scroll = u.scroll.saturating_add(8);
                }
            }
            _ => {}
        }
    }

    fn open_selected_usage_session(&mut self) {
        let Overlay::Usage(state) = &self.overlay else {
            return;
        };
        if state.tab != UsageTab::Overall || state.pane != OverallPane::Sessions {
            return;
        }
        let selected = state.selected_session;
        let Some(host) = self.overall_usage_result() else {
            return;
        };
        let Some(row) = host.top_sessions.get(selected) else {
            return;
        };
        let target = SessionRef {
            agent_id: row.agent_id.clone(),
            session_id: row.session_id.clone(),
        };
        self.close_usage();
        self.open_session(target);
    }

    pub(super) fn on_usage_mouse(
        &mut self,
        cell: (u16, u16),
        click: bool,
        scroll_delta: isize,
    ) -> bool {
        if scroll_delta != 0 {
            if let Overlay::Usage(u) = &mut self.overlay {
                u.scroll = u.scroll.saturating_add_signed(scroll_delta);
            }
            return true;
        }
        if !click {
            return false;
        }
        let pos = Position::new(cell.0, cell.1);
        let back_btn = self.hits.usage_hit.back_btn;
        let session_tab = self.hits.usage_hit.session_tab;
        let overall_tab = self.hits.usage_hit.overall_tab;
        if let Some((_, target_idx)) = self
            .hits
            .usage_hit
            .target_hits
            .iter()
            .find(|(rect, _)| rect.contains(pos))
            .copied()
        {
            if let Some(target) = self.usage_cache.target_hits.get(target_idx).cloned() {
                self.select_usage_target_key(target);
            }
            return true;
        }
        if session_tab.contains(pos) {
            if let Overlay::Usage(u) = &mut self.overlay
                && u.tab != UsageTab::Session
            {
                u.tab = UsageTab::Session;
                u.scroll = 0;
                self.scan_selected_session_target();
                return true;
            }
            return false;
        }
        if overall_tab.contains(pos) {
            if let Overlay::Usage(u) = &mut self.overlay
                && u.tab != UsageTab::Overall
            {
                u.tab = UsageTab::Overall;
                u.scroll = 0;
                self.start_overall_usage_scan();
                return true;
            }
            return false;
        }
        if back_btn.contains(pos) {
            self.close_usage();
            return true;
        }
        false
    }

    fn copy_usage_summary(&mut self) {
        let Overlay::Usage(state) = &self.overlay else {
            return;
        };
        let tab = state.tab;
        let metric = state.metric;
        let range = state.range;
        let text = match tab {
            UsageTab::Session => {
                let (targets, idx) = self.selected_usage_target();
                let target = targets
                    .get(idx)
                    .cloned()
                    .unwrap_or(UsageSessionTarget::Main);
                let Some(stats) = self.compute_session_target_stats(&target) else {
                    return;
                };
                let combined = matches!(target, UsageSessionTarget::Combined { .. });
                format_session_summary_text_scoped(&stats, combined)
            }
            UsageTab::Overall => {
                let Some(stats) = self.compute_current_overall_stats(metric, 24) else {
                    return;
                };
                format_overall_summary_text(&stats, metric, range)
            }
        };
        if let Err(error) = crate::clipboard::check(&text) {
            self.notice(NoticeLevel::Error, error);
            return;
        }
        self.copy_with_label(text, "Copied usage summary");
    }

    pub fn draw_usage_view(&mut self, frame: &mut Frame, area: Rect, styles: Styles) {
        let Overlay::Usage(state) = &self.overlay else {
            return;
        };
        let tab = state.tab;
        let metric = state.metric;
        let range = state.range;
        let pane = state.pane;
        let include_delegated = state.include_delegated;
        let selected_session = state.selected_session;
        let scroll = state.scroll;
        let has_session = self.resident.current().is_some();

        let (targets, selected_target) = if tab == UsageTab::Session {
            self.selected_usage_target()
        } else {
            (Vec::new(), 0)
        };
        self.usage_cache.target_hits = targets.iter().map(UsageSessionTarget::key).collect();
        let target_labels: Vec<String> =
            targets.iter().map(UsageSessionTarget::chip_label).collect();
        let active_target = targets
            .get(selected_target)
            .cloned()
            .unwrap_or(UsageSessionTarget::Main);
        let has_target_bar = tab == UsageTab::Session && target_labels.len() > 1;

        let main_title = self.resident.current().map(|s| {
            s.info
                .title
                .as_deref()
                .filter(|t| !t.trim().is_empty())
                .unwrap_or(s.info.id.as_str())
                .to_owned()
        });
        let session_title = match &active_target {
            UsageSessionTarget::Main => main_title,
            UsageSessionTarget::Subagent {
                label, ephemeral, ..
            } => Some(format!(
                "{label} · subagent{}",
                if *ephemeral { " (memory)" } else { "" }
            )),
            UsageSessionTarget::Combined { subagents } => {
                let base = main_title.unwrap_or_else(|| "Session".to_owned());
                Some(format!(
                    "{base} · Main + {subagents} {}",
                    if *subagents == 1 {
                        "subagent"
                    } else {
                        "subagents"
                    }
                ))
            }
        };

        let fb = crate::ui::views::feedback(self, styles);
        let chrome = UsageChrome {
            tab,
            range,
            pane,
            include_delegated,
            session_title: session_title.as_deref(),
            session_targets: if has_target_bar { &target_labels } else { &[] },
            selected_target,
            feedback: fb.as_ref(),
            scroll,
        };

        let Some((content_w, compact_v)) = body_metrics(area, tab, has_target_bar) else {
            let (hit, clamped, surface) = render_lines(frame, area, styles, &chrome, &[], None);
            self.hits.usage_hit = hit;
            self.view.view_surface = Some(surface);
            if let Overlay::Usage(u) = &mut self.overlay {
                u.scroll = clamped;
                u.selected_target = active_target.key();
            }
            return;
        };

        let (cache_revision, data_fingerprint) = if tab == UsageTab::Session {
            (
                self.usage_cache.revision,
                self.session_usage_fingerprint(&active_target),
            )
        } else {
            // Only the matching Host snapshot invalidates the Overall body.
            (0, 0)
        };
        let key = UsageLayoutKey {
            cache_revision,
            tab,
            metric,
            range,
            pane,
            include_delegated,
            selected_session,
            selected_target,
            targets_count: target_labels.len(),
            has_session,
            data_fingerprint,
            content_w,
            compact_v,
            styles,
        };

        if !self.usage_cache.layout.matches(&key) {
            let (lines, clamped_selected) = match tab {
                UsageTab::Session => {
                    if let Some(stats) = self.compute_session_target_stats(&active_target) {
                        let combined = matches!(active_target, UsageSessionTarget::Combined { .. });
                        let context_label = match (combined, stats.context.source) {
                            (true, ContextOccupancySource::ExternalReported) => {
                                "MAIN CONTEXT WINDOW (REPORTED)"
                            }
                            (false, ContextOccupancySource::ExternalReported) => {
                                "CONTEXT WINDOW (REPORTED)"
                            }
                            (true, ContextOccupancySource::LastRequest) => {
                                "MAIN CONTEXT WINDOW (LAST REQ)"
                            }
                            (false, ContextOccupancySource::LastRequest) => {
                                "CONTEXT WINDOW (LAST REQ)"
                            }
                            (true, ContextOccupancySource::Unknown) => "MAIN CONTEXT WINDOW",
                            (false, ContextOccupancySource::Unknown) => "CONTEXT WINDOW",
                        };
                        (
                            build_session_lines_scoped(
                                has_session,
                                &stats,
                                context_label,
                                content_w,
                                compact_v,
                                styles,
                            ),
                            selected_session,
                        )
                    } else {
                        (
                            self.session_usage_message(&active_target, content_w, styles),
                            selected_session,
                        )
                    }
                }
                UsageTab::Overall => {
                    let (quota, quota_loading, quota_error) = match self.usage_cache.quota.as_ref()
                    {
                        Some(UsageQuotaState::Ready(snapshot)) => {
                            (Some(snapshot.as_ref()), false, None)
                        }
                        Some(UsageQuotaState::Loading) => (None, true, None),
                        Some(UsageQuotaState::Failed(err)) => (None, false, Some(err.as_str())),
                        None => (None, false, None),
                    };
                    if let Some(stats) =
                        self.compute_current_overall_stats(metric, heatmap_weeks_for_area(area))
                    {
                        let clamped_selected =
                            selected_session.min(stats.top_sessions.len().saturating_sub(1));
                        let lines = build_overall_lines(
                            &OverallRender {
                                stats: &stats,
                                metric,
                                range,
                                pane,
                                selected_session: clamped_selected,
                                quota,
                                quota_loading,
                                quota_error,
                            },
                            content_w,
                            compact_v,
                            styles,
                        );
                        (lines, clamped_selected)
                    } else {
                        let line =
                            if matches!(self.overall_usage_state(), Some(UsageQueryState::Loading))
                            {
                                Line::styled("Loading usage from Host…", styles.dim())
                            } else {
                                Line::styled("Usage unavailable · r retry", styles.failure())
                            };
                        let mut lines = vec![line];
                        crate::ui::views::usage::append_quota_section(
                            &mut lines,
                            quota,
                            quota_loading,
                            quota_error,
                            content_w,
                            compact_v,
                            styles,
                        );
                        (lines, 0)
                    }
                }
            };
            let mut stored_key = key;
            stored_key.selected_session = clamped_selected;
            self.usage_cache
                .layout
                .store(stored_key, lines, clamped_selected);
        }

        let (lines, clamped_selected) = self.usage_cache.layout.lines_and_selected();
        let (hit, clamped, surface) =
            render_lines(frame, area, styles, &chrome, lines, self.view.selection);
        self.hits.usage_hit = hit;
        self.view.view_surface = Some(surface);
        if let Overlay::Usage(u) = &mut self.overlay {
            u.scroll = clamped;
            u.selected_session = clamped_selected;
            u.selected_target = active_target.key();
        }
    }

    fn session_usage_fingerprint(&self, active_target: &UsageSessionTarget) -> u64 {
        let mut h = DefaultHasher::new();
        active_target.hash(&mut h);
        match active_target {
            UsageSessionTarget::Main => {
                if let Some(session) = self.resident.current() {
                    self.hash_session_usage_facts(&mut h, session);
                }
            }
            UsageSessionTarget::Subagent { target, .. } => {
                if let Some(session) = self.resident.find(target) {
                    self.hash_session_usage_facts(&mut h, session);
                } else {
                    if let Some(meta) = self.usage_cache.subagent_meta.get(target) {
                        meta.info
                            .as_ref()
                            .map(|i| i.config.model.as_str())
                            .hash(&mut h);
                        let ctx = ContextUsage::from_context(meta.context.as_ref(), None);
                        ctx.used.hash(&mut h);
                        ctx.limit.hash(&mut h);
                        std::mem::discriminant(&ctx.source).hash(&mut h);
                    }
                }
            }
            UsageSessionTarget::Combined { subagents } => {
                subagents.hash(&mut h);
                if let Some(session) = self.resident.current() {
                    self.hash_session_usage_facts(&mut h, session);
                }
            }
        }
        h.finish()
    }

    fn hash_session_usage_facts(&self, h: &mut DefaultHasher, session: &super::Session) {
        session.epoch.hash(h);
        crate::usage::host_timestamp_to_jiff(session.info.last_activity_at)
            .as_nanosecond()
            .hash(h);
        let cfg = &session.info.config;
        let model_desc = self.catalog.models.iter().find(|m| m.model == cfg.model);
        let declared_window = self.declared_context_window(session);
        let ctx = ContextUsage::from_context(session.context.as_ref(), declared_window)
            .with_live(session.live.as_ref(), declared_window);
        ctx.used.hash(h);
        ctx.limit.hash(h);
        std::mem::discriminant(&ctx.source).hash(h);
        cfg.model.as_str().hash(h);
        cfg.source.as_str().hash(h);
        model_desc.map(|m| m.supports_web_search).hash(h);
        model_desc
            .and_then(|m| m.web_search)
            .map(|w| std::mem::discriminant(&w))
            .hash(h);
        crate::ui::sheets::reasoning_label(cfg.reasoning).hash(h);
        cfg.web_search.map(|w| std::mem::discriminant(&w)).hash(h);
        std::mem::discriminant(&cfg.execution.approval).hash(h);
        self.host.remote.as_ref().map(|r| r.tls).hash(h);
        let provider_desc =
            model_desc.and_then(|m| self.catalog.providers.iter().find(|p| p.name == m.provider));
        if let Some(provider) = provider_desc {
            provider.name.hash(h);
            std::mem::discriminant(&provider.api).hash(h);
            provider.default_network.hash(h);
            provider.active_network.hash(h);
            provider.custom_header_count.hash(h);
        }
        if let Some(resources) = &self.catalog.host_resources {
            resources.default_network.hash(h);
        }
        let active_net = provider_desc
            .map(|p| p.active_network.as_str())
            .or_else(|| {
                self.catalog
                    .host_resources
                    .as_ref()
                    .map(|r| r.default_network.as_str())
            })
            .unwrap_or(minicore_host_core::DIRECT_NETWORK);
        active_net.hash(h);
        if let Some(net) = self.catalog.networks.iter().find(|n| n.name == active_net) {
            net.description.hash(h);
            net.proxy.hash(h);
            net.has_ca_cert.hash(h);
        }
        std::mem::discriminant(&session.info.mode).hash(h);
        cfg.execution.compaction.enabled.hash(h);
        cfg.execution.compaction.trigger_percent.hash(h);
        cfg.execution.compaction.target_percent.hash(h);
        cfg.tools.len().hash(h);
        for tool in &cfg.tools {
            tool.name.hash(h);
        }
    }

    fn session_usage_message(
        &self,
        target: &UsageSessionTarget,
        width: usize,
        styles: Styles,
    ) -> Vec<Line<'static>> {
        let loading = match target {
            UsageSessionTarget::Main => self
                .resident
                .current()
                .is_some_and(|s| self.usage_reading(&s.address())),
            UsageSessionTarget::Subagent { target, .. } => self.usage_reading(target),
            UsageSessionTarget::Combined { .. } => self
                .session_tree_usage()
                .is_some_and(|query| matches!(query.state, SessionTreeState::Loading)),
        };
        let (text, style) = if loading {
            ("Loading usage from Host…", styles.dim())
        } else {
            ("Usage unavailable · r retry", styles.failure())
        };
        crate::wrap::wrap(text, width)
            .into_iter()
            .map(|row| Line::styled(row, style))
            .collect()
    }

    fn compute_session_target_stats(&self, target: &UsageSessionTarget) -> Option<SessionStats> {
        let (result, info, context, live, is_main) = match target {
            UsageSessionTarget::Main => {
                let session = self.resident.current()?;
                (
                    self.session_usage_result(&session.address())?,
                    Some(&session.info),
                    session.context.as_ref(),
                    session.live.as_ref(),
                    true,
                )
            }
            UsageSessionTarget::Subagent { target, .. } => {
                let result = self.session_usage_result(target)?;
                let (info, context, live) = if let Some(session) = self.resident.find(target) {
                    (
                        Some(&session.info),
                        session.context.as_ref(),
                        session.live.as_ref(),
                    )
                } else {
                    let metadata = self.usage_cache.subagent_meta.get(target);
                    (
                        metadata.and_then(|m| m.info.as_ref()),
                        metadata.and_then(|m| m.context.as_ref()),
                        None,
                    )
                };
                (result, info, context, live, false)
            }
            UsageSessionTarget::Combined { .. } => {
                let session = self.resident.current()?;
                let query = self.session_tree_usage()?;
                if !matches!(query.state, SessionTreeState::Ready) {
                    return None;
                }
                (
                    query.snapshot.as_deref()?,
                    Some(&session.info),
                    session.context.as_ref(),
                    session.live.as_ref(),
                    true,
                )
            }
        };
        let declared_window = info.and_then(|info| {
            self.catalog
                .models
                .iter()
                .find(|model| model.model == info.config.model)
                .map(|model| model.context_window)
        });
        let mut stats = session_stats_from_host(result, context, declared_window);
        stats.context = stats.context.with_live(live, declared_window);
        stats.features = info.map(|info| self.session_features_for(info, is_main));
        Some(stats)
    }

    fn session_features_for(&self, info: &SessionInfo, is_main: bool) -> SessionFeatures {
        use minicore_host_core::ProviderApi;
        use minicore_host_protocol::{ApprovalMode, WebSearchMode};

        let cfg = &info.config;
        let model_desc = self.catalog.models.iter().find(|m| m.model == cfg.model);
        let provider_desc =
            model_desc.and_then(|m| self.catalog.providers.iter().find(|p| p.name == m.provider));
        let model_api = provider_desc.map(|p| match p.api {
            ProviderApi::Responses => "responses",
            ProviderApi::ChatCompletions => "chat",
            ProviderApi::Agy => "agy",
        });
        let (web_search, web_search_active) = if model_desc.is_some_and(|m| !m.supports_web_search)
        {
            ("n/a".to_owned(), false)
        } else {
            let effective = if is_main {
                self.web_search()
            } else {
                cfg.web_search.or_else(|| model_desc?.web_search)
            };
            match effective {
                Some(WebSearchMode::Live) => ("live (hosted)".to_owned(), true),
                Some(WebSearchMode::Cached) => ("cached (hosted)".to_owned(), true),
                _ => ("off".to_owned(), false),
            }
        };
        let approval_auto = cfg.execution.approval == ApprovalMode::Auto;
        let approval = crate::app::overlay::approval_label(cfg.execution.approval).to_owned();
        let outbound = {
            let default_name = provider_desc
                .map(|p| p.default_network.as_str())
                .or_else(|| {
                    self.catalog
                        .host_resources
                        .as_ref()
                        .map(|r| r.default_network.as_str())
                })
                .unwrap_or(minicore_host_core::DIRECT_NETWORK);
            let name = provider_desc
                .map(|p| p.active_network.as_str())
                .unwrap_or(default_name);
            let overridden = name != default_name;
            let headers = provider_desc.map_or(0, |p| p.custom_header_count);
            if name == minicore_host_core::DIRECT_NETWORK && !overridden && headers == 0 {
                None
            } else {
                let base = if name == minicore_host_core::DIRECT_NETWORK {
                    if overridden {
                        "direct (override)".to_owned()
                    } else {
                        "direct".to_owned()
                    }
                } else if let Some(net) = self.catalog.networks.iter().find(|n| n.name == name) {
                    match (&net.description, &net.proxy) {
                        (Some(desc), _) if !desc.trim().is_empty() => format!("{name} ({desc})"),
                        (_, Some(proxy)) => format!("{name} ({proxy})"),
                        (_, None) if net.has_ca_cert => format!("{name} (custom CA)"),
                        _ => name.to_owned(),
                    }
                } else {
                    name.to_owned()
                };
                Some(match headers {
                    0 => base,
                    1 => format!("{base} · 1 header"),
                    n => format!("{base} · {n} headers"),
                })
            }
        };
        let remote = self.host.remote.as_ref().map(|r| {
            if r.tls {
                "on (wss)".to_owned()
            } else {
                "on (ws)".to_owned()
            }
        });
        let storage = crate::ui::sheets::storage_label(info.mode).to_owned();
        let compaction = if !cfg.source.is_native() {
            format!("external ({})", cfg.source.as_str())
        } else if cfg.execution.compaction.enabled {
            format!(
                "on (trigger {}% · target {}%)",
                cfg.execution.compaction.trigger_percent, cfg.execution.compaction.target_percent
            )
        } else {
            "off".to_owned()
        };
        let tools = cfg.tools.iter().map(|t| t.name.clone()).collect();
        SessionFeatures {
            model: cfg.model.as_str().to_owned(),
            model_api,
            reasoning: crate::ui::sheets::reasoning_label(cfg.reasoning).to_owned(),
            web_search,
            web_search_active,
            approval,
            approval_auto,
            outbound,
            remote,
            storage,
            compaction,
            tools,
        }
    }

    fn compute_current_overall_stats(
        &self,
        metric: UsageMetric,
        weeks: usize,
    ) -> Option<OverallStats> {
        let host_result = self.overall_usage_result()?;
        let (now, tz) = self.usage_clock();
        Some(overall_stats_from_host(
            host_result,
            metric,
            weeks,
            now,
            &tz,
        ))
    }

    fn usage_clock(&self) -> (jiff::Timestamp, jiff::tz::TimeZone) {
        #[cfg(test)]
        if let Some((now, tz)) = &self.usage_cache.clock_override {
            return (*now, tz.clone());
        }
        (jiff::Timestamp::now(), jiff::tz::TimeZone::system())
    }
}

#[cfg(test)]
#[path = "usage_tests.rs"]
mod tests;
