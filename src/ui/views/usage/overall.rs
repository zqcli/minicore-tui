//! `Overall` tab body renderer and activity heatmap for `/usage`.

use minicore_host_core::{QuotaBucketRow, QuotaGroupRow};
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use crate::ui::theme::Styles;
use crate::usage::{
    HeatmapCell, OverallPane, OverallStats, UsageMetric, UsageRange, format_compact_tokens,
    format_overall_peak_rpm, format_overall_peak_tpm, format_pct, format_speed, format_ttft,
    format_usage_total, usage_notes,
};

use super::panes::{LeftPane, RightPane, push_bottom_columns};
use super::{OverallRender, pad_right_trunc, push_kpi_card, two_sided_header};

pub fn build_overall_lines(
    view: &OverallRender<'_>,
    width: usize,
    compact_v: bool,
    styles: Styles,
) -> Vec<Line<'static>> {
    build_overall_layout(view, width, compact_v, styles).0
}

pub(crate) fn build_overall_layout(
    view: &OverallRender<'_>,
    width: usize,
    compact_v: bool,
    styles: Styles,
) -> (Vec<Line<'static>>, Option<usize>) {
    let OverallRender {
        stats,
        metric,
        range,
        pane,
        selected_session,
        quota,
        quota_loading,
        quota_error,
    } = *view;
    let mut lines = Vec::with_capacity(28);

    let stacked_kpi = width < 64;
    let compact_kpi = !stacked_kpi && width < 76;
    let row1 = [
        (
            "TOTAL TOK",
            format_usage_total(stats.tokens.total, stats.tokens.total_coverage),
        ),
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
    ];
    let row2 = [
        ("PEAK RPM", format_overall_peak_rpm(stats.rates.peak_rpm)),
        ("PEAK TPM", format_overall_peak_tpm(stats.rates.peak_tpm)),
        ("AVG TTFT", format_ttft(stats.rates.avg_ttft_ms)),
        ("SPEED", format_speed(stats.rates.speed_tok_s)),
        ("CACHE HIT", format_pct(stats.tokens.cache_hit_pct)),
    ];

    push_kpi_card(&mut lines, &row1, &row2, width, stacked_kpi, styles);
    for note in usage_notes(
        stats.tokens.total_coverage,
        stats.partial_usage,
        stats.compaction_usage,
    ) {
        lines.extend(
            crate::wrap::wrap(&note, width)
                .into_iter()
                .map(|row| Line::styled(row, styles.dim())),
        );
    }
    lines.push(Line::default());

    // Section 2: ACTIVITY HEATMAP (solid square tiles, zero blank holes!)
    push_heatmap_section(&mut lines, stats, metric, range, width, styles);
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
    let mut session_row = None;
    let left_pane = match pane {
        OverallPane::Models => LeftPane::Models("BY MODEL  [k]", &stats.models),
        OverallPane::Keys => LeftPane::Keys("BY KEY · PROVIDER  [k]", &stats.keys),
        OverallPane::Sessions => {
            // Both column layouts start with the left heading, then one row per session.
            if selected_session < stats.top_sessions.len() {
                session_row = Some(lines.len() + 1 + selected_session);
            }
            LeftPane::Sessions("TOP SESSIONS  [k]", &stats.top_sessions, selected_session)
        }
    };
    push_bottom_columns(
        &mut lines,
        left_pane,
        RightPane::ActiveHours(&stats.active_hours),
        width,
        styles,
    );

    append_quota_section(
        &mut lines,
        quota,
        quota_loading,
        quota_error,
        width,
        compact_v,
        styles,
    );

    (lines, session_row)
}

/// Appends the independent `EXTERNAL AGENT QUOTA` section (with a leading
/// divider) whenever quota data is loading, ready with profiles, or errored.
pub fn append_quota_section(
    lines: &mut Vec<Line<'static>>,
    quota: Option<&minicore_host_core::UsageQuotaResult>,
    quota_loading: bool,
    quota_error: Option<&str>,
    width: usize,
    compact_v: bool,
    styles: Styles,
) {
    if !(quota_loading
        || quota_error.is_some()
        || quota.is_some_and(|result| !result.profiles.is_empty()))
    {
        return;
    }
    if !lines.is_empty() {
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
    }
    push_quota_section(lines, quota, quota_loading, quota_error, width, styles);
}

fn push_quota_section(
    lines: &mut Vec<Line<'static>>,
    quota: Option<&minicore_host_core::UsageQuotaResult>,
    quota_loading: bool,
    quota_error: Option<&str>,
    width: usize,
    styles: Styles,
) {
    use minicore_host_core::QuotaStatus;

    lines.push(two_sided_header(
        "EXTERNAL AGENT QUOTA",
        "[r] refresh",
        width,
        styles.dim(),
        styles.dim(),
    ));
    if quota_loading {
        lines.push(Line::styled(
            "  Loading external agent quota…",
            styles.dim(),
        ));
        return;
    }
    if let Some(error) = quota_error {
        for row in crate::wrap::wrap(&format!("  Quota query failed: {error}"), width) {
            lines.push(Line::styled(row, styles.failure()));
        }
        return;
    }
    let Some(result) = quota else {
        return;
    };
    let multiple_sources = result
        .profiles
        .split_first()
        .is_some_and(|(first, rest)| rest.iter().any(|row| row.source != first.source));
    for profile in &result.profiles {
        let (status_label, status_style) = match profile.status {
            QuotaStatus::Ok => ("ok", styles.dim()),
            QuotaStatus::Unavailable => ("unavailable", styles.dim()),
            QuotaStatus::Error => ("error", styles.failure()),
        };
        let mut header_left = format!("{} · {}", profile.source.as_str(), profile.profile);
        // Preserve the full source/profile pair even when the status needs the last columns.
        let available = width.saturating_sub(status_label.len() + 1);
        if multiple_sources && crate::wrap::width(&header_left) > available {
            let mut rows = crate::wrap::wrap_line(&header_left, available);
            header_left = rows.pop().expect("nonempty quota identity");
            lines.extend(rows.into_iter().map(|row| Line::styled(row, styles.text())));
        }
        if !profile.agents.is_empty()
            && (!multiple_sources || crate::wrap::width(&header_left) < available)
        {
            header_left = format!("{header_left} ({})", profile.agents.join(", "));
        }
        lines.push(two_sided_header(
            &header_left,
            status_label,
            width,
            styles.text(),
            status_style,
        ));
        if let Some(message) = profile.message.as_deref().filter(|m| !m.trim().is_empty()) {
            for row in crate::wrap::wrap(&format!("  {message}"), width) {
                lines.push(Line::styled(row, status_style));
            }
        }
        push_quota_table(lines, &profile.groups, width, styles);
    }
}

fn quota_window(bucket: &QuotaBucketRow) -> &str {
    let label = [
        bucket.window.as_deref().unwrap_or_default(),
        &bucket.name,
        &bucket.id,
    ]
    .into_iter()
    .map(str::trim)
    .find(|label| !label.is_empty())
    .unwrap_or("—");
    match label {
        "weekly" => "Weekly",
        _ => label,
    }
}

fn push_quota_table(
    lines: &mut Vec<Line<'static>>,
    groups: &[QuotaGroupRow],
    width: usize,
    styles: Styles,
) {
    if groups.is_empty() {
        return;
    }
    let mut group_w = "Model group".len();
    let mut window_w = "Window".len();
    for group in groups {
        group_w = group_w.max(crate::wrap::width(&group.name));
        for bucket in &group.buckets {
            window_w = window_w.max(crate::wrap::width(quota_window(bucket)));
        }
    }

    // Reserve two gaps and the percentage before spending space on resets and bars.
    let labels = width.saturating_sub(2 + 2 + 4);
    let spare = labels.saturating_sub(group_w + window_w);
    let reset_w = 2 + "Resets (local)".len();
    let show_reset = spare >= reset_w;
    let bar_w = spare.saturating_sub(reset_w + 2).min(48);
    let show_bar = bar_w >= 3;
    window_w = window_w.min((labels / 2).max(labels.saturating_sub(group_w)));
    group_w = group_w.min(labels - window_w);

    let mut header = format!(
        "{}  {}  ",
        pad_right_trunc("Model group", group_w),
        pad_right_trunc("Window", window_w),
    );
    if show_bar {
        header.push_str(&pad_right_trunc("Remaining", bar_w + 2 + 4));
    } else {
        header.push_str("   %");
    }
    if show_reset {
        header.push_str("  Resets (local)");
    }
    lines.push(Line::styled(header, styles.dim()));
    for group in groups {
        let mut name = group.name.as_str();
        if group.buckets.is_empty() {
            lines.push(Line::styled(pad_right_trunc(name, group_w), styles.text()));
        }
        for bucket in &group.buckets {
            let mut spans = vec![
                Span::styled(pad_right_trunc(name, group_w), styles.text()),
                Span::raw("  "),
                Span::styled(
                    pad_right_trunc(quota_window(bucket), window_w),
                    styles.dim(),
                ),
            ];
            name = "";
            let pct = bucket.remaining_pct.clamp(0.0, 100.0);
            let low = pct <= 15.0;
            if show_bar {
                let filled = ((pct * bar_w as f64 / 100.0).round() as usize)
                    .clamp(usize::from(pct > 0.0), bar_w - usize::from(pct < 100.0));
                spans.push(Span::raw("  "));
                spans.push(Span::styled(
                    "█".repeat(filled),
                    if low {
                        styles.failure()
                    } else {
                        styles.accent()
                    },
                ));
                spans.push(Span::styled("░".repeat(bar_w - filled), styles.faint()));
            }
            let percent = if pct > 0.0 && pct < 1.0 {
                "<1%".to_owned()
            } else if pct > 99.0 && pct < 100.0 {
                ">99%".to_owned()
            } else {
                format!("{pct:.0}%")
            };
            spans.push(Span::styled(
                format!("  {percent:>4}"),
                if low { styles.failure() } else { styles.text() },
            ));
            if show_reset {
                let reset = bucket
                    .resets_at
                    .as_deref()
                    .and_then(|ts| ts.parse::<jiff::Timestamp>().ok())
                    .map(|ts| {
                        ts.to_zoned(crate::ui::blocks::local_zone().clone())
                            .strftime("%m-%d %H:%M")
                            .to_string()
                    })
                    .unwrap_or_else(|| "—".to_owned());
                spans.push(Span::styled(format!("  {reset}"), styles.dim()));
            }
            lines.push(Line::from(spans));
        }
    }
}

fn push_heatmap_section(
    lines: &mut Vec<Line<'static>>,
    stats: &OverallStats,
    metric: UsageMetric,
    range: UsageRange,
    width: usize,
    styles: Styles,
) {
    let grid = &stats.heatmap;
    let sessions_count = stats.sessions_count;
    let main_sessions = stats.main_sessions;
    let delegated_sessions = stats.delegated_sessions;
    let streak_days = stats.streak_days;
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
    let left_label = format!("Metric: {} · Range: {}", metric.label(), range.label());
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
            (HeatmapCell::Unknown, true) => ("??", styles.dim()),
            (HeatmapCell::Unknown, false) => ("?", styles.dim()),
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
        HeatmapCell::Unknown => (if square_tiles { "??" } else { "?" }, styles.dim()),
        HeatmapCell::Future => (glyph, styles.heatmap_future()),
        HeatmapCell::Level(lvl) => (glyph, styles.heatmap_level(lvl)),
    }
}
