//! `Session` tab body renderer for `/usage`.

use minicore_host_core::ContextOccupancySource;
use ratatui::text::{Line, Span};

use crate::ui::theme::Styles;
use crate::usage::{
    ContextUsage, MessageCounts, SessionFeatures, SessionStats, format_compact_tokens, format_pct,
    format_session_rpm, format_session_tpm, format_speed, format_ttft, format_usage_total,
    segment_widths, usage_notes,
};

use super::panes::{LeftPane, RightPane, push_bottom_columns};
use super::{line_display_width, pad_right_trunc, push_kpi_card, truncate_plain, two_sided_header};

pub fn build_session_lines(
    has_session: bool,
    stats: &SessionStats,
    width: usize,
    compact_v: bool,
    styles: Styles,
) -> Vec<Line<'static>> {
    let context_label = match stats.context.source {
        ContextOccupancySource::ExternalReported => "CONTEXT WINDOW (REPORTED)",
        ContextOccupancySource::LastRequest => "CONTEXT WINDOW (LAST REQ)",
        ContextOccupancySource::Unknown => "CONTEXT WINDOW",
    };
    build_session_lines_scoped(has_session, stats, context_label, width, compact_v, styles)
}

pub fn build_session_lines_scoped(
    has_session: bool,
    stats: &SessionStats,
    context_label: &str,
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
        ("RPM (A/P)", format_session_rpm(stats.rates)),
        ("TPM (A/P)", format_session_tpm(stats.rates)),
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

    // Section 2: CONTEXT WINDOW (LAST REQ) + MESSAGES
    push_context_section(&mut lines, context_label, stats.context, width, styles);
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

    if let Some(outbound) = &features.outbound {
        out.push(Line::from(vec![
            Span::styled(pad_right_trunc("Network", key_w), styles.dim()),
            Span::styled(truncate_plain(outbound, val_w), styles.accent()),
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
            Span::styled(
                truncate_plain(fit_compaction(&features.compaction, val_w), val_w),
                styles.text(),
            ),
        ]));
    }
    out
}

/// Drops the outer `on (…)` wrapper only when the full compaction summary would
/// otherwise clip inside a narrow column, preserving both trigger and target percentages.
fn fit_compaction(raw: &str, max_w: usize) -> &str {
    if crate::wrap::width(raw) <= max_w {
        return raw;
    }
    raw.strip_prefix("on (")
        .and_then(|inner| inner.strip_suffix(')'))
        .unwrap_or(raw)
}

fn push_context_section(
    lines: &mut Vec<Line<'static>>,
    left: &str,
    ctx: ContextUsage,
    width: usize,
    styles: Styles,
) {
    let right = ctx
        .format_ratio(true)
        .or_else(|| ctx.used.map(|used| format_compact_tokens(Some(used))))
        .unwrap_or_else(|| "—".to_owned());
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
