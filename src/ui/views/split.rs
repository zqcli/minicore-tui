//! Shared two-pane master-detail workspace layout reused by `Ctrl+B` Async
//! Tasks and `/diff` Git Diff: searchable left list, focus-aware vertical
//! divider, right detail header + body, narrow-screen list ↔ detail toggle,
//! and unified mouse hit geometry.

use ratatui::Frame;
use ratatui::layout::{Position, Rect};
use ratatui::text::Line;

use crate::ui::chrome;
use crate::ui::theme::Styles;
use crate::wrap;

/// Budget the title independently of focus. Keep space for the longest exit
/// hint, then fit optional actions in the space left by the actual title.
pub(super) fn sidebar_chrome(
    frame: &mut Frame,
    area: Rect,
    styles: Styles,
    title: &str,
    hints: &[(&str, &str)],
) {
    if area.is_empty() {
        return;
    }
    let width = usize::from(area.width);
    let name = title.split_once(" · ").map_or(title, |(name, _)| name);
    let prefix = wrap::width("← ");
    let title_room = width.saturating_sub(prefix + 2 + wrap::width("esc cancel"));
    let title = if title_room > wrap::width(name) {
        wrap::truncate(title, title_room)
    } else {
        name.to_owned()
    };
    let room = width.saturating_sub(prefix + wrap::width(&title) + 2);
    let right = super::fitted_hints(hints, room, styles);
    let right_width = right.width();
    super::top_chrome(frame, area, styles, &title);
    if right_width > 0 {
        let x = area.right() - right_width as u16;
        frame
            .buffer_mut()
            .set_line(x, area.y, &right, right_width as u16);
    }
}

/// Terminals narrower than this switch between list and detail instead of splitting.
pub const MIN_SPLIT_WIDTH: u16 = 96;
/// Terminals shorter than this also switch between list and detail.
pub const MIN_SPLIT_HEIGHT: u16 = 12;

/// Width in cells of the left list column in wide split views (`/sessions`, `/tasks`).
pub(crate) fn list_column_width(viewport_width: u16) -> u16 {
    ((u32::from(viewport_width) * 24) / 100).clamp(28, 36) as u16
}

/// Active pane inside a two-pane workspace (used by `/diff` and mirrored by `TaskFocus`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PaneFocus {
    #[default]
    List,
    Detail,
}

/// Recorded geometry of the last rendered split workspace for mouse hit-testing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SplitHitAreas {
    pub list_area: Rect,
    pub detail_area: Rect,
    pub list_first: usize,
    pub list_len: usize,
    pub item_height: usize,
    pub list_header_rows: u16,
}

impl SplitHitAreas {
    pub fn reset(&mut self, item_height: usize) {
        self.reset_with_header(item_height, 2);
    }

    pub fn reset_with_header(&mut self, item_height: usize, list_header_rows: u16) {
        self.list_area = Rect::default();
        self.detail_area = Rect::default();
        self.list_first = 0;
        self.list_len = 0;
        self.item_height = item_height.max(1);
        self.list_header_rows = list_header_rows;
    }

    pub fn in_list(&self, col: u16, row: u16) -> bool {
        self.list_area.contains(Position::new(col, row))
    }

    pub fn in_detail(&self, col: u16, row: u16) -> bool {
        self.detail_area.contains(Position::new(col, row))
    }

    /// Maps a click inside the left pane's list rows (below its header rows)
    /// to its matched item index, if any.
    pub fn list_item_at(&self, col: u16, row: u16, matched_len: usize) -> Option<usize> {
        if !self.in_list(col, row) || matched_len == 0 {
            return None;
        }
        let header_rows = if self.list_header_rows == 0 {
            2
        } else {
            self.list_header_rows
        };
        let list_y = self.list_area.y.saturating_add(header_rows);
        if row < list_y {
            return None;
        }
        let slot = usize::from(row - list_y) / self.item_height.max(1);
        let index = self.list_first + slot;
        (index < matched_len).then_some(index)
    }
}

/// Computed pane rects for the current frame.
pub struct SplitRegions {
    pub list: Option<Rect>,
    pub detail: Option<Rect>,
}

pub fn is_split(width: u16, height: u16) -> bool {
    width >= MIN_SPLIT_WIDTH && height >= MIN_SPLIT_HEIGHT
}

/// Splits `body` into left list and right detail panes when the terminal is
/// wide/tall enough (drawing the focus-aware `│` divider), or returns the
/// single active pane on narrow terminals.
pub fn layout_panes(
    frame: &mut Frame,
    body: Rect,
    list_width: u16,
    detail_open: bool,
    detail_focused: bool,
    styles: Styles,
) -> SplitRegions {
    layout_panes_with_detail_bottom(
        frame,
        body,
        list_width,
        detail_open,
        detail_focused,
        0,
        styles,
    )
}

/// Like [`layout_panes`], reserving `detail_bottom_reserve` rows at the bottom
/// of the right detail pane in wide split mode (for a right-column composer
/// dock) while keeping the left list and vertical `│` divider full height.
pub fn layout_panes_with_detail_bottom(
    frame: &mut Frame,
    body: Rect,
    list_width: u16,
    detail_open: bool,
    detail_focused: bool,
    detail_bottom_reserve: u16,
    styles: Styles,
) -> SplitRegions {
    if body.is_empty() {
        return SplitRegions {
            list: None,
            detail: None,
        };
    }
    if is_split(body.width, body.height) {
        let list_w = list_width.min(body.width.saturating_sub(24));
        let list_area = Rect {
            width: list_w,
            ..body
        };
        let sep_x = body.x + list_w + 1;
        let detail_area = Rect {
            x: sep_x + 2,
            width: body.width.saturating_sub(list_w + 3),
            height: body.height.saturating_sub(detail_bottom_reserve),
            ..body
        };
        let sep_style = if detail_focused {
            styles.accent()
        } else {
            styles.card_rail()
        };
        let buf = frame.buffer_mut();
        for y in body.y..body.bottom() {
            buf.set_string(sep_x, y, "│", sep_style);
        }
        SplitRegions {
            list: Some(list_area),
            detail: Some(detail_area),
        }
    } else if detail_open {
        SplitRegions {
            list: None,
            detail: Some(body),
        }
    } else {
        SplitRegions {
            list: Some(body),
            detail: None,
        }
    }
}

/// Draws the 2-row right-pane header (title + focus-colored `───`) and returns
/// the content area below it.
pub fn draw_detail_header(
    frame: &mut Frame,
    detail_area: Rect,
    header: &Line<'static>,
    focused: bool,
    styles: Styles,
) -> Rect {
    if detail_area.is_empty() {
        return Rect::default();
    }
    let buf = frame.buffer_mut();
    buf.set_line(detail_area.x, detail_area.y, header, detail_area.width);
    if detail_area.height == 1 {
        return Rect::default();
    }
    chrome::draw_rule(
        buf,
        detail_area.x,
        detail_area.y + 1,
        detail_area.width,
        focused,
        styles,
    );
    Rect {
        x: detail_area.x,
        y: detail_area.y + 2,
        width: detail_area.width,
        height: detail_area.height.saturating_sub(2),
    }
}

/// Mouse scrolling is independent of selection. Keyboard navigation brings
/// the selected row back into view with the minimum necessary movement.
pub fn list_window(
    follow: Option<usize>,
    total: usize,
    list_height: usize,
    item_height: usize,
    current_first: usize,
) -> (usize, usize) {
    let slots = (list_height / item_height.max(1)).max(1);
    let mut first = current_first.min(total.saturating_sub(slots));
    if let Some(selected) = follow {
        let row = selected.min(total.saturating_sub(1));
        first = first.clamp((row + 1).saturating_sub(slots), row);
    }
    (first, slots)
}
