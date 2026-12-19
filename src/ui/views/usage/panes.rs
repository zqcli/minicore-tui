//! Two-column breakdown panes (`Models`, `Keys`, `Sessions`, `Tools`, `Active Hours`) for `/usage`.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::ui::theme::Styles;
use crate::usage::{ActiveHours, KeyRow, ModelRow, ToolRow, TopSessionRow, format_usage_total};

use super::pad_right_trunc;

const SPLIT_MIN_WIDTH: usize = 68;

pub(super) enum LeftPane<'a> {
    Models(&'a str, &'a [ModelRow]),
    Keys(&'a str, &'a [KeyRow]),
    Sessions(&'a str, &'a [TopSessionRow], usize),
}

pub(super) enum RightPane<'a> {
    TopTools(&'a [ToolRow]),
    ActiveHours(&'a ActiveHours),
}

pub(super) fn push_bottom_columns(
    lines: &mut Vec<Line<'static>>,
    left: LeftPane<'_>,
    right: RightPane<'_>,
    width: usize,
    styles: Styles,
) {
    push_columns(
        lines,
        width,
        styles,
        |w| render_left_pane(left, w, styles),
        |w| render_right_pane(right, w, styles),
    );
}

pub(super) fn push_columns(
    lines: &mut Vec<Line<'static>>,
    width: usize,
    styles: Styles,
    left: impl FnOnce(usize) -> Vec<Line<'static>>,
    right: impl FnOnce(usize) -> Vec<Line<'static>>,
) {
    if width < SPLIT_MIN_WIDTH {
        lines.extend(left(width));
        lines.push(Line::default());
        lines.extend(right(width));
        return;
    }

    // Two-column split separated by a native `│` divider (`  │  ` = 5 cols).
    let avail = width - 5;
    let left_w = ((avail * 52) / 100).max(28);
    let right_w = avail.saturating_sub(left_w).max(24);
    let mut left = left(left_w).into_iter();
    let mut right = right(right_w).into_iter();
    for _ in 0..left.len().max(right.len()) {
        let line = left.next().unwrap_or_default();
        let padding = left_w.saturating_sub(crate::ui::chrome::spans_width(&line.spans));
        let mut spans = line.spans;
        if padding > 0 {
            spans.push(Span::raw(" ".repeat(padding)));
        }
        spans.push(Span::raw("  "));
        spans.push(Span::styled("│", styles.card_rail()));
        spans.push(Span::raw("  "));
        spans.extend(right.next().unwrap_or_default().spans);
        lines.push(Line::from(spans));
    }
}

struct RankingRow {
    label: String,
    tokens: String,
    requests: Option<String>,
    share: Option<f64>,
    selected: bool,
    dim_label: bool,
    bar_style: Style,
}

fn render_left_pane(pane: LeftPane<'_>, width: usize, styles: Styles) -> Vec<Line<'static>> {
    match pane {
        LeftPane::Models(title, models) => {
            let rows = models
                .iter()
                .map(|row| RankingRow {
                    label: row.label.clone(),
                    tokens: format_usage_total(Some(row.tokens), row.total_coverage),
                    requests: None,
                    share: row.share,
                    selected: false,
                    dim_label: false,
                    bar_style: styles.accent(),
                })
                .collect();
            render_ranking(title, rows, false, width, styles)
        }
        LeftPane::Keys(title, keys) => {
            let rows = keys
                .iter()
                .map(|row| RankingRow {
                    label: row.label.clone(),
                    tokens: format_usage_total(Some(row.tokens), row.total_coverage),
                    requests: Some(row.requests.to_string()),
                    share: row.share,
                    selected: false,
                    dim_label: false,
                    bar_style: styles.msg_segment(1),
                })
                .collect();
            render_ranking(title, rows, false, width, styles)
        }
        LeftPane::Sessions(title, sessions, selected) => {
            let rows = sessions
                .iter()
                .enumerate()
                .map(|(idx, row)| {
                    let badge = if row.ephemeral {
                        " [mem]"
                    } else if row.is_delegated {
                        " [task]"
                    } else {
                        ""
                    };
                    RankingRow {
                        label: format!("{}{badge}", row.label),
                        tokens: format_usage_total(Some(row.tokens), row.total_coverage),
                        requests: Some(row.requests.to_string()),
                        share: row.share,
                        selected: idx == selected,
                        dim_label: row.ephemeral,
                        bar_style: styles.accent(),
                    }
                })
                .collect();
            render_ranking(title, rows, true, width, styles)
        }
    }
}

fn push_bar(
    spans: &mut Vec<Span<'static>>,
    share: Option<f64>,
    width: usize,
    color: Style,
    styles: Styles,
) {
    let Some(share) = share else {
        spans.push(Span::raw(" ".repeat(width)));
        return;
    };
    let filled = ((share * width as f64).round() as usize).min(width);
    spans.push(Span::styled("█".repeat(filled), color));
    spans.push(Span::styled("░".repeat(width - filled), styles.faint()));
}

/// Unified ranking table for Models, Top Keys, and Top Sessions. Measures the
/// right-aligned token and optional request columns once, then allocates bar
/// and request columns directly from remaining width.
fn render_ranking(
    title: &str,
    rows: Vec<RankingRow>,
    selectable: bool,
    width: usize,
    styles: Styles,
) -> Vec<Line<'static>> {
    let mut out = vec![Line::from(Span::styled(
        pad_right_trunc(title, width),
        styles.dim(),
    ))];
    if rows.is_empty() {
        out.push(Line::from(Span::styled("—", styles.dim())));
        return out;
    }
    let prefix_w = if selectable { 2 } else { 0 };
    let tok_w = rows
        .iter()
        .map(|row| crate::wrap::width(&row.tokens))
        .max()
        .unwrap_or(0)
        .max(1);
    let req_w = rows
        .iter()
        .filter_map(|row| row.requests.as_deref())
        .map(crate::wrap::width)
        .max()
        .filter(|&w| w > 0);

    const MIN_NAME: usize = 12;
    const MIN_BAR: usize = 8;
    const MAX_BAR: usize = 36;

    let base_fixed = prefix_w + 2 + tok_w;
    let show_bar = width >= base_fixed + MIN_NAME + 1 + MIN_BAR;
    let req_extra = req_w.map_or(0, |rw| 2 + rw + 1); // `  {req}r`
    let show_requests =
        show_bar && req_w.is_some() && width >= base_fixed + MIN_NAME + 1 + MIN_BAR + req_extra;
    let fixed = base_fixed + if show_requests { req_extra } else { 0 };
    let (name_w, bar_w) = if show_bar {
        let room = width.saturating_sub(fixed + 1);
        let preferred_name = 20.min(room.saturating_sub(MIN_BAR));
        let bar = (room - preferred_name).min(MAX_BAR);
        (room - bar, bar)
    } else {
        (width.saturating_sub(fixed).max(1), 0)
    };

    for row in rows {
        let mut spans = Vec::with_capacity(6);
        if selectable {
            let (prefix, pstyle) = if row.selected {
                ("▸ ", styles.accent())
            } else {
                ("  ", styles.dim())
            };
            spans.push(Span::styled(prefix, pstyle));
        }
        let label_style = if row.selected {
            styles.accent().add_modifier(Modifier::BOLD)
        } else if row.dim_label {
            styles.dim()
        } else {
            styles.text()
        };
        let meta_style = if row.selected {
            styles.text().add_modifier(Modifier::BOLD)
        } else if selectable {
            styles.dim()
        } else {
            styles.text()
        };
        spans.push(Span::styled(
            pad_right_trunc(&row.label, name_w),
            label_style,
        ));
        if show_bar {
            spans.push(Span::raw(" "));
            push_bar(&mut spans, row.share, bar_w, row.bar_style, styles);
        }
        spans.push(Span::styled(
            format!("  {:>tok_w$}", row.tokens),
            meta_style,
        ));
        if show_requests && let (Some(req), Some(rw)) = (row.requests.as_deref(), req_w) {
            spans.push(Span::styled(format!("  {req:>rw$}r"), styles.dim()));
        }
        out.push(Line::from(spans));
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
                    // ` {:>4}  {:>3}% ok` occupies 14 cells.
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
                "Today: {} tok",
                format_usage_total(hours.today_tokens, hours.today_total_coverage)
            );
            out.push(Line::from(Span::styled(
                pad_right_trunc(&today_line, width),
                styles.dim(),
            )));
            out
        }
    }
}
