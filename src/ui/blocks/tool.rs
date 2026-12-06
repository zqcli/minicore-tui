//! Tool-call row and expanded card rendering.

use minicore_host_local_tools::CommandStatus;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use super::{INSET, MIN_WIDTH, format_duration, padded, plural, text_width};
use crate::transcript::{EXPANDED_ROWS, ToolCall, ToolState};
use crate::ui::rails::{chrome, chrome_span, indent, surface_row};
use crate::ui::theme::Styles;
use crate::wrap;

pub(in crate::ui) fn tool(
    call: &ToolCall,
    styles: Styles,
    width: usize,
    expanded: bool,
) -> Vec<Line<'static>> {
    if call.agent_action() == Some("send") {
        return if expanded {
            agent_send_card(call, styles, width)
        } else {
            vec![agent_send_header_row(call, styles, width)]
        };
    }
    if !expanded {
        return tool_row(call, styles, width);
    }
    let mut lines = vec![tool_header_row(call, styles, width)];
    let card_width = width.saturating_sub(INSET);
    if card_width < MIN_WIDTH {
        return lines;
    }
    let (rail, surface) = match (call.state, call.result_error.is_some()) {
        (_, true) | (ToolState::Failed, false) => {
            (styles.card_failure_rail(), styles.card_failure())
        }
        (ToolState::Succeeded, false) => (styles.card_success_rail(), styles.card_success()),
        (
            ToolState::Pending | ToolState::Running | ToolState::Denied | ToolState::Cancelled,
            false,
        ) => (styles.card_rail(), styles.card()),
    };
    let row =
        |spans: Vec<Span<'static>>| indent(surface_row(rail, surface, spans, card_width), INSET);
    let inner = text_width(card_width);
    let body = card_body(call);
    // A bash call can take seconds to print anything; say it is alive.
    let waiting = call.is_running() && body.lines.is_empty() && body.hidden == 0;
    let running_row = || chrome(row(padded(vec![Span::styled("running…", styles.meta())])));

    let bash = call.name == "bash";
    let spacer = || chrome(row(Vec::new()));
    lines.push(spacer());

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
            .flat_map(|line| wrap::wrap_line(&wrap::sanitize(line), inner));
        for line in subject_rows {
            lines.push(row(padded(vec![Span::styled(
                line,
                styles.tool_output().add_modifier(Modifier::BOLD),
            )])));
        }
    }

    if let Some(progress) = &call.progress {
        lines.push(chrome(row(padded(vec![Span::styled(
            wrap::truncate(progress, inner),
            styles.meta(),
        )]))));
    }
    // These cards already show their main input as the subject or the body.
    let shown_inline = matches!(
        call.name.as_str(),
        "bash" | "write" | "edit" | "apply_patch"
    );
    if let Some((value, truncated)) = call.argument_display().filter(|_| !shown_inline) {
        if lines.len() > 2 {
            lines.push(spacer());
        }
        lines.push(chrome(row(padded(vec![Span::styled(
            "Arguments",
            styles.meta(),
        )]))));
        let mut argument_rows = value
            .lines()
            .flat_map(|line| wrap::wrap_line(&wrap::sanitize(line), inner));
        for argument in argument_rows.by_ref().take(EXPANDED_ROWS) {
            lines.push(row(padded(vec![Span::styled(
                argument,
                styles.tool_output(),
            )])));
        }
        if truncated || argument_rows.next().is_some() {
            lines.push(chrome(row(padded(vec![Span::styled(
                "… more arguments · /export for full JSON",
                styles.meta(),
            )]))));
        }
    }
    for delegation in call.delegations.iter().take(EXPANDED_ROWS) {
        if lines.len() > 2 {
            lines.push(spacer());
        }
        for detail in [
            format!("Child Agent: {}", delegation.child.agent_id),
            format!("Child Session: {}", delegation.child.session_id),
            format!("Task Message: {}", delegation.task_message_id),
        ] {
            for line in wrap::wrap_line(&detail, inner) {
                lines.push(row(padded(vec![Span::styled(line, styles.meta())])));
            }
        }
    }
    if call.delegations.len() > EXPANDED_ROWS {
        lines.push(chrome(row(padded(vec![Span::styled(
            format!(
                "{} more child sessions",
                call.delegations.len() - EXPANDED_ROWS
            ),
            styles.meta(),
        )]))));
    }

    let failed = (call.state == ToolState::Failed || call.result_error.is_some()) && !bash;
    const ERROR_ROWS: usize = 8;
    let mut body_rows: Vec<Line<'static>> = if failed && !body.patch {
        let mut out = Vec::new();
        let mut clipped = false;
        for line in &body.lines {
            for wrapped in wrap::wrapped(&wrap::sanitize(line), inner, styles.failure()) {
                if out.len() >= ERROR_ROWS {
                    clipped = true;
                    break;
                }
                out.push(row(padded(wrapped.spans)));
            }
            if clipped {
                break;
            }
        }
        if clipped {
            out.push(chrome(row(padded(vec![Span::styled(
                wrap::truncate("… /export for full error", inner),
                styles.meta(),
            )]))));
        }
        out
    } else {
        body.lines
            .iter()
            .map(|line| {
                let style = if body.patch && is_patch_header(line) {
                    styles.dim()
                } else if body.patch {
                    styles.patch(line)
                } else {
                    styles.tool_output()
                };
                let text = wrap::truncate(&wrap::sanitize(line), inner);
                row(padded(vec![Span::styled(text, style)]))
            })
            .collect()
    };
    // A file result can fail without saying so in its output; wrap long errors
    // so the failure message stays readable without truncating at one line.
    if let Some(error) = call.result_error.as_deref()
        && !body.lines.iter().any(|line| line.contains(error))
    {
        let mut wrapped = wrap::wrapped(&wrap::sanitize(error), inner, styles.failure());
        let clipped = wrapped.len() > ERROR_ROWS;
        wrapped.truncate(ERROR_ROWS);
        let mut error_rows: Vec<Line<'static>> = wrapped
            .into_iter()
            .map(|line| row(padded(line.spans)))
            .collect();
        if clipped {
            error_rows.push(chrome(row(padded(vec![Span::styled(
                wrap::truncate("… /export for full error", inner),
                styles.meta(),
            )]))));
        }
        error_rows.extend(body_rows);
        body_rows = error_rows;
    }
    if body.hidden > 0 {
        let noun = match (body.lines.is_empty(), body.tail) {
            (true, _) => "line",
            (false, true) => "earlier line",
            (false, false) => "more line",
        };
        let hint = format!("… {}", plural(body.hidden as u64, noun));
        let hint = chrome(row(padded(vec![Span::styled(
            wrap::truncate(&hint, inner),
            styles.meta(),
        )])));
        if body.tail {
            body_rows.insert(0, hint);
        } else {
            body_rows.push(hint);
        }
    }
    if call.truncated {
        body_rows.push(chrome(row(padded(vec![Span::styled(
            wrap::truncate(
                "… output preview truncated · /export for full result",
                inner,
            ),
            styles.meta(),
        )]))));
    }
    if !body_rows.is_empty() {
        if lines.len() > 2 {
            lines.push(spacer());
        }
        lines.extend(body_rows);
    } else if waiting {
        if lines.len() > 2 {
            lines.push(spacer());
        }
        lines.push(running_row());
    }
    if bash {
        let mut footer: Vec<Span<'static>> = Vec::new();
        if let Some(duration) = call.duration {
            footer.push(Span::styled(
                format!("Took {}", format_duration(duration)),
                styles.meta(),
            ));
        }
        let mut push_footer = |label: String, style: Style| {
            if !footer.is_empty() {
                footer.push(Span::styled(" · ", styles.meta()));
            }
            footer.push(Span::styled(label, style));
        };
        if call.command_status == Some(CommandStatus::TimedOut) {
            push_footer("timed out".into(), styles.failure());
        } else if let Some(sig) = call.signal {
            push_footer(format!("signal {sig}"), styles.failure());
        } else if let Some(code) = call.exit_code.filter(|code| *code != 0) {
            push_footer(format!("exit {code}"), styles.failure());
        } else if call.command_status == Some(CommandStatus::Failed) {
            push_footer("failed".into(), styles.failure());
        }
        if !footer.is_empty() {
            lines.push(spacer());
            lines.push(chrome(row(padded(footer))));
        }
        for cleanup in call.cleanup_errors.iter().take(3) {
            for wrapped in wrap::wrapped(
                &wrap::sanitize(&format!("cleanup: {cleanup}")),
                inner,
                styles.failure(),
            ) {
                lines.push(row(padded(wrapped.spans)));
            }
        }
    }
    lines.push(spacer());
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
        && call.line_changes().is_none()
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
        ToolState::Denied | ToolState::Cancelled => ("⊘", styles.meta()),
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
    let right_width = crate::ui::status::spans_width(&right);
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

/// What a card adds right of its title: completed duration, an unusual end, a
/// failing exit code and the size of a change. Running cards have no spinner or
/// timer. An expanded `bash` card puts duration and exit code in its footer.
fn meta(call: &ToolCall, styles: Styles) -> Vec<Span<'static>> {
    let mut items: Vec<Vec<Span<'static>>> = Vec::new();
    if call.agent_action() == Some("send")
        && let Some(at) = call.recorded_at
    {
        items.push(vec![Span::styled(
            super::clock_label(at, super::local_zone()),
            styles.meta(),
        )]);
    }
    // "0.0s" says nothing, so instant tools show no time.
    if let Some(duration) = call.duration.filter(|d| d.as_millis() >= 50) {
        items.push(vec![Span::styled(format_duration(duration), styles.meta())]);
    }
    let has_specific_command_end = call.command_status == Some(CommandStatus::TimedOut)
        || call.signal.is_some()
        || call.exit_code.is_some_and(|code| code != 0);
    match call.state {
        ToolState::Denied => items.push(vec![Span::styled("denied", styles.meta())]),
        ToolState::Cancelled => items.push(vec![Span::styled("cancelled", styles.meta())]),
        ToolState::Failed if !has_specific_command_end => {
            items.push(vec![Span::styled("failed", styles.failure())]);
        }
        _ => {}
    }
    if call.command_status == Some(CommandStatus::TimedOut) {
        items.push(vec![Span::styled("timed out", styles.failure())]);
    } else if let Some(sig) = call.signal {
        items.push(vec![Span::styled(
            format!("signal {sig}"),
            styles.failure(),
        )]);
    } else if let Some(code) = call.exit_code.filter(|code| *code != 0) {
        items.push(vec![Span::styled(format!("exit {code}"), styles.failure())]);
    }
    // A change that did not apply is not counted as one.
    if matches!(
        call.state,
        ToolState::Pending | ToolState::Running | ToolState::Succeeded
    ) && call.result_error.is_none()
        && let Some((added, removed)) = call.line_changes()
        && added + removed > 0
    {
        items.push(vec![
            Span::styled(format!("+{added}"), styles.added()),
            Span::raw(" "),
            Span::styled(format!("−{removed}"), styles.removed()),
        ]);
    }
    let mut spans = Vec::new();
    for (index, item) in items.into_iter().enumerate() {
        if index > 0 {
            spans.push(Span::styled(" · ", styles.meta()));
        }
        spans.extend(item);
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

/// What an expanded card shows under its title.
pub(super) struct Body<'a> {
    pub(super) lines: Vec<&'a str>,
    /// Lines left out: before the shown ones for a tail, after them for a head.
    pub(super) hidden: usize,
    pub(super) tail: bool,
    pub(super) patch: bool,
}

/// `bash` shows its output tail; `edit`, `apply_patch` and `write` the head of
/// their input; `read`, failed and other tools the head of their result.
pub(super) fn card_body(call: &ToolCall) -> Body<'_> {
    let limit = EXPANDED_ROWS;
    let failed = call.state == ToolState::Failed || call.result_error.is_some();
    let tail = call.name == "bash";
    // A failed change explains itself in its result, not in its input.
    if !tail
        && let Some(input) = call.expanded_input()
        && (!failed || call.output.is_empty())
    {
        let write = call.name == "write";
        let mut source = input.lines().filter(|line| write || !is_noise(line));
        let lines = source.by_ref().take(limit).collect();
        return Body {
            hidden: source.count(),
            lines,
            tail: false,
            patch: !write,
        };
    }
    let count = call.output.len() - usize::from(call.output.last().is_some_and(String::is_empty));
    let output = &call.output[..count];
    let shown = limit.min(count);
    let total = if tail && !output.is_empty() {
        call.output_dropped + count
    } else {
        call.output_lines.unwrap_or(0).max(count)
    };
    let lines = if tail {
        &output[count - shown..]
    } else {
        &output[..shown]
    };
    Body {
        hidden: total - shown,
        lines: lines.iter().map(String::as_str).collect(),
        tail,
        patch: false,
    }
}

/// A diff's file and hunk header line.
fn is_patch_header(line: &str) -> bool {
    ["--- ", "+++ ", "diff --git", "index ", "@@", "*** "]
        .iter()
        .any(|prefix| line.starts_with(prefix))
}

/// Patch lines that say nothing: the envelope and a bare `@@`.
fn is_noise(line: &str) -> bool {
    matches!(line.trim_end(), "*** Begin Patch" | "*** End Patch" | "@@")
}

/// Extracts recipient label, optional short child ID, delivery mode, and
/// message body from an `agent send` call.
fn agent_send_parts(call: &ToolCall) -> (String, Option<String>, &'static str, Option<&str>) {
    let args = call.arguments.as_ref();
    let target = args
        .and_then(|v| v.get("target"))
        .and_then(|t| {
            t.get("member")
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(|s| s.trim().to_owned())
                .or_else(|| match t.get("kind").and_then(serde_json::Value::as_str) {
                    Some("parent") => Some("parent".to_owned()),
                    Some("children") => Some("children".to_owned()),
                    _ => t
                        .get("session_id")
                        .and_then(serde_json::Value::as_str)
                        .map(|id| format!("#{}", crate::app::overlay::short_session_id(id))),
                })
        })
        .unwrap_or_else(|| "target".to_owned());
    let child_id = call
        .delegations
        .first()
        .map(|d| crate::app::overlay::short_session_id(d.child.session_id.as_str()).to_owned())
        .or_else(|| {
            args.and_then(|v| v.pointer("/target/session_id"))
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
fn agent_send_header_row(call: &ToolCall, styles: Styles, width: usize) -> Line<'static> {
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
fn agent_send_card(call: &ToolCall, styles: Styles, width: usize) -> Vec<Line<'static>> {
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
        header_spans.push(Span::styled(
            super::clock_label(at, super::local_zone()),
            styles.meta(),
        ));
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
