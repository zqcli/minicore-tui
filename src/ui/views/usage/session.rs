//! `Session` tab body renderer for `/usage`.

use ratatui::text::{Line, Span};

use crate::ui::theme::Styles;
use crate::usage::{
    ContextUsage, MessageCounts, SessionStats, UsageTab, message_counts, message_total,
    segment_widths,
};

use super::panes::{LeftPane, RightPane, push_bottom_columns};
use super::{push_usage_kpis, two_sided_header};

pub fn build_session_lines_scoped(
    stats: &SessionStats,
    combined: bool,
    width: usize,
    styles: Styles,
) -> Vec<Line<'static>> {
    let mut lines = Vec::with_capacity(24);

    push_usage_kpis(
        &mut lines,
        UsageTab::Session,
        stats.tokens,
        stats.rates,
        (stats.partial_usage, stats.compaction_usage),
        width,
        styles,
    );

    // Section 2: CONTEXT WINDOW (LAST REQ) + MESSAGES
    let label = crate::usage::context_title(combined, stats.context.source).to_uppercase();
    if stats.context_unavailable {
        lines.push(two_sided_header(
            &label,
            "unavailable",
            width,
            styles.dim(),
            styles.dim(),
        ));
    } else {
        push_context_section(&mut lines, &label, stats.context, width, styles);
    }
    lines.push(Line::default());
    push_messages_section(&mut lines, stats.messages, width, styles);

    // Divider before two-column breakdown.
    lines.push(Line::from(Span::styled(
        "─".repeat(width),
        styles.card_rail(),
    )));

    // Section 3: BY MODEL | TOP TOOLS
    push_bottom_columns(
        &mut lines,
        LeftPane::Models("BY MODEL", &stats.models),
        RightPane::TopTools(&stats.tools),
        width,
        styles,
    );

    lines
}

fn push_context_section(
    lines: &mut Vec<Line<'static>>,
    left: &str,
    ctx: ContextUsage,
    width: usize,
    styles: Styles,
) {
    let right = ctx.format_display().unwrap_or_else(|| "—".to_owned());
    lines.push(two_sided_header(
        left,
        &right,
        width,
        styles.dim(),
        styles.text(),
    ));

    let Some(pct) = ctx.pct else {
        return;
    };
    let pct = pct.clamp(0.0, 100.0);
    let filled = ((pct / 100.0) * width as f64).round() as usize;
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
    let total = message_total(msgs);
    let right = format!("{total} total");
    lines.push(two_sided_header(
        "MESSAGES",
        &right,
        width,
        styles.dim(),
        styles.text(),
    ));

    let counts = message_counts(msgs);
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

    let sum: u128 = counts.into_iter().map(u128::from).sum();
    let pct = |n: u64| -> u64 {
        (u128::from(n) * 100 + sum / 2)
            .checked_div(sum)
            .unwrap_or(0) as u64
    };
    let entries = [
        (0, "Inputs", msgs.user),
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
    if crate::ui::chrome::spans_width(&single.spans) <= width {
        lines.push(single);
    } else {
        lines.push(build_legend(&entries[0..2]));
        lines.push(build_legend(&entries[2..4]));
    }
}
