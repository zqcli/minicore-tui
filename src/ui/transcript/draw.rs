//! Viewport layout, scrolling, jump-label overlay, and pane drawing.

use std::borrow::Cow;
use std::path::Path;

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::{RenderState, animate_live_steps, highlight_selection, inner, welcome};
use crate::app::scrollbar::{JUMP_LABEL, jump_label, thumb};
use crate::app::selection;
use crate::app::{App, Overlay, Scroll, find};
use crate::transcript::layout::{Fold, Layout, Rows, Viewport};
use crate::transcript::{Block, Transcript};
use crate::ui::blocks;
use crate::ui::theme::Styles;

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
            Some(crate::ui::rails::chrome(crate::ui::rails::indent(
                Line::styled("↑ Loading earlier history…", styles.meta()),
                blocks::INSET,
            )))
        } else {
            let hidden = session.hidden_items();
            (hidden > 0).then(|| {
                crate::ui::rails::chrome(crate::ui::rails::indent(
                    Line::styled(
                        format!("↑ {hidden} earlier items · scroll up or press Home to load"),
                        styles.meta(),
                    ),
                    blocks::INSET,
                ))
            })
        }
    });
    let welcome = || match &earlier {
        Some(row) => vec![row.clone(), crate::ui::rails::chrome(Line::default())],
        None => welcome::header(styles, area.width, workspace),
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
            find: current_match(&app.overlay),
            scrollbar,
            scrollbar_x,
        },
    );
}

/// Draws the foreground `Ctrl+E` transcript inside the `/sessions` right detail
/// pane (already inside `ui::gutter`), omitting the redundant banner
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
            &crate::ui::chrome::styled(status, styles.dim()),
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
            &crate::ui::chrome::styled(&note, styles.meta()),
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
            &crate::ui::chrome::styled(empty_label, styles.dim()),
            area.width,
        );
        return;
    }
    let scrollbar_x = area.right().saturating_sub(1);
    let scrollbar = app.scrollbar_glyph(app.view.scrollbar_grab.is_some());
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
            find: current_match(&app.overlay),
            scrollbar,
            scrollbar_x,
        },
    );
}

fn current_match(overlay: &Overlay) -> Option<&find::FindMatch> {
    match overlay {
        Overlay::Find {
            matches, current, ..
        } => matches.get(*current),
        _ => None,
    }
}

struct PaneChrome<'a> {
    welcome: Option<&'a dyn Fn() -> Vec<Line<'static>>>,
    find: Option<&'a find::FindMatch>,
    scrollbar: Option<&'a str>,
    scrollbar_x: u16,
}

pub(in crate::ui) struct Pane<'a> {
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
    pub(in crate::ui) fn draw_embedded(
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
        // A narrow sidebar and the full conversation can have the same width.
        // Only the first block differs, even when its content hasn't changed.
        let old_header = layout.state.header_rows;
        let had_rows = layout.total_rows() > 0;
        let switch_pane = welcome.is_some() != (old_header > 0);
        if switch_pane {
            layout.invalidate_first();
        }
        // The header rides in front of block 0, so it scrolls and anchors with the
        // transcript without being a block.
        let mut render = |state: &mut RenderState, index: usize, block: &Block| {
            let mut rows = if transcript.absorbed(index) {
                Rows::default()
            } else {
                state.render(block, transcript.grouping(index), key)
            };
            if index == 0 {
                state.header_rows = 0;
                if let Some(welcome) = welcome {
                    let header = welcome();
                    state.header_rows = header.len();
                    rows.prepend(header);
                }
            }
            rows
        };
        layout.prepare(
            blocks,
            transcript.revisions(),
            |index| transcript.grouping(index),
            width,
            fold,
            &mut render,
        );
        let height = area.height as usize;
        if switch_pane && had_rows {
            layout.settle(blocks, 0, 1, &mut render);
        }
        let header_changed = had_rows && layout.state.header_rows != old_header;
        if header_changed {
            layout.state.find_projection = None;
            *selection = None;
            // Row zero in a sidebar is already the first body row. A Home
            // anchor on the paging indicator stays above the incoming banner.
            if let Scroll::Anchor { block: 0, offset } = scroll
                && (old_header == 0 || *offset > 0)
            {
                *offset = offset
                    .saturating_sub(old_header as u16)
                    .saturating_add(layout.state.header_rows as u16);
            }
        }
        let drawn = layout.viewport.height;
        let find = find.and_then(|found| {
            let revision = transcript.revisions().nth(found.block)?;
            Some((found, revision))
        });
        if let Some((found, revision)) = find
            && layout.state.find_projection.as_ref().map(|p| p.0) != Some(revision)
        {
            let block = found.block;
            // Reflowing the preceding block can move the target out of the window.
            while layout.settle(blocks, layout.anchor_row(block, 0), 1, &mut render) {}
            let header = layout.state.header_rows_for(block);
            let mut hit = find::project(layout.block_lines(block).skip(header), found);
            hit.row += header + usize::from(layout.anchor_row(block, 0) > 0);
            *scroll = Scroll::Anchor {
                block,
                offset: hit.row.saturating_sub(2).try_into().unwrap_or(u16::MAX),
            };
            layout.state.find_projection = Some((revision, hit));
        } else if let Scroll::Anchor { block, offset } = *scroll
            && !header_changed
            && (block, offset) != (0, 0)
            && drawn > 0
            && drawn != height
        {
            // Keep the bottom row in place when the dock grows or shrinks.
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
        if let Some((found, _)) = find
            && let Some((_, hit)) = &layout.state.find_projection
        {
            let style = styles.amber().add_modifier(Modifier::REVERSED);
            let first = layout.anchor_row(found.block, 0) + hit.row;
            for (index, row) in rows.iter_mut().enumerate() {
                let part = (top + index)
                    .checked_sub(first)
                    .and_then(|i| hit.parts.get(i));
                if let Some(marked) = find::mark_row(row, found.needle(), part, style) {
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
            crate::ui::put_line(buffer, area, row);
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
    crate::ui::put_line(buffer, label_rect, &line);
}
