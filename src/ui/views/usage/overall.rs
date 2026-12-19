//! `Overall` tab body renderer and activity heatmap for `/usage`.

use ratatui::style::Style;
use ratatui::text::{Line, Span};

use crate::ui::theme::Styles;
use crate::usage::{
    HeatmapCell, OverallPane, OverallStats, RangeDisplay, UsageMetric, UsageRange, UsageTab,
};

use super::panes::{LeftPane, RightPane, push_bottom_columns};
use super::{OverallRender, push_usage_kpis};

const CELL_STRIDE: usize = 3;

pub(crate) fn build_overall_layout(
    view: &OverallRender<'_>,
    width: usize,
    styles: Styles,
) -> (Vec<Line<'static>>, Option<usize>) {
    let OverallRender {
        stats,
        metric,
        range,
        pane,
        selected_session,
    } = *view;
    let mut lines = Vec::with_capacity(28);

    push_usage_kpis(
        &mut lines,
        UsageTab::Overall,
        stats.tokens,
        stats.rates,
        (stats.partial_usage, stats.compaction_usage),
        width,
        styles,
    );

    // Section 2: ACTIVITY HEATMAP (solid square tiles, zero blank holes!)
    push_heatmap_section(&mut lines, stats, metric, range, width, styles);

    // Divider before two-column breakdown.
    lines.push(Line::from(Span::styled(
        "─".repeat(width),
        styles.card_rail(),
    )));

    // Section 3: BY MODEL / TOP KEYS / TOP SESSIONS | ACTIVE HOURS
    let mut session_row = None;
    let left_pane = match pane {
        OverallPane::Models => LeftPane::Models("BY MODEL  [k]", &stats.models),
        OverallPane::Keys => LeftPane::Keys("TOP KEYS  [k]", &stats.keys),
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

    (lines, session_row)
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
    let grid_w = (5 + grid.weeks * CELL_STRIDE).saturating_sub(1).min(width);
    let align_w = grid_w.max(width.min(48));

    let header_left = format!("ACTIVITY HEATMAP ({} WEEKS)", grid.weeks);
    let header_right = if delegated_sessions > 0 {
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
    let hl_w = crate::wrap::width(&header_left);
    let hr_w = crate::wrap::width(&header_right);
    if hl_w + 1 + hr_w <= align_w {
        lines.push(Line::from(vec![
            Span::styled(header_left, styles.dim()),
            Span::raw(" ".repeat(align_w - hl_w - hr_w)),
            Span::styled(header_right, styles.text()),
        ]));
    } else {
        lines.push(Line::from(Span::styled(header_left, styles.dim())));
        lines.push(Line::from(Span::styled(header_right, styles.text())));
    }

    // Month header row aligned to each week column; skip a 1-week stub on col 0
    // only when the next full month starts immediately adjacent and would collide.
    let mut month_row = vec![' '; grid_w.max(5 + grid.weeks * CELL_STRIDE)];
    let mut last_end = 0usize;
    for (idx, &(col, label)) in grid.month_labels.iter().enumerate() {
        let start = 5 + col * CELL_STRIDE;
        if col == 0
            && let Some(&(next_col, _)) = grid.month_labels.get(idx + 1)
            && 5 + next_col * CELL_STRIDE < start + label.len() + 1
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
            let (glyph, style) = heatmap_tile(cell, plain, styles);
            spans.push(Span::styled(glyph, style));
        }
        lines.push(Line::from(spans));
    }

    // Bottom legend line: Metric + Range on left, solid color-block scale on right.
    let left_label = format!("Metric: {} · Range: {}", metric.label(), range.label());
    let (fg_glyph, fg_style) = heatmap_tile(HeatmapCell::Future, plain, styles);
    let mut legend_spans: Vec<Span<'static>> = vec![
        Span::styled("No date ", styles.dim()),
        Span::styled(fg_glyph, fg_style),
        Span::raw("  "),
    ];
    legend_spans.push(Span::styled("Less ", styles.dim()));
    for lvl in 0..=4u8 {
        if lvl > 0 {
            legend_spans.push(Span::raw(" "));
        }
        let (glyph, style) = heatmap_tile(HeatmapCell::Level(lvl), plain, styles);
        legend_spans.push(Span::styled(glyph, style));
    }
    legend_spans.push(Span::styled(" More", styles.dim()));

    let left_w = crate::wrap::width(&left_label);
    let legend_w = crate::ui::chrome::spans_width(&legend_spans);
    let legend_align = if grid_w >= left_w + legend_w + 2 {
        grid_w
    } else {
        width
    };
    if legend_align >= left_w + legend_w + 2 {
        let mut footer = vec![
            Span::styled(left_label, styles.dim()),
            Span::raw(" ".repeat(legend_align - left_w - legend_w)),
        ];
        footer.extend(legend_spans);
        lines.push(Line::from(footer));
    } else {
        lines.push(Line::from(Span::styled(left_label, styles.dim())));
        lines.push(Line::from(legend_spans));
    }
}

/// Maps a heatmap cell to a solid colored block (never blank!), falling back to
/// distinct ASCII/Unicode shade glyphs under `NO_COLOR`.
fn heatmap_tile(cell: HeatmapCell, plain: bool, styles: Styles) -> (&'static str, Style) {
    match cell {
        HeatmapCell::Unknown => ("??", styles.dim()),
        HeatmapCell::Future => (
            if plain { "··" } else { "██" },
            if plain {
                styles.dim()
            } else {
                styles.heatmap_future()
            },
        ),
        HeatmapCell::Level(0) => (
            if plain { "░░" } else { "██" },
            if plain {
                styles.dim()
            } else {
                styles.heatmap_level(0)
            },
        ),
        HeatmapCell::Level(1) => (
            if plain { "▒▒" } else { "██" },
            if plain {
                styles.text()
            } else {
                styles.heatmap_level(1)
            },
        ),
        HeatmapCell::Level(2) => (
            if plain { "▓▓" } else { "██" },
            if plain {
                styles.text()
            } else {
                styles.heatmap_level(2)
            },
        ),
        HeatmapCell::Level(lvl) => (
            "██",
            if plain {
                styles.bold()
            } else {
                styles.heatmap_level(lvl)
            },
        ),
    }
}
