//! The transcript pane: block rendering through the layout cache, scroll
//! resolution, the welcome header and the overlays drawn over the rows: drag
//! highlight, jump label and scrollbar. A frame touches only the
//! visible rows.

mod draw;
mod welcome;

#[cfg(test)]
mod tests;

pub use draw::{draw, draw_in_pane};
pub use welcome::home_relative;

pub(super) use draw::Pane;

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;

use minicore_host_protocol::{AgentId, AgentSource};
use ratatui::layout::Rect;
use ratatui::text::Line;

use super::blocks;
use super::markdown::StreamRenderer;
use super::theme::Styles;
use crate::app::selection;
use crate::transcript::layout::{Fold, Layout, Rows};
use crate::transcript::{Block, Grouping, RequestKey, StepKind, Transcript};

/// Streaming markdown renderers of live assistant blocks, by request. Each
/// caches its stable prefix, so a delta re-parses only the tail.
#[derive(Default)]
pub struct RenderState {
    binding: Option<(AgentId, AgentSource)>,
    streams: HashMap<RequestKey, Stream>,
    pub(crate) find_projection: Option<(u64, crate::app::find::Projection)>,
    /// What the streams were rendered for; any change restarts them.
    key: Option<(u16, Styles)>,
    /// Rows of the welcome header cached in front of block 0.
    pub header_rows: usize,
}

type ReasoningChunk = (Arc<[Line<'static>]>, Arc<[Line<'static>]>);

struct Stream {
    width: u16,
    text: StreamRenderer,
    reasoning: StreamRenderer,
    /// Decorations of immutable reasoning chunks; the changed tail alone is rebuilt.
    thinking: Vec<ReasoningChunk>,
}

impl Stream {
    fn new(width: u16, inset: usize, styles: Styles) -> Self {
        let inner = blocks::text_width(width as usize);
        Self {
            width,
            text: StreamRenderer::new(inner, styles.text())
                .inset(blocks::INSET + inset)
                .previews(),
            reasoning: StreamRenderer::new(inner, blocks::thinking_style(styles)),
            thinking: Vec::new(),
        }
    }
}

impl RenderState {
    /// Leading UI rows before the block's own content, excluding separators.
    pub(crate) fn header_rows_for(&self, block: usize) -> usize {
        if block == 0 { self.header_rows } else { 0 }
    }

    fn prepare(&mut self, key: (u16, Styles), blocks: &[Block]) {
        if self.key != Some(key) {
            self.key = Some(key);
            self.find_projection = None;
            self.streams.clear();
        }
        // Live blocks sit at the end, so a match is found after a few steps.
        self.streams.retain(|key, _| {
            blocks.iter().rev().any(|block| {
                matches!(block, Block::Assistant { key: live, streaming: true, .. } if live == key)
            })
        });
    }

    fn render_at(
        &mut self,
        transcript: &Transcript,
        index: usize,
        key @ (width, fold, styles): (u16, Fold, Styles),
    ) -> Rows {
        let block = &transcript.blocks()[index];
        let grouping = transcript.grouping(index);
        if let Block::User { at, expanded, .. } | Block::AgentMessage { at, expanded, .. } = block
            && let Some(summary) = transcript.delegated_summary(index)
        {
            return blocks::render_grouped(
                block,
                grouping,
                styles,
                width,
                fold,
                &mut Vec::new(),
                |width, _| {
                    super::delegated::render_summary(
                        summary,
                        *at,
                        styles,
                        width.into(),
                        expanded.unwrap_or(fold.expanded),
                    )
                },
            )
            .into();
        }
        let mut rows = self.render(block, grouping, key);
        if matches!(block, Block::TurnEnd { .. })
            && let Some(source) = transcript.history_source(index)
        {
            let labels = blocks::turn_provenance(source, self.binding.as_ref(), styles, width);
            if !labels.is_empty() {
                rows.prepend(labels);
            }
        }
        rows
    }

    fn render(
        &mut self,
        block: &Block,
        grouping: &Grouping,
        (width, fold, styles): (u16, Fold, Styles),
    ) -> Rows {
        let inset = match grouping {
            Grouping::None => 0,
            Grouping::Head { open, .. } | Grouping::Member { open, .. }
                if *open ^ fold.groups_expanded =>
            {
                blocks::GROUP_INDENT
            }
            _ => return blocks::render_rows(block, grouping, styles, width, fold),
        };
        let inner = width.saturating_sub(inset as u16);
        let Block::Assistant {
            key,
            reasoning,
            text,
            streaming: true,
            expanded,
            partial,
            ..
        } = block
        else {
            return blocks::render_rows(block, grouping, styles, width, fold);
        };
        if (inner as usize) < blocks::MIN_WIDTH || *partial {
            return blocks::render_rows(block, grouping, styles, width, fold);
        }
        let stream = self
            .streams
            .entry(key.clone())
            .or_insert_with(|| Stream::new(inner, inset, styles));
        if stream.width != inner {
            *stream = Stream::new(inner, inset, styles);
        }
        stream.text.reset(text);
        let indented = |line| {
            if inset == 0 {
                line
            } else {
                super::rails::indent(line, inset)
            }
        };
        let mut rows = Rows::default();
        if fold.show_reasoning {
            stream.reasoning.reset(&blocks::reasoning_source(reasoning));
            let thinking = stream.reasoning.rows(&styles);
            if expanded.unwrap_or(fold.expanded) {
                let kept = stream
                    .thinking
                    .iter()
                    .zip(thinking)
                    .take_while(|((source, _), next)| Arc::ptr_eq(source, next))
                    .count();
                stream.thinking.truncate(kept);
                stream.thinking.extend(thinking[kept..].iter().map(|chunk| {
                    let decorated = chunk
                        .iter()
                        .map(|line| indented(blocks::thinking_line(line, styles, inner as usize)))
                        .collect();
                    (chunk.clone(), decorated)
                }));
                for (_, chunk) in &stream.thinking {
                    rows.push(chunk.clone());
                }
            } else {
                let head = blocks::folded_thinking(
                    thinking.iter().flat_map(|chunk| chunk.iter()),
                    thinking.iter().map(|chunk| chunk.len()).sum(),
                    block.is_thinking(),
                    styles,
                    inner as usize,
                );
                rows = head.into_iter().map(indented).collect::<Vec<_>>().into();
            }
        } else {
            rows = blocks::hidden_thinking(reasoning, styles, inner as usize)
                .into_iter()
                .map(indented)
                .collect::<Vec<_>>()
                .into();
        }
        let reply = stream.text.rows(&styles);
        if rows.iter_from(0).next().is_some() && !reply.is_empty() {
            rows.push(vec![indented(Line::default())].into());
        }
        let reply_start = rows.len();
        for chunk in reply {
            rows.push(chunk.clone());
        }
        for mut link in stream.text.links.iter().cloned() {
            link.shift(reply_start, 0);
            rows.links.push(link);
        }
        if let Grouping::Head { summary, .. } = grouping {
            let mut header = vec![blocks::group_row(summary, true, styles, width.into())];
            if rows.iter_from(0).next().is_some() {
                header.push(super::rails::chrome(Line::default()));
            }
            rows.prepend(header);
        }
        rows
    }
}

/// The transcript's content band: symmetrically inset by 1 column on the left
/// and 1 column on the right (matching `ui::gutter` for Composer, Sheets and
/// Footer), leaving the rightmost screen column to the scrollbar.
pub fn inner(area: Rect) -> Rect {
    super::gutter(area)
}

// The cached rows keep static glyphs; only visible live markers pulse with a
// calm breathing dot distinct from the editor status line's Braille spinner.
fn animate_live_steps(
    rows: &mut [Cow<'_, Line<'static>>],
    transcript: &Transcript,
    layout: &Layout<RenderState>,
    fold: Fold,
    styles: Styles,
    elapsed: std::time::Duration,
) {
    let glyph = format!("{} ", super::status::pulse(elapsed));
    for (index, row) in rows.iter_mut().enumerate() {
        let (block, _) = layout.anchor(layout.viewport.top + index);
        if let Some(at) = row.spans.iter().position(|span| span.content == "∴ ") {
            let thinking = match (transcript.grouping(block), transcript.blocks().get(block)) {
                (Grouping::Head { summary, open, .. }, _) if !(*open ^ fold.groups_expanded) => {
                    summary.live
                        && summary.thinking
                        && matches!(summary.latest, Some((StepKind::Thinking, _)))
                }
                (_, block) => block.is_some_and(Block::is_thinking),
            };
            if thinking {
                let span = &mut row.to_mut().spans[at];
                span.content = glyph.clone().into();
                span.style = styles.accent();
            }
            continue;
        }
        let is_live_search = matches!(
            transcript.blocks().get(block),
            Some(Block::WebSearch(step)) if step.is_live()
        );
        if is_live_search {
            let Some(Block::WebSearch(step)) = transcript.blocks().get(block) else {
                unreachable!()
            };
            let has_dot = row.spans.iter().any(|span| span.content == "● ");
            let has_elapsed = row
                .spans
                .iter()
                .any(|span| span.content == blocks::search::LIVE_ELAPSED_SLOT);
            if has_dot || has_elapsed {
                let spans = &mut row.to_mut().spans;
                for span in spans.iter_mut() {
                    if span.content == "● " {
                        span.content = glyph.clone().into();
                    } else if span.content == blocks::search::LIVE_ELAPSED_SLOT {
                        let formatted =
                            format!(" · {:<7}", blocks::format_duration(step.live_elapsed()));
                        span.content = formatted.into();
                    }
                }
            }
            continue;
        }
        if let Some(at) = row.spans.iter().position(|span| span.content == "● ") {
            let running = match (transcript.grouping(block), transcript.blocks().get(block)) {
                (Grouping::Head { summary, open, .. }, _) if !(*open ^ fold.groups_expanded) => {
                    summary.live && matches!(summary.latest, Some((StepKind::Running, _)))
                }
                (_, Some(Block::Tool(call))) => call.is_running(),
                _ => false,
            };
            if running {
                row.to_mut().spans[at].content = glyph.clone().into();
            }
        }
    }
}

/// Reverses cells `[from, to)` of one row, splitting spans at the boundaries;
/// a wide character is selected whole when any of its cells is.
fn highlight_selection(
    rows: &mut [Cow<'_, Line<'static>>],
    top: usize,
    width: u16,
    drag: Option<selection::Drag>,
) {
    if let Some(drag) = drag {
        for (index, row) in rows.iter_mut().enumerate() {
            let content = super::rails::content_cells(row);
            if let Some(span) = selection::row_span(top + index, drag, width, content) {
                *row = Cow::Owned(super::chrome::highlight_line(row, span.start, span.end));
            }
        }
    }
}

#[cfg(test)]
fn highlight(line: &Line<'static>, from: u16, to: u16) -> Line<'static> {
    super::chrome::highlight_line(line, from, to)
}
