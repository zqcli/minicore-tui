//! Shared single-pane scrollable full-screen page template reused by
//! `F1` Help, `/error`, `/context` and `/session`.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::Line;

use crate::ui::chrome;
use crate::ui::theme::Styles;

use super::{ViewFeedback, chrome as draw_chrome};

/// Content and chrome inputs for [`render`].
pub struct Page<'a> {
    pub title: &'a str,
    pub hints: &'a [(&'a str, &'a str)],
    pub filter: Option<(&'a str, &'a str)>,
    pub lines: &'a [Line<'static>],
    pub scroll: usize,
    pub feedback: Option<&'a ViewFeedback>,
}

/// Renders a full-screen single-pane view with `← Title`, optional top
/// `/ filter▌` bar, scrollable content with right-edge scrollbar, and bottom
/// key hints. Returns `(clamped_scroll, visible_rows)`.
pub fn render(frame: &mut Frame, area: Rect, styles: Styles, page: Page<'_>) -> (usize, usize) {
    draw_chrome(frame, area, styles, page.title, page.hints, page.feedback);
    let top = super::top_chrome_rows(area.height);
    let body = Rect {
        y: area.y + top,
        height: area.height.saturating_sub(top + 1),
        ..area
    };
    if body.is_empty() {
        return (0, 0);
    }
    let content = match page.filter {
        Some((query, placeholder)) => {
            chrome::draw_filter_header(frame, body, query, placeholder, true, styles)
        }
        None => body,
    };
    if content.is_empty() {
        return (0, 0);
    }
    let clamped = chrome::render_scrollable_lines(frame, content, page.lines, page.scroll, styles);
    (clamped, usize::from(content.height))
}
