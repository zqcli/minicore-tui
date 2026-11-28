//! `/usage` full-screen view state, native `HostClient::usage_query` loading,
//! per-session telemetry rollup, and keyboard/mouse input handlers.

use std::collections::HashMap;
use std::time::Duration;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use minicore_host_core::{HistoryRecordData, UsageQueryRequest, UsageQueryResult};
use minicore_host_protocol::{CallOptions, SessionRef, Timestamp};
use ratatui::Frame;
use ratatui::layout::{Position, Rect};

use super::{App, Msg, NoticeLevel, Overlay};
use crate::history::HistoryWindow;
use crate::ui::theme::Styles;
use crate::ui::views::usage::{UsageView, heatmap_weeks_for_area, render};
use crate::usage::{
    OverallPane, OverallStats, SessionFeatures, SessionRollup, SessionStats, UsageMetric,
    UsageRange, UsageTab, compute_overall_stats, compute_session_stats,
    format_overall_summary_text, format_session_summary_text, overall_stats_from_host,
};

pub const COPIED_TTL: Duration = Duration::from_secs(2);
const SCAN_PAGE_SIZE: u64 = 200;

/// State owned by `Overlay::Usage`.
#[derive(Clone, Debug)]
pub struct UsageOverlay {
    pub tab: UsageTab,
    pub metric: UsageMetric,
    pub range: UsageRange,
    pub pane: OverallPane,
    pub include_delegated: bool,
    pub selected_session: usize,
    pub scroll: usize,
    pub copied_at: Option<tokio::time::Instant>,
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
            scroll: 0,
            copied_at: None,
        }
    }

    pub fn copied_active(&self) -> bool {
        self.copied_at.is_some_and(|at| at.elapsed() < COPIED_TTL)
    }
}

/// Cached per-session numeric rollups, Host `usage.query` snapshot, and
/// cancellable background query handle.
#[derive(Default)]
pub struct UsageCache {
    pub rollups: HashMap<SessionRef, (Timestamp, SessionRollup)>,
    pub overall_host: Option<UsageQueryResult>,
    pub overall_loading: bool,
    pub session_loading: bool,
    pub generation: u64,
    pub scan_task: Option<tokio::task::AbortHandle>,
    #[cfg(test)]
    pub clock_override: Option<(jiff::Timestamp, jiff::tz::TimeZone)>,
}

impl Drop for UsageCache {
    fn drop(&mut self) {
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
        self.seed_current_session_usage();
        match tab {
            UsageTab::Session => self.start_session_usage_scan(),
            UsageTab::Overall => self.start_overall_usage_scan(),
        }
    }

    pub fn close_usage(&mut self) {
        self.abort_usage_scan();
        if matches!(self.overlay, Overlay::Usage(_)) {
            self.overlay = Overlay::None;
        }
    }

    pub(super) fn abort_usage_scan(&mut self) {
        if let Some(task) = self.usage_cache.scan_task.take() {
            task.abort();
        }
        self.usage_cache.overall_loading = false;
        self.usage_cache.session_loading = false;
    }

    /// Seeds the current resident session's rollup from any already-loaded history window
    /// so the first frame of `/usage` has instant data with zero flicker.
    fn seed_current_session_usage(&mut self) {
        let Some(session) = self.resident.current() else {
            return;
        };
        let target = session.address();
        let last_activity = session.info.last_activity_at;
        let model = session.info.config.model.as_str().to_owned();
        if let Some(window) = &session.history {
            let entry = self
                .usage_cache
                .rollups
                .entry(target)
                .or_insert_with(|| (last_activity, SessionRollup::default()));
            entry.0 = last_activity;
            entry.1.ingest(&window.items, Some(&model));
        }
    }

    /// Ingests newly arrived live records into the cached rollup when present.
    pub(super) fn ingest_usage_records(&mut self, epoch: u64, records: &[HistoryRecordData]) {
        let Some(session) = self.resident.get(epoch) else {
            return;
        };
        let target = session.address();
        let last_activity = session.info.last_activity_at;
        let model = session.info.config.model.as_str().to_owned();
        if let Some(entry) = self.usage_cache.rollups.get_mut(&target) {
            entry.0 = last_activity;
            entry.1.ingest(records, Some(&model));
        }
    }

    fn start_session_usage_scan(&mut self) {
        let Some(session) = self.resident.current() else {
            return;
        };
        let target = session.address();
        let last_activity = session.info.last_activity_at;
        let fallback_model = session.info.config.model.as_str().to_owned();
        let client = session.client.clone();

        self.abort_usage_scan();
        self.usage_cache.generation += 1;
        let generation = self.usage_cache.generation;
        self.usage_cache.session_loading = true;
        let tx = self.tx.clone();
        let handle = tokio::spawn(async move {
            if let Ok(rollup) = scan_single_session(&client, &fallback_model).await {
                let _ = tx
                    .send(Msg::UsageRollup {
                        generation,
                        target,
                        last_activity,
                        rollup: Box::new(rollup),
                        progress: None,
                    })
                    .await;
            }
            let _ = tx.send(Msg::UsageScanDone { generation }).await;
        })
        .abort_handle();
        self.usage_cache.scan_task = Some(handle);
    }

    fn start_overall_usage_scan(&mut self) {
        self.abort_usage_scan();
        let (range, include_delegated) = match &self.overlay {
            Overlay::Usage(u) => (u.range, u.include_delegated),
            _ => (UsageRange::AllTime, true),
        };
        let (now, tz) = self.usage_clock();
        let tz_offset_minutes = now.to_zoned(tz).offset().seconds() / 60;
        let request = UsageQueryRequest {
            range: range.to_host_kind(),
            model: None,
            key_profile: None,
            include_delegated,
            tz_offset_minutes,
            date: None,
            top_sessions_limit: Some(12),
        };

        self.usage_cache.generation += 1;
        let generation = self.usage_cache.generation;
        self.usage_cache.overall_loading = true;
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

    pub(super) fn on_usage_rollup(
        &mut self,
        generation: u64,
        target: SessionRef,
        last_activity: Timestamp,
        rollup: SessionRollup,
        _progress: Option<(usize, usize)>,
    ) {
        self.usage_cache
            .rollups
            .insert(target, (last_activity, rollup));
        let _ = generation;
    }

    pub(super) fn on_usage_overall_loaded(
        &mut self,
        generation: u64,
        result: Result<Box<UsageQueryResult>, String>,
    ) {
        if generation != self.usage_cache.generation {
            return;
        }
        self.usage_cache.scan_task = None;
        self.usage_cache.overall_loading = false;
        match result {
            Ok(snapshot) => {
                self.usage_cache.overall_host = Some(*snapshot);
            }
            Err(error) => {
                self.notice(NoticeLevel::Error, format!("Usage query failed: {error}"));
            }
        }
    }

    pub(super) fn on_usage_scan_done(&mut self, generation: u64) {
        if generation != self.usage_cache.generation {
            return;
        }
        self.usage_cache.scan_task = None;
        self.usage_cache.overall_loading = false;
        self.usage_cache.session_loading = false;
    }

    pub(super) fn on_usage_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') if !ctrl => self.close_usage(),
            KeyCode::Char('c') if ctrl => self.close_usage(),
            KeyCode::Tab | KeyCode::BackTab | KeyCode::Left | KeyCode::Right if !ctrl => {
                let next_tab = if let Overlay::Usage(u) = &mut self.overlay {
                    u.tab = u.tab.toggle();
                    u.scroll = 0;
                    Some(u.tab)
                } else {
                    None
                };
                if let Some(tab) = next_tab {
                    match tab {
                        UsageTab::Session => self.start_session_usage_scan(),
                        UsageTab::Overall => self.start_overall_usage_scan(),
                    }
                }
            }
            KeyCode::Char('m') if !ctrl => {
                if let Overlay::Usage(u) = &mut self.overlay
                    && u.tab == UsageTab::Overall
                {
                    u.metric = u.metric.next();
                }
            }
            KeyCode::Char('t') if !ctrl => {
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
            KeyCode::Char(ch @ '1'..='5') if !ctrl => {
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
            KeyCode::Char('k') if !ctrl => {
                if let Overlay::Usage(u) = &mut self.overlay
                    && u.tab == UsageTab::Overall
                {
                    u.pane = u.pane.next();
                    u.selected_session = 0;
                }
            }
            KeyCode::Char('d') if !ctrl => {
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
            KeyCode::Char('r') if !ctrl => {
                let tab = match &self.overlay {
                    Overlay::Usage(u) => Some(u.tab),
                    _ => None,
                };
                if let Some(tab) = tab {
                    match tab {
                        UsageTab::Session => self.start_session_usage_scan(),
                        UsageTab::Overall => self.start_overall_usage_scan(),
                    }
                }
            }
            KeyCode::Char('c') if !ctrl => self.copy_usage_summary(),
            KeyCode::Enter if !ctrl => self.open_selected_usage_session(),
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
                        .usage_cache
                        .overall_host
                        .as_ref()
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
        let Some(host) = &self.usage_cache.overall_host else {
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
        let hit = self.usage_hit;
        if hit.session_tab.contains(pos) {
            if let Overlay::Usage(u) = &mut self.overlay
                && u.tab != UsageTab::Session
            {
                u.tab = UsageTab::Session;
                u.scroll = 0;
                self.start_session_usage_scan();
                return true;
            }
            return false;
        }
        if hit.overall_tab.contains(pos) {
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
        if hit.back_btn.contains(pos) {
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
            UsageTab::Session => format_session_summary_text(&self.compute_current_session_stats()),
            UsageTab::Overall => {
                let stats = self.compute_current_overall_stats(metric, range, 24);
                format_overall_summary_text(&stats, metric, range)
            }
        };
        if let Err(error) = crate::clipboard::check(&text) {
            self.notice(NoticeLevel::Error, error);
            return;
        }
        if let Overlay::Usage(u) = &mut self.overlay {
            u.copied_at = Some(tokio::time::Instant::now());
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
        let copied = state.copied_active();
        let scroll = state.scroll;
        let has_session = self.resident.current().is_some();
        let session_title = self.resident.current().map(|s| {
            s.info
                .title
                .as_deref()
                .filter(|t| !t.trim().is_empty())
                .unwrap_or(s.info.id.as_str())
                .to_owned()
        });

        let loading_label = match tab {
            UsageTab::Session if self.usage_cache.session_loading => Some("Loading…"),
            UsageTab::Overall if self.usage_cache.overall_loading => Some("Loading…"),
            _ => None,
        };

        let weeks = heatmap_weeks_for_area(area);
        let session_stats = self.compute_current_session_stats();
        let overall_stats = self.compute_current_overall_stats(metric, range, weeks);
        let clamped_selected = if overall_stats.top_sessions.is_empty() {
            0
        } else {
            selected_session.min(overall_stats.top_sessions.len() - 1)
        };

        let view = UsageView {
            tab,
            metric,
            range,
            pane,
            include_delegated,
            selected_session: clamped_selected,
            has_session,
            session_title: session_title.as_deref(),
            session_stats: &session_stats,
            overall_stats: &overall_stats,
            loading_label,
            copied,
            scroll,
        };
        let (hit, clamped) = render(frame, area, styles, &view);
        self.usage_hit = hit;
        if let Overlay::Usage(u) = &mut self.overlay {
            u.scroll = clamped;
            u.selected_session = clamped_selected;
        }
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
        let fallback_rollup;
        let rollup = match self.usage_cache.rollups.get(&target) {
            Some((_, cached)) => cached,
            None => {
                fallback_rollup = session
                    .history
                    .as_ref()
                    .map(|w| {
                        SessionRollup::from_records(
                            &w.items,
                            Some(session.info.config.model.as_str()),
                        )
                    })
                    .unwrap_or_default();
                &fallback_rollup
            }
        };
        let mut stats = compute_session_stats(rollup, session.context.as_ref(), declared_window);
        stats.features = Some(self.current_session_features(session));
        stats
    }

    fn current_session_features(&self, session: &super::Session) -> SessionFeatures {
        use minicore_host_core::OpenAiModelApi;
        use minicore_host_protocol::{ApprovalMode, WebSearchMode};

        let cfg = &session.info.config;
        let model_desc = self.models.iter().find(|m| m.model == cfg.model);
        let model_api = model_desc.map(|m| match m.api {
            OpenAiModelApi::Responses => "responses",
            OpenAiModelApi::ChatCompletions => "chat",
        });
        let (web_search, web_search_active) =
            if model_desc.is_some_and(|m| m.api != OpenAiModelApi::Responses) {
                ("n/a".to_owned(), false)
            } else {
                match self.web_search() {
                    Some(WebSearchMode::Live) => ("live (hosted)".to_owned(), true),
                    Some(WebSearchMode::Cached) => ("cached (hosted)".to_owned(), true),
                    _ => ("off".to_owned(), false),
                }
            };
        let approval_auto = cfg.execution.approval == ApprovalMode::Auto;
        let approval = crate::app::overlay::approval_label(cfg.execution.approval).to_owned();
        let remote = self.remote.as_ref().map(|r| {
            if r.tls {
                "on (wss)".to_owned()
            } else {
                "on (ws)".to_owned()
            }
        });
        let storage = crate::ui::sheets::storage_label(session.info.mode).to_owned();
        let compaction = if cfg.execution.compaction.enabled {
            format!("on (target {}%)", cfg.execution.compaction.target_percent)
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
            remote,
            storage,
            compaction,
            tools,
        }
    }

    fn compute_current_overall_stats(
        &self,
        metric: UsageMetric,
        range: UsageRange,
        weeks: usize,
    ) -> OverallStats {
        let (now, tz) = self.usage_clock();
        if let Some(host_result) = &self.usage_cache.overall_host {
            return overall_stats_from_host(host_result, metric, weeks, now, &tz);
        }
        let rollups: Vec<&SessionRollup> = self
            .usage_cache
            .rollups
            .values()
            .map(|(_, rollup)| rollup)
            .collect();
        compute_overall_stats(&rollups, metric, range, weeks, now, &tz)
    }

    fn usage_clock(&self) -> (jiff::Timestamp, jiff::tz::TimeZone) {
        #[cfg(test)]
        if let Some((now, tz)) = &self.usage_cache.clock_override {
            return (*now, tz.clone());
        }
        (jiff::Timestamp::now(), jiff::tz::TimeZone::system())
    }
}

async fn scan_single_session(
    client: &minicore_host_transport::SessionClient,
    fallback_model: &str,
) -> Result<SessionRollup, crate::history::HistoryError> {
    let mut window = HistoryWindow::forward(client, SCAN_PAGE_SIZE).await?;
    let mut rollup = SessionRollup::from_records(&window.items, Some(fallback_model));
    while window.has_more() {
        let page = window.next_page(client, SCAN_PAGE_SIZE).await?;
        rollup.ingest(&page, Some(fallback_model));
    }
    Ok(rollup)
}
