//! Outgoing `agent send` communication row and expanded card rendering.

use ratatui::style::Modifier;
use ratatui::text::{Line, Span};

use super::{meta, one_line, row_spans, tool_glyph};
use crate::transcript::{EXPANDED_ROWS, ToolCall, ToolState};
use crate::ui::blocks::{INSET, MIN_WIDTH, clock_label, local_zone, padded, text_width};
use crate::ui::rails::{chrome, chrome_span, indent, surface_row};
use crate::ui::theme::Styles;
use crate::wrap;

/// Extracts recipient label, optional short child ID, delivery mode, and
/// message body from an `agent send` call.
fn agent_send_parts(call: &ToolCall) -> (String, Option<String>, &'static str, Option<&str>) {
    let args = call.arguments.as_ref();
    let target = args
        .and_then(|v| {
            v.get("member")
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(|s| s.trim().to_owned())
                .or_else(|| {
                    v.get("target")
                        .and_then(serde_json::Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                        .map(|s| s.trim().to_owned())
                })
                .or_else(|| {
                    v.get("session_id")
                        .and_then(serde_json::Value::as_str)
                        .map(|id| format!("#{}", crate::app::overlay::short_session_id(id)))
                })
        })
        .unwrap_or_else(|| "target".to_owned());
    let child_id = call
        .delegations
        .first()
        .map(|d| crate::app::overlay::short_session_id(d.child.session_id.as_str()).to_owned())
        .or_else(|| {
            args.and_then(|v| v.get("session_id"))
                .and_then(serde_json::Value::as_str)
                .map(|id| crate::app::overlay::short_session_id(id).to_owned())
        });
    let mode = match args
        .and_then(|v| v.get("mode"))
        .and_then(serde_json::Value::as_str)
    {
        Some("follow_up") => "follow-up",
        _ => "steer",
    };
    let text = args
        .and_then(|v| v.get("text"))
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.is_empty());
    (target, child_id, mode, text)
}

/// Compact 1-row outgoing communication line (`✓ → To worker [steer] · preview`)
/// using cool `hunk` color so outgoing sends read distinctly from incoming `← From`.
pub(super) fn agent_send_header_row(
    call: &ToolCall,
    styles: Styles,
    width: usize,
) -> Line<'static> {
    let (glyph, glyph_style) = tool_glyph(call, styles);
    let (target, _, mode, text) = agent_send_parts(call);
    let mode_style = if mode == "steer" {
        styles.warning()
    } else {
        styles.meta()
    };
    let preview = text
        .and_then(|body| body.lines().map(str::trim).find(|line| !line.is_empty()))
        .map(one_line)
        .unwrap_or_default();
    let mut left = vec![
        chrome_span(Span::styled(format!("{glyph} "), glyph_style)),
        Span::styled(
            format!("→ To {}", wrap::sanitize(&target)),
            styles.hunk().add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
        Span::styled(format!("[{mode}]"), mode_style),
    ];
    if !preview.is_empty() {
        left.push(Span::styled(" · ", styles.meta()));
        left.push(Span::styled(preview, styles.tool_output()));
    }
    let mut right = meta(call, styles);
    if call.is_running() && !right.iter().any(|s| s.content == "sending") {
        if !right.is_empty() {
            right.push(Span::styled(" · ", styles.meta()));
        }
        right.push(Span::styled("sending", styles.meta()));
    }
    if right.is_empty() && glyph == "✗" {
        right.push(Span::styled("failed", styles.failure()));
    }
    Line::from(row_spans(left, right, width))
}

/// Structured expanded card for `agent send`: displays recipient, delivery
/// mode, timestamp, delivery status and full wrapped message text instead of
/// raw JSON arguments.
pub(super) fn agent_send_card(call: &ToolCall, styles: Styles, width: usize) -> Vec<Line<'static>> {
    let mut lines = vec![agent_send_header_row(call, styles, width)];
    let card_width = width.saturating_sub(INSET);
    if card_width < MIN_WIDTH {
        return lines;
    }
    let (rail, surface) = match (call.state, call.result_error.is_some()) {
        (_, true) | (ToolState::Failed, false) => {
            (styles.card_failure_rail(), styles.card_failure())
        }
        (ToolState::Succeeded, false) => (styles.card_success_rail(), styles.card_success()),
        _ => (styles.card_rail(), styles.card()),
    };
    let row =
        |spans: Vec<Span<'static>>| indent(surface_row(rail, surface, spans, card_width), INSET);
    let spacer = || chrome(row(Vec::new()));
    let inner = text_width(card_width);
    lines.push(spacer());

    let (target, child_id, mode, text) = agent_send_parts(call);
    let to_text = match child_id {
        Some(short) if !target.contains(&short) => format!("{target} (#{short})"),
        _ => target,
    };
    let mode_style = if mode == "steer" {
        styles.warning()
    } else {
        styles.meta()
    };
    let mut header_spans = vec![
        Span::styled(
            format!(
                "→ To {}",
                wrap::truncate(&wrap::sanitize(&to_text), inner.saturating_sub(28))
            ),
            styles.hunk().add_modifier(Modifier::BOLD),
        ),
        Span::styled(" · ", styles.meta()),
        Span::styled(mode, mode_style),
    ];
    if let Some(at) = call.recorded_at {
        header_spans.push(Span::styled(" · ", styles.meta()));
        header_spans.push(Span::styled(clock_label(at, local_zone()), styles.meta()));
    }
    let status_text = match call.state {
        ToolState::Pending | ToolState::Running => Some(("sending…", styles.meta())),
        ToolState::Succeeded if call.result_error.is_none() => Some(("accepted", styles.success())),
        ToolState::Denied => Some(("denied", styles.meta())),
        ToolState::Cancelled => Some(("cancelled", styles.meta())),
        _ => Some(("failed", styles.failure())),
    };
    if let Some((status, style)) = status_text {
        header_spans.push(Span::styled(" · ", styles.meta()));
        header_spans.push(Span::styled(status, style));
    }
    lines.push(row(padded(header_spans)));

    let fallback_error;
    let error_text = match call.result_error.as_deref() {
        Some(error) => Some(error),
        None if call.state == ToolState::Failed && !call.output.is_empty() => {
            fallback_error = call.output.join("\n");
            let trimmed = fallback_error.trim();
            (!trimmed.is_empty()).then_some(trimmed)
        }
        None => None,
    };
    if let Some(error) = error_text {
        lines.push(spacer());
        let wrapped = wrap::wrapped(&wrap::sanitize(error), inner, styles.failure());
        let clipped = wrapped.len().saturating_sub(8);
        for line in wrapped.into_iter().take(8) {
            lines.push(row(padded(line.spans)));
        }
        if clipped > 0 {
            lines.push(chrome(row(padded(vec![Span::styled(
                format!("… {clipped} more lines · /export for full error"),
                styles.meta(),
            )]))));
        }
    }

    if let Some(text) = text {
        lines.push(spacer());
        let wrapped = wrap::wrapped(&wrap::sanitize(text), inner, styles.tool_output());
        let clipped = wrapped.len().saturating_sub(EXPANDED_ROWS);
        for line in wrapped.into_iter().take(EXPANDED_ROWS) {
            lines.push(row(padded(line.spans)));
        }
        if clipped > 0 {
            lines.push(chrome(row(padded(vec![Span::styled(
                format!("… {} more lines · /export for full message", clipped),
                styles.meta(),
            )]))));
        }
    }
    lines.push(spacer());
    lines
}
