//! Per-block line cache, prefix heights, viewport and scroll anchoring. A block
//! re-renders when its revision changes; a new width or fold flag only marks the
//! affected blocks stale, and those render as they come near the window, so a
//! frame costs the window, not the history.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ratatui::layout::Rect;
use ratatui::text::Line;

use super::{Block, BlockMeta, Grouping, StepKind, Transcript};

/// The render inputs that only some blocks depend on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Fold {
    /// Ctrl+O: tool cards, thinking and compaction summaries open.
    pub expanded: bool,
    pub groups_expanded: bool,
    /// Off under Ctrl+T, which leaves one `Thinking...` row per block.
    pub show_reasoning: bool,
}

/// Which fold flags a block's rows were built from.
#[derive(Clone, Copy, Debug)]
struct Uses {
    expanded: bool,
    grouped: bool,
    show_reasoning: bool,
}

impl Uses {
    fn of(block: &Block, grouping: &Grouping) -> Self {
        let (expanded, reasoning) = match block {
            Block::Assistant {
                reasoning,
                expanded,
                ..
            } => {
                let thinking = !reasoning.trim().is_empty();
                (thinking && expanded.is_none(), thinking)
            }
            Block::Tool(call) => (call.expanded.is_none(), call.agent_card.is_some()),
            Block::WebSearch(step) => (step.expanded.is_none(), false),
            Block::User {
                kind: super::UserKind::Delegated,
                expanded,
                ..
            }
            | Block::AgentMessage { expanded, .. }
            | Block::Compaction { expanded, .. } => (expanded.is_none(), false),
            Block::Summary { .. } => (true, false),
            Block::TurnEnd { reason, .. } => (reason.is_some(), false),
            _ => (false, false),
        };
        // A tool can head a live group whose newest step is thinking.
        let preview = matches!(grouping, Grouping::Head { summary, .. }
            if matches!(summary.latest, Some((StepKind::Thinking, _))));
        Self {
            expanded,
            grouped: !matches!(grouping, Grouping::None),
            show_reasoning: reasoning || preview,
        }
    }
}

/// One visible piece of a link, in block-relative terminal cells.
#[derive(Clone, Debug)]
pub(crate) struct Link {
    pub row: usize,
    pub columns: std::ops::Range<usize>,
    pub href: Arc<str>,
}

impl Link {
    pub fn shift(&mut self, rows: usize, columns: usize) {
        self.row += rows;
        self.columns.start += columns;
        self.columns.end += columns;
    }
}

/// One block's rows in shared chunks, so a streaming answer's committed rows
/// are handed to the cache every frame without being copied.
#[derive(Clone, Debug, Default)]
pub struct Rows {
    chunks: Vec<Arc<[Line<'static>]>>,
    pub(crate) links: Vec<Link>,
    len: usize,
}

impl From<Vec<Line<'static>>> for Rows {
    fn from(lines: Vec<Line<'static>>) -> Self {
        let mut rows = Self::default();
        rows.push(lines.into());
        rows
    }
}

impl Rows {
    pub fn push(&mut self, chunk: Arc<[Line<'static>]>) {
        if !chunk.is_empty() {
            self.len += chunk.len();
            self.chunks.push(chunk);
        }
    }

    pub fn prepend(&mut self, lines: Vec<Line<'static>>) {
        for link in &mut self.links {
            link.shift(lines.len(), 0);
        }
        self.len += lines.len();
        self.chunks.insert(0, lines.into());
    }

    pub(crate) fn len(&self) -> usize {
        self.len
    }

    /// The rows from `offset` on.
    pub fn iter_from(&self, offset: usize) -> impl Iterator<Item = &Line<'static>> {
        let mut skip = offset;
        self.chunks.iter().flat_map(move |chunk| {
            let from = skip.min(chunk.len());
            skip -= from;
            chunk[from..].iter()
        })
    }
}

#[derive(Clone, Debug)]
struct Cached {
    revision: u64,
    preview_revision: u64,
    uses_preview: bool,
    /// The width and fold the rows were built under, and the part of the fold they read.
    width: u16,
    fold: Fold,
    uses: Uses,
    rows: Rows,
    separated: bool,
}

impl Cached {
    fn matches(&self, meta: &BlockMeta) -> bool {
        self.revision == meta.revision
            && (!self.uses_preview || self.preview_revision == meta.preview_revision)
    }

    /// Whether the rows still fit `width` and `fold`; a stale block keeps its
    /// old height as the estimate until it renders again.
    fn fits(&self, width: u16, fold: Fold) -> bool {
        self.width == width
            && !(self.uses.expanded && self.fold.expanded != fold.expanded)
            && !(self.uses.grouped && self.fold.groups_expanded != fold.groups_expanded)
            && !(self.uses.show_reasoning && self.fold.show_reasoning != fold.show_reasoning)
    }
}

/// Work done by `prepare`, for the exit report under `MINICORE_TUI_PERF_STATS`.
#[derive(Clone, Copy, Debug, Default)]
pub struct Stats {
    pub blocks_rendered: u64,
    pub rows_rendered: u64,
    pub prepare_max: Duration,
}

/// Where the transcript was last drawn: absolute screen rows map to layout
/// rows through this, which is what mouse selection hit-tests against.
#[derive(Clone, Copy, Debug, Default)]
pub struct Viewport {
    /// First layout row on screen.
    pub top: usize,
    pub height: usize,
    pub width: u16,
    /// Screen cell of layout row 0, column 0.
    pub origin: (u16, u16),
    /// Screen column of the vertical scrollbar (sits in the right outer margin
    /// on the main transcript so it never overlaps card surfaces).
    pub scrollbar_x: u16,
}

impl Viewport {
    /// The screen area the transcript was drawn in.
    pub fn area(&self) -> Rect {
        Rect::new(self.origin.0, self.origin.1, self.width, self.height as u16)
    }
}

/// Ordered blocks plus their render cache and prefix heights.
pub struct Layout<S = ()> {
    prepared_epoch: Option<u64>,
    cached: Vec<Cached>,
    /// `prefix[i]` is the first screen row of block `i`; `prefix[blocks.len()]`
    /// is the total height. Empty until the first successful prepare.
    prefix: Vec<usize>,
    width: u16,
    fold: Fold,
    /// The blank row between adjacent blocks that render content.
    separator: Arc<[Line<'static>]>,
    /// Renderer state the cache hands to the render callback, never inspects.
    pub state: S,
    /// The last drawn window, for selection and scrolling.
    pub viewport: Viewport,
    pub stats: Stats,
}

impl<S: Default> Default for Layout<S> {
    fn default() -> Self {
        Self {
            prepared_epoch: None,
            cached: Vec::new(),
            prefix: Vec::new(),
            width: 0,
            fold: Fold::default(),
            separator: Arc::from([Line::raw("")]),
            state: S::default(),
            viewport: Viewport::default(),
            stats: Stats::default(),
        }
    }
}

impl<S> Layout<S> {
    /// Drops every cached block, for changes the cache key cannot see (theme, a
    /// different session).
    pub fn clear(&mut self) {
        self.prepared_epoch = None;
        self.cached.clear();
        self.prefix.clear();
    }

    /// Redraw block zero on the next settle when its leading chrome changes.
    pub(crate) fn invalidate_first(&mut self) {
        if let Some(first) = self.cached.first_mut() {
            first.width = 0;
        }
    }

    /// Brings the cache up to date. `render_block` runs for blocks that are new
    /// or changed. A block is found again by its revision wherever it moved to,
    /// except across the first position, where the renderer adds the header.
    /// Blocks a new width or fold makes stale wait for [`Layout::settle`].
    pub fn prepare<F, R>(
        &mut self,
        transcript: &Transcript,
        width: u16,
        fold: Fold,
        render_block: &mut F,
    ) where
        F: FnMut(&mut S, usize, &Block) -> R,
        R: Into<Rows>,
    {
        self.width = width;
        self.fold = fold;
        let blocks = transcript.blocks();
        if self.prepared_epoch == Some(transcript.mutation_epoch) && self.len() == blocks.len() {
            return;
        }
        let started = Instant::now();
        let kept = self
            .cached
            .iter()
            .zip(&transcript.metadata)
            .take_while(|(cached, meta)| cached.matches(meta))
            .count();
        let moved = self.cached.split_off(kept);
        let mut by_revision: HashMap<u64, Cached> = moved
            .into_iter()
            .enumerate()
            .filter(|(offset, _)| kept + offset > 0)
            .map(|(_, cached)| (cached.revision, cached))
            .collect();
        for (index, meta) in transcript.metadata.iter().enumerate().skip(kept) {
            let entry = match by_revision.remove(&meta.revision) {
                Some(cached) if index > 0 && cached.matches(meta) => cached,
                _ => self.render_entry(transcript, index, render_block),
            };
            self.cached.push(entry);
        }
        if kept < blocks.len() || self.prefix.len() != blocks.len() + 1 {
            self.rebuild_prefix(kept);
        }
        self.prepared_epoch = Some(transcript.mutation_epoch);
        self.stats.prepare_max = self.stats.prepare_max.max(started.elapsed());
    }

    /// Renders the stale blocks within a window of rows around `top` and
    /// reports whether any moved, in which case the caller resolves its scroll
    /// again and calls once more. A margin of one window each way keeps a page
    /// of scrolling exact.
    pub fn settle<F, R>(
        &mut self,
        transcript: &Transcript,
        top: usize,
        height: usize,
        render_block: &mut F,
    ) -> bool
    where
        F: FnMut(&mut S, usize, &Block) -> R,
        R: Into<Rows>,
    {
        let started = Instant::now();
        let to = top + 2 * height;
        let mut rendered = false;
        let mut index = self.block_at(top.saturating_sub(height)).0;
        // Zero-height blocks share the next block's position and may become
        // visible under the new width or fold.
        while index > 0 && self.height(index - 1) == 0 {
            index -= 1;
        }
        let mut row = self.prefix.get(index).copied().unwrap_or(0);
        while index < self.cached.len() && row < to {
            if !self.cached[index].fits(self.width, self.fold) {
                self.cached[index] = self.render_entry(transcript, index, render_block);
                rendered = true;
            }
            // Keep this window exact while settling; update the untouched suffix
            // once, rather than walking it again for every changed block.
            row = self.place_at(index, row);
            self.prefix[index + 1] = row;
            index += 1;
        }
        if rendered {
            self.rebuild_prefix(index);
        }
        self.stats.prepare_max = self.stats.prepare_max.max(started.elapsed());
        rendered
    }

    fn render_entry<F, R>(
        &mut self,
        transcript: &Transcript,
        index: usize,
        render_block: &mut F,
    ) -> Cached
    where
        F: FnMut(&mut S, usize, &Block) -> R,
        R: Into<Rows>,
    {
        let block = &transcript.blocks[index];
        let meta = &transcript.metadata[index];
        let rows: Rows = render_block(&mut self.state, index, block).into();
        self.stats.blocks_rendered += 1;
        self.stats.rows_rendered += rows.len as u64;
        Cached {
            revision: meta.revision,
            preview_revision: meta.preview_revision,
            uses_preview: matches!(&meta.grouping, Grouping::Head { open, .. }
                if !(*open ^ self.fold.groups_expanded)),
            width: self.width,
            fold: self.fold,
            uses: Uses::of(block, &meta.grouping),
            rows,
            separated: false,
        }
    }

    fn rebuild_prefix(&mut self, from: usize) {
        if from == 0 {
            self.prefix.clear();
            self.prefix.push(0);
        } else {
            self.prefix.truncate(from + 1);
        }
        let mut row = *self.prefix.last().unwrap_or(&0);
        for index in from..self.cached.len() {
            row = self.place_at(index, row);
            self.prefix.push(row);
        }
    }

    fn place_at(&mut self, index: usize, row: usize) -> usize {
        let cached = &mut self.cached[index];
        let body_height = cached.rows.len() - usize::from(cached.separated);
        let separated = row > 0 && body_height > 0;
        if separated != cached.separated {
            if separated {
                cached.rows.chunks.insert(0, self.separator.clone());
                cached.rows.len += 1;
            } else {
                cached.rows.chunks.remove(0);
                cached.rows.len -= 1;
            }
            cached.separated = separated;
        }
        row + cached.rows.len()
    }

    /// Total rendered height across all blocks.
    pub fn total_rows(&self) -> usize {
        self.prefix.last().copied().unwrap_or(0)
    }

    fn len(&self) -> usize {
        self.cached.len()
    }

    /// Height of a block in rows.
    fn height(&self, block: usize) -> usize {
        self.cached.get(block).map_or(0, |cached| cached.rows.len())
    }

    pub(crate) fn content_height(&self, block: usize) -> usize {
        self.cached.get(block).map_or(0, |cached| {
            cached.rows.len() - usize::from(cached.separated)
        })
    }

    /// First screen row of `block`.
    fn row_of(&self, block: usize) -> usize {
        self.prefix
            .get(block)
            .copied()
            .unwrap_or_else(|| self.total_rows())
    }

    /// The block containing `row`, and the row's offset inside it.
    fn block_at(&self, row: usize) -> (usize, usize) {
        if self.cached.is_empty() {
            return (0, 0);
        }
        let index = self
            .prefix
            .partition_point(|start| *start <= row)
            .saturating_sub(1)
            .min(self.cached.len() - 1);
        (index, row.saturating_sub(self.prefix[index]))
    }

    /// The block and intra-block row to keep under the viewport top.
    pub fn anchor(&self, top_row: usize) -> (usize, u16) {
        let (block, offset) = self.block_at(top_row);
        (block, offset.min(u16::MAX as usize) as u16)
    }

    /// The screen row an anchor lands on. An offset past the end of a block that
    /// shrank stays on the block's last row.
    pub fn anchor_row(&self, block: usize, offset: u16) -> usize {
        let block = block.min(self.len().saturating_sub(1));
        let offset = (offset as usize).min(self.height(block).saturating_sub(1));
        self.row_of(block) + offset
    }

    /// Maps a screen row to the block it belongs to and the line inside it.
    fn line_at(&self, row: usize) -> Option<(usize, usize)> {
        if self.cached.is_empty() || row >= self.total_rows() {
            return None;
        }
        Some(self.block_at(row))
    }

    /// The layout row under an absolute screen cell.
    fn row_at(&self, column: u16, row: u16) -> Option<usize> {
        let (left, top) = self.viewport.origin;
        let offset = row.checked_sub(top)? as usize;
        if column < left || offset >= self.viewport.height {
            return None;
        }
        let row = self.viewport.top + offset;
        (row < self.total_rows()).then_some(row)
    }

    /// The width the blocks were last prepared at.
    pub fn width(&self) -> u16 {
        self.width
    }

    /// The block under a screen cell and the clicked line within it; `None` off
    /// the window and on a block's separator row.
    pub fn hit(&self, column: u16, row: u16) -> Option<(usize, usize)> {
        let (block, offset) = self.line_at(self.row_at(column, row)?)?;
        let line = offset.checked_sub(usize::from(self.cached[block].separated))?;
        Some((block, line))
    }

    pub(crate) fn link_at(&self, column: u16, row: u16) -> Option<&Arc<str>> {
        let (block, line) = self.hit(column, row)?;
        let col = column - self.viewport.origin.0;
        if col >= self.viewport.width {
            return None;
        }
        self.cached[block]
            .rows
            .links
            .iter()
            .find(|link| link.row == line && link.columns.contains(&usize::from(col)))
            .map(|link| &link.href)
    }

    /// The row the last frame drew at screen row `row`.
    pub fn row_line(&self, row: u16) -> Option<&Line<'static>> {
        let offset = row.checked_sub(self.viewport.origin.1)? as usize;
        self.doc_line(self.viewport.top + offset)
    }

    /// Any cached logical layout row across the whole transcript (whether
    /// currently visible or scrolled off-screen), for multi-screen selection.
    pub fn doc_line(&self, doc_row: usize) -> Option<&Line<'static>> {
        let (block, offset) = self.line_at(doc_row)?;
        self.cached.get(block)?.rows.iter_from(offset).next()
    }

    pub fn block_lines(&self, block: usize) -> impl Iterator<Item = &Line<'static>> {
        self.cached
            .get(block)
            .into_iter()
            .flat_map(|cached| cached.rows.iter_from(usize::from(cached.separated)))
    }

    /// The text of the row the last frame drew at screen row `row`.
    pub fn row_text(&self, row: u16) -> Option<String> {
        self.row_line(row).map(ToString::to_string)
    }

    /// The text of any logical document row.
    pub fn doc_text(&self, doc_row: usize) -> Option<String> {
        self.doc_line(doc_row).map(ToString::to_string)
    }

    /// Rows of the visible window, top row first.
    pub fn visible(&self, top: usize, height: usize) -> Vec<&Line<'static>> {
        let (first, offset) = self.block_at(top);
        let mut lines = Vec::with_capacity(height);
        for (index, cached) in self.cached.iter().enumerate().skip(first) {
            let skip = if index == first { offset } else { 0 };
            let room = height - lines.len();
            lines.extend(cached.rows.iter_from(skip).take(room));
            if lines.len() == height {
                break;
            }
        }
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::UserKind;

    fn user(text: &str) -> Block {
        Block::User {
            text: text.into(),
            kind: UserKind::Prompt,
            at: None,
            expanded: None,
        }
    }

    fn fixture<'a>(
        blocks: &[Block],
        revisions: impl IntoIterator<Item = u64>,
        grouping: impl Fn(usize) -> &'a Grouping,
    ) -> Transcript {
        let mut transcript = Transcript::default();
        for (block, revision) in blocks.iter().zip(revisions) {
            let index = transcript.push(block.clone());
            transcript.metadata[index].revision = revision;
            transcript.metadata[index].grouping = grouping(index).clone();
        }
        assert_eq!(transcript.len(), blocks.len());
        transcript
    }

    fn ungrouped(_: usize) -> &'static Grouping {
        &Grouping::None
    }

    fn fold() -> Fold {
        Fold {
            expanded: false,
            groups_expanded: false,
            show_reasoning: false,
        }
    }

    fn lines(height: usize) -> Vec<Line<'static>> {
        (0..height)
            .map(|index| Line::raw(format!("row {index}")))
            .collect()
    }

    #[test]
    fn diverging_transcript_clones_and_cache_clear_invalidate_the_epoch() {
        let mut first = Transcript::default();
        first.push(user("initial"));
        let mut second = first.clone();
        *first.block_mut(0).unwrap() = user("first");
        *second.block_mut(0).unwrap() = user("second");
        let mut layout = Layout::<()>::default();
        for transcript in [&first, &second] {
            layout.prepare(transcript, 40, fold(), &mut |_, _, _| lines(1));
            assert_eq!(layout.prepared_epoch, Some(transcript.mutation_epoch));
        }
        assert_eq!(layout.stats.blocks_rendered, 2);
        layout.clear();
        assert_eq!(layout.prepared_epoch, None);
    }

    #[test]
    fn unchanged_blocks_are_not_rendered_again() {
        let mut layout = Layout::<()>::default();
        let blocks = [user("a"), user("b"), user("c")];
        let revisions = [1, 2, 3];
        let mut rendered: Vec<usize> = vec![];
        let transcript = fixture(&blocks, revisions, ungrouped);
        layout.prepare(&transcript, 40, fold(), &mut |_, index, _| {
            rendered.push(index);
            lines(2)
        });
        assert_eq!(rendered, vec![0, 1, 2]);
        rendered.clear();
        layout.prepare(&transcript, 40, fold(), &mut |_, index, _| {
            rendered.push(index);
            lines(2)
        });
        assert!(rendered.is_empty(), "nothing changed, nothing re-rendered");
        assert_eq!(
            layout.total_rows(),
            8,
            "two separators between three blocks"
        );
    }

    #[test]
    fn only_the_changed_block_re_renders() {
        let mut layout = Layout::<()>::default();
        let blocks = [user("a"), user("b")];
        let revisions = [1, 2];
        let transcript = fixture(&blocks, revisions, ungrouped);
        layout.prepare(&transcript, 40, fold(), &mut |_, _, _| lines(2));
        let revisions = [1, 9];
        let mut rendered: Vec<usize> = vec![];
        let transcript = fixture(&blocks, revisions, ungrouped);
        layout.prepare(&transcript, 40, fold(), &mut |_, index, _| {
            rendered.push(index);
            lines(3)
        });
        assert_eq!(rendered, vec![1]);
        assert_eq!(layout.total_rows(), 6);
        assert_eq!(layout.row_of(1), 2);
    }

    fn card(expanded: Option<bool>) -> Block {
        let mut call = crate::transcript::ToolCall::new(
            minicore_host_protocol::ToolCallRef {
                turn_id: "00000000000000000001".parse().unwrap(),
                tool_call_id: "c".parse().unwrap(),
            },
            "bash",
        );
        call.expanded = expanded;
        Block::Tool(Box::new(call))
    }

    fn answer(reasoning: &str) -> Block {
        Block::Assistant {
            key: crate::transcript::RequestKey::response(
                "00000000000000000001".parse().unwrap(),
                0,
            ),
            reasoning: reasoning.into(),
            text: "reply".into(),
            streaming: false,
            partial: false,
            expanded: None,
        }
    }

    /// Prepares and settles a window over the whole transcript, returning the
    /// blocks that rendered.
    fn rendered_by<S: Default>(
        layout: &mut Layout<S>,
        blocks: &[Block],
        revisions: &[u64],
        fold: Fold,
    ) -> Vec<usize> {
        let mut rendered = vec![];
        let mut render = |_: &mut S, index: usize, _: &Block| {
            rendered.push(index);
            lines(2)
        };
        let transcript = fixture(blocks, revisions.iter().copied(), ungrouped);
        layout.prepare(&transcript, 40, fold, &mut render);
        while layout.settle(&transcript, 0, 1000, &mut render) {}
        rendered.sort();
        rendered
    }

    #[test]
    fn a_width_change_renders_every_block_again() {
        let mut layout = Layout::<()>::default();
        let blocks = [user("a"), user("b")];
        let transcript = fixture(&blocks, [1, 2], ungrouped);
        layout.prepare(&transcript, 40, fold(), &mut |_, _, _| lines(1));
        let mut count = 0;
        let mut render = |_: &mut (), _: usize, _: &Block| {
            count += 1;
            lines(1)
        };
        layout.prepare(&transcript, 50, fold(), &mut render);
        while layout.settle(&transcript, 0, 10, &mut render) {}
        assert_eq!(count, 2);
    }

    #[test]
    fn stale_blocks_keep_their_height_until_they_come_near_the_window() {
        let mut layout = Layout::<()>::default();
        let blocks: Vec<Block> = (0..30).map(|_| card(None)).collect();
        let revisions: Vec<u64> = (1..=30).collect();
        let transcript = fixture(&blocks, revisions.iter().copied(), ungrouped);
        layout.prepare(&transcript, 40, fold(), &mut |_, _, _| lines(1));
        // Every visible block keeps a one-row gap from the one above it.
        assert_eq!(layout.total_rows(), 59);
        let expanded = Fold {
            expanded: true,
            ..fold()
        };
        let mut rendered = vec![];
        let mut render = |_: &mut (), index: usize, _: &Block| {
            rendered.push(index);
            lines(5)
        };
        layout.prepare(&transcript, 40, expanded, &mut render);
        assert_eq!(layout.total_rows(), 59, "nothing rendered yet");
        // Following the tail: each pass resolves the top again, as a frame does.
        while layout.settle(&transcript, layout.total_rows() - 10, 10, &mut render) {}
        assert!(
            rendered.len() < 30 && rendered.contains(&29),
            "only blocks near the bottom window rendered: {rendered:?}"
        );
        assert_eq!(layout.row_of(29) + 6, layout.total_rows());
    }

    #[test]
    fn grouped_blocks_always_rerender_on_ctrl_o_even_when_pinned() {
        let mut layout = Layout::<()>::default();
        let blocks = [card(Some(true)), answer(""), user("tail")];
        let revisions = [1, 2, 3];
        let member = Grouping::Member {
            turn: "00000000000000000001".parse().unwrap(),
            segment: 0,
            open: false,
        };
        let grouped = |index: usize| if index < 2 { &member } else { &Grouping::None };
        let transcript = fixture(&blocks, revisions, grouped);
        layout.prepare(&transcript, 40, fold(), &mut |_, index, _| {
            lines(usize::from(index == 2))
        });
        assert_eq!(layout.total_rows(), 1);
        let expanded = Fold {
            groups_expanded: true,
            ..fold()
        };
        let mut rendered = Vec::new();
        let mut render = |_: &mut (), index: usize, _: &Block| {
            rendered.push(index);
            lines(2)
        };
        layout.prepare(&transcript, 40, expanded, &mut render);
        while layout.settle(&transcript, 0, 10, &mut render) {}
        assert_eq!(
            rendered,
            [0, 1],
            "pinned cards and reasoning-less notes inside a group must re-render on Ctrl+O"
        );
    }

    #[test]
    fn a_fold_flag_renders_only_the_blocks_that_read_it() {
        let mut layout = Layout::<()>::default();
        let blocks = [
            user("a"),
            card(None),
            card(Some(true)),
            answer("thinking"),
            answer(""),
        ];
        let revisions = [1, 2, 3, 4, 5];
        rendered_by(&mut layout, &blocks, &revisions, fold());
        let expanded = Fold {
            expanded: true,
            ..fold()
        };
        assert_eq!(
            rendered_by(&mut layout, &blocks, &revisions, expanded),
            [1, 3],
            "Ctrl+O reaches cards and thinking that follow it, not a pinned card"
        );
        let reasoning = Fold {
            show_reasoning: true,
            ..expanded
        };
        assert_eq!(
            rendered_by(&mut layout, &blocks, &revisions, reasoning),
            [3],
            "Ctrl+T reaches only thinking"
        );
    }

    #[test]
    fn a_prepended_page_keeps_the_rows_of_the_blocks_it_moved() {
        let mut layout = Layout::<()>::default();
        let blocks = [user("a"), user("b"), user("c")];
        rendered_by(&mut layout, &blocks, &[1, 2, 3], fold());
        let blocks = [user("x"), user("y"), user("a"), user("b"), user("c")];
        assert_eq!(
            rendered_by(&mut layout, &blocks, &[7, 8, 1, 2, 3], fold()),
            [0, 1, 2],
            "the old first block gains a separator, the others are reused"
        );
        assert_eq!(layout.total_rows(), 5 * 2 + 4);
        assert_eq!(layout.row_of(3), 8);
    }

    #[test]
    fn dropping_the_front_renders_the_new_first_block_without_a_separator() {
        let mut layout = Layout::<()>::default();
        let blocks = [user("a"), user("b"), user("c")];
        rendered_by(&mut layout, &blocks, &[1, 2, 3], fold());
        let blocks = [user("b"), user("c")];
        assert_eq!(rendered_by(&mut layout, &blocks, &[2, 3], fold()), [0]);
        assert_eq!(layout.total_rows(), 2 * 2 + 1);
        assert_eq!(layout.visible(0, 1)[0].to_string(), "row 0");
    }

    #[test]
    fn a_removed_block_in_the_middle_shifts_the_ones_after_it() {
        let mut layout = Layout::<()>::default();
        let blocks = [user("a"), user("b"), user("c"), user("d")];
        rendered_by(&mut layout, &blocks, &[1, 2, 3, 4], fold());
        let blocks = [user("a"), user("c"), user("d")];
        assert!(rendered_by(&mut layout, &blocks, &[1, 3, 4], fold()).is_empty());
        assert_eq!(layout.total_rows(), 3 * 2 + 2);
        let transcript = fixture(&blocks[..1], [1], ungrouped);
        layout.prepare(&transcript, 40, fold(), &mut |_, _, _| lines(9));
        assert_eq!(
            layout.total_rows(),
            2,
            "a shorter transcript drops the tail"
        );
    }

    #[test]
    fn appending_a_block_extends_the_prefix() {
        let mut layout = Layout::<()>::default();
        let mut blocks = vec![user("a")];
        let mut revisions = vec![1];
        let transcript = fixture(&blocks, revisions.iter().copied(), ungrouped);
        layout.prepare(&transcript, 40, fold(), &mut |_, _, _| lines(2));
        blocks.push(user("b"));
        revisions.push(2);
        let mut rendered: Vec<usize> = vec![];
        let transcript = fixture(&blocks, revisions.iter().copied(), ungrouped);
        layout.prepare(&transcript, 40, fold(), &mut |_, index, _| {
            rendered.push(index);
            lines(4)
        });
        assert_eq!(rendered, vec![1]);
        assert_eq!(layout.total_rows(), 7);
        assert_eq!(layout.row_of(1), 2);
    }

    #[test]
    fn block_lookup_and_anchor_agree() {
        let mut layout = Layout::<()>::default();
        let blocks = [user("a"), user("b"), user("c")];
        let revisions = [1, 2, 3];
        let transcript = fixture(&blocks, revisions, ungrouped);
        layout.prepare(&transcript, 40, fold(), &mut |_, _, _| lines(3));
        assert_eq!(layout.block_at(0), (0, 0));
        assert_eq!(layout.block_at(2), (0, 2));
        assert_eq!(
            layout.block_at(3),
            (1, 0),
            "the separator belongs to block 1"
        );
        assert_eq!(layout.block_at(4), (1, 1));
        assert_eq!(layout.block_at(8), (2, 1));
        let (block, offset) = layout.anchor(5);
        assert_eq!((block, offset), (1, 2));
        assert_eq!(layout.anchor_row(block, offset), 5);
        assert_eq!(layout.line_at(10), Some((2, 3)));
        assert_eq!(layout.line_at(11), None);
    }

    #[test]
    fn a_shrunk_block_keeps_the_anchor_on_its_last_row() {
        let mut layout = Layout::<()>::default();
        let blocks = [user("a"), user("b")];
        let revisions = [1, 2];
        let transcript = fixture(&blocks, revisions, ungrouped);
        layout.prepare(&transcript, 40, fold(), &mut |_, index, _| {
            lines(if index == 1 { 10 } else { 1 })
        });
        assert_eq!(layout.anchor_row(1, 8), 9);
        let revisions = [1, 3];
        let transcript = fixture(&blocks, revisions, ungrouped);
        layout.prepare(&transcript, 40, fold(), &mut |_, _, _| lines(1));
        assert_eq!(
            layout.anchor_row(1, 8),
            2,
            "the anchor cannot point past the shrunken block"
        );
    }

    #[test]
    fn the_visible_window_reads_only_cached_rows() {
        let mut layout = Layout::<()>::default();
        let blocks = [user("a"), user("b"), user("c")];
        let revisions = [1, 2, 3];
        let transcript = fixture(&blocks, revisions, ungrouped);
        layout.prepare(&transcript, 40, fold(), &mut |_, index, _| lines(index + 1));
        let window: Vec<String> = layout
            .visible(1, 2)
            .into_iter()
            .map(Line::to_string)
            .collect();
        assert_eq!(window, ["", "row 0"], "the separator row starts block 1");
        assert_eq!(layout.visible(5, 4).len(), 3, "clipped at the last row");
    }

    #[test]
    fn a_click_maps_to_the_block_row_it_landed_on() {
        let mut layout = Layout::<()>::default();
        let blocks = [user("a"), user("b")];
        let transcript = fixture(&blocks, [1, 2], ungrouped);
        layout.prepare(&transcript, 40, fold(), &mut |_, _, _| lines(2));
        layout.viewport = Viewport {
            top: 1,
            height: 4,
            width: 40,
            origin: (0, 10),
            scrollbar_x: 39,
        };
        assert_eq!(layout.hit(5, 10), Some((0, 1)));
        assert_eq!(layout.hit(5, 11), None, "the separator belongs to no row");
        assert_eq!(layout.hit(5, 12), Some((1, 0)), "the first row of block 1");
        assert_eq!(layout.hit(5, 13), Some((1, 1)));
        assert_eq!(layout.hit(5, 9), None, "above the window");
        assert_eq!(layout.hit(5, 14), None, "below the window");
    }

    #[test]
    fn empty_blocks_add_neither_rows_nor_separators_or_hit_targets() {
        let mut layout = Layout::<()>::default();
        let blocks = [
            user(""),
            user("one"),
            user(""),
            user(""),
            user("two"),
            user(""),
        ];
        let transcript = fixture(&blocks, 1..=6, ungrouped);
        layout.prepare(&transcript, 40, fold(), &mut |_, _, block| {
            let Block::User { text, .. } = block else {
                unreachable!()
            };
            (!text.is_empty())
                .then(|| Line::raw(text.clone()))
                .into_iter()
                .collect::<Vec<_>>()
        });
        let rows: Vec<_> = layout
            .visible(0, 20)
            .into_iter()
            .map(Line::to_string)
            .collect();
        assert_eq!(rows, ["one", "", "two"]);
        assert_eq!(layout.total_rows(), 3);
        layout.viewport = Viewport {
            top: 0,
            height: 4,
            width: 40,
            origin: (0, 10),
            scrollbar_x: 39,
        };
        assert_eq!(layout.hit(5, 10), Some((1, 0)));
        assert_eq!(layout.hit(5, 11), None);
        assert_eq!(layout.hit(5, 12), Some((4, 0)));
        assert_eq!(layout.hit(5, 13), None);
        for row in 0..3 {
            let (block, offset) = layout.anchor(row);
            assert_eq!(layout.anchor_row(block, offset), row);
        }
        assert!(layout.visible(3, 5).is_empty());
    }

    #[test]
    fn changing_visibility_reuses_the_neighbouring_body_chunks() {
        let mut layout = Layout::<()>::default();
        let mut blocks = [user(""), user("one"), user("two")];
        let mut revisions = [1, 2, 3];
        let mut rendered = Vec::new();
        let mut render = |_: &mut (), index, block: &Block| {
            rendered.push(index);
            let Block::User { text, .. } = block else {
                unreachable!()
            };
            (!text.is_empty())
                .then(|| Line::raw(text.clone()))
                .into_iter()
                .collect::<Vec<_>>()
        };
        let transcript = fixture(&blocks, revisions, ungrouped);
        layout.prepare(&transcript, 40, fold(), &mut render);
        let one = layout.cached[1].rows.chunks.last().unwrap().clone();
        let two = layout.cached[2].rows.chunks.last().unwrap().clone();
        for (revision, first, expected_height) in [(4, "new", 5), (5, "", 3)] {
            blocks[0] = user(first);
            revisions[0] = revision;
            let transcript = fixture(&blocks, revisions, ungrouped);
            layout.prepare(&transcript, 40, fold(), &mut render);
            assert_eq!(layout.total_rows(), expected_height);
            assert!(Arc::ptr_eq(
                &one,
                layout.cached[1].rows.chunks.last().unwrap()
            ));
            assert!(Arc::ptr_eq(
                &two,
                layout.cached[2].rows.chunks.last().unwrap()
            ));
        }
        assert_eq!(rendered, [0, 1, 2, 0, 0]);
    }

    #[test]
    fn stale_zero_height_blocks_are_settled_at_the_window_boundary() {
        let mut layout = Layout::<()>::default();
        let blocks = [card(None), card(None), user("tail")];
        let transcript = fixture(&blocks, [1, 2, 3], ungrouped);
        layout.prepare(&transcript, 40, fold(), &mut |_, index, _| {
            lines(usize::from(index == 2))
        });
        assert_eq!(layout.total_rows(), 1);
        let expanded = Fold {
            expanded: true,
            ..fold()
        };
        let mut rendered = Vec::new();
        let mut render = |_: &mut (), index, _: &Block| {
            rendered.push(index);
            lines(2)
        };
        layout.prepare(&transcript, 40, expanded, &mut render);
        while layout.settle(&transcript, 0, 10, &mut render) {}
        assert_eq!(rendered, [0, 1]);
        assert_eq!(layout.total_rows(), 7);

        let mut empty = Layout::<()>::default();
        empty.prepare(&transcript, 40, fold(), &mut |_, _, _| lines(0));
        assert_eq!(empty.total_rows(), 0);
        assert!(empty.visible(0, 10).is_empty());
        let mut render = |_: &mut (), _: usize, _: &Block| lines(2);
        empty.prepare(&transcript, 50, fold(), &mut render);
        while empty.settle(&transcript, 0, 10, &mut render) {}
        // Every visible block keeps a one-row separator above it.
        assert_eq!(empty.total_rows(), 8);
    }

    #[test]
    fn turn_end_keeps_one_gap_when_the_preceding_card_folds_away() {
        let mut layout = Layout::<()>::default();
        let blocks = [
            answer(""),
            card(None),
            Block::TurnEnd {
                turn_id: "00000000000000000001".parse().unwrap(),
                outcome: minicore_host_protocol::TurnOutcome::Completed,
                reason: None,
                fault_code: None,
                finished_at: None,
                duration: None,
                requests: 1,
                tool_rounds: 0,
                changes: None,
            },
            user("next"),
        ];
        let expanded = Fold {
            expanded: true,
            ..fold()
        };
        let mut render = |_: &mut (), _: usize, _: &Block| lines(1);
        let transcript = fixture(&blocks[..2], 1..=2, ungrouped);
        layout.prepare(&transcript, 40, expanded, &mut render);
        let transcript = fixture(&blocks, 1..=4, ungrouped);
        layout.prepare(&transcript, 40, expanded, &mut render);
        assert_eq!(layout.prefix, [0, 1, 3, 5, 7]);

        let mut render = |_: &mut (), i, _: &Block| lines(usize::from(i != 1));
        layout.prepare(&transcript, 40, fold(), &mut render);
        while layout.settle(&transcript, 0, 7, &mut render) {}
        assert_eq!(layout.prefix, [0, 1, 1, 3, 5]);
        assert_eq!(layout.anchor(1), (2, 0));
        layout.viewport = Viewport {
            top: layout.anchor_row(2, 0),
            height: 4,
            origin: (1, 10),
            width: 40,
            scrollbar_x: 41,
        };
        assert_eq!(layout.hit(5, 10), None);
        assert_eq!(layout.hit(5, 11), Some((2, 0)));
        assert_eq!(layout.hit(5, 12), None);
        assert_eq!(layout.hit(5, 13), Some((3, 0)));
    }

    #[test]
    fn every_visible_block_keeps_a_one_row_gap_from_the_block_above_it() {
        let mut layout = Layout::<()>::default();
        let blocks = [
            user("a"),
            card(None),
            card(None),
            card(Some(true)),
            user("b"),
        ];
        let transcript = fixture(&blocks, [1, 2, 3, 4, 5], ungrouped);
        layout.prepare(&transcript, 40, fold(), &mut |_, _, _| lines(1));
        let window: Vec<String> = layout
            .visible(0, layout.total_rows())
            .iter()
            .map(|line| line.to_string())
            .collect();
        assert_eq!(
            window,
            ["row 0", "", "row 0", "", "row 0", "", "row 0", "", "row 0"]
        );
    }

    #[test]
    fn settling_a_batch_matches_fresh_layout_when_zero_height_blocks_change() {
        let blocks = (0..400).map(|_| user("body")).collect::<Vec<_>>();
        let mut layout = Layout::<()>::default();
        let transcript = fixture(&blocks, 0..400, ungrouped);
        layout.prepare(&transcript, 80, fold(), &mut |_, i, _| lines(i % 4));
        let mut render = |_: &mut (), i, _: &Block| lines((i + 1) % 3);
        layout.prepare(&transcript, 40, fold(), &mut render);
        while layout.settle(&transcript, 0, 1000, &mut render) {}
        let mut fresh = Layout::<()>::default();
        fresh.prepare(&transcript, 40, fold(), &mut render);
        assert_eq!(layout.prefix, fresh.prefix);
        assert_eq!(layout.visible(0, 1000), fresh.visible(0, 1000));
        for row in 0..layout.total_rows() {
            let (block, offset) = layout.anchor(row);
            assert_eq!(layout.anchor_row(block, offset), row);
        }
    }

    #[test]
    fn renderer_state_is_reset_with_the_cache() {
        let mut layout = Layout::<usize>::default();
        let blocks = [user("a")];
        let revisions = [1];
        let transcript = fixture(&blocks, revisions, ungrouped);
        layout.prepare(&transcript, 40, fold(), &mut |state, _, _| {
            *state += 1;
            lines(1)
        });
        assert_eq!(layout.state, 1);
        layout.prepare(&transcript, 40, fold(), &mut |state, _, _| {
            *state += 1;
            lines(1)
        });
        assert_eq!(layout.state, 1, "an unchanged block is not re-rendered");
        let mut render = |state: &mut usize, _: usize, _: &Block| {
            *state += 1;
            lines(1)
        };
        layout.prepare(&transcript, 44, fold(), &mut render);
        layout.settle(&transcript, 0, 10, &mut render);
        assert_eq!(layout.state, 2);
    }
}
