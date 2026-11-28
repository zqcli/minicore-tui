//! Full-screen `/usage` workspace (`Session` and `Overall` tabs), sharing the
//! same chrome, rail surfaces, vertical split divider and scrollable body as
//! `/tasks`, `/diff`, `/context` and `/session`.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::ui::chrome;
use crate::ui::theme::Styles;
use crate::usage::{
    ActiveHours, ContextUsage, HeatmapCell, HeatmapGrid, KeyRow, MessageCounts, ModelRow,
    OverallPane, OverallStats, SessionFeatures, SessionStats, ToolRow, TopSessionRow, UsageMetric,
    UsageRange, UsageTab, format_compact_tokens, format_cost, format_overall_peak_rpm,
    format_overall_peak_tpm, format_pct, format_session_rpm, format_session_tpm, format_speed,
    format_ttft, segment_widths,
};

use super::key_hints;

/// Click hit-test targets for the full-screen `/usage` view.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UsageHitAreas {
    pub back_btn: Rect,
    pub session_tab: Rect,
    pub overall_tab: Rect,
}

/// Inputs needed to paint the full-screen `/usage` view without I/O or Host calls.
pub struct UsageView<'a> {
    pub tab: UsageTab,
    pub metric: UsageMetric,
    pub range: UsageRange,
    pub pane: OverallPane,
    pub include_delegated: bool,
    pub selected_session: usize,
    pub has_session: bool,
    pub session_title: Option<&'a str>,
    pub session_stats: &'a SessionStats,
    pub overall_stats: &'a OverallStats,
    pub loading_label: Option<&'a str>,
    pub copied: bool,
    pub scroll: usize,
}

/// Returns the full content width for `/usage`, matching `/tasks`, `/diff` and
/// `/context` by expanding across the entire terminal viewport without a narrow cap.
/// Reserves 2 columns on the right only when the body may need a scrollbar.
pub fn content_width_for_area(area: Rect, tab: UsageTab) -> usize {
    let body_h = area.height.saturating_sub(3);
    let min_no_scroll_h = match tab {
        UsageTab::Session => 24,
        UsageTab::Overall => 25,
    };
    let reserve = if area.width < 68 || body_h < min_no_scroll_h {
        2
    } else {
        0
    };
    usize::from(area.width.saturating_sub(reserve)).max(20)
}

/// Computes the heatmap week count filling the full viewport width cleanly.
pub fn heatmap_weeks_for_area(area: Rect) -> usize {
    let content_w = content_width_for_area(area, UsageTab::Overall);
    if content_w >= 58 {
        // 3 cells per week (`██ `): true 1:1 square tiles spanning the full width.
        (content_w.saturating_sub(4) / 3).clamp(16, 78)
    } else {
        // 2 cells per week (`■ `) on very narrow terminals.
        (content_w.saturating_sub(4) / 2).clamp(8, 24)
    }
}

/// Renders the full-screen `/usage` view inside `area` (already inset by the
/// standard transcript left gutter) and returns click hit areas + clamped scroll.
pub fn render(
    frame: &mut Frame,
    area: Rect,
    styles: Styles,
    view: &UsageView<'_>,
) -> (UsageHitAreas, usize) {
    if area.width < 12 || area.height < 4 {
        return (UsageHitAreas::default(), 0);
    }

    let chrome_w = usize::from(area.width);
    let content_w = content_width_for_area(area, view.tab);

    // Row 0: standard `← Usage · context` top bar + right-aligned `[Session]  Overall` tabs.
    let base_subtitle = match view.tab {
        UsageTab::Session => view.session_title.unwrap_or("Session").to_owned(),
        UsageTab::Overall => {
            if view.include_delegated {
                format!("Overall · {}", view.range.label())
            } else {
                format!("Overall · {} · Main only", view.range.label())
            }
        }
    };
    let subtitle = match view.loading_label {
        Some(progress) => format!("{base_subtitle} · {progress}"),
        None => base_subtitle,
    };
    let (back_btn, session_tab, overall_tab) =
        draw_top_bar(frame, area, chrome_w, &subtitle, view.tab, styles);

    // Row 1: crisp rule separating header chrome from the scrollable body.
    if area.height >= 3 {
        let rule = Line::from(Span::styled("─".repeat(chrome_w), styles.card_rail()));
        frame
            .buffer_mut()
            .set_line(area.x, area.y + 1, &rule, area.width);
    }

    // Bottom row: standard key hints + transient `✓ Copied` confirmation on right.
    let compact_hints = chrome_w < 92;
    let hints: &[(&str, &str)] = match view.tab {
        UsageTab::Session => &[
            ("tab", "switch"),
            ("c", "copy"),
            ("↑/↓", "scroll"),
            ("esc", "back"),
        ],
        UsageTab::Overall if view.pane == OverallPane::Sessions && compact_hints => &[
            ("tab", "tab"),
            ("1-5", "range"),
            ("k", "view"),
            ("enter", "open"),
            ("c", "copy"),
            ("esc", "back"),
        ],
        UsageTab::Overall if view.pane == OverallPane::Sessions => &[
            ("tab", "switch"),
            ("1-5/t", "range"),
            ("m", "metric"),
            ("k", "view"),
            ("d", "tasks"),
            ("enter", "open"),
            ("c", "copy"),
            ("esc", "back"),
        ],
        UsageTab::Overall if compact_hints => &[
            ("tab", "tab"),
            ("1-5", "range"),
            ("m", "metric"),
            ("k", "view"),
            ("d", "tasks"),
            ("c", "copy"),
            ("esc", "back"),
        ],
        UsageTab::Overall => &[
            ("tab", "switch"),
            ("1-5/t", "range"),
            ("m", "metric"),
            ("k", "view"),
            ("d", "tasks"),
            ("c", "copy"),
            ("esc", "back"),
        ],
    };
    draw_bottom_bar(frame, area, chrome_w, hints, view.copied, styles);

    let body = Rect {
        x: area.x,
        y: area.y + 2,
        width: area.width,
        height: area.height.saturating_sub(3),
    };
    if body.is_empty() {
        return (
            UsageHitAreas {
                back_btn,
                session_tab,
                overall_tab,
            },
            0,
        );
    }

    let compact_v = body.height <= 26;
    let lines = match view.tab {
        UsageTab::Session => build_session_lines(
            view.has_session,
            view.session_stats,
            content_w,
            compact_v,
            styles,
        ),
        UsageTab::Overall => build_overall_lines(
            view.overall_stats,
            view.metric,
            view.range,
            view.pane,
            view.selected_session,
            content_w,
            compact_v,
            styles,
        ),
    };

    let clamped = chrome::render_scrollable_lines(frame, body, &lines, view.scroll, styles);
    (
        UsageHitAreas {
            back_btn,
            session_tab,
            overall_tab,
        },
        clamped,
    )
}

fn draw_top_bar(
    frame: &mut Frame,
    area: Rect,
    chrome_w: usize,
    subtitle: &str,
    active: UsageTab,
    styles: Styles,
) -> (Rect, Rect, Rect) {
    let (s_text, o_text) = match active {
        UsageTab::Session => ("[Session]", "Overall"),
        UsageTab::Overall => ("Session", "[Overall]"),
    };
    let active_style = styles.accent().add_modifier(Modifier::BOLD);
    let inactive_style = styles.dim();
    let (s_style, o_style) = match active {
        UsageTab::Session => (active_style, inactive_style),
        UsageTab::Overall => (inactive_style, active_style),
    };

    let tabs_w = s_text.len() + 2 + o_text.len();
    let max_left = chrome_w.saturating_sub(tabs_w + 2);
    let prefix = "← Usage";
    let mut left_spans = vec![
        Span::styled("← ", styles.meta()),
        Span::styled("Usage", styles.bold()),
    ];
    let mut left_w = crate::wrap::width(prefix);
    if !subtitle.is_empty() && max_left > left_w + 4 {
        let room = max_left.saturating_sub(left_w + 3);
        let clipped = truncate_plain(subtitle, room);
        if !clipped.is_empty() {
            left_w += 3 + crate::wrap::width(&clipped);
            left_spans.push(Span::styled(format!(" · {clipped}"), styles.meta()));
        }
    }

    let gap = chrome_w.saturating_sub(left_w + tabs_w);
    let mut spans = left_spans;
    if gap > 0 {
        spans.push(Span::raw(" ".repeat(gap)));
    } else {
        spans.push(Span::raw(" "));
    }
    let s_x = area.x + (left_w + gap.max(1)) as u16;
    let o_x = s_x + s_text.len() as u16 + 2;
    spans.push(Span::styled(s_text, s_style));
    spans.push(Span::raw("  "));
    spans.push(Span::styled(o_text, o_style));

    frame
        .buffer_mut()
        .set_line(area.x, area.y, &Line::from(spans), area.width);

    (
        Rect::new(area.x, area.y, crate::wrap::width(prefix) as u16, 1),
        Rect::new(s_x, area.y, s_text.len() as u16, 1),
        Rect::new(o_x, area.y, o_text.len() as u16, 1),
    )
}

fn draw_bottom_bar(
    frame: &mut Frame,
    area: Rect,
    chrome_w: usize,
    hints: &[(&str, &str)],
    copied: bool,
    styles: Styles,
) {
    if area.height < 2 {
        return;
    }
    let y = area.bottom() - 1;
    let badge = "✓ Copied";
    let badge_w = crate::wrap::width(badge);
    let max_left = if copied {
        chrome_w.saturating_sub(badge_w + 2)
    } else {
        chrome_w
    };
    let mut visible_hints: Vec<(&str, &str)> = Vec::with_capacity(hints.len());
    for &item in hints {
        visible_hints.push(item);
        let probe = key_hints(&visible_hints, styles);
        let w: usize = probe.iter().map(|s| crate::wrap::width(&s.content)).sum();
        if w > max_left {
            visible_hints.pop();
            break;
        }
    }
    let mut spans = key_hints(&visible_hints, styles);
    if copied {
        let left_w: usize = spans.iter().map(|s| crate::wrap::width(&s.content)).sum();
        if chrome_w > left_w + badge_w {
            spans.push(Span::raw(" ".repeat(chrome_w - left_w - badge_w)));
        }
        spans.push(Span::styled(
            badge,
            styles.success().add_modifier(Modifier::BOLD),
        ));
    }
    frame
        .buffer_mut()
        .set_line(area.x, y, &Line::from(spans), area.width);
}

fn build_session_lines(
    has_session: bool,
    stats: &SessionStats,
    width: usize,
    compact_v: bool,
    styles: Styles,
) -> Vec<Line<'static>> {
    let mut lines = Vec::with_capacity(24);

    if !has_session {
        lines.push(Line::default());
        lines.push(Line::from(Span::styled(
            "No active session. Press Tab to inspect Overall usage.",
            styles.dim(),
        )));
        return lines;
    }

    let stacked_kpi = width < 64;
    let compact_kpi = !stacked_kpi && width < 76;
    let row1 = [
        ("TOTAL TOK", format_compact_tokens(stats.tokens.total)),
        ("INPUT", format_compact_tokens(stats.tokens.input)),
        ("OUTPUT", format_compact_tokens(stats.tokens.output)),
        (
            if compact_kpi {
                "CACHE RD"
            } else {
                "CACHE READ"
            },
            format_compact_tokens(stats.tokens.cache_read),
        ),
        (
            if compact_kpi {
                "CACHE WR"
            } else {
                "CACHE WRITE"
            },
            format_compact_tokens(stats.tokens.cache_write),
        ),
        ("COST", format_cost(stats.tokens.cost)),
    ];
    let row2 = [
        ("RPM (A/P)", format_session_rpm(stats.rates)),
        ("TPM (A/P)", format_session_tpm(stats.rates)),
        ("SUCCESS", format_pct(stats.rates.success_pct)),
        ("AVG TTFT", format_ttft(stats.rates.avg_ttft_ms)),
        ("SPEED", format_speed(stats.rates.speed_tok_s)),
        ("CACHE HIT", format_pct(stats.tokens.cache_hit_pct())),
    ];

    push_kpi_card(&mut lines, &row1, &row2, width, stacked_kpi, styles);
    lines.push(Line::default());

    // Section 2: CONTEXT WINDOW (LAST REQ) + MESSAGES
    push_context_section(&mut lines, stats.context, width, styles);
    lines.push(Line::default());
    push_messages_section(&mut lines, stats.messages, width, styles);
    if !compact_v {
        lines.push(Line::default());
    }

    // Divider before two-column breakdown.
    lines.push(Line::from(Span::styled(
        "─".repeat(width),
        styles.card_rail(),
    )));
    if !compact_v {
        lines.push(Line::default());
    }

    // Section 3: BY MODEL | TOP TOOLS
    push_bottom_columns(
        &mut lines,
        LeftPane::Models("BY MODEL", &stats.models),
        RightPane::TopTools(&stats.tools),
        width,
        styles,
    );

    // Section 4: ACTIVE FEATURES | ENABLED TOOLS (N)
    if let Some(features) = &stats.features {
        if !compact_v {
            lines.push(Line::default());
        }
        lines.push(Line::from(Span::styled(
            "─".repeat(width),
            styles.card_rail(),
        )));
        if !compact_v {
            lines.push(Line::default());
        }
        push_features_section(&mut lines, features, width, styles);
    }

    lines
}

/// Renders the current Session's enabled features & bound tools below `BY MODEL | TOP TOOLS`.
fn push_features_section(
    lines: &mut Vec<Line<'static>>,
    features: &SessionFeatures,
    width: usize,
    styles: Styles,
) {
    let stacked = width < 68;
    if stacked {
        lines.extend(render_features_left(features, width, styles));
        lines.push(Line::default());
        lines.extend(render_tools_right(features, width, styles));
        return;
    }

    let sep_w = 5usize;
    let avail = width.saturating_sub(sep_w);
    let left_w = ((avail * 52) / 100).max(28);
    let right_w = avail.saturating_sub(left_w).max(24);

    let left_lines = render_features_left(features, left_w, styles);
    let right_lines = render_tools_right(features, right_w, styles);
    let rows = left_lines.len().max(right_lines.len());

    for i in 0..rows {
        let mut combined = Vec::new();
        if let Some(l) = left_lines.get(i) {
            let l_w = line_display_width(l);
            combined.extend(l.spans.iter().cloned());
            if l_w < left_w {
                combined.push(Span::raw(" ".repeat(left_w - l_w)));
            }
        } else {
            combined.push(Span::raw(" ".repeat(left_w)));
        }
        combined.push(Span::raw("  "));
        combined.push(Span::styled("│", styles.card_rail()));
        combined.push(Span::raw("  "));
        if let Some(r) = right_lines.get(i) {
            combined.extend(r.spans.iter().cloned());
        }
        lines.push(Line::from(combined));
    }
}

fn render_features_left(
    features: &SessionFeatures,
    width: usize,
    styles: Styles,
) -> Vec<Line<'static>> {
    let mut out = vec![Line::from(Span::styled(
        pad_right_trunc("ACTIVE FEATURES", width),
        styles.dim(),
    ))];
    let key_w = 12usize;
    let val_w = width.saturating_sub(key_w).max(8);

    // Row 1: Model (api) · reasoning
    let model_text = match features.model_api {
        Some(api) => format!("{} ({api}) · {}", features.model, features.reasoning),
        None => format!("{} · {}", features.model, features.reasoning),
    };
    out.push(Line::from(vec![
        Span::styled(pad_right_trunc("Model", key_w), styles.dim()),
        Span::styled(truncate_plain(&model_text, val_w), styles.text()),
    ]));

    // Row 2: Web Search + Approval
    let approval_text = if features.approval_auto {
        format!("{} ⚠", features.approval)
    } else {
        features.approval.clone()
    };
    let web_style = if features.web_search_active {
        styles.accent()
    } else {
        styles.dim()
    };
    let approval_style = if features.approval_auto {
        styles.warning()
    } else {
        styles.text()
    };
    let combined_w =
        key_w + crate::wrap::width(&features.web_search) + 13 + crate::wrap::width(&approval_text);
    if combined_w <= width {
        out.push(Line::from(vec![
            Span::styled(pad_right_trunc("Web Search", key_w), styles.dim()),
            Span::styled(features.web_search.clone(), web_style),
            Span::styled(" · Approval ", styles.dim()),
            Span::styled(approval_text, approval_style),
        ]));
    } else {
        out.push(Line::from(vec![
            Span::styled(pad_right_trunc("Web Search", key_w), styles.dim()),
            Span::styled(truncate_plain(&features.web_search, val_w), web_style),
        ]));
        out.push(Line::from(vec![
            Span::styled(pad_right_trunc("Approval", key_w), styles.dim()),
            Span::styled(truncate_plain(&approval_text, val_w), approval_style),
        ]));
    }

    // Row 3: Remote
    let (remote_text, remote_style) = match &features.remote {
        Some(label) => (label.clone(), styles.accent()),
        None => ("off".to_owned(), styles.dim()),
    };
    out.push(Line::from(vec![
        Span::styled(pad_right_trunc("Remote", key_w), styles.dim()),
        Span::styled(truncate_plain(&remote_text, val_w), remote_style),
    ]));
    out
}

fn render_tools_right(
    features: &SessionFeatures,
    width: usize,
    styles: Styles,
) -> Vec<Line<'static>> {
    let title = format!("ENABLED TOOLS ({})", features.tools.len());
    let mut out = vec![Line::from(Span::styled(
        pad_right_trunc(&title, width),
        styles.dim(),
    ))];
    if features.tools.is_empty() {
        out.push(Line::from(Span::styled("none", styles.dim())));
    } else {
        // Wrap tool names cleanly across lines separated by ` · `.
        let mut current = String::new();
        for tool in &features.tools {
            let candidate = if current.is_empty() {
                tool.clone()
            } else {
                format!("{current} · {tool}")
            };
            if crate::wrap::width(&candidate) <= width {
                current = candidate;
            } else {
                if !current.is_empty() {
                    out.push(Line::from(Span::styled(
                        std::mem::take(&mut current),
                        styles.text(),
                    )));
                }
                current = truncate_plain(tool, width);
            }
        }
        if !current.is_empty() {
            out.push(Line::from(Span::styled(current, styles.text())));
        }
    }
    let meta = format!(
        "Storage {} · Compaction {}",
        features.storage, features.compaction
    );
    if crate::wrap::width(&meta) <= width {
        out.push(Line::default());
        out.push(Line::from(vec![
            Span::styled("Storage ", styles.dim()),
            Span::styled(features.storage.clone(), styles.text()),
            Span::styled(" · Compaction ", styles.dim()),
            Span::styled(features.compaction.clone(), styles.text()),
        ]));
    } else {
        let key_w = 12usize;
        let val_w = width.saturating_sub(key_w).max(8);
        out.push(Line::from(vec![
            Span::styled(pad_right_trunc("Storage", key_w), styles.dim()),
            Span::styled(truncate_plain(&features.storage, val_w), styles.text()),
        ]));
        out.push(Line::from(vec![
            Span::styled(pad_right_trunc("Compaction", key_w), styles.dim()),
            Span::styled(truncate_plain(&features.compaction, val_w), styles.text()),
        ]));
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn build_overall_lines(
    stats: &OverallStats,
    metric: UsageMetric,
    range: UsageRange,
    pane: OverallPane,
    selected_session: usize,
    width: usize,
    compact_v: bool,
    styles: Styles,
) -> Vec<Line<'static>> {
    let mut lines = Vec::with_capacity(28);

    let stacked_kpi = width < 64;
    let compact_kpi = !stacked_kpi && width < 76;
    let row1 = [
        ("TOTAL TOK", format_compact_tokens(stats.tokens.total)),
        ("INPUT", format_compact_tokens(stats.tokens.input)),
        ("OUTPUT", format_compact_tokens(stats.tokens.output)),
        (
            if compact_kpi {
                "CACHE RD"
            } else {
                "CACHE READ"
            },
            format_compact_tokens(stats.tokens.cache_read),
        ),
        (
            if compact_kpi {
                "CACHE WR"
            } else {
                "CACHE WRITE"
            },
            format_compact_tokens(stats.tokens.cache_write),
        ),
        ("COST", format_cost(stats.tokens.cost)),
    ];
    let row2 = [
        ("PEAK RPM", format_overall_peak_rpm(stats.rates.peak_rpm)),
        ("PEAK TPM", format_overall_peak_tpm(stats.rates.peak_tpm)),
        ("SUCCESS", format_pct(stats.rates.success_pct)),
        ("AVG TTFT", format_ttft(stats.rates.avg_ttft_ms)),
        ("SPEED", format_speed(stats.rates.speed_tok_s)),
        ("CACHE HIT", format_pct(stats.tokens.cache_hit_pct())),
    ];

    push_kpi_card(&mut lines, &row1, &row2, width, stacked_kpi, styles);
    lines.push(Line::default());

    // Section 2: ACTIVITY HEATMAP (solid square tiles, zero blank holes!)
    push_heatmap_section(
        &mut lines,
        &stats.heatmap,
        stats.sessions_count,
        stats.main_sessions,
        stats.delegated_sessions,
        stats.streak_days,
        metric,
        range,
        width,
        styles,
    );
    if !compact_v {
        lines.push(Line::default());
    }

    // Divider before two-column breakdown.
    lines.push(Line::from(Span::styled(
        "─".repeat(width),
        styles.card_rail(),
    )));
    if !compact_v {
        lines.push(Line::default());
    }

    // Section 3: BY MODEL / BY KEY · PROVIDER / TOP SESSIONS | ACTIVE HOURS
    let left_pane = match pane {
        OverallPane::Models => {
            let header = if width >= 76 {
                "BY MODEL (TOKENS · COST)  [k]"
            } else {
                "BY MODEL  [k]"
            };
            LeftPane::Models(header, &stats.models)
        }
        OverallPane::Keys => LeftPane::Keys("BY KEY · PROVIDER  [k]", &stats.keys),
        OverallPane::Sessions => {
            let header = if width >= 76 {
                "TOP SESSIONS (ENTER OPEN)  [k]"
            } else {
                "TOP SESSIONS  [k]"
            };
            LeftPane::Sessions(header, &stats.top_sessions, selected_session)
        }
    };
    push_bottom_columns(
        &mut lines,
        left_pane,
        RightPane::ActiveHours(&stats.active_hours),
        width,
        styles,
    );

    lines
}

/// Renders the 2×6 (or 4×3 narrow) KPI matrix on a quiet `card` surface with
/// left `▎` rail, matching minicore-tui's card aesthetic.
fn push_kpi_card(
    lines: &mut Vec<Line<'static>>,
    row1: &[(&str, String); 6],
    row2: &[(&str, String); 6],
    width: usize,
    stacked: bool,
    styles: Styles,
) {
    let surface = styles.card();
    let rail_style = surface.patch(styles.user_rail());
    // `▎ ` (2) + inner_w + ` ` (1) = width
    let inner_w = width.saturating_sub(3).max(1);
    let pad_row = || {
        Line::from(vec![
            Span::styled("▎", rail_style),
            Span::styled(" ".repeat(width.saturating_sub(1)), surface),
        ])
    };
    let wrap_row = |content_spans: Vec<Span<'static>>| {
        let used: usize = content_spans
            .iter()
            .map(|s| crate::wrap::width(&s.content))
            .sum();
        let mut spans = Vec::with_capacity(content_spans.len() + 3);
        spans.push(Span::styled("▎ ", rail_style));
        spans.extend(content_spans);
        let tail = width.saturating_sub(2 + used);
        if tail > 0 {
            spans.push(Span::styled(" ".repeat(tail), surface));
        }
        Line::from(spans)
    };

    if stacked {
        let cols = distribute_cols(inner_w, &[1, 1, 1]);
        for (idx, group) in [&row1[0..3], &row1[3..6], &row2[0..3], &row2[3..6]]
            .into_iter()
            .enumerate()
        {
            if idx > 0 {
                lines.push(pad_row());
            }
            lines.push(wrap_row(kpi_label_spans(group, &cols, surface, styles)));
            lines.push(wrap_row(kpi_value_spans(group, &cols, surface, styles)));
        }
    } else {
        // Extra width for TPM (col 1) and SPEED (col 4) prevents crowding at 80 cols.
        let cols = distribute_cols(inner_w, &[12, 14, 11, 12, 13, 10]);
        lines.push(wrap_row(kpi_label_spans(row1, &cols, surface, styles)));
        lines.push(wrap_row(kpi_value_spans(row1, &cols, surface, styles)));
        lines.push(pad_row());
        lines.push(wrap_row(kpi_label_spans(row2, &cols, surface, styles)));
        lines.push(wrap_row(kpi_value_spans(row2, &cols, surface, styles)));
    }
}

fn kpi_label_spans(
    items: &[(&str, String)],
    cols: &[usize],
    surface: Style,
    styles: Styles,
) -> Vec<Span<'static>> {
    let last = items.len().saturating_sub(1);
    let label_style = surface.patch(styles.dim());
    items
        .iter()
        .zip(cols)
        .enumerate()
        .map(|(idx, ((label, _), &w))| {
            let cell = if idx < last && w > 1 {
                format!("{} ", pad_right_trunc(label, w - 1))
            } else {
                pad_right_trunc(label, w)
            };
            Span::styled(cell, label_style)
        })
        .collect()
}

fn kpi_value_spans(
    items: &[(&str, String)],
    cols: &[usize],
    surface: Style,
    styles: Styles,
) -> Vec<Span<'static>> {
    let last = items.len().saturating_sub(1);
    items
        .iter()
        .zip(cols)
        .enumerate()
        .map(|(idx, ((_, value), &w))| {
            let val_style = if value == "—" {
                surface.patch(styles.dim())
            } else {
                surface.patch(styles.bold())
            };
            let cell = if idx < last && w > 1 {
                format!("{} ", pad_right_trunc(value, w - 1))
            } else {
                pad_right_trunc(value, w)
            };
            Span::styled(cell, val_style)
        })
        .collect()
}

fn push_context_section(
    lines: &mut Vec<Line<'static>>,
    ctx: ContextUsage,
    width: usize,
    styles: Styles,
) {
    let left = "CONTEXT WINDOW (LAST REQ)";
    let right = match (ctx.used, ctx.limit, ctx.pct) {
        (Some(u), Some(l), Some(p)) => format!(
            "{} / {} ({:.1}%)",
            format_compact_tokens(Some(u)),
            format_compact_tokens(Some(l)),
            p
        ),
        (None, Some(l), _) => format!("— / {}", format_compact_tokens(Some(l))),
        _ => "—".to_owned(),
    };
    lines.push(two_sided_header(
        left,
        &right,
        width,
        styles.dim(),
        styles.text(),
    ));

    let pct = ctx.pct.unwrap_or(0.0).clamp(0.0, 100.0);
    let filled = if ctx.pct.is_some() {
        ((pct / 100.0) * width as f64).round() as usize
    } else {
        0
    }
    .min(width);
    let empty = width.saturating_sub(filled);
    let mut bar = Vec::with_capacity(2);
    if filled > 0 {
        bar.push(Span::styled("█".repeat(filled), styles.ctx_bar(pct)));
    }
    if empty > 0 {
        bar.push(Span::styled("░".repeat(empty), styles.faint()));
    }
    lines.push(Line::from(bar));
}

fn push_messages_section(
    lines: &mut Vec<Line<'static>>,
    msgs: MessageCounts,
    width: usize,
    styles: Styles,
) {
    let total = msgs.total();
    let right = format!("{total} total");
    lines.push(two_sided_header(
        "MESSAGES",
        &right,
        width,
        styles.dim(),
        styles.text(),
    ));

    let counts = msgs.as_array();
    if total == 0 {
        lines.push(Line::from(Span::styled("░".repeat(width), styles.faint())));
    } else {
        let widths = segment_widths(counts, width);
        let glyphs = if styles.is_plain() {
            ["█", "▒", "▓", "░"]
        } else {
            ["█", "█", "█", "█"]
        };
        let mut bar = Vec::with_capacity(4);
        for i in 0..4 {
            if widths[i] > 0 {
                bar.push(Span::styled(
                    glyphs[i].repeat(widths[i]),
                    styles.msg_segment(i),
                ));
            }
        }
        lines.push(Line::from(bar));
    }

    let pct = |n: u64| -> u64 {
        (n.saturating_mul(100) + total / 2)
            .checked_div(total)
            .unwrap_or(0)
    };
    let entries = [
        (0, "User", msgs.user),
        (1, "Assistant", msgs.assistant),
        (2, "Tool", msgs.tool),
        (3, "Err", msgs.err),
    ];
    let build_legend = |slice: &[(usize, &str, u64)]| -> Line<'static> {
        let mut spans = Vec::with_capacity(slice.len() * 3);
        for (idx, &(seg, label, count)) in slice.iter().enumerate() {
            if idx > 0 {
                spans.push(Span::raw("   "));
            }
            spans.push(Span::styled("●", styles.msg_segment(seg)));
            spans.push(Span::styled(
                format!(" {label} {count} ({}%)", pct(count)),
                styles.dim(),
            ));
        }
        Line::from(spans)
    };
    let single = build_legend(&entries);
    if line_display_width(&single) <= width {
        lines.push(single);
    } else {
        lines.push(build_legend(&entries[0..2]));
        lines.push(build_legend(&entries[2..4]));
    }
}

#[allow(clippy::too_many_arguments)]
fn push_heatmap_section(
    lines: &mut Vec<Line<'static>>,
    grid: &HeatmapGrid,
    sessions_count: u64,
    main_sessions: u64,
    delegated_sessions: u64,
    streak_days: u64,
    metric: UsageMetric,
    range: UsageRange,
    width: usize,
    styles: Styles,
) {
    // Use 3-col square tiles (`██ `) whenever the full week grid fits, else 2-col (`■ `).
    let square_tiles = 5 + grid.weeks * 3 <= width + 1;
    let cell_stride = if square_tiles { 3usize } else { 2usize };
    let grid_w = (5 + grid.weeks * cell_stride).saturating_sub(1).min(width);

    let header_left = format!("ACTIVITY HEATMAP ({} WEEKS)", grid.weeks);
    let header_right = if delegated_sessions > 0 && grid_w >= 88 {
        format!(
            "{sessions_count} sessions ({main_sessions} main, {delegated_sessions} tasks) · {streak_days}d streak"
        )
    } else {
        format!(
            "{sessions_count} {} · {streak_days}d streak",
            if sessions_count == 1 {
                "session"
            } else {
                "sessions"
            }
        )
    };
    lines.push(two_sided_header(
        &header_left,
        &header_right,
        grid_w.max(width.min(48)),
        styles.dim(),
        styles.text(),
    ));

    // Month header row aligned to each week column; skip a 1-week stub on col 0
    // only when the next full month starts immediately adjacent and would collide.
    let mut month_row = vec![' '; grid_w.max(5 + grid.weeks * cell_stride)];
    let mut last_end = 0usize;
    for (idx, &(col, label)) in grid.month_labels.iter().enumerate() {
        let start = 5 + col * cell_stride;
        if col == 0
            && let Some(&(next_col, _)) = grid.month_labels.get(idx + 1)
            && 5 + next_col * cell_stride < start + label.len() + 1
        {
            continue;
        }
        if start < last_end {
            continue;
        }
        for (offset, ch) in label.chars().enumerate() {
            if start + offset < month_row.len() {
                month_row[start + offset] = ch;
            }
        }
        last_end = start + label.len() + 1;
    }
    let month_text: String = month_row.into_iter().collect();
    lines.push(Line::from(Span::styled(
        month_text.trim_end().to_owned(),
        styles.dim(),
    )));

    const DAY_LABELS: [&str; 7] = [
        "Mon  ", "     ", "Wed  ", "     ", "Fri  ", "     ", "Sun  ",
    ];
    let plain = styles.is_plain();

    for (row_idx, day_label) in DAY_LABELS.iter().enumerate() {
        let mut spans = Vec::with_capacity(grid.weeks * 2 + 1);
        spans.push(Span::styled(*day_label, styles.dim()));
        for (col_idx, &cell) in grid.rows[row_idx].iter().enumerate() {
            if col_idx > 0 {
                spans.push(Span::raw(" "));
            }
            let (glyph, style) = heatmap_tile(cell, square_tiles, plain, styles);
            spans.push(Span::styled(glyph, style));
        }
        lines.push(Line::from(spans));
    }

    // Bottom legend line: Metric + Range on left, solid color-block scale on right.
    let left_label = if metric == UsageMetric::Cost && !grid.has_data {
        format!("Metric: Cost (—) · Range: {}", range.label())
    } else {
        format!("Metric: {} · Range: {}", metric.label(), range.label())
    };
    let mut legend_spans: Vec<Span<'static>> = Vec::new();
    let show_future_key = width >= 74;
    if show_future_key {
        let (fg_glyph, fg_style) = heatmap_tile(HeatmapCell::Future, square_tiles, plain, styles);
        legend_spans.push(Span::styled("No date ", styles.dim()));
        legend_spans.push(Span::styled(fg_glyph, fg_style));
        legend_spans.push(Span::raw("  "));
    }
    legend_spans.push(Span::styled("Less ", styles.dim()));
    for lvl in 0..=4u8 {
        if lvl > 0 {
            legend_spans.push(Span::raw(" "));
        }
        let (glyph, style) = heatmap_tile(HeatmapCell::Level(lvl), square_tiles, plain, styles);
        legend_spans.push(Span::styled(glyph, style));
    }
    legend_spans.push(Span::styled(" More", styles.dim()));

    let left_w = crate::wrap::width(&left_label);
    let legend_w: usize = legend_spans
        .iter()
        .map(|s| crate::wrap::width(&s.content))
        .sum();
    let align_w = if grid_w >= left_w + legend_w + 2 {
        grid_w
    } else {
        width
    };
    let mut footer = vec![Span::styled(left_label, styles.dim())];
    if align_w >= left_w + legend_w + 2 {
        footer.push(Span::raw(" ".repeat(align_w - left_w - legend_w)));
        footer.extend(legend_spans);
        lines.push(Line::from(footer));
    } else if show_future_key {
        // Retry without `No date` prefix so legend fits cleanly on one line.
        let compact_legend: Vec<Span<'static>> = legend_spans.into_iter().skip(3).collect();
        let compact_w: usize = compact_legend
            .iter()
            .map(|s| crate::wrap::width(&s.content))
            .sum();
        if width >= left_w + compact_w + 2 {
            footer.push(Span::raw(" ".repeat(width - left_w - compact_w)));
            footer.extend(compact_legend);
            lines.push(Line::from(footer));
        } else {
            lines.push(Line::from(footer));
            lines.push(Line::from(compact_legend));
        }
    } else {
        lines.push(Line::from(footer));
        lines.push(Line::from(legend_spans));
    }
}

/// Maps a heatmap cell to a solid colored block (never blank!), falling back to
/// distinct ASCII/Unicode shade glyphs under `NO_COLOR`.
fn heatmap_tile(
    cell: HeatmapCell,
    square_tiles: bool,
    plain: bool,
    styles: Styles,
) -> (&'static str, Style) {
    if plain {
        return match (cell, square_tiles) {
            (HeatmapCell::Future, true) => ("··", styles.dim()),
            (HeatmapCell::Future, false) => ("·", styles.dim()),
            (HeatmapCell::Level(0), true) => ("░░", styles.dim()),
            (HeatmapCell::Level(0), false) => ("░", styles.dim()),
            (HeatmapCell::Level(1), true) => ("▒▒", styles.text()),
            (HeatmapCell::Level(1), false) => ("▒", styles.text()),
            (HeatmapCell::Level(2), true) => ("▓▓", styles.text()),
            (HeatmapCell::Level(2), false) => ("▓", styles.text()),
            (HeatmapCell::Level(_), true) => ("██", styles.bold()),
            (HeatmapCell::Level(_), false) => ("█", styles.bold()),
        };
    }
    let glyph = if square_tiles { "██" } else { "■" };
    match cell {
        HeatmapCell::Future => (glyph, styles.heatmap_future()),
        HeatmapCell::Level(lvl) => (glyph, styles.heatmap_level(lvl)),
    }
}

enum LeftPane<'a> {
    Models(&'a str, &'a [ModelRow]),
    Keys(&'a str, &'a [KeyRow]),
    Sessions(&'a str, &'a [TopSessionRow], usize),
}

enum RightPane<'a> {
    TopTools(&'a [ToolRow]),
    ActiveHours(&'a ActiveHours),
}

fn push_bottom_columns(
    lines: &mut Vec<Line<'static>>,
    left: LeftPane<'_>,
    right: RightPane<'_>,
    width: usize,
    styles: Styles,
) {
    let stacked = width < 68;
    if stacked {
        lines.extend(render_left_pane(left, width, width >= 42, styles));
        lines.push(Line::default());
        lines.extend(render_right_pane(right, width, styles));
        return;
    }

    // Two-column split separated by a native `│` divider (`  │  ` = 5 cols).
    let sep_w = 5usize;
    let avail = width.saturating_sub(sep_w);
    let left_w = ((avail * 52) / 100).max(28);
    let right_w = avail.saturating_sub(left_w).max(24);
    let show_bar = left_w >= 36;

    let left_lines = render_left_pane(left, left_w, show_bar, styles);
    let right_lines = render_right_pane(right, right_w, styles);
    let rows = left_lines.len().max(right_lines.len());

    for i in 0..rows {
        let mut combined = Vec::new();
        if let Some(l) = left_lines.get(i) {
            let l_w = line_display_width(l);
            combined.extend(l.spans.iter().cloned());
            if l_w < left_w {
                combined.push(Span::raw(" ".repeat(left_w - l_w)));
            }
        } else {
            combined.push(Span::raw(" ".repeat(left_w)));
        }
        combined.push(Span::raw("  "));
        combined.push(Span::styled("│", styles.card_rail()));
        combined.push(Span::raw("  "));
        if let Some(r) = right_lines.get(i) {
            combined.extend(r.spans.iter().cloned());
        }
        lines.push(Line::from(combined));
    }
}

fn render_left_pane(
    pane: LeftPane<'_>,
    width: usize,
    show_bar: bool,
    styles: Styles,
) -> Vec<Line<'static>> {
    match pane {
        LeftPane::Models(title, models) => {
            render_models_pane(title, models, width, show_bar, styles)
        }
        LeftPane::Keys(title, keys) => render_keys_pane(title, keys, width, show_bar, styles),
        LeftPane::Sessions(title, sessions, selected) => {
            render_sessions_pane(title, sessions, selected, width, show_bar, styles)
        }
    }
}

fn render_keys_pane(
    title: &str,
    keys: &[KeyRow],
    width: usize,
    show_bar: bool,
    styles: Styles,
) -> Vec<Line<'static>> {
    let mut out = vec![Line::from(Span::styled(
        pad_right_trunc(title, width),
        styles.dim(),
    ))];
    if keys.is_empty() {
        out.push(Line::from(Span::styled("—", styles.dim())));
        return out;
    }
    let total_tokens: u64 = keys.iter().map(|k| k.tokens).sum();
    for row in keys {
        let tok = format_compact_tokens(Some(row.tokens));
        let share_pct = (row.tokens.saturating_mul(100) + total_tokens / 2)
            .checked_div(total_tokens)
            .unwrap_or(0);
        if show_bar {
            let show_reqs = width >= 54;
            let fixed_no_bar = if show_reqs {
                1 + 2 + 6 + 2 + 4 + 2 + 7
            } else {
                1 + 2 + 6 + 2 + 4
            };
            let name_w = if width >= 68 { 24usize } else { 18usize }
                .min(width.saturating_sub(fixed_no_bar + 8).max(12));
            let bar_w = width.saturating_sub(name_w + fixed_no_bar).clamp(8, 36);
            let filled = ((row.share * bar_w as f64).round() as usize).min(bar_w);
            let empty = bar_w.saturating_sub(filled);
            let mut spans = vec![
                Span::styled(pad_right_trunc(&row.label, name_w), styles.text()),
                Span::raw(" "),
            ];
            if filled > 0 {
                spans.push(Span::styled("█".repeat(filled), styles.msg_segment(1)));
            }
            if empty > 0 {
                spans.push(Span::styled("░".repeat(empty), styles.faint()));
            }
            spans.push(Span::styled(format!("  {tok:>6}"), styles.text()));
            spans.push(Span::styled(format!("  {share_pct:>3}%"), styles.dim()));
            if show_reqs {
                spans.push(Span::styled(
                    format!("  {:>4}r", row.requests),
                    styles.dim(),
                ));
            }
            out.push(Line::from(spans));
        } else {
            let name_w = width.saturating_sub(14).max(8);
            out.push(Line::from(vec![
                Span::styled(pad_right_trunc(&row.label, name_w), styles.text()),
                Span::styled(format!(" {tok:>6} {share_pct:>3}%"), styles.dim()),
            ]));
        }
    }
    out
}

fn render_sessions_pane(
    title: &str,
    sessions: &[TopSessionRow],
    selected: usize,
    width: usize,
    show_bar: bool,
    styles: Styles,
) -> Vec<Line<'static>> {
    let mut out = vec![Line::from(Span::styled(
        pad_right_trunc(title, width),
        styles.dim(),
    ))];
    if sessions.is_empty() {
        out.push(Line::from(Span::styled("—", styles.dim())));
        return out;
    }
    for (idx, row) in sessions.iter().enumerate() {
        let is_sel = idx == selected;
        let prefix = if is_sel { "▸ " } else { "  " };
        let tok = format_compact_tokens(Some(row.tokens));
        let badge = if row.ephemeral {
            " [mem]"
        } else if row.is_delegated {
            " [task]"
        } else {
            ""
        };
        let display_label = format!("{}{badge}", row.label);
        let label_style = if is_sel {
            styles.accent().add_modifier(Modifier::BOLD)
        } else if row.ephemeral {
            styles.dim()
        } else {
            styles.text()
        };
        let meta_style = if is_sel {
            styles.text().add_modifier(Modifier::BOLD)
        } else {
            styles.dim()
        };

        if show_bar && width >= 48 {
            let fixed = 2 + 1 + 2 + 6 + 2 + 5;
            let name_w = if width >= 66 { 26usize } else { 18usize }
                .min(width.saturating_sub(fixed + 8).max(12));
            let bar_w = width.saturating_sub(name_w + fixed).clamp(6, 28);
            let filled = ((row.share * bar_w as f64).round() as usize).min(bar_w);
            let empty = bar_w.saturating_sub(filled);
            let mut spans = vec![
                Span::styled(
                    prefix,
                    if is_sel {
                        styles.accent()
                    } else {
                        styles.dim()
                    },
                ),
                Span::styled(pad_right_trunc(&display_label, name_w), label_style),
                Span::raw(" "),
            ];
            if filled > 0 {
                spans.push(Span::styled("█".repeat(filled), styles.accent()));
            }
            if empty > 0 {
                spans.push(Span::styled("░".repeat(empty), styles.faint()));
            }
            spans.push(Span::styled(format!("  {tok:>6}"), meta_style));
            spans.push(Span::styled(
                format!("  {:>3}r", row.requests),
                styles.dim(),
            ));
            out.push(Line::from(spans));
        } else {
            let name_w = width.saturating_sub(11).max(8);
            out.push(Line::from(vec![
                Span::styled(
                    prefix,
                    if is_sel {
                        styles.accent()
                    } else {
                        styles.dim()
                    },
                ),
                Span::styled(pad_right_trunc(&display_label, name_w), label_style),
                Span::styled(format!("  {tok:>6}"), meta_style),
            ]));
        }
    }
    out
}

fn render_models_pane(
    title: &str,
    models: &[ModelRow],
    width: usize,
    show_bar: bool,
    styles: Styles,
) -> Vec<Line<'static>> {
    let mut out = vec![Line::from(Span::styled(
        pad_right_trunc(title, width),
        styles.dim(),
    ))];
    if models.is_empty() {
        out.push(Line::from(Span::styled("—", styles.dim())));
        return out;
    }
    let total_tokens: u64 = models.iter().map(|m| m.tokens).sum();
    for row in models {
        let tok = format_compact_tokens(Some(row.tokens));
        let cost = format_cost(row.cost);
        let cost_style = if row.cost.is_some() {
            styles.dim()
        } else {
            styles.faint()
        };
        let share_pct = (row.tokens.saturating_mul(100) + total_tokens / 2)
            .checked_div(total_tokens)
            .unwrap_or(0);
        if show_bar {
            let show_pct = width >= 46;
            let fixed_no_bar = if show_pct {
                1 + 2 + 6 + 2 + 4 + 2 + 5
            } else {
                1 + 2 + 6 + 2 + 5
            };
            let name_w = if width >= 64 { 18usize } else { 15usize }
                .min(width.saturating_sub(fixed_no_bar + 10).max(10));
            let bar_w = width.saturating_sub(name_w + fixed_no_bar).clamp(10, 48);
            let name = pad_right_trunc(&row.label, name_w);
            let filled = ((row.share * bar_w as f64).round() as usize).min(bar_w);
            let empty = bar_w.saturating_sub(filled);
            let mut spans = vec![Span::styled(name, styles.text()), Span::raw(" ")];
            if filled > 0 {
                spans.push(Span::styled("█".repeat(filled), styles.accent()));
            }
            if empty > 0 {
                spans.push(Span::styled("░".repeat(empty), styles.faint()));
            }
            spans.push(Span::styled(format!("  {tok:>6}"), styles.text()));
            if show_pct {
                spans.push(Span::styled(format!("  {share_pct:>3}%"), styles.dim()));
            }
            spans.push(Span::styled(format!("  {cost:>5}"), cost_style));
            out.push(Line::from(spans));
        } else {
            let name_w = width.saturating_sub(14).max(6);
            let name = pad_right_trunc(&row.label, name_w);
            out.push(Line::from(vec![
                Span::styled(name, styles.text()),
                Span::styled(format!(" {tok:>6} "), styles.text()),
                Span::styled(format!("{cost:>6}"), cost_style),
            ]));
        }
    }
    out
}

fn render_right_pane(pane: RightPane<'_>, width: usize, styles: Styles) -> Vec<Line<'static>> {
    match pane {
        RightPane::TopTools(tools) => {
            let mut out = vec![Line::from(Span::styled(
                pad_right_trunc("TOP TOOLS", width),
                styles.dim(),
            ))];
            if tools.is_empty() {
                out.push(Line::from(Span::styled("—", styles.dim())));
                return out;
            }
            let max_calls = tools.iter().map(|t| t.calls).max().unwrap_or(1).max(1);
            let show_bar = width >= 38;
            let fixed_no_bar = 1 + 2 + 4 + 2 + 7;
            for tool in tools {
                let ok_style = if tool.ok_pct >= 95 {
                    styles.success()
                } else if tool.ok_pct >= 80 {
                    styles.warning()
                } else {
                    styles.failure()
                };
                if show_bar {
                    let name_w = if width >= 60 { 18usize } else { 14usize }
                        .min(width.saturating_sub(fixed_no_bar + 8).max(10));
                    let bar_w = width.saturating_sub(name_w + fixed_no_bar).clamp(8, 44);
                    let filled =
                        ((tool.calls as f64 / max_calls as f64) * bar_w as f64).round() as usize;
                    let filled = filled.clamp(1, bar_w);
                    let empty = bar_w.saturating_sub(filled);
                    let mut spans = vec![
                        Span::styled(pad_right_trunc(&tool.name, name_w), styles.text()),
                        Span::raw(" "),
                        Span::styled("█".repeat(filled), styles.msg_segment(2)),
                    ];
                    if empty > 0 {
                        spans.push(Span::styled("░".repeat(empty), styles.faint()));
                    }
                    spans.push(Span::styled(
                        format!("  {:>4}  ", tool.calls),
                        styles.text(),
                    ));
                    spans.push(Span::styled(format!("{:>3}% ok", tool.ok_pct), ok_style));
                    out.push(Line::from(spans));
                } else {
                    let name_w = width.saturating_sub(14).max(6);
                    out.push(Line::from(vec![
                        Span::styled(pad_right_trunc(&tool.name, name_w), styles.text()),
                        Span::styled(format!(" {:>4}  ", tool.calls), styles.text()),
                        Span::styled(format!("{:>3}% ok", tool.ok_pct), ok_style),
                    ]));
                }
            }
            out
        }
        RightPane::ActiveHours(hours) => {
            let title = format!(
                "ACTIVE HOURS (TODAY · {})",
                hours.today_label.to_uppercase()
            );
            let mut out = vec![Line::from(Span::styled(
                pad_right_trunc(&title, width),
                styles.dim(),
            ))];

            // Scale hour width smoothly across the right pane (1..=3 cols per hour).
            // Color past active hours in `accent`, past quiet hours in `faint`,
            // and future hours in `heatmap_future` so active bursts stand out immediately.
            let unit = (width / 24).clamp(1, 3);
            let spark = hours.sparkline_chars();
            let future_count = 24usize.saturating_sub(spark.len());
            let mut bar_spans = Vec::with_capacity(24);
            for (h, &ch) in spark.iter().enumerate() {
                let glyph: String = std::iter::repeat_n(ch, unit).collect();
                let style = if hours.hourly_tokens[h] > 0 {
                    styles.accent()
                } else {
                    styles.faint()
                };
                bar_spans.push(Span::styled(glyph, style));
            }
            if future_count > 0 {
                let future_str = "▁".repeat(future_count * unit);
                let future_style = if styles.is_plain() {
                    styles.dim()
                } else {
                    styles.heatmap_future()
                };
                bar_spans.push(Span::styled(future_str, future_style));
            }
            out.push(Line::from(bar_spans));

            // 24-hour axis ticks aligned directly beneath columns 0, 6, 12, 18, 23.
            let chart_w = 24 * unit;
            let mut axis_chars = vec![' '; chart_w];
            for (tick_col, label) in [
                (0usize, "00"),
                (6 * unit, "06"),
                (12 * unit, "12"),
                (18 * unit, "18"),
                (chart_w.saturating_sub(2), "23"),
            ] {
                for (offset, ch) in label.chars().enumerate() {
                    if tick_col + offset < axis_chars.len() {
                        axis_chars[tick_col + offset] = ch;
                    }
                }
            }
            let axis: String = axis_chars.into_iter().collect();
            out.push(Line::from(Span::styled(axis, styles.dim())));

            // Pointer `▲ HH:00 (now)` aligned under `now_hour`.
            let pointer = format!("▲ {:02}:00 (now)", hours.now_hour);
            let ptr_w = crate::wrap::width(&pointer);
            let target_col = usize::from(hours.now_hour) * unit;
            let col = target_col.min(width.saturating_sub(ptr_w));
            out.push(Line::from(vec![
                Span::raw(" ".repeat(col)),
                Span::styled(pointer, styles.warning()),
            ]));

            // Today summary.
            let today_line = format!(
                "Today: {} tok · {}",
                format_compact_tokens(hours.today_tokens),
                format_cost(hours.today_cost)
            );
            out.push(Line::from(Span::styled(
                pad_right_trunc(&today_line, width),
                styles.dim(),
            )));
            out
        }
    }
}

fn two_sided_header(
    left: &str,
    right: &str,
    width: usize,
    left_style: Style,
    right_style: Style,
) -> Line<'static> {
    let lw = crate::wrap::width(left);
    let rw = crate::wrap::width(right);
    if lw + 1 + rw <= width {
        let gap = width - lw - rw;
        Line::from(vec![
            Span::styled(left.to_owned(), left_style),
            Span::raw(" ".repeat(gap)),
            Span::styled(right.to_owned(), right_style),
        ])
    } else {
        let avail_left = width.saturating_sub(rw + 1);
        Line::from(vec![
            Span::styled(pad_right_trunc(left, avail_left), left_style),
            Span::raw(" "),
            Span::styled(right.to_owned(), right_style),
        ])
    }
}

fn distribute_cols(width: usize, weights: &[usize]) -> Vec<usize> {
    let sum: usize = weights.iter().copied().sum();
    if sum == 0 || weights.is_empty() {
        return Vec::new();
    }
    let mut cols: Vec<usize> = weights.iter().map(|&w| (width * w / sum).max(1)).collect();
    let used: usize = cols.iter().sum();
    if used < width {
        if let Some(last) = cols.last_mut() {
            *last += width - used;
        }
    } else if used > width {
        let mut excess = used - width;
        for c in cols.iter_mut().rev() {
            let take = (*c).saturating_sub(1).min(excess);
            *c -= take;
            excess -= take;
            if excess == 0 {
                break;
            }
        }
    }
    cols
}

fn truncate_plain(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    if crate::wrap::width(text) <= width {
        return text.to_owned();
    }
    if width == 1 {
        return "…".to_owned();
    }
    let mut out = String::new();
    let mut used = 0usize;
    for ch in text.chars() {
        let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + cw + 1 > width {
            break;
        }
        out.push(ch);
        used += cw;
    }
    out.push('…');
    out
}

fn pad_right_trunc(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    let w = crate::wrap::width(text);
    if w <= width {
        format!("{text}{}", " ".repeat(width - w))
    } else {
        let clipped = truncate_plain(text, width);
        let cw = crate::wrap::width(&clipped);
        if cw < width {
            format!("{clipped}{}", " ".repeat(width - cw))
        } else {
            clipped
        }
    }
}

fn line_display_width(line: &Line<'_>) -> usize {
    line.spans
        .iter()
        .map(|s| crate::wrap::width(&s.content))
        .sum()
}
