//! `/usage` rendering, layout-cache fingerprinting, and Host-backed stats projection.

use std::hash::{DefaultHasher, Hash, Hasher};

use minicore_host_core::{ContextOccupancySource, ProviderApi, SessionInfo};
use minicore_host_protocol::{ApprovalMode, WebSearchMode};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::Line;

use super::{SessionTreeState, UsageQueryState, UsageQuotaState, UsageSessionTarget};
use crate::app::{App, Overlay, Session};
use crate::ui::theme::Styles;
use crate::ui::views::usage::{
    OverallRender, UsageChrome, UsageLayoutKey, body_metrics, build_overall_layout,
    build_session_lines_scoped, heatmap_weeks_for_width, render_lines,
};
use crate::usage::{
    ContextUsage, OverallStats, SessionFeatures, SessionStats, UsageMetric, UsageTab,
    overall_stats_from_host, session_stats_from_host,
};

impl App {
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
        let reveal_session = state.reveal_session;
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
        if tab == UsageTab::Session
            && let Overlay::Usage(u) = &mut self.overlay
        {
            u.selected_target = active_target.key();
        }
        let has_target_bar = target_labels.len() > 1;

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

        let mut chrome = UsageChrome {
            tab,
            range,
            pane,
            include_delegated,
            session_title: session_title.as_deref(),
            session_targets: if has_target_bar { &target_labels } else { &[] },
            selected_target,
            scroll,
            reveal_session,
            session_row: None,
            can_copy: false,
        };

        let has_quota = tab == UsageTab::Overall && self.usage_cache.quota.is_some();
        let Some((content_w, compact_v)) = body_metrics(area, tab, has_target_bar, has_quota)
        else {
            let (hit, clamped, surface) = render_lines(frame, area, styles, &chrome, &[], None);
            self.hits.usage_hit = hit;
            self.view.view_surface = Some(surface);
            if let Overlay::Usage(u) = &mut self.overlay {
                u.scroll = clamped;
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
            let mut session_row = None;
            let mut can_copy = false;
            let (lines, clamped_selected) = match tab {
                UsageTab::Session => {
                    if let Some(stats) = self.compute_session_target_stats(&active_target) {
                        can_copy = true;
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
                    if let Some(stats) = self
                        .compute_current_overall_stats(metric, heatmap_weeks_for_width(content_w))
                    {
                        let clamped_selected =
                            selected_session.min(stats.top_sessions.len().saturating_sub(1));
                        can_copy = true;
                        let (lines, row) = build_overall_layout(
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
                        session_row = row;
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
            let layout = &mut self.usage_cache.layout;
            layout.store(stored_key, lines, clamped_selected);
            layout.selected_row = session_row;
            layout.can_copy = can_copy;
        }

        let (lines, clamped_selected) = self.usage_cache.layout.lines_and_selected();
        chrome.session_row = self.usage_cache.layout.selected_row;
        chrome.can_copy = self.usage_cache.layout.can_copy;
        let (hit, clamped, surface) =
            render_lines(frame, area, styles, &chrome, lines, self.view.selection);
        self.hits.usage_hit = hit;
        self.view.view_surface = Some(surface);
        // A temporary loading line has no meaningful scroll or ranking position.
        if !matches!(self.overall_usage_state(), Some(UsageQueryState::Loading))
            && let Overlay::Usage(u) = &mut self.overlay
        {
            u.scroll = clamped;
            u.selected_session = clamped_selected;
            if chrome.session_row.is_some() {
                u.reveal_session = false;
            }
        }
    }

    fn session_usage_fingerprint(&self, active_target: &UsageSessionTarget) -> u64 {
        let mut h = DefaultHasher::new();
        active_target.hash(&mut h);
        match active_target {
            UsageSessionTarget::Main => {
                if let Some(session) = self.resident.current() {
                    self.hash_session_usage_facts(&mut h, session, true);
                }
            }
            UsageSessionTarget::Subagent { target, .. } => {
                if let Some(session) = self.resident.find(target) {
                    self.hash_session_usage_facts(&mut h, session, false);
                } else if let Some(meta) = self.usage_cache.subagent_meta.get(target) {
                    meta.info
                        .as_ref()
                        .map(|info| self.session_features_for(info, false))
                        .hash(&mut h);
                    let declared_window = meta.info.as_ref().and_then(|info| {
                        self.declared_window_for_model(info.config.model.as_str())
                    });
                    let ctx = ContextUsage::from_context(meta.context.as_ref(), declared_window);
                    ctx.used.hash(&mut h);
                    ctx.limit.hash(&mut h);
                    std::mem::discriminant(&ctx.source).hash(&mut h);
                }
            }
            UsageSessionTarget::Combined { subagents } => {
                subagents.hash(&mut h);
                if let Some(session) = self.resident.current() {
                    self.hash_session_usage_facts(&mut h, session, true);
                }
            }
        }
        h.finish()
    }

    fn hash_session_usage_facts(&self, h: &mut DefaultHasher, session: &Session, is_main: bool) {
        session.epoch.hash(h);
        crate::usage::host_timestamp_to_jiff(session.info.last_activity_at)
            .as_nanosecond()
            .hash(h);
        let declared_window = self.declared_context_window(session);
        let ctx = ContextUsage::from_context(session.context.as_ref(), declared_window)
            .with_live(session.live.as_ref(), declared_window);
        ctx.used.hash(h);
        ctx.limit.hash(h);
        std::mem::discriminant(&ctx.source).hash(h);
        self.session_features_for(&session.info, is_main).hash(h);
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

    pub(super) fn compute_session_target_stats(
        &self,
        target: &UsageSessionTarget,
    ) -> Option<SessionStats> {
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
        let declared_window =
            info.and_then(|info| self.declared_window_for_model(info.config.model.as_str()));
        let mut stats = session_stats_from_host(result, context, declared_window);
        stats.context = stats.context.with_live(live, declared_window);
        stats.features = info.map(|info| self.session_features_for(info, is_main));
        Some(stats)
    }

    fn declared_window_for_model(&self, model_id: &str) -> Option<u64> {
        self.catalog
            .models
            .iter()
            .find(|model| model.model.as_str() == model_id)
            .map(|model| model.context_window)
    }

    fn session_features_for(&self, info: &SessionInfo, is_main: bool) -> SessionFeatures {
        let cfg = &info.config;
        let model_desc = self.catalog.models.iter().find(|m| m.model == cfg.model);
        let provider_desc =
            model_desc.and_then(|m| self.catalog.providers.iter().find(|p| p.name == m.provider));
        let model_api = provider_desc.map(|p| match &p.api {
            ProviderApi::Responses => "responses".to_owned(),
            ProviderApi::ChatCompletions => "chat".to_owned(),
            ProviderApi::External(id) => id.as_str().to_owned(),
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
                .unwrap_or_else(|| self.host_default_network());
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
            if self
                .external_agent_capability(&cfg.source)
                .is_some_and(|cap| !cap.supports_compaction)
            {
                format!("external ({}, unsupported)", cfg.source.as_str())
            } else {
                format!("external ({})", cfg.source.as_str())
            }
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

    pub(super) fn compute_current_overall_stats(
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
}
