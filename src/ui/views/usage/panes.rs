//! Two-column breakdown panes (`Models`, `Keys`, `Sessions`, `Tools`, `Active Hours`) for `/usage`.

use ratatui::style::Modifier;
use ratatui::text::{Line, Span};

use crate::ui::theme::Styles;
use crate::usage::{
    ActiveHours, KeyRow, ModelRow, ToolRow, TopSessionRow, format_compact_tokens, format_cost,
};

use super::{line_display_width, pad_right_trunc};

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
