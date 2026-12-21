//! Tool-call row and expanded card rendering.

mod agent;
mod output;

use std::borrow::Cow;

use minicore_host_core::local_tools::CommandStatus;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use super::{CardFrame, clock_label, format_duration, local_zone, plural};
use crate::transcript::{EXPANDED_ROWS, ToolCall, ToolState};
use crate::ui::rails::chrome_span;
use crate::ui::theme::Styles;
use crate::wrap;

pub(super) use output::card_body;

pub(in crate::ui) fn tool(
    call: &ToolCall,
    styles: Styles,
    width: usize,
    expanded: bool,
) -> Vec<Line<'static>> {
    if call.agent_action() == Some("send") {
        return if expanded {
            agent::agent_send_card(call, styles, width)
        } else {
            vec![agent::agent_send_header_row(call, styles, width)]
        };
    }
    if !expanded {
        return tool_row(call, styles, width);
    }
    let mut lines = vec![tool_header_row(call, styles, width)];
    let (rail, surface) = match (call.state, call.result_error.is_some()) {
        (_, true) | (ToolState::Failed, false) => {
            (styles.card_failure_rail(), styles.card_failure())
        }
        (ToolState::Succeeded, false) => (styles.card_success_rail(), styles.card_success()),
        (
            ToolState::Pending
            | ToolState::Running
            | ToolState::Denied
            | ToolState::Cancelled
            | ToolState::Interrupted,
            false,
        ) => (styles.card_rail(), styles.card()),
    };
    let Some(frame) = CardFrame::indented(width, rail, surface) else {
        return lines;
    };
    let body = card_body(call);
    // A bash call can take seconds to print anything; say it is alive.
    let waiting = call.is_running() && body.lines.is_empty() && body.hidden == 0;
    let running_row = || frame.chrome_row(vec![Span::styled("running…", styles.meta())]);

    let bash = call.name == "bash";
    lines.push(frame.spacer());

    // Keep the full wrapped command for bash, or a subject that wrapped/clipped
    // on the kept header row; short single-line paths avoid repeating.
    let subject = expanded_title(call);
    let multiline = subject.lines().skip(1).any(|line| !line.trim().is_empty());
    let header_clipped = lines[0]
        .spans
        .iter()
        .any(|span| span.content.ends_with('…'));
    if bash || multiline || header_clipped {
        let subject_rows = subject
            .lines()
            .take(EXPANDED_ROWS)
            .flat_map(|line| wrap::wrap_line(&wrap::sanitize(line), frame.inner));
        for line in subject_rows {
            lines.push(frame.row(vec![Span::styled(
                line,
                styles.tool_output().add_modifier(Modifier::BOLD),
            )]));
        }
    }

    // These cards already show their main input as the subject or the body.
    let shown_inline = bash || call.is_file_write();
    if let Some((value, truncated)) = call.argument_display().filter(|_| !shown_inline) {
        if lines.len() > 2 {
            lines.push(frame.spacer());
        }
        lines.push(frame.chrome_row(vec![Span::styled("Arguments", styles.meta())]));
        let mut argument_rows = value
            .lines()
            .flat_map(|line| wrap::wrap_line(&wrap::sanitize(line), frame.inner));
        for argument in argument_rows.by_ref().take(EXPANDED_ROWS) {
            lines.push(frame.row(vec![Span::styled(argument, styles.tool_output())]));
        }
        if truncated || argument_rows.next().is_some() {
            lines.push(frame.chrome_row(vec![Span::styled(
                "… more arguments · /export for full JSON",
                styles.meta(),
            )]));
        }
    }
    for delegation in call.delegations.iter().take(EXPANDED_ROWS) {
        if lines.len() > 2 {
            lines.push(frame.spacer());
        }
        for detail in [
            format!("Child Agent: {}", delegation.child.agent_id),
            format!("Child Session: {}", delegation.child.session_id),
            format!("Task Message: {}", delegation.task_message_id),
        ] {
            for line in wrap::wrap_line(&detail, frame.inner) {
                lines.push(frame.row(vec![Span::styled(line, styles.meta())]));
            }
        }
    }
    if call.delegations.len() > EXPANDED_ROWS {
        lines.push(frame.chrome_row(vec![Span::styled(
            format!(
                "{} more child sessions",
                call.delegations.len() - EXPANDED_ROWS
            ),
            styles.meta(),
        )]));
    }

    let body_rows = output::render_body_rows(call, &body, styles, &frame);
    if !body_rows.is_empty() {
        if lines.len() > 2 {
            lines.push(frame.spacer());
        }
        lines.extend(body_rows);
    } else if waiting {
        if lines.len() > 2 {
            lines.push(frame.spacer());
        }
        lines.push(running_row());
    }
    if bash {
        output::append_bash_footer(call, styles, &frame, &mut lines);
    }
    lines.push(frame.spacer());
    lines
}

/// The tool's own name, as the model and the docs spell it.
fn display_name(call: &ToolCall) -> &str {
    call.name.as_str()
}

/// Rows of live output under a running tool's row.
const LIVE_ROWS: usize = 3;

/// The single-line step header row shared by both folded and expanded tool cards.
fn tool_header_row(call: &ToolCall, styles: Styles, width: usize) -> Line<'static> {
    let (glyph, glyph_style) = tool_glyph(call, styles);
    let subject = one_line(call.header_detail().trim_start_matches("$ "));
    let mut right = meta(call, styles);
    if call.state == ToolState::Succeeded
        && !call.is_file_write()
        && let Some(lines) = call.output_lines.filter(|lines| *lines > 0)
    {
        if !right.is_empty() {
            right.push(Span::styled(" · ", styles.meta()));
        }
        right.push(Span::styled(plural(lines as u64, "line"), styles.meta()));
    }
    if call.is_running() && right.is_empty() {
        right.push(Span::styled("running", styles.meta()));
    }
    if right.is_empty() && glyph == "✗" {
        right.push(Span::styled("failed", styles.failure()));
    }
    let name = format!("{:<6}", display_name(call));
    let left = vec![
        chrome_span(Span::styled(format!("{glyph} "), glyph_style)),
        Span::styled(name, styles.tool_title()),
        Span::raw(" "),
        Span::styled(subject, styles.tool_output()),
    ];
    Line::from(row_spans(left, right, width))
}

/// A folded tool: one row of status glyph, name, subject and its most useful
/// fact; a running call adds its newest output.
fn tool_row(call: &ToolCall, styles: Styles, width: usize) -> Vec<Line<'static>> {
    // A failure's reason is part of the card; folded, the row says only that
    // it failed, so a long Turn does not fill with error text.
    let mut lines = vec![tool_header_row(call, styles, width)];
    if call.is_running() {
        let output = call.output_content();
        let start = output.len().saturating_sub(LIVE_ROWS);
        for text in &output[start..] {
            lines.push(live_row(&one_line(text), styles, width));
        }
    }
    lines
}

/// `●` running, `✓` done, `✗` failed, `⊘` denied or cancelled.
pub(in crate::ui) fn tool_glyph(call: &ToolCall, styles: Styles) -> (&'static str, Style) {
    let command_failed = call.signal.is_some()
        || matches!(
            call.command_status,
            Some(CommandStatus::TimedOut | CommandStatus::Failed)
        );
    match call.state {
        ToolState::Pending | ToolState::Running => ("●", styles.accent()),
        ToolState::Succeeded
            if call.result_error.is_none()
                && !command_failed
                && call.exit_code.is_none_or(|code| code == 0) =>
        {
            ("✓", styles.success())
        }
        ToolState::Denied | ToolState::Cancelled | ToolState::Interrupted => ("⊘", styles.meta()),
        _ => ("✗", styles.failure()),
    }
}

/// One line of a running step's newest output, under its name.
fn live_row(text: &str, styles: Styles, width: usize) -> Line<'static> {
    Line::from(vec![
        chrome_span(Span::styled("  │ ", styles.meta())),
        Span::styled(
            wrap::truncate(text, width.saturating_sub(5)),
            styles.tool_output(),
        ),
    ])
}

/// `left` from the rail column and `right` flush with the edge; the subject
/// is cut first when both do not fit.
pub(in crate::ui) fn row_spans(
    mut left: Vec<Span<'static>>,
    right: Vec<Span<'static>>,
    width: usize,
) -> Vec<Span<'static>> {
    // The last column belongs to the scrollbar.
    let room = width.saturating_sub(1);
    let right_width = crate::ui::chrome::spans_width(&right);
    let left_room = if right_width > 0 {
        room.saturating_sub(right_width + 2)
    } else {
        room
    };
    let mut used = 0;
    for span in &mut left {
        let own = wrap::width(&span.content);
        if used + own > left_room {
            let keep = left_room.saturating_sub(used);
            *span = Span::styled(wrap::truncate(&span.content, keep), span.style);
        }
        used += wrap::width(&span.content);
    }
    let mut spans = left;
    if right_width > 0 && used + right_width + 2 <= room {
        spans.push(chrome_span(Span::raw(
            " ".repeat(room - used - right_width),
        )));
        spans.extend(right);
    }
    spans
}

/// The subject under an expanded card's title: the whole `bash` command, or
/// the same detail the folded card shows.
fn expanded_title(call: &ToolCall) -> String {
    if call.name == "bash"
        && let Some(command) = call.expanded_input()
    {
        return format!("$ {}", command.trim());
    }
    call.header_detail()
}

/// Specific abnormal command termination (`timed out`, `signal N`, or non-zero exit).
pub(super) fn command_end_label(call: &ToolCall) -> Option<Cow<'static, str>> {
    if call.command_status == Some(CommandStatus::TimedOut) {
        Some("timed out".into())
    } else if let Some(sig) = call.signal {
        Some(format!("signal {sig}").into())
    } else {
        call.exit_code
            .filter(|code| *code != 0)
            .map(|code| format!("exit {code}").into())
    }
}

/// What a card adds right of its title: completed duration, an unusual end, a
/// failing exit code and the size of a change. Running cards have no spinner or
/// timer. An expanded `bash` card puts duration and exit code in its footer.
pub(super) fn meta(call: &ToolCall, styles: Styles) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let push_meta = |spans: &mut Vec<Span<'static>>, text: Cow<'static, str>, style: Style| {
        if !spans.is_empty() {
            spans.push(Span::styled(" · ", styles.meta()));
        }
        spans.push(Span::styled(text, style));
    };
    if call.agent_action() == Some("send")
        && let Some(at) = call.recorded_at
    {
        push_meta(
            &mut spans,
            clock_label(at, local_zone()).into(),
            styles.meta(),
        );
    }
    // "0.0s" says nothing, so instant tools show no time.
    if let Some(duration) = call.duration.filter(|d| d.as_millis() >= 50) {
        push_meta(&mut spans, format_duration(duration).into(), styles.meta());
    }
    let end = command_end_label(call);
    match call.state {
        ToolState::Denied => push_meta(&mut spans, "denied".into(), styles.meta()),
        ToolState::Interrupted => push_meta(&mut spans, "interrupted".into(), styles.meta()),
        ToolState::Cancelled => push_meta(&mut spans, "cancelled".into(), styles.meta()),
        ToolState::Failed if end.is_none() => {
            push_meta(&mut spans, "failed".into(), styles.failure());
        }
        _ => {}
    }
    if let Some(label) = end {
        push_meta(&mut spans, label, styles.failure());
    }
    spans
}

/// One row of `text`: control characters gone and whitespace runs collapsed.
pub(super) fn one_line(text: &str) -> String {
    wrap::sanitize(text)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
