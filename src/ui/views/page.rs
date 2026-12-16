//! Shared single-pane scrollable full-screen page template reused by
//! `F1` Help, `/error`, `/context` and `/session`.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::Line;

use crate::app::selection;
use crate::ui::chrome;
use crate::ui::theme::Styles;

use super::chrome as draw_chrome;

/// Content and chrome inputs for [`render`].
pub struct Page<'a, L = &'a [Line<'static>]> {
    pub title: &'a str,
    pub hints: &'a [(&'a str, &'a str)],
    pub filter: Option<(&'a str, &'a str)>,
    pub lines: L,
    pub scroll: usize,
    pub selection: Option<selection::Drag>,
}

/// Renders a full-screen single-pane view with `← Title`, optional top
/// filter bar, scrollable content with right-edge scrollbar, and bottom
/// key hints. Returns `(clamped_scroll, visible_rows, ViewSurface)`.
pub fn render<'a>(
    frame: &mut Frame,
    area: Rect,
    styles: Styles,
    page: Page<'_, impl Into<chrome::ScrollLines<'a>>>,
) -> (usize, usize, selection::ViewSurface) {
    draw_chrome(frame, area, styles, page.title, page.hints);
    let top = super::top_chrome_rows(area.height);
    let body = Rect {
        y: area.y + top,
        height: area.height.saturating_sub(top + 1),
        ..area
    };
    if body.is_empty() {
        return (0, 0, selection::ViewSurface::default());
    }
    let content = match page.filter {
        Some((query, placeholder)) => {
            let line = chrome::prompt_line(
                "Filter: ",
                query,
                placeholder,
                true,
                usize::from(body.width),
                styles,
            );
            chrome::draw_filter_header(frame, body, line, true, styles)
        }
        None => body,
    };
    if content.is_empty() {
        return (0, 0, selection::ViewSurface::default());
    }
    let (clamped, surface) = chrome::render_scrollable_lines_selected(
        frame,
        content,
        page.lines.into(),
        page.scroll,
        true,
        page.selection,
        styles,
    );
    (clamped, usize::from(content.height), surface)
}
