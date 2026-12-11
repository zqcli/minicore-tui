//! Expanded tool card body, patch diff and bash footer rendering.

use minicore_host_core::local_tools::CommandStatus;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::CardFrame;
use crate::transcript::{EXPANDED_ROWS, ToolCall, ToolState};
use crate::ui::blocks::{format_duration, padded, plural};
use crate::ui::rails::chrome;
use crate::ui::theme::Styles;
use crate::wrap;

/// What an expanded card shows under its title.
pub(in crate::ui::blocks) struct Body<'a> {
    pub(in crate::ui::blocks) lines: Vec<&'a str>,
    /// Lines left out: before the shown ones for a tail, after them for a head.
    pub(in crate::ui::blocks) hidden: usize,
    pub(in crate::ui::blocks) tail: bool,
    pub(in crate::ui::blocks) patch: bool,
}

/// `bash` shows its output tail; `edit`, `apply_patch` and `write` the head of
/// their input; `read`, failed and other tools the head of their result.
pub(in crate::ui::blocks) fn card_body(call: &ToolCall) -> Body<'_> {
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

pub(super) fn render_body_rows(
    call: &ToolCall,
    body: &Body<'_>,
    styles: Styles,
    frame: &CardFrame,
) -> Vec<Line<'static>> {
    let inner = frame.inner;
    let bash = call.name == "bash";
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
                out.push(frame.row(padded(wrapped.spans)));
            }
            if clipped {
                break;
            }
        }
        if clipped {
            out.push(chrome(frame.row(padded(vec![Span::styled(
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
                frame.row(padded(vec![Span::styled(text, style)]))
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
            .map(|line| frame.row(padded(line.spans)))
            .collect();
        if clipped {
            error_rows.push(chrome(frame.row(padded(vec![Span::styled(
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
        let hint = chrome(frame.row(padded(vec![Span::styled(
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
        body_rows.push(chrome(frame.row(padded(vec![Span::styled(
            wrap::truncate(
                "… output preview truncated · /export for full result",
                inner,
            ),
            styles.meta(),
        )]))));
    }
    body_rows
}

pub(super) fn append_bash_footer(
    call: &ToolCall,
    styles: Styles,
    frame: &CardFrame,
    lines: &mut Vec<Line<'static>>,
) {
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
        lines.push(frame.spacer());
        lines.push(chrome(frame.row(padded(footer))));
    }
    for cleanup in call.cleanup_errors.iter().take(3) {
        for wrapped in wrap::wrapped(
            &wrap::sanitize(&format!("cleanup: {cleanup}")),
            frame.inner,
            styles.failure(),
        ) {
            lines.push(frame.row(padded(wrapped.spans)));
        }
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
