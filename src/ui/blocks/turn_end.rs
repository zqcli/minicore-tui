//! Turn-end summaries, Host failure quotes, and history compaction dividers.

use std::fmt::Write as _;
use std::time::Duration;

use minicore_host_protocol::{
    AgentId, AgentSource, CompactionContextTokens, RemoteDeliveryState, TurnOutcome,
};
use ratatui::text::{Line, Span};

use super::{INSET, clock_label, format_duration, local_zone, padded, plural, text_width};
use crate::transcript::block::CompactionScope;
use crate::transcript::{Block, ChangeSummary, HistorySource};
use crate::ui::markdown;
use crate::ui::rails::{chrome, chrome_span, indent, rail_row};
use crate::ui::theme::Styles;
use crate::wrap;

pub(in crate::ui) fn turn_provenance(
    source: &HistorySource,
    binding: Option<&(AgentId, AgentSource)>,
    styles: Styles,
    width: u16,
) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    let room = text_width(width.into());
    if let (Some(origin), Some((agent, adapter))) = (&source.execution, binding)
        && (origin.agent_id != *agent || origin.source != *adapter)
    {
        let label = format!(
            "Agent {} · {}",
            origin.agent_id.as_str(),
            origin.source.as_str()
        );
        lines.push(chrome(indent(
            Line::styled(wrap::truncate(&label, room), styles.meta()),
            INSET,
        )));
    }
    if source.remote_delivery == Some(RemoteDeliveryState::UncertainOrInterrupted) {
        lines.push(chrome(indent(
            Line::styled(
                wrap::truncate("Remote delivery uncertain or interrupted", room),
                styles.warning(),
            ),
            INSET,
        )));
    }
    lines
}

pub(super) fn render_turn_end(
    block: &Block,
    styles: Styles,
    width: usize,
    expanded: bool,
) -> Vec<Line<'static>> {
    let Block::TurnEnd {
        outcome,
        finished_at,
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
    // Offer the actual diff after successful file writes.
    let next = " · /diff";
    let has_changes = changes.is_some();
    let clock = finished_at.map(|at| clock_label(at, local_zone()));
    let format_line = |reqs, rounds| {
        turn_end_text(
            outcome,
            *fault_code,
            clock.as_deref(),
            *duration,
            reqs,
            rounds,
            *changes,
        )
    };
    let mut text = format_line(*requests, *tool_rounds);
    let target_room = if has_changes {
        room.saturating_sub(wrap::width(next))
    } else {
        room
    };
    // On narrow widths, drop secondary request/round counts first so
    // file write counts and `· /diff` stay intact.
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

/// `completed in 3m07s · 12 requests · 11 tool rounds · 3 file writes`;
/// a turn that did not complete leads with its native outcome.
pub fn turn_end_line(
    outcome: &TurnOutcome,
    duration: Option<Duration>,
    requests: u64,
    tool_rounds: u64,
    changes: Option<ChangeSummary>,
) -> String {
    turn_end_text(
        outcome,
        None,
        None,
        duration,
        requests,
        tool_rounds,
        changes,
    )
}

fn turn_end_text(
    outcome: &TurnOutcome,
    fault_code: Option<u16>,
    clock: Option<&str>,
    duration: Option<Duration>,
    requests: u64,
    tool_rounds: u64,
    changes: Option<ChangeSummary>,
) -> String {
    let mut parts = vec![match (outcome, fault_code) {
        (TurnOutcome::Completed, _) => "completed".to_owned(),
        (TurnOutcome::Failed, Some(code)) => format!("failed [{code}]"),
        (TurnOutcome::Failed, None) => "failed".to_owned(),
        (TurnOutcome::Cancelled, _) => "cancelled".to_owned(),
    }];
    parts.extend(clock.map(str::to_owned));
    if let Some(duration) = duration {
        if clock.is_none() && *outcome == TurnOutcome::Completed {
            let _ = write!(parts[0], " in {}", format_duration(duration));
        } else {
            parts.push(format_duration(duration));
        }
    }
    if *outcome == TurnOutcome::Completed && requests > 0 {
        parts.push(plural(requests, "request"));
    }
    if tool_rounds > 0 {
        parts.push(plural(tool_rounds, "tool round"));
    }
    if let Some(writes) = changes {
        parts.push(plural(writes.get() as u64, "file write"));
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
