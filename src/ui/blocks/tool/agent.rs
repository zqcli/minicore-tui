//! Outgoing `agent send` communication row and expanded card rendering.

use ratatui::style::Modifier;
use ratatui::text::{Line, Span};

use super::{meta, one_line, output, row_spans, tool_glyph};
use crate::transcript::{EXPANDED_ROWS, ToolCall, ToolState};
use crate::ui::blocks::{CardFrame, clock_label, local_zone};
use crate::ui::rails::chrome_span;
use crate::ui::theme::Styles;
use crate::wrap;

/// Compact 1-row outgoing communication line (`✓ → To worker [steer] · preview`)
/// using cool `hunk` color so outgoing sends read distinctly from incoming `← From`.
pub(super) fn agent_send_header_row(
    call: &ToolCall,
    styles: Styles,
    width: usize,
) -> Line<'static> {
    let (glyph, glyph_style) = tool_glyph(call, styles);
    let (target, mode, text) = call.agent_send_parts();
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
            format!("→ To {}", wrap::sanitize(target)),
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
    let (rail, surface) = match (call.state, call.result_error.is_some()) {
        (_, true) | (ToolState::Failed, false) => {
            (styles.card_failure_rail(), styles.card_failure())
        }
        (ToolState::Succeeded, false) => (styles.card_success_rail(), styles.card_success()),
        _ => (styles.card_rail(), styles.card()),
    };
    let Some(frame) = CardFrame::indented(width, rail, surface) else {
        return lines;
    };
    lines.push(frame.spacer());

    let (target, mode, text) = call.agent_send_parts();
    let to_text = match call.delegations.first() {
        Some(d) => format!(
            "{target} (#{})",
            crate::app::overlay::short_session_id(d.child.session_id.as_str())
        ),
        None => target.to_owned(),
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
                wrap::truncate(&wrap::sanitize(&to_text), frame.inner.saturating_sub(28))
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
        ToolState::Interrupted => Some(("interrupted", styles.meta())),
        _ => Some(("failed", styles.failure())),
    };
    if let Some((status, style)) = status_text {
        header_spans.push(Span::styled(" · ", styles.meta()));
        header_spans.push(Span::styled(status, style));
    }
    lines.push(frame.row(header_spans));

    if let Some(error) = crate::ui::agent_cards::failure_text(call, &mut String::new()) {
        lines.push(frame.spacer());
        output::render_error_rows(&mut lines, [error], styles, &frame);
    }

    if let Some(text) = text {
        lines.push(frame.spacer());
        frame.push_wrapped(
            &mut lines,
            text,
            styles.tool_output(),
            EXPANDED_ROWS,
            "/export for full message",
            styles.meta(),
        );
    }
    lines.push(frame.spacer());
    lines
}
