//! Assistant reply and reasoning (thinking) block rendering.

use std::borrow::Cow;

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use super::{Fold, padded, text_width};
use crate::ui::markdown;
use crate::ui::rails::{chrome, chrome_span, rail_row};
use crate::ui::theme::Styles;
use crate::wrap;

/// Thinking text: dim italic, so it reads as an aside to the reply.
pub fn thinking_style(styles: Styles) -> Style {
    styles.dim().add_modifier(Modifier::ITALIC)
}

pub(super) fn render_thinking(
    reasoning: &str,
    expanded: Option<bool>,
    fold: Fold,
    follow: bool,
    styles: Styles,
    width: usize,
) -> Vec<Line<'static>> {
    if !fold.show_reasoning {
        return hidden_thinking(reasoning, styles, width);
    }
    let thinking = markdown::render(
        &reasoning_source(reasoning),
        text_width(width),
        &styles,
        thinking_style(styles),
    );
    if expanded.unwrap_or(fold.expanded) {
        return thinking
            .iter()
            .map(|line| thinking_line(line, styles, width))
            .collect();
    }
    folded_thinking(thinking.iter(), thinking.len(), follow, styles, width)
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

/// Follow the last nonblank visual row only while reasoning is streaming.
pub fn folded_thinking<'a>(
    thinking: impl DoubleEndedIterator<Item = &'a Line<'static>>,
    count: usize,
    follow: bool,
    styles: Styles,
    width: usize,
) -> Vec<Line<'static>> {
    if count == 0 {
        return Vec::new();
    }
    let mut lines = thinking
        .map(Line::to_string)
        .filter(|text| !text.trim().is_empty());
    let preview = if follow {
        lines.next_back()
    } else {
        lines.next()
    }
    .unwrap_or_default();
    let more = count.saturating_sub(1);
    let count = (more > 0).then(|| format!("  +{more}"));
    let room = width.saturating_sub(2 + count.as_deref().map_or(0, wrap::width) + 1);
    let mut spans = vec![
        chrome_span(Span::styled("∴ ", styles.meta())),
        Span::styled(wrap::truncate(preview.trim(), room), thinking_style(styles)),
    ];
    if let Some(count) = count {
        spans.push(chrome_span(Span::styled(count, styles.faint())));
    }
    vec![Line::from(spans)]
}

/// Reasoning arrives as one short heading or sentence per line; markdown would
/// fold those lines into one paragraph, so every newline is a hard break.
pub fn reasoning_source(reasoning: &str) -> Cow<'_, str> {
    let text = reasoning.trim();
    if text.contains('\n') {
        Cow::Owned(text.replace('\n', "  \n"))
    } else {
        Cow::Borrowed(text)
    }
}
