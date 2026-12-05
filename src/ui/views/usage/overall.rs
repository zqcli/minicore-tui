//! `Overall` tab body renderer and activity heatmap for `/usage`.

use ratatui::style::Style;
use ratatui::text::{Line, Span};

use crate::ui::theme::Styles;
use crate::usage::{
    HeatmapCell, OverallPane, OverallStats, UsageMetric, UsageRange, format_compact_tokens,
    format_overall_peak_rpm, format_overall_peak_tpm, format_pct, format_speed, format_ttft,
    format_usage_total, usage_notes,
};

use super::panes::{LeftPane, RightPane, push_bottom_columns};
use super::{OverallRender, push_kpi_card, two_sided_header};

pub fn build_overall_lines(
    view: &OverallRender<'_>,
    width: usize,
    compact_v: bool,
    styles: Styles,
) -> Vec<Line<'static>> {
    let OverallRender {
        stats,
        metric,
        range,
        pane,
        selected_session,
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
    let left_pane = match pane {
        OverallPane::Models => LeftPane::Models("BY MODEL  [k]", &stats.models),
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
