//! Turn-end summaries, Host failure quotes, and history compaction dividers.

use std::fmt::Write as _;
use std::time::Duration;

use minicore_host_protocol::{CompactionContextTokens, TurnOutcome};
use ratatui::text::{Line, Span};

use super::{INSET, format_duration, padded, plural, text_width};
use crate::transcript::block::CompactionScope;
use crate::transcript::{Block, ChangeSummary};
use crate::ui::markdown;
use crate::ui::rails::{chrome, chrome_span, indent, rail_row};
use crate::ui::theme::Styles;
use crate::wrap;

pub(super) fn render_turn_end(
    block: &Block,
    styles: Styles,
    width: usize,
    expanded: bool,
) -> Vec<Line<'static>> {
    let Block::TurnEnd {
        outcome,
        reason,
        fault_code,
        duration,
        requests,
        tool_rounds,
        changes,
        ..
    } = block
    else {
        return Vec::new();
    };
    let room = width - INSET;
    // The diff view is the next step after a turn that changed files.
    let next = " · /diff";
    let has_changes = changes.as_ref().is_some_and(|changes| !changes.is_empty());
    let format_line = |reqs, rounds| {
        let mut base = turn_end_line(outcome, *duration, reqs, rounds, changes.as_ref());
        if *outcome == TurnOutcome::Failed
            && let Some(code) = fault_code
            && let Some(rest) = base.strip_prefix("failed")
        {
            base = format!("failed [{code}]{rest}");
        }
        base
    };
    let mut text = format_line(*requests, *tool_rounds);
    let target_room = if has_changes {
        room.saturating_sub(wrap::width(next))
    } else {
        room
    };
    // On narrow widths, drop secondary request/round counts first so
    // diff line stats and `· /diff` stay intact.
    if wrap::width(&text) > target_room && *requests > 0 {
        text = format_line(0, *tool_rounds);
    }
    if wrap::width(&text) > target_room && *tool_rounds > 0 {
        text = format_line(0, 0);
    }
    let style = match outcome {
        TurnOutcome::Completed => styles.meta(),
        TurnOutcome::Failed => styles.failure(),
        _ => styles.warning(),
    };
    let mut spans = vec![Span::styled(wrap::truncate(&text, room), style)];
    if has_changes && wrap::width(&text) + wrap::width(next) <= room {
        spans.push(Span::styled(next, styles.dim()));
    }
    let mut lines = vec![chrome(indent(Line::from(spans), INSET))];
    if let Some(reason) = reason.as_deref().filter(|reason| !reason.is_empty()) {
        lines.extend(quote(reason, styles, width, expanded));
    }
    lines
}

const QUOTE_RAIL: &str = "│ ";
const QUOTE_MORE: &str = " · ctrl+o full message";
/// Rows of a Host failure shown before its expand hint.
const QUOTE_ROWS: usize = 3;

/// The Host failure behind a quote rail; the rail and the hint are chrome.
fn quote(message: &str, styles: Styles, width: usize, expanded: bool) -> Vec<Line<'static>> {
    let room = text_width(width) - wrap::width(QUOTE_RAIL);
    let message = wrap::sanitize(message.trim());
    let rows = if expanded {
        wrap::wrap(&message, room)
    } else {
        wrap::wrap_prefix(&message, room, QUOTE_ROWS + 1)
    };
    let cut = !expanded && rows.len() > QUOTE_ROWS;
    let shown = if cut { QUOTE_ROWS } else { rows.len() };
    rows.into_iter()
        .take(shown)
        .enumerate()
        .map(|(index, row)| {
            let mut spans = vec![chrome_span(Span::styled(QUOTE_RAIL, styles.faint()))];
            if cut && index == shown - 1 {
                let more = match room > 2 * wrap::width(QUOTE_MORE) {
                    true => format!("…{QUOTE_MORE}"),
                    false => "…".to_owned(),
                };
                let end = wrap::char_breaks(&row, room - wrap::width(&more))[0].end;
                spans.push(Span::styled(row[..end].to_owned(), styles.text()));
                spans.push(chrome_span(Span::styled(more, styles.dim())));
            } else {
                spans.push(Span::styled(row, styles.text()));
            }
            indent(Line::from(spans), INSET)
        })
        .collect()
}

/// `completed in 3m07s · 12 requests · 11 tool rounds · 3 files changed (+40 −7)`;
/// a turn that did not complete leads with its native outcome.
pub fn turn_end_line(
    outcome: &TurnOutcome,
    duration: Option<Duration>,
    requests: u64,
    tool_rounds: u64,
    changes: Option<&ChangeSummary>,
) -> String {
    let completed = *outcome == TurnOutcome::Completed;
    let mut parts: Vec<String> = Vec::new();
    match (completed, duration) {
        (true, Some(duration)) => parts.push(format!("completed in {}", format_duration(duration))),
        (true, None) => parts.push("completed".into()),
        (false, duration) => {
            parts.push(
                match outcome {
                    TurnOutcome::Completed => "completed",
                    TurnOutcome::Failed => "failed",
                    TurnOutcome::Cancelled => "cancelled",
                }
                .to_owned(),
            );
            parts.extend(duration.map(format_duration));
        }
    }
    if completed && requests > 0 {
        parts.push(plural(requests, "request"));
    }
    if tool_rounds > 0 {
        parts.push(plural(tool_rounds, "tool round"));
    }
    if let Some(changes) = changes.filter(|changes| !changes.is_empty()) {
        let files = format!("{} changed", plural(changes.files as u64, "file"));
        parts.push(match changes.lines {
            Some((added, removed)) => format!("{files} (+{added} −{removed})"),
            None => files,
        });
    }
    wrap::sanitize(&parts.join(" · ")).into_owned()
}

/// The committed marker's native coverage or external backend compaction ID.
pub fn compaction_label(scope: &CompactionScope) -> String {
    match scope {
        CompactionScope::Native {
            source_position,
            covered_items,
        } => format!(
            "{} · {}",
            plural(*covered_items, "item"),
            plural(*source_position, "position")
        ),
        CompactionScope::External { compaction_id } => {
            let clean = compaction_id.replace('\n', " ");
            format!("external · {}", wrap::sanitize(clean.trim()))
        }
    }
}

pub(super) fn compaction_heading(
    scope: &CompactionScope,
    context_tokens: Option<CompactionContextTokens>,
    width: usize,
) -> String {
    let mut metrics = compaction_label(scope);
    if let Some(tokens) = context_tokens {
        let _ = write!(
            metrics,
            " · {}",
            crate::ui::format_tokens(tokens.after_tokens)
        );
        if tokens.before_tokens != 0 {
            let change = (tokens.after_tokens as f64 - tokens.before_tokens as f64) * 100.0
                / tokens.before_tokens as f64;
            if change < 0.0 {
                let _ = write!(metrics, " −{:.1}%", -change);
            } else if change > 0.0 {
                let _ = write!(metrics, " +{change:.1}%");
            } else {
                metrics.push_str(" 0.0%");
            }
        }
    }
    let full = format!("Context compacted · {metrics}");
    if wrap::width(&full) <= width.saturating_sub(5) {
        full
    } else {
        metrics
    }
}

/// A divider row naming what happened to the history; the summary text opens
/// under it behind a neutral rail.
pub(super) fn summary(
    heading: &str,
    summary: &str,
    styles: Styles,
    width: usize,
    expanded: bool,
    centered: bool,
) -> Vec<Line<'static>> {
    let has_summary = !summary.trim().is_empty();
    let mut label = heading.to_owned();
    if has_summary && !expanded && !centered {
        label.push_str(" · ctrl+o");
    }
    // Compaction labels center by display columns; imported summaries keep
    // their left-aligned lead. Both retain the gap before the scrollbar.
    let text = wrap::truncate(&label, width.saturating_sub(5));
    let rules = width.saturating_sub(wrap::width(&text) + 3);
    let left = if centered { rules / 2 } else { 1 };
    let mut lines = vec![chrome(Line::from(vec![
        Span::styled(format!("{} ", "─".repeat(left)), styles.faint()),
        Span::styled(text, styles.meta()),
        Span::styled(format!(" {}", "─".repeat(rules - left)), styles.faint()),
    ]))];
    if has_summary && expanded {
        for line in markdown::render(summary, text_width(width), &styles, styles.dim()) {
            lines.push(rail_row(styles.reasoning_rail(), padded(line.spans), width));
        }
    }
    lines
}
