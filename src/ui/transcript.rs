//! The transcript pane: block rendering through the layout cache, scroll
//! resolution, the welcome header and the overlays drawn over the rows: drag
//! highlight, jump label and scrollbar. A frame touches only the
//! visible rows.

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::blocks;
use super::markdown::StreamRenderer;
use super::theme::Styles;
use crate::app::scrollbar::{JUMP_LABEL, jump_label, thumb};
use crate::app::selection;
use crate::app::{App, Overlay, Scroll, find};
use crate::transcript::layout::{Fold, Layout, Rows, Viewport};
use crate::transcript::{Block, Grouping, RequestKey, StepKind, Transcript};

/// Streaming markdown renderers of live assistant blocks, by request. Each
/// caches its stable prefix, so a delta re-parses only the tail.
#[derive(Default)]
pub struct RenderState {
    streams: HashMap<RequestKey, Stream>,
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
    fn prepare(&mut self, key: (u16, Styles), blocks: &[Block]) {
        if self.key != Some(key) {
            self.key = Some(key);
            self.streams.clear();
        }
        // Live blocks sit at the end, so a match is found after a few steps.
        self.streams.retain(|key, _| {
            blocks.iter().rev().any(|block| {
                matches!(block, Block::Assistant { key: live, streaming: true, .. } if live == key)
            })
        });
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
            _ => return blocks::render_with(block, grouping, styles, width, fold).into(),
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
            return blocks::render_with(block, grouping, styles, width, fold).into();
        };
        if (inner as usize) < blocks::MIN_WIDTH || *partial {
            return blocks::render_with(block, grouping, styles, width, fold).into();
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
                let head = blocks::thinking_rows(
                    thinking.iter().flat_map(|chunk| chunk.iter()),
                    thinking.iter().map(|chunk| chunk.len()).sum(),
                    false,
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
        for chunk in reply {
            rows.push(chunk.clone());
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

/// `path` with the home directory written `~`.
pub fn home_relative(path: &Path) -> PathBuf {
    let home = crate::config::home_dir();
    match home
        .as_deref()
        .and_then(|home| path.strip_prefix(home).ok())
    {
        Some(rest) => Path::new("~").join(rest),
        None => path.to_path_buf(),
    }
}

/// The transcript's content band: symmetrically inset by 1 column on the left
/// and 1 column on the right (matching `ui::gutter` for Composer, Sheets and
/// Footer), leaving the rightmost screen column to the scrollbar.
pub fn inner(area: Rect) -> Rect {
    super::gutter(area)
}

/// Draws the transcript into `area` and records the drawn rows for copy.
pub fn draw(frame: &mut Frame, full_area: Rect, app: &mut App, styles: Styles) {
    let area = inner(full_area);
    let scrollbar_x = full_area.right().saturating_sub(1);
    let workspace = match app.resident.current() {
        Some(session) => session
            .info
            .config
            .workspace
            .as_ref()
            .map(|workspace| Path::new(&workspace.path)),
        None => app.nav.launch_workspace.as_deref(),
    };
    let earlier = app.resident.current().and_then(|session| {
        if session.loading_older {
            Some(super::rails::chrome(super::rails::indent(
                Line::styled("↑ Loading earlier history…", styles.meta()),
                blocks::INSET,
            )))
        } else {
            let hidden = session.hidden_items();
            (hidden > 0).then(|| {
                super::rails::chrome(super::rails::indent(
                    Line::styled(
                        format!("↑ {hidden} earlier items · scroll up or press Home to load"),
                        styles.meta(),
                    ),
                    blocks::INSET,
                ))
            })
        }
    });
    let welcome = || {
        let mut lines = header(styles, area.width, workspace);
        if let Some(row) = &earlier {
            lines.push(row.clone());
            lines.push(super::rails::chrome(Line::default()));
        }
        lines
    };
    let Some(session) = app.resident.current() else {
        // A draft shows the header; only waiting gets a line under it.
        let status = if !app.feedback.ready {
            Some("Starting MiniCore Host…")
        } else if app.creating_session() {
            Some("Creating the session…")
        } else if app.nav.loading_session {
            Some("Opening the session…")
        } else {
            None
        };
        let mut lines = welcome();
        if let Some(status) = status {
            lines.push(Line::styled(format!(" {status}"), styles.dim()));
        }
        frame.render_widget(Paragraph::new(lines), area);
        return;
    };
    let scrollbar = app.scrollbar_glyph(app.view.scrollbar_grab.is_some());
    let find = match &app.overlay {
        Overlay::Find { query, .. } => Some(query.as_str()),
        _ => None,
    };
    Pane {
        transcript: &session.transcript,
        layout: &mut app.view.layout,
        scroll: &mut app.view.scroll,
        selection: &mut app.view.selection,
        held: app.view.held,
        fold: Fold {
            expanded: app.view.tools_expanded,
            groups_expanded: app.view.groups_expanded,
            show_reasoning: app.view.show_reasoning,
        },
        elapsed: app.feedback.started.elapsed(),
    }
    .draw(
        frame,
        area,
        styles,
        PaneChrome {
            welcome: Some(&welcome),
            find,
            scrollbar,
            scrollbar_x,
        },
    );
}

/// Draws the foreground `Ctrl+E` transcript inside the `/sessions` right detail
/// pane (already inside `ui::gutter`), omitting the redundant welcome card
/// below the 4-row detail header while keeping Find highlights, fold state,
/// selection, and scrollbar identical to `Ctrl+E`.
pub fn draw_in_pane(
    frame: &mut Frame,
    mut area: Rect,
    app: &mut App,
    styles: Styles,
    empty_label: &str,
) {
    if area.is_empty() {
        return;
    }
    let Some(session) = app.resident.current() else {
        let status = if !app.feedback.ready {
            "Starting MiniCore Host…"
        } else if app.creating_session() {
            "Creating the session…"
        } else if app.nav.loading_session {
            "Loading conversation…"
        } else {
            empty_label
        };
        frame.buffer_mut().set_line(
            area.x,
            area.y,
            &super::chrome::styled(status, styles.dim()),
            area.width,
        );
        return;
    };
    let earlier = if session.loading_older {
        Some("↑ Loading earlier history…".to_owned())
    } else {
        let hidden = session.hidden_items();
        (hidden > 0).then(|| format!("↑ {hidden} earlier items · scroll up or press Home to load"))
    };
    if let Some(note) = earlier
        && area.height > 1
    {
        frame.buffer_mut().set_line(
            area.x,
            area.y,
            &super::chrome::styled(&note, styles.meta()),
            area.width,
        );
        area.y += 1;
        area.height -= 1;
    }
    if session.transcript.blocks().is_empty() {
        app.view.layout.clear();
        frame.buffer_mut().set_line(
            area.x,
            area.y,
            &super::chrome::styled(empty_label, styles.dim()),
            area.width,
        );
        return;
    }
    let scrollbar_x = area.right().saturating_sub(1);
    let scrollbar = app.scrollbar_glyph(app.view.scrollbar_grab.is_some());
    let find = match &app.overlay {
        Overlay::Find { query, .. } => Some(query.as_str()),
        _ => None,
    };
    Pane {
        transcript: &session.transcript,
        layout: &mut app.view.layout,
        scroll: &mut app.view.scroll,
        selection: &mut app.view.selection,
        held: app.view.held,
        fold: Fold {
            expanded: app.view.tools_expanded,
            groups_expanded: app.view.groups_expanded,
            show_reasoning: app.view.show_reasoning,
        },
        elapsed: app.feedback.started.elapsed(),
    }
    .draw(
        frame,
        area,
        styles,
        PaneChrome {
            welcome: None,
            find,
            scrollbar,
            scrollbar_x,
        },
    );
}

struct PaneChrome<'a> {
    welcome: Option<&'a dyn Fn() -> Vec<Line<'static>>>,
    find: Option<&'a str>,
    scrollbar: Option<&'a str>,
    scrollbar_x: u16,
}

pub(super) struct Pane<'a> {
    pub transcript: &'a Transcript,
    pub layout: &'a mut Layout<RenderState>,
    pub scroll: &'a mut Scroll,
    pub selection: &'a mut Option<selection::Drag>,
    pub held: bool,
    pub fold: Fold,
    pub elapsed: std::time::Duration,
}

impl Pane<'_> {
    /// A child conversation has no welcome header or Find highlights; its
    /// scrollbar follows the same visibility and grab-thickening contract as
    /// the main transcript and resizing clears its screen-cell selection.
    pub(super) fn draw_embedded(
        self,
        frame: &mut Frame,
        area: Rect,
        styles: Styles,
        scrollbar: Option<&str>,
    ) {
        if !area.is_empty() {
            let scrollbar_x = area.right().saturating_sub(1);
            self.draw(
                frame,
                area,
                styles,
                PaneChrome {
                    welcome: None,
                    find: None,
                    scrollbar,
                    scrollbar_x,
                },
            );
        }
    }

    fn draw(self, frame: &mut Frame, area: Rect, styles: Styles, chrome: PaneChrome<'_>) {
        let Self {
            transcript,
            layout,
            scroll,
            selection,
            held,
            fold,
            elapsed,
        } = self;
        let PaneChrome {
            welcome,
            find,
            scrollbar,
            scrollbar_x,
        } = chrome;
        let width = area.width.max(blocks::INSET as u16 + 1);
        let key = (width, fold, styles);
        let blocks = transcript.blocks();
        layout.state.prepare((width, styles), blocks);
        if welcome.is_none() {
            layout.state.header_rows = 0;
        }
        // The header rides in front of block 0, so it scrolls and anchors with the
        // transcript without being a block.
        let mut render = |state: &mut RenderState, index: usize, block: &Block| {
            let mut rows = if transcript.absorbed(index) {
                Rows::default()
            } else {
                state.render(block, transcript.grouping(index), key)
            };
            if index == 0
                && let Some(welcome) = welcome
            {
                let header = welcome();
                state.header_rows = header.len();
                rows.prepend(header);
            }
            rows
        };
        layout.prepare(
            blocks,
            transcript.revisions(),
            |index| !matches!(transcript.grouping(index), Grouping::None),
            width,
            fold,
            &mut render,
        );
        let height = area.height as usize;
        // The dock grows and shrinks under an anchored view; its bottom row stays
        // put, so the tail the user is reading is never covered.
        let drawn = layout.viewport.height;
        if let Scroll::Anchor { block, offset } = *scroll
            && drawn > 0
            && drawn != height
        {
            let bottom = (layout.anchor_row(block, offset) + drawn).min(layout.total_rows());
            let (block, offset) = layout.anchor(bottom.saturating_sub(height));
            *scroll = Scroll::Anchor { block, offset };
        }
        let current_scroll = *scroll;
        let resolve = |layout: &Layout<RenderState>| {
            let max_top = layout.total_rows().saturating_sub(height);
            match current_scroll {
                Scroll::Follow => max_top,
                // A fold keeps the row it was clicked at, even if the shorter
                // transcript then leaves blank rows below; scrolling ends that.
                Scroll::Anchor { block, offset } if held => layout
                    .anchor_row(block, offset)
                    .min(layout.total_rows().saturating_sub(1)),
                // An anchor is resolved against the current layout, so content
                // growing below it does not move the view; shrinking cannot blank it.
                Scroll::Anchor { block, offset } => layout.anchor_row(block, offset).min(max_top),
            }
        };
        let mut top = resolve(layout);
        while layout.settle(blocks, top, height, &mut render) {
            top = resolve(layout);
        }
        let total = layout.total_rows();
        // An anchor a shrink pushed to the end follows again, as in `scroll_to`.
        if matches!(*scroll, Scroll::Anchor { .. }) && !held && top == total.saturating_sub(height)
        {
            *scroll = Scroll::Follow;
        }
        // Selections are anchored to logical document rows, so vertical
        // scrolling preserves them. Only a width/origin change invalidates
        // wrapped line positions.
        if area.width != layout.viewport.width || area.x != layout.viewport.origin.0 {
            *selection = None;
        }
        layout.viewport = Viewport {
            top,
            height,
            width: area.width,
            origin: (area.x, area.y),
            scrollbar_x,
        };
        let mut rows: Vec<Cow<Line>> = if blocks.is_empty()
            && let Some(welcome) = welcome
        {
            let header = welcome();
            layout.state.header_rows = header.len();
            header.into_iter().map(Cow::Owned).collect()
        } else {
            layout
                .visible(top, height)
                .into_iter()
                .map(Cow::Borrowed)
                .collect()
        };
        if !blocks.is_empty() {
            animate_live_steps(&mut rows, transcript, layout, fold, styles, elapsed);
        }
        highlight_selection(&mut rows, top, area.width, *selection);
        if let Some(query) = find {
            let style = styles.amber().add_modifier(Modifier::REVERSED);
            for row in &mut rows {
                if let Some(marked) = find::mark(row, query, style) {
                    *row = Cow::Owned(marked);
                }
            }
        }
        let buffer = frame.buffer_mut();
        for (y, row) in (area.y..area.bottom()).zip(&rows) {
            let area = Rect {
                y,
                height: 1,
                ..area
            };
            super::put_line(buffer, area, row);
        }
        if top + height < total && area.height > 0 {
            draw_jump_label(buffer, area, styles);
        }
        if let Some(glyph) = scrollbar
            && scrollbar_x < buffer.area.right()
            && let Some((start, len)) = thumb(height, total, top)
        {
            for row in 0..height {
                let cell = &mut buffer[(scrollbar_x, area.y + row as u16)];
                match (start..start + len).contains(&row) {
                    true => cell.set_symbol(glyph).set_style(styles.text()),
                    false => cell.set_symbol("│").set_style(styles.faint()),
                };
            }
        }
    }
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
                (
                    _,
                    Some(Block::Assistant {
                        text,
                        streaming: true,
                        ..
                    }),
                ) => text.trim().is_empty(),
                _ => false,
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

fn draw_jump_label(buffer: &mut Buffer, area: Rect, styles: Styles) {
    // Clear the bottom row so the centered pill never sits over half a content row.
    let bar = Rect {
        y: area.bottom() - 1,
        height: 1,
        ..area
    };
    buffer.set_style(bar, Style::reset());
    for x in bar.left()..bar.right() {
        buffer[(x, bar.y)].set_symbol(" ");
    }
    let cells = jump_label(area.width);
    let pill = if styles.composer().bg.is_none() {
        Style::new().add_modifier(Modifier::REVERSED)
    } else {
        styles.composer()
    };
    let label_rect = Rect {
        x: area.x + cells.start,
        y: area.bottom() - 1,
        width: cells.len() as u16,
        height: 1,
    };
    buffer.set_style(label_rect, pill);
    let line = if let Some((lead, rest)) = JUMP_LABEL.split_once("Jump")
        && let Some((body, tail)) = rest.split_once(" · ")
    {
        Line::from(vec![
            Span::styled(lead, pill.patch(styles.accent())),
            Span::styled(format!("Jump{body}"), pill.patch(styles.text())),
            Span::styled(format!(" · {tail}"), pill.patch(styles.meta())),
        ])
    } else {
        Line::styled(JUMP_LABEL, pill.patch(styles.text()))
    };
    super::put_line(buffer, label_rect, &line);
}

/// The welcome card: name, version and current workspace.
/// Sits flush with Column 0 (`╭`) so its inner text (`│ `) aligns on Column 2.
fn header(styles: Styles, width: u16, workspace: Option<&Path>) -> Vec<Line<'static>> {
    let card = (width as usize).saturating_sub(1).min(76);
    if card < 20 {
        return vec![Line::styled("minicore-tui", styles.title())]
            .into_iter()
            .map(super::rails::chrome)
            .collect();
    }
    let border = styles.faint();
    let inside = card - 4;
    let title = format!(" minicore-tui {} ", env!("CARGO_PKG_VERSION"));
    let top = format!(
        "╭─{title}{}╮",
        "─".repeat(card.saturating_sub(3 + crate::wrap::width(&title)))
    );
    let body = |text: String, style: Style| {
        let text = crate::wrap::truncate(&text, inside);
        let pad = inside - crate::wrap::width(&text);
        Line::from(vec![
            Span::styled("│ ", border),
            Span::styled(text, style),
            Span::styled(format!("{} │", " ".repeat(pad)), border),
        ])
    };
    let place = workspace.map_or_else(
        || "No workspace".to_owned(),
        |path| home_relative(path).display().to_string(),
    );
    vec![
        Line::default(),
        Line::styled(top, border),
        body(place, styles.text()),
        body(
            "f1 keys and commands · / commands · @ files".to_owned(),
            styles.meta(),
        ),
        Line::styled(format!("╰{}╯", "─".repeat(card.saturating_sub(2))), border),
        Line::default(),
    ]
    .into_iter()
    .map(super::rails::chrome)
    .collect()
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

#[cfg(test)]
mod tests {
    use super::*;
    use minicore_host_core::HistoryRecordData;
    use ratatui::style::Color;
    use serde_json::json;

    use crate::transcript::Transcript;
    use crate::ui::theme::Palette;

    fn reversed(style: Style) -> bool {
        style.add_modifier.contains(Modifier::REVERSED)
    }

    fn text(line: &Line<'_>) -> String {
        line.spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect()
    }

    fn assistant(index: u64, text: &str, reasoning: &str, streaming: bool) -> Block {
        Block::Assistant {
            key: RequestKey::response("00000000000000000001".parse().unwrap(), index),
            reasoning: reasoning.into(),
            text: text.into(),
            streaming,
            partial: false,
            expanded: None,
        }
    }

    fn tool_history() -> Vec<HistoryRecordData> {
        let mut records = Vec::new();
        for (index, name) in ["alpha", "beta", "gamma"].into_iter().enumerate() {
            let mut content = vec![json!({"type":"tool_call","data":{
                "tool_call_id":name,"name":name,"arguments":{},"call_index":0
            }})];
            if index == 2 {
                content.insert(
                    0,
                    json!({"type":"reasoning","data":{
                        "text":"First step\nSecond step\nThird step\nLast step"
                    }}),
                );
            }
            let common = json!({
                "recorded_at":"2026-11-15T10:00:00Z",
                "turn_id":"00000000000000000001","response_index":index
            });
            for (position, item) in [
                (
                    index * 2,
                    json!({"kind":"assistant","response":{
                        "content":content,"finish_reason":"tool_calls","usage":{}
                    }}),
                ),
                (
                    index * 2 + 1,
                    json!({"kind":"tool_result","tool_call_id":name,
                        "name":name,"result":{"outcome":"success","output":{
                            "content":format!("{name}-before\n\n\n{name}-after")
                        }}
                    }),
                ),
            ] {
                let mut record = common.clone();
                record["position"] = json!(position);
                record
                    .as_object_mut()
                    .unwrap()
                    .extend(item.as_object().unwrap().clone());
                records.push(serde_json::from_value(record).unwrap());
            }
        }
        records
    }

    fn prepare_layout(
        layout: &mut Layout<RenderState>,
        transcript: &Transcript,
        width: u16,
        fold: Fold,
    ) -> Vec<Line<'static>> {
        let styles = Styles::of(Palette::dark());
        let blocks = transcript.blocks();
        layout.state.prepare((width, styles), blocks);
        let mut render = |state: &mut RenderState, index: usize, block: &Block| {
            state.render(block, transcript.grouping(index), (width, fold, styles))
        };
        layout.prepare(
            blocks,
            transcript.revisions(),
            |index| !matches!(transcript.grouping(index), Grouping::None),
            width,
            fold,
            &mut render,
        );
        while layout.settle(blocks, 0, 1000, &mut render) {}
        layout.viewport = Viewport {
            top: 0,
            height: layout.total_rows(),
            width,
            origin: (0, 0),
            scrollbar_x: width.saturating_sub(1),
        };
        layout
            .visible(0, layout.total_rows())
            .into_iter()
            .cloned()
            .collect()
    }

    #[test]
    fn empty_assistants_stay_invisible_at_narrow_and_normal_widths() {
        let styles = Styles::of(Palette::dark());
        for width in (0..=10).chain([60]) {
            for blank in ["", " \n\t"] {
                for streaming in [true, false] {
                    let block = assistant(0, blank, blank, streaming);
                    let mut state = RenderState::default();
                    let rows =
                        state.render(&block, &Grouping::None, (width, Fold::default(), styles));
                    assert_eq!(
                        rows.iter_from(0).count(),
                        0,
                        "width {width}, streaming {streaming}"
                    );
                }
            }
            let mut partial = assistant(0, "", "", false);
            if let Block::Assistant { partial, .. } = &mut partial {
                *partial = true;
            }
            assert!(!blocks::render(&partial, styles, width, Fold::default()).is_empty());
        }
    }

    #[test]
    fn native_tool_only_responses_keep_one_gap_during_streaming_and_history_reload() {
        let records = tool_history();
        for width in [24, 72] {
            for (expanded, show_reasoning) in
                [(false, true), (true, true), (false, false), (true, false)]
            {
                let fold = Fold {
                    expanded,
                    groups_expanded: expanded,
                    show_reasoning,
                };
                let canonical = Transcript::from_history(&records);
                let mut live = Transcript::default();
                for block in canonical.blocks() {
                    let mut block = block.clone();
                    if let Block::Assistant { streaming, .. } = &mut block {
                        *streaming = true;
                    }
                    live.push(block);
                }
                // The app folds a live run as it goes.
                live.regroup(&"00000000000000000001".parse().unwrap());
                let mut layout = Layout::<RenderState>::default();
                let streamed = prepare_layout(&mut layout, &live, width, fold);
                live.install_history_records(&records);
                let finalized = prepare_layout(&mut layout, &live, width, fold);
                assert_eq!(streamed, finalized, "width {width}, fold {fold:?}");
                let mut reloaded = Transcript::from_history(&records);
                let mut reload_layout = Layout::<RenderState>::default();
                assert_eq!(
                    finalized,
                    prepare_layout(&mut reload_layout, &reloaded, width, fold)
                );
                for index in 0..3 {
                    let key = RequestKey::response("00000000000000000001".parse().unwrap(), index);
                    assert!(live.has_canonical_response(&key));
                    assert!(reloaded.has_canonical_response(&key));
                }
                assert_eq!(live.len(), 6, "empty canonical identities remain installed");

                let mut next = 0;
                for (index, block) in live.blocks().iter().enumerate() {
                    let body = blocks::render_with(
                        block,
                        live.grouping(index),
                        Styles::of(Palette::dark()),
                        width,
                        fold,
                    );
                    if body.is_empty() {
                        continue;
                    }
                    if next > 0 {
                        assert_eq!(
                            finalized[next].to_string(),
                            "",
                            "one separator before block {index}"
                        );
                        assert_eq!(layout.hit(2, next as u16), None);
                        next += 1;
                    }
                    assert_eq!(&finalized[next..next + body.len()], body.as_slice());
                    for offset in 0..body.len() {
                        assert_eq!(layout.hit(2, (next + offset) as u16), Some((index, offset)));
                        let (anchor, row) = layout.anchor(next + offset);
                        assert_eq!(layout.anchor_row(anchor, row), next + offset);
                    }
                    next += body.len();
                }
                assert_eq!(next, finalized.len(), "no trailing separator");
                let copied = selection::text(
                    |row| {
                        layout.doc_line(row).map(|line| {
                            (line.to_string(), super::super::rails::content_cells(line))
                        })
                    },
                    layout.viewport.width,
                    selection::Drag {
                        from: selection::Point { col: 0, row: 0 },
                        to: selection::Point {
                            col: width - 1,
                            row: next - 1,
                        },
                    },
                );
                // A closed run shows only its newest step.
                assert_eq!(
                    copied.contains("alpha") && copied.contains("beta"),
                    expanded,
                    "{copied:?}"
                );
                assert!(copied.contains("gamma"), "{copied:?}");
                assert!(
                    !copied.contains('▎')
                        && !copied.contains("Thinking...")
                        && !copied.contains("to expand")
                );
                assert_eq!(
                    copied.contains("Last step"),
                    show_reasoning && expanded,
                    "{fold:?} {width}: {copied:?}"
                );

                let rendered = reload_layout.stats.blocks_rendered;
                reloaded.install_history_records(&records);
                assert_eq!(
                    prepare_layout(&mut reload_layout, &reloaded, width, fold),
                    finalized
                );
                assert_eq!(
                    reload_layout.stats.blocks_rendered, rendered,
                    "unchanged history reuses rows"
                );
            }
        }
    }

    #[test]
    fn layout_preserves_blank_lines_inside_tool_output_and_fenced_code() {
        let mut transcript = Transcript::from_history(&tool_history());
        transcript.push(assistant(3, "", "", false));
        transcript.push(assistant(
            4,
            "```text\ncode-before\n\n\ncode-after\n```",
            "",
            false,
        ));
        let rows = prepare_layout(
            &mut Layout::default(),
            &transcript,
            72,
            Fold {
                expanded: true,
                groups_expanded: true,
                show_reasoning: true,
            },
        );
        for name in ["alpha", "code"] {
            let before = rows
                .iter()
                .position(|line| line.to_string().contains(&format!("{name}-before")))
                .unwrap();
            let after = rows
                .iter()
                .position(|line| line.to_string().contains(&format!("{name}-after")))
                .unwrap();
            assert_eq!(after - before, 3, "two content blank lines in {name}");
        }
    }

    #[test]
    fn a_stream_follows_its_request_when_the_blocks_around_it_move() {
        use crate::ui::theme::Palette;
        let live = |request_index, text: &str| Block::Assistant {
            key: RequestKey::response("00000000000000000001".parse().unwrap(), request_index),
            reasoning: String::new(),
            text: text.into(),
            streaming: true,
            partial: false,
            expanded: None,
        };
        let fold = Fold {
            expanded: false,
            groups_expanded: false,
            show_reasoning: true,
        };
        let key = (60, fold, Styles::of(Palette::dark()));
        let first = live(0, "one\n\ntwo is long enough to leave a prefix\n\nthree");
        let second = live(1, "beta");
        let mut state = RenderState::default();
        state.prepare((key.0, key.2), &[first.clone(), second.clone()]);
        state.render(&first, &Grouping::None, key);
        state.render(&second, &Grouping::None, key);
        state.prepare((key.0, key.2), std::slice::from_ref(&second));
        let rendered = state.render(&second, &Grouping::None, key);
        let rows: Vec<String> = rendered.iter_from(0).map(Line::to_string).collect();
        let want: Vec<String> = blocks::render(&second, key.2, 60, fold)
            .iter()
            .map(Line::to_string)
            .collect();
        assert_eq!(rows, want);
    }

    #[test]
    fn folding_keeps_streamed_markdown_and_matches_a_full_render() {
        use std::sync::Arc;

        use crate::ui::theme::Palette;

        let request = RequestKey::response("00000000000000000001".parse().unwrap(), 0);
        let block = Block::Assistant {
            key: request.clone(),
            reasoning: "# Plan\n\nFirst step\nSecond step\nThird step\nFourth step".into(),
            text: "Stable **paragraph**.\n\nA changing tail.".into(),
            streaming: true,
            partial: false,
            expanded: None,
        };
        let styles = Styles::of(Palette::dark());
        for shape in 0..3 {
            let mut transcript = Transcript::default();
            if shape == 2 {
                transcript.push(Transcript::from_history(&tool_history()).blocks()[1].clone());
            }
            transcript.push(block.clone());
            let index = transcript.len() - 1;
            if shape != 0 {
                transcript.regroup(request.turn_id().unwrap());
            }
            let block = &transcript.blocks()[index];
            let grouping = transcript.grouping(index);
            for width in [8, 24, 60] {
                let mut state = RenderState::default();
                state.prepare((width, styles), transcript.blocks());
                // The first delta can turn an ungrouped response into a member.
                state.render(block, &Grouping::None, (width, Fold::default(), styles));
                let (mut reply_prefix, mut reasoning_prefix) = (None, None);
                for (expanded, show_reasoning) in [
                    (true, false),
                    (true, true),
                    (false, true),
                    (false, false),
                    (true, false),
                    (true, true),
                ] {
                    let fold = Fold {
                        expanded,
                        groups_expanded: expanded,
                        show_reasoning,
                    };
                    let rendered = state.render(block, grouping, (width, fold, styles));
                    let expected = blocks::render_with(block, grouping, styles, width, fold);
                    assert_eq!(
                        rendered.iter_from(0).collect::<Vec<_>>(),
                        expected.iter().collect::<Vec<_>>(),
                        "shape {shape}, width {width}, fold {fold:?}"
                    );
                    let stream = state.streams.get_mut(&request).expect("seeded stream");
                    let reply = &stream.text.rows(&styles)[0];
                    assert!(Arc::ptr_eq(
                        reply_prefix.get_or_insert_with(|| reply.clone()),
                        reply
                    ));
                    let reasoning = stream.reasoning.rows(&styles).first();
                    if let Some(prefix) = &reasoning_prefix {
                        assert!(reasoning.is_some_and(|chunk| Arc::ptr_eq(prefix, chunk)));
                    } else if show_reasoning && (shape == 0 || expanded && width >= 24) {
                        reasoning_prefix =
                            Some(reasoning.expect("visible streamed reasoning").clone());
                    } else {
                        // Hidden reasoning and the narrow grouped fallback do
                        // not warm a stream's reasoning cache.
                        assert!(reasoning.is_none());
                    }
                }
            }
        }
    }

    #[test]
    fn hidden_reasoning_skips_layout_and_expanded_chunks_survive_tail_updates() {
        let key = RequestKey::response("00000000000000000001".parse().unwrap(), 0);
        let mut block = Block::Assistant {
            key: key.clone(),
            reasoning: "# Plan\n\nStable **reasoning**.\n\nNext step.".into(),
            text: String::new(),
            streaming: true,
            partial: false,
            expanded: None,
        };
        let styles = Styles::of(crate::ui::theme::Palette::dark());
        let mut state = RenderState::default();
        let mut fold = Fold {
            expanded: true,
            groups_expanded: true,
            show_reasoning: false,
        };
        let hidden = state.render(&block, &Grouping::None, (60, fold, styles));
        assert!(
            hidden
                .iter_from(0)
                .any(|line| line.to_string().contains("Thinking..."))
        );
        assert!(
            state
                .streams
                .get_mut(&key)
                .unwrap()
                .reasoning
                .rows(&styles)
                .is_empty()
        );
        fold.show_reasoning = true;
        state.render(&block, &Grouping::None, (60, fold, styles));
        let first = state.streams[&key].thinking[0].1.clone();
        if let Block::Assistant { reasoning, .. } = &mut block {
            reasoning.push_str(" More details.");
        }
        let actual = state.render(&block, &Grouping::None, (60, fold, styles));
        assert!(Arc::ptr_eq(&first, &state.streams[&key].thinking[0].1));
        let expected = blocks::render(&block, styles, 60, fold);
        assert_eq!(
            actual.iter_from(0).collect::<Vec<_>>(),
            expected.iter().collect::<Vec<_>>()
        );
    }

    #[test]
    fn a_selection_keeps_the_row_text_and_styles_only_its_cells() {
        let line = Line::from(vec![
            Span::raw("abcd"),
            Span::styled("efgh", Style::default().fg(Color::Red)),
        ]);
        let marked = highlight(&line, 2, 6);
        let parts: Vec<(&str, bool)> = marked
            .spans
            .iter()
            .map(|span| (span.content.as_ref(), reversed(span.style)))
            .collect();
        assert_eq!(text(&marked), "abcdefgh");
        assert_eq!(
            parts,
            vec![("ab", false), ("cd", true), ("ef", true), ("gh", false),],
            "only the dragged cells are reversed"
        );
        assert_eq!(
            marked.spans[2].style.fg,
            Some(Color::Red),
            "a selected span keeps its colours"
        );
        assert_eq!(marked.spans[3].style.fg, Some(Color::Red));
    }

    #[test]
    fn a_selection_over_a_whole_row_styles_it_without_splitting() {
        let line = Line::raw("row");
        let marked = highlight(&line, 0, 3);
        assert_eq!(marked.spans.len(), 1);
        assert_eq!(marked.spans[0].content, "row");
        assert!(reversed(marked.spans[0].style));
    }

    #[test]
    fn a_selection_never_splits_a_wide_character() {
        let line = Line::raw("日本");
        let marked = highlight(&line, 0, 2);
        assert_eq!(text(&marked), "日本");
        assert_eq!(marked.spans[0].content, "日");
        assert!(reversed(marked.spans[0].style));
        assert!(!reversed(marked.spans[1].style));
    }

    #[test]
    fn the_gutter_is_one_column_when_there_is_room() {
        assert_eq!(inner(Rect::new(0, 2, 80, 10)), Rect::new(1, 2, 78, 10));
        assert_eq!(inner(Rect::new(0, 2, 19, 10)), Rect::new(1, 2, 18, 10));
        assert_eq!(inner(Rect::new(0, 0, 0, 10)).width, 0);
    }
}
