//! Assistant reply and reasoning (thinking) block rendering.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use super::{INSET, padded, text_width};
use crate::ui::markdown;
use crate::ui::rails::{chrome, chrome_span, indent, rail_row};
use crate::ui::theme::Styles;
use crate::wrap;

/// Thinking text: dim italic, so it reads as an aside to the reply.
pub fn thinking_style(styles: Styles) -> Style {
    styles.dim().add_modifier(Modifier::ITALIC)
}

/// An assistant message from its thinking source and rendered reply: thinking on
/// the purple rail, folded to its newest line unless `expanded`, then the reply
/// at the same text column without a rail.
pub fn assistant_rows(
    reasoning: &str,
    reply: &[Line<'static>],
    expanded: bool,
    show_reasoning: bool,
    styles: Styles,
    width: usize,
) -> Vec<Line<'static>> {
    let mut lines = render_thinking(reasoning, expanded, show_reasoning, styles, width);
    if !reply.is_empty() {
        if !lines.is_empty() {
            lines.push(Line::default());
        }
        lines.extend(reply.iter().map(|line| indent(line.clone(), INSET)));
    }
    lines
}

pub(super) fn render_thinking(
    reasoning: &str,
    expanded: bool,
    show: bool,
    styles: Styles,
    width: usize,
) -> Vec<Line<'static>> {
    if !show {
        return hidden_thinking(reasoning, styles, width);
    }
    let thinking = markdown::render(
        &reasoning_source(reasoning),
        text_width(width),
        &styles,
        thinking_style(styles),
    );
    thinking_rows(thinking.iter(), thinking.len(), expanded, styles, width)
}

/// Hidden reasoning keeps its status row without parsing its Markdown body.
pub fn hidden_thinking(reasoning: &str, styles: Styles, width: usize) -> Vec<Line<'static>> {
    if reasoning.trim().is_empty() {
        Vec::new()
    } else {
        vec![chrome(rail_row(
            styles.reasoning_rail(),
            padded(vec![Span::styled("Thinking...", thinking_style(styles))]),
            width,
        ))]
    }
}

pub fn thinking_line(line: &Line<'static>, styles: Styles, width: usize) -> Line<'static> {
    rail_row(styles.reasoning_rail(), padded(line.spans.clone()), width)
}

/// A fold keeps the newest rendered heading and its true visual row count.
pub fn thinking_rows<'a>(
    thinking: impl DoubleEndedIterator<Item = &'a Line<'static>>,
    count: usize,
    expanded: bool,
    styles: Styles,
    width: usize,
) -> Vec<Line<'static>> {
    if count == 0 {
        return Vec::new();
    }
    if expanded {
        return thinking
            .map(|line| thinking_line(line, styles, width))
            .collect();
    }
    let latest = thinking
        .rev()
        .map(Line::to_string)
        .find(|text| !text.trim().is_empty())
        .unwrap_or_default();
    let more = count.saturating_sub(1);
    let count = (more > 0).then(|| format!("  +{more}"));
    let room = width.saturating_sub(2 + count.as_deref().map_or(0, wrap::width) + 1);
    let mut spans = vec![
        chrome_span(Span::styled("∴ ", styles.meta())),
        Span::styled(wrap::truncate(latest.trim(), room), thinking_style(styles)),
    ];
    if let Some(count) = count {
        spans.push(chrome_span(Span::styled(count, styles.faint())));
    }
    vec![Line::from(spans)]
}

/// Reasoning arrives as one short heading or sentence per line; markdown would
/// fold those lines into one paragraph, so every newline is a hard break.
pub fn reasoning_source(reasoning: &str) -> String {
    reasoning.trim().replace('\n', "  \n")
}
