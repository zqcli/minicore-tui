//! `/usage` full-screen view state, native `HostClient::usage_query` loading,
//! per-session telemetry rollup, and keyboard/mouse input handlers.

use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};

use crossterm::event::{KeyCode, KeyEvent};
use minicore_host_core::{
    HistoryRecordData, SessionContextSnapshot, SessionInfo, UsageQueryRequest, UsageQueryResult,
};
use minicore_host_protocol::{CallOptions, SessionIdentity, SessionRef};
use ratatui::Frame;
use ratatui::layout::{Position, Rect};
use ratatui::text::Line;

use super::{App, Msg, NoticeLevel, Overlay};
use crate::history::HistoryWindow;
use crate::ui::theme::Styles;
use crate::ui::views::usage::{
    OverallRender, UsageChrome, UsageLayout, UsageLayoutKey, body_metrics, build_overall_lines,
    build_session_lines_scoped, heatmap_weeks_for_area, render_lines,
};
use crate::usage::{
    ContextUsage, OverallPane, OverallStats, SessionFeatures, SessionRollup, SessionStats,
    UsageMetric, UsageRange, UsageTab, compute_session_stats, format_overall_summary_text,
    format_session_summary_text, overall_stats_from_host, session_stats_from_host,
};

const SCAN_PAGE_SIZE: u64 = 200;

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

/// Cached live/fallback metadata for one inspected subagent in `/usage`.
#[derive(Default)]
pub struct SubagentUsageMeta {
    pub info: Option<SessionInfo>,
    pub context: Option<SessionContextSnapshot>,
    pub host_fallback: Option<UsageQueryResult>,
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

enum OverallUsage {
    Loading,
    Ready(Box<UsageQueryResult>),
    Failed,
}

enum SessionTreeState {
    Loading,
    Ready,
    Failed(String),
}

struct SessionTreeUsage {
    root: SessionRef,
    state: SessionTreeState,
    // A previous successful response may still supply navigation labels.
    // Only Ready authorizes displaying its totals.
    snapshot: Option<Box<UsageQueryResult>>,
}

/// Cached per-session numeric rollups, Host `usage.query` snapshots,
/// laid-out `/usage` body cache, and cancellable background query handles.
#[derive(Default)]
pub struct UsageCache {
    pub rollups: HashMap<SessionRef, SessionRollup>,
    overall: Option<(OverallScope, OverallUsage)>,
    session_tree: Option<SessionTreeUsage>,
    pub subagent_meta: HashMap<SessionRef, SubagentUsageMeta>,
    pub session_loading: bool,
    pub generation: u64,
    pub revision: u64,
    history_task: Option<(SessionRef, u64, tokio::task::AbortHandle)>,
    /// Identity captured with the visible tab hit rectangles, not the latest task order.
    target_hits: Vec<UsageTargetKey>,
    pub layout: UsageLayout,
    pub scan_task: Option<tokio::task::AbortHandle>,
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
        if let Some((_, _, task)) = self.history_task.take() {
            task.abort();
        }
        if let Some(task) = self.scan_task.take() {
            task.abort();
        }
    }
}

impl App {
    pub fn open_usage(&mut self, requested: UsageTab) {
        let tab = if requested == UsageTab::Session && self.resident.current().is_none() {
            UsageTab::Overall
        } else {
            requested
        };
        self.overlay = Overlay::Usage(UsageOverlay::new(tab));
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
            self.overlay = Overlay::None;
        }
    }

    pub(super) fn abort_usage_scan(&mut self) {
        // An already queued completion cannot be cancelled by AbortHandle.
        self.usage_cache.generation = self.usage_cache.generation.wrapping_add(1);
        if let Some(task) = self.usage_cache.scan_task.take() {
            task.abort();
        }
        self.usage_cache.overall = None;
        self.usage_cache.session_loading = false;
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
        for item in super::overlay::async_tasks(self) {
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
        let client = self.client.clone();
        let tx = self.tx.clone();
        let handle = tokio::spawn(async move {
            let result = client
                .usage_query(request, CallOptions::default())
                .await
                .map(Box::new)
                .map_err(|error| error.to_string());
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
        let generation = self.usage_cache.generation;
        self.usage_cache.session_loading = true;
        let client = self.client.session(target.clone());
        let tx = self.tx.clone();
        self.usage_cache.scan_task = Some(
            tokio::spawn(async move {
                let (info, context) = tokio::join!(
                    client.info(CallOptions::default()),
                    client.context(CallOptions::default()),
                );
                let _ = tx
                    .send(Msg::UsageSubagentLoaded {
                        generation,
                        target,
                        info: info.ok().map(Box::new),
                        context: context.ok().map(Box::new),
                    })
                    .await;
            })
            .abort_handle(),
        );
    }

    pub(super) fn ingest_usage_records(&mut self, epoch: u64, records: &[HistoryRecordData]) {
        let Some(session) = self.resident.get(epoch) else {
            return;
        };
        let rollup = self
            .usage_cache
            .rollups
            .entry(session.address())
            .or_default();
        rollup.bind_source(&session.identity());
        rollup.ingest(records, Some(session.info.config.model.as_str()));
        self.usage_cache.bump();
    }

    fn start_session_usage_scan(&mut self) {
        self.abort_usage_scan();
        if let Some(target) = self.resident.current().map(super::Session::address) {
            self.spawn_session_tree_query(self.usage_cache.generation, target.clone());
            self.load_usage_history(target);
        }
    }

    fn usage_boundary(&self, target: &SessionRef) -> Option<(SessionIdentity, u64)> {
        if let Some(session) = self.resident.find(target) {
            let upper = session
                .context
                .as_ref()
                .and_then(|ctx| ctx.data.history.as_ref())
                .map_or(0, |h| h.position)
                .max(session.history_upper_bound);
            return Some((session.identity(), upper));
        }
        let ctx = self
            .usage_cache
            .subagent_meta
            .get(target)?
            .context
            .as_ref()?;
        Some((ctx.source.clone(), ctx.data.history.as_ref()?.position))
    }

    pub(crate) fn usage_complete(&self, target: &SessionRef) -> bool {
        self.usage_boundary(target).is_some_and(|(source, upper)| {
            self.usage_cache
                .rollups
                .get(target)
                .is_some_and(|r| r.source.as_ref() == Some(&source) && r.covered_through >= upper)
        })
    }

    pub(crate) fn usage_reading(&self, target: &SessionRef) -> bool {
        self.usage_cache
            .history_task
            .as_ref()
            .is_some_and(|(current, _, _)| current == target)
    }

    // Tasks and /usage share the same stream of validated pages and reducer.
    pub(super) fn load_usage_history(&mut self, target: SessionRef) {
        if self.usage_complete(&target) || self.usage_reading(&target) {
            return;
        }
        if let Some((_, _, task)) = self.usage_cache.history_task.take() {
            task.abort()
        }
        let prior = self
            .usage_cache
            .rollups
            .get(&target)
            .and_then(|r| Some((r.source.clone()?, r.covered_through)));
        let read = self.next_operation();
        let client = self.client.clone();
        let tx = self.tx.clone();
        let (now, tz) = self.usage_clock();
        let tz_offset_minutes = now.to_zoned(tz).offset().seconds() / 60;
        let scan_target = target.clone();
        let task = tokio::spawn(async move {
            let target = scan_target;
            let result =
                read_usage_history(&client.session(target.clone()), prior, |source, records| {
                    let tx = tx.clone();
                    async move {
                        // Keep at most one history page waiting for the UI reducer.
                        let (consumed, wait) = tokio::sync::oneshot::channel();
                        if tx
                            .send(Msg::UsagePage(read, source, records, consumed))
                            .await
                            .is_ok()
                        {
                            let _ = wait.await;
                        }
                    }
                })
                .await;
            let fallback = if result.is_err() {
                client
                    .usage_query(
                        UsageQueryRequest {
                            range: minicore_host_core::UsageRangeKind::AllTime,
                            model: None,
                            key_profile: None,
                            include_delegated: true,
                            tz_offset_minutes,
                            date: None,
                            top_sessions_limit: Some(1),
                            root_session: None,
                            session: Some(target.clone()),
                        },
                        CallOptions::default(),
                    )
                    .await
                    .ok()
                    .map(Box::new)
            } else {
                None
            };
            let _ = tx.send(Msg::UsageHistoryDone(read, target, fallback)).await;
        })
        .abort_handle();
        self.usage_cache.history_task = Some((target, read, task));
    }

    pub(super) fn on_usage_page(
        &mut self,
        read: u64,
        source: SessionIdentity,
        records: &[HistoryRecordData],
    ) {
        let Some((target, active, _)) = self.usage_cache.history_task.as_ref() else {
            return;
        };
        if read != *active
            || self
                .resident
                .find(target)
                .is_some_and(|s| !s.identity_matches(&source))
        {
            return;
        }
        let model = self
            .resident
            .find(target)
            .map(|s| s.info.config.model.as_str())
            .or_else(|| {
                self.usage_cache
                    .subagent_meta
                    .get(target)?
                    .info
                    .as_ref()
                    .map(|i| i.config.model.as_str())
            })
            .or_else(|| self.session_summary(target).map(|s| s.model.as_str()))
            .map(str::to_owned);
        let rollup = self.usage_cache.rollups.entry(target.clone()).or_default();
        rollup.bind_source(&source);
        rollup.ingest(records, model.as_deref());
        self.usage_cache.bump();
    }

    pub(super) fn on_usage_history_done(
        &mut self,
        read: u64,
        target: SessionRef,
        fallback: Option<UsageQueryResult>,
    ) {
        if self
            .usage_cache
            .history_task
            .as_ref()
            .is_some_and(|(_, active, _)| *active == read)
        {
            self.usage_cache.history_task = None;
            self.usage_cache
                .subagent_meta
                .entry(target)
                .or_default()
                .host_fallback = fallback;
            self.usage_cache.bump();
        }
    }

    fn overall_usage_state(&self) -> Option<&OverallUsage> {
        let Overlay::Usage(state) = &self.overlay else {
            return None;
        };
        let (scope, snapshot) = self.usage_cache.overall.as_ref()?;
        (state.tab == UsageTab::Overall && *scope == state.overall_scope()).then_some(snapshot)
    }

    pub(super) fn overall_usage_result(&self) -> Option<&UsageQueryResult> {
        match self.overall_usage_state()? {
            OverallUsage::Ready(snapshot) => Some(snapshot),
            _ => None,
        }
    }

    fn start_overall_usage_scan(&mut self) {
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
        self.usage_cache.overall = Some((scope, OverallUsage::Loading));
        self.usage_cache.layout.clear();
        let client = self.client.clone();
        let tx = self.tx.clone();
        let handle = tokio::spawn(async move {
            let result = client
                .usage_query(request, CallOptions::default())
                .await
                .map(Box::new)
                .map_err(|error| error.to_string());
            let _ = tx
                .send(Msg::UsageOverallLoaded { generation, result })
                .await;
        })
        .abort_handle();
        self.usage_cache.scan_task = Some(handle);
    }

    pub(super) fn on_usage_overall_loaded(
        &mut self,
        generation: u64,
        result: Result<Box<UsageQueryResult>, String>,
    ) {
        if generation != self.usage_cache.generation
            || !matches!(self.overall_usage_state(), Some(OverallUsage::Loading))
        {
            return;
        }
        let state = match result {
            Ok(snapshot) => OverallUsage::Ready(snapshot),
            Err(error) => {
                self.notice(NoticeLevel::Error, format!("Usage query failed: {error}"));
                OverallUsage::Failed
            }
        };
        if let Some((_, pending)) = &mut self.usage_cache.overall {
            *pending = state;
        }
        self.usage_cache.scan_task = None;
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
                query.state = SessionTreeState::Failed(error.clone());
                self.notice(
                    NoticeLevel::Error,
                    format!("Combined usage query failed: {error}"),
                );
            }
        }
        self.usage_cache.bump();
    }

    pub(super) fn on_usage_subagent_loaded(
        &mut self,
        generation: u64,
        target: SessionRef,
        info: Option<SessionInfo>,
        context: Option<SessionContextSnapshot>,
    ) {
        if generation != self.usage_cache.generation {
            return;
        }
        let meta = self
            .usage_cache
            .subagent_meta
            .entry(target.clone())
            .or_default();
        if info.is_some() {
            meta.info = info;
        }
        if context.is_some() {
            meta.context = context;
        }
        self.usage_cache.scan_task = None;
        self.usage_cache.session_loading = false;
        self.usage_cache.bump();
        self.load_usage_history(target);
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
                        UsageTab::Overall => self.start_overall_usage_scan(),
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
                        UsageTab::Overall => self.start_overall_usage_scan(),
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
                        UsageTab::Overall => self.start_overall_usage_scan(),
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
        if row.ephemeral {
            self.notice(
                NoticeLevel::Info,
                "Memory task already released; only usage metrics were retained.",
            );
            return;
        }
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
        let back_btn = self.usage_hit.back_btn;
        let session_tab = self.usage_hit.session_tab;
        let overall_tab = self.usage_hit.overall_tab;
        if let Some((_, target_idx)) = self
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
                format_session_summary_text(&stats)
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
                target,
                label,
                ephemeral,
            } => {
                let released = *ephemeral
                    && self.resident.find(target).is_none()
                    && self
                        .usage_cache
                        .subagent_meta
                        .get(target)
                        .is_none_or(|m| m.info.is_none());
                Some(if released {
                    format!("{label} · subagent (memory released)")
                } else {
                    format!("{label} · subagent")
                })
            }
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

        let loading_label = match tab {
            UsageTab::Session
                if self.usage_cache.session_loading
                    || match &active_target {
                        UsageSessionTarget::Main => self
                            .resident
                            .current()
                            .is_some_and(|s| self.usage_reading(&s.address())),
                        UsageSessionTarget::Subagent { target, .. } => self.usage_reading(target),
                        _ => false,
                    } =>
            {
                Some("Loading…")
            }
            _ => None,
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
            loading_label,
            feedback: fb.as_ref(),
            scroll,
        };

        let Some((content_w, compact_v)) = body_metrics(area, tab, has_target_bar) else {
            let (hit, clamped, surface) = render_lines(frame, area, styles, &chrome, &[], None);
            self.usage_hit = hit;
            self.view_surface = Some(surface);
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
                        let context_label = match &active_target {
                            UsageSessionTarget::Combined { .. } => "MAIN CONTEXT WINDOW (LAST REQ)",
                            _ => "CONTEXT WINDOW (LAST REQ)",
                        };
                        let ephemeral_note = match &active_target {
                            UsageSessionTarget::Subagent {
                                target,
                                ephemeral: true,
                                ..
                            } if self.resident.find(target).is_none()
                                && self
                                    .usage_cache
                                    .subagent_meta
                                    .get(target)
                                    .is_none_or(|m| m.info.is_none()) =>
                            {
                                Some(
                                    "Memory subagent already released; retained usage metrics shown from Host ledger.",
                                )
                            }
                            _ => None,
                        };
                        (
                            build_session_lines_scoped(
                                has_session,
                                &stats,
                                context_label,
                                ephemeral_note,
                                content_w,
                                compact_v,
                                styles,
                            ),
                            selected_session,
                        )
                    } else {
                        (
                            self.session_tree_message(content_w, styles),
                            selected_session,
                        )
                    }
                }
                UsageTab::Overall => {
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
                            },
                            content_w,
                            compact_v,
                            styles,
                        );
                        (lines, clamped_selected)
                    } else {
                        let line =
                            if matches!(self.overall_usage_state(), Some(OverallUsage::Loading)) {
                                Line::styled("Loading usage from Host…", styles.dim())
                            } else {
                                Line::styled("Usage unavailable · r retry", styles.failure())
                            };
                        (vec![line], 0)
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
            render_lines(frame, area, styles, &chrome, lines, self.selection);
        self.usage_hit = hit;
        self.view_surface = Some(surface);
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
                        meta.host_fallback
                            .as_ref()
                            .map(|f| (f.tokens.total, f.requests_total, f.by_tool.len()))
                            .hash(&mut h);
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
        let model_desc = self.models.iter().find(|m| m.model == cfg.model);
        let declared_window = self.declared_context_window(session);
        let ctx = ContextUsage::from_context(session.context.as_ref(), declared_window);
        ctx.used.hash(h);
        ctx.limit.hash(h);
        cfg.model.as_str().hash(h);
        model_desc.map(|m| m.supports_web_search).hash(h);
        model_desc
            .and_then(|m| m.web_search)
            .map(|w| std::mem::discriminant(&w))
            .hash(h);
        crate::ui::sheets::reasoning_label(cfg.reasoning).hash(h);
        cfg.web_search.map(|w| std::mem::discriminant(&w)).hash(h);
        std::mem::discriminant(&cfg.execution.approval).hash(h);
        self.remote.as_ref().map(|r| r.tls).hash(h);
        let provider_desc =
            model_desc.and_then(|m| self.providers.iter().find(|p| p.name == m.provider));
        if let Some(provider) = provider_desc {
            provider.name.hash(h);
            std::mem::discriminant(&provider.api).hash(h);
            provider.default_network.hash(h);
            provider.active_network.hash(h);
            provider.custom_header_count.hash(h);
        }
        if let Some(resources) = &self.host_resources {
            resources.default_network.hash(h);
        }
        let active_net = provider_desc
            .map(|p| p.active_network.as_str())
            .or_else(|| {
                self.host_resources
                    .as_ref()
                    .map(|r| r.default_network.as_str())
            })
            .unwrap_or(minicore_host_core::DIRECT_NETWORK);
        active_net.hash(h);
        if let Some(net) = self.networks.iter().find(|n| n.name == active_net) {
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

    fn session_tree_message(&self, width: usize, styles: Styles) -> Vec<Line<'static>> {
        let (text, style) = match self.session_tree_usage().map(|query| &query.state) {
            Some(SessionTreeState::Loading) => {
                ("Loading combined usage from Host…".to_owned(), styles.dim())
            }
            Some(SessionTreeState::Failed(error)) => (
                format!(
                    "Combined usage unavailable · r retry: {}",
                    crate::wrap::sanitize(error)
                ),
                styles.failure(),
            ),
            _ => (
                "Combined usage unavailable · r retry".to_owned(),
                styles.failure(),
            ),
        };
        crate::wrap::wrap(&text, width)
            .into_iter()
            .map(|row| Line::styled(row, style))
            .collect()
    }

    fn compute_session_target_stats(&self, target: &UsageSessionTarget) -> Option<SessionStats> {
        Some(match target {
            UsageSessionTarget::Main => self.compute_current_session_stats(),
            UsageSessionTarget::Subagent { target, .. } => {
                if let Some(session) = self.resident.find(target) {
                    let declared_window = self
                        .models
                        .iter()
                        .find(|m| m.model == session.info.config.model)
                        .map(|m| m.context_window);
                    let empty = SessionRollup::default();
                    let rollup = self.usage_cache.rollups.get(target).unwrap_or(&empty);
                    let ctx = session.context.as_ref().or_else(|| {
                        self.usage_cache
                            .subagent_meta
                            .get(target)
                            .and_then(|m| m.context.as_ref())
                    });
                    let mut stats = compute_session_stats(rollup, ctx, declared_window);
                    stats.features = Some(self.session_features_for(&session.info, false));
                    return Some(stats);
                }
                let meta = self.usage_cache.subagent_meta.get(target);
                let info = meta.and_then(|m| m.info.as_ref());
                let ctx = meta.and_then(|m| m.context.as_ref());
                let declared_window = info.and_then(|i| {
                    self.models
                        .iter()
                        .find(|m| m.model == i.config.model)
                        .map(|m| m.context_window)
                });
                // If history is gone, the retained Host ledger outranks a partial resident seed.
                let mut stats =
                    if let Some(host_result) = meta.and_then(|m| m.host_fallback.as_ref()) {
                        session_stats_from_host(host_result, ctx, declared_window)
                    } else if let Some(rollup) = self.usage_cache.rollups.get(target) {
                        compute_session_stats(rollup, ctx, declared_window)
                    } else {
                        SessionStats::default()
                    };
                if let Some(info) = info {
                    stats.features = Some(self.session_features_for(info, false));
                }
                stats
            }
            UsageSessionTarget::Combined { .. } => {
                let main = self.resident.current()?;
                let query = self.session_tree_usage()?;
                if !matches!(query.state, SessionTreeState::Ready) {
                    return None;
                }
                let tree = query.snapshot.as_deref().expect("ready Usage snapshot");
                let declared_window = self
                    .models
                    .iter()
                    .find(|m| m.model == main.info.config.model)
                    .map(|m| m.context_window);
                let mut stats =
                    session_stats_from_host(tree, main.context.as_ref(), declared_window);
                stats.features = Some(self.session_features_for(&main.info, true));
                stats
            }
        })
    }

    fn compute_current_session_stats(&self) -> SessionStats {
        let Some(session) = self.resident.current() else {
            return SessionStats::default();
        };
        let target = session.address();
        let declared_window = self
            .models
            .iter()
            .find(|m| m.model == session.info.config.model)
            .map(|m| m.context_window);
        let empty = SessionRollup::default();
        let rollup = self.usage_cache.rollups.get(&target).unwrap_or(&empty);
        let mut stats = compute_session_stats(rollup, session.context.as_ref(), declared_window);
        stats.features = Some(self.session_features_for(&session.info, true));
        stats
    }

    fn session_features_for(&self, info: &SessionInfo, is_main: bool) -> SessionFeatures {
        use minicore_host_core::ProviderApi;
        use minicore_host_protocol::{ApprovalMode, WebSearchMode};

        let cfg = &info.config;
        let model_desc = self.models.iter().find(|m| m.model == cfg.model);
        let provider_desc =
            model_desc.and_then(|m| self.providers.iter().find(|p| p.name == m.provider));
        let model_api = provider_desc.map(|p| match p.api {
            ProviderApi::Responses => "responses",
            ProviderApi::ChatCompletions => "chat",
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
                    self.host_resources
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
                } else if let Some(net) = self.networks.iter().find(|n| n.name == name) {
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
        let remote = self.remote.as_ref().map(|r| {
            if r.tls {
                "on (wss)".to_owned()
            } else {
                "on (ws)".to_owned()
            }
        });
        let storage = crate::ui::sheets::storage_label(info.mode).to_owned();
        let compaction = if cfg.execution.compaction.enabled {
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

async fn read_usage_history<F: std::future::Future<Output = ()> + Send>(
    client: &minicore_host_transport::SessionClient,
    prior: Option<(SessionIdentity, u64)>,
    mut send: impl FnMut(SessionIdentity, Vec<HistoryRecordData>) -> F + Send,
) -> Result<(), crate::history::HistoryError> {
    let mut window = if prior.as_ref().is_some_and(|(_, end)| *end != 0) {
        HistoryWindow::tail(client, SCAN_PAGE_SIZE).await?
    } else {
        HistoryWindow::forward(client, SCAN_PAGE_SIZE).await?
    };
    let covered = prior
        .filter(|(source, _)| source == &window.source)
        .map_or(0, |(_, end)| end);
    send(window.source.clone(), std::mem::take(&mut window.items)).await;
    while window.has_more() && (covered == 0 || window.lower_bound > covered) {
        let page = window.next_page(client, SCAN_PAGE_SIZE).await?;
        send(window.source.clone(), page).await;
    }
    Ok(())
}

#[cfg(test)]
#[path = "usage_tests.rs"]
mod tests;
