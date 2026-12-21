//! Folded run groups (`Working` / `Worked`), group headers, and tail replies.

use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::assistant::{render_thinking, thinking_style};
use super::{
    INSET, MIN_WIDTH, clock_label, format_duration, local_zone, plural, render_block, text_width,
};
use crate::transcript::layout::{Fold, Link};
use crate::transcript::{Block, GroupSummary, StepKind};
use crate::ui::markdown;
use crate::ui::rails::{chrome, chrome_span, indent};
use crate::ui::theme::Styles;
use crate::usage::format_compact_tokens;
use crate::wrap;

/// How far an open group's steps sit in from its summary row.
pub(in crate::ui) const GROUP_INDENT: usize = 2;

/// Renders a finished run's final assistant message: when the run's group is
/// closed, only the reply stays outside; when open, its thinking appears as
/// the group's indented final step directly above the reply. A thinking-only
/// run with no earlier steps draws its `Worked` summary row directly above.
pub(super) fn render_tail(
    block: &Block,
    summary: Option<&GroupSummary>,
    open: bool,
    styles: Styles,
    width: u16,
    fold: Fold,
    links: &mut Vec<Link>,
) -> Vec<Line<'static>> {
    let Block::Assistant {
        reasoning,
        text,
        expanded,
        partial,
        ..
    } = block
    else {
        return render_block(block, styles, width, fold, links);
    };
    if (width as usize) < MIN_WIDTH {
        return render_block(block, styles, width, fold, links);
    }
    let width = width as usize;
    let mut rows = Vec::new();
    if let Some(summary) = summary {
        rows.push(group_row(summary, open, styles, width));
    }
    if open {
        let step_width = width.saturating_sub(GROUP_INDENT);
        let thinking = render_thinking(
            reasoning,
            *expanded,
            fold,
            block.is_thinking(),
            styles,
            step_width,
        );
        if !thinking.is_empty() {
            if !rows.is_empty() {
                rows.push(chrome(Line::default()));
            }
            rows.extend(thinking.into_iter().map(|line| indent(line, GROUP_INDENT)));
        }
    }
    markdown::append_reply(&mut rows, links, text, text_width(width), &styles);
    if *partial {
        rows.push(chrome(indent(
            Line::styled(
                wrap::truncate("Partial model response", width - INSET),
                styles.warning(),
            ),
            INSET,
        )));
    }
    rows
}

/// A step of an open group, one level in under its summary row.
pub(super) fn member(
    width: u16,
    links: &mut Vec<Link>,
    row: usize,
    body: impl FnOnce(u16, &mut Vec<Link>) -> Vec<Line<'static>>,
) -> Vec<Line<'static>> {
    let inner = width.saturating_sub(GROUP_INDENT as u16);
    let lines = body(inner, links);
    for link in links {
        link.shift(row, GROUP_INDENT);
    }
    lines
        .into_iter()
        .map(|line| indent(line, GROUP_INDENT))
        .collect()
}

/// A run keeps its opening clock as it changes from Working to Worked.
pub(in crate::ui) fn group_row(
    summary: &GroupSummary,
    open: bool,
    styles: Styles,
    width: usize,
) -> Line<'static> {
    let label = match summary.duration {
        _ if summary.interrupted => "Interrupted".to_owned(),
        _ if summary.live && summary.waiting_on_tasks => "Waiting on tasks".to_owned(),
        _ if summary.live => "Working".to_owned(),
        Some(duration) if summary.started_at.is_none() => {
            format!("Worked {}", format_duration(duration))
        }
        _ => "Worked".to_owned(),
    };
    let mut parts: Vec<(String, Style)> = vec![(label, styles.meta())];
    if let Some(at) = summary.started_at {
        parts.push((clock_label(at, local_zone()), styles.meta()));
        if let Some(duration) = summary.duration {
            parts.push((format_duration(duration), styles.meta()));
        }
    }
    if summary.searches > 0 {
        parts.push((
            if summary.searches == 1 {
                "1 search".to_owned()
            } else {
                format!("{} searches", summary.searches)
            },
            styles.meta(),
        ));
    }
    if summary.tools > 0 {
        parts.push((plural(summary.tools as u64, "tool"), styles.meta()));
    }
    if let Some(usage) = summary.run_usage {
        let fmt_count = |value: u64, incomplete: bool| {
            let compact = format_compact_tokens(Some(value));
            if incomplete {
                format!("{compact}+")
            } else {
                compact
            }
        };
        let tok_label = match (usage.prompt, usage.generated) {
            (Some(p), Some(g)) => Some(format!(
                "↑{} ↓{}",
                fmt_count(p, usage.prompt_incomplete),
                fmt_count(g, usage.generated_incomplete),
            )),
            (Some(p), None) => Some(format!("↑{}", fmt_count(p, usage.prompt_incomplete))),
            (None, Some(g)) => Some(format!("↓{}", fmt_count(g, usage.generated_incomplete))),
            (None, None) => usage
                .provider_total
                .map(|t| format!("{} tok", format_compact_tokens(Some(t)))),
        };
        if let Some(tok_label) = tok_label {
            parts.push((tok_label, styles.meta()));
        }
        if let Some(pct) = usage.cache_hit_pct() {
            let style = if pct >= 70.0 {
                styles.success()
            } else {
                styles.meta()
            };
            parts.push((format!("cache {pct:.1}%"), style));
        }
    }
    if let Some(writes) = summary.changes {
        parts.push((plural(writes.get() as u64, "file write"), styles.meta()));
    }
    let room = width.saturating_sub(4);
    let plain = parts
        .iter()
        .map(|(text, _)| text.as_str())
        .collect::<Vec<_>>()
        .join(" · ");
    let mut spans = vec![chrome_span(Span::styled(
        if open { "▾ " } else { "▸ " },
        styles.accent(),
    ))];
    if wrap::width(&plain) <= room {
        for (idx, (text, style)) in parts.into_iter().enumerate() {
            if idx > 0 {
                spans.push(Span::styled(" · ", styles.meta()));
            }
            spans.push(Span::styled(text, style));
        }
    } else {
        spans.push(Span::styled(wrap::truncate(&plain, room), styles.meta()));
    }
    Line::from(spans)
}

/// The newest step of a closed group, one line under its summary: it changes
/// as the work moves on, so the row reads like a list scrolling up.
pub(super) fn latest_row(
    kind: StepKind,
    text: &str,
    styles: Styles,
    width: usize,
) -> Line<'static> {
    let (glyph, glyph_style) = match kind {
        StepKind::Running => ("●", styles.accent()),
        StepKind::Done => ("✓", styles.success()),
        StepKind::Failed => ("✗", styles.failure()),
        StepKind::Stopped => ("⊘", styles.meta()),
        StepKind::Thinking => ("∴", styles.meta()),
        StepKind::Note => ("›", styles.meta()),
    };
    let style = match kind {
        StepKind::Thinking => thinking_style(styles),
        StepKind::Note => styles.dim(),
        _ => styles.tool_output(),
    };
    Line::from(vec![
        chrome_span(Span::styled("  │ ", styles.meta())),
        chrome_span(Span::styled(format!("{glyph} "), glyph_style)),
        Span::styled(
            wrap::truncate(&wrap::sanitize(text), width.saturating_sub(7)),
            style,
        ),
    ])
}
