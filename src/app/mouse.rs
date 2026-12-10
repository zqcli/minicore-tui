//! Mouse: wheel scrolling, the scrollbar, click-to-open, and drag, word or
//! line selection that copies on release.

use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};

use super::overlay::{Sidebar, TaskFocus, async_tasks_for, matching_async_tasks, session_target};
use super::{App, DOUBLE_CLICK, Overlay, Panel, Press, Scroll};
use super::{scrollbar, selection};
use crate::transcript::{Block, Grouping, Transcript};

impl App {
    /// Mouse: wheel scrolling, the scrollbar, click-to-open, and drag, word or
    /// line selection that copies on release. Returns whether the screen may
    /// have changed; plain pointer motion elsewhere does not.
    pub fn on_mouse(&mut self, mouse: MouseEvent) -> bool {
        let cell = (mouse.column, mouse.row);
        if matches!(self.overlay, Overlay::Mermaid(_)) {
            return self.on_mermaid_mouse(mouse);
        }
        if matches!(self.overlay, Overlay::Tree(_)) {
            return self.on_tree_mouse(mouse);
        }
        if matches!(self.overlay, Overlay::Usage(_)) {
            return match mouse.kind {
                MouseEventKind::Down(MouseButton::Left) => {
                    self.view.drag_scroll = None;
                    if self.on_usage_mouse(cell, true, 0) {
                        self.view.press = None;
                        self.view.selection = None;
                        true
                    } else if self
                        .view
                        .view_surface
                        .as_ref()
                        .is_some_and(|s| s.area.contains(cell.into()))
                    {
                        self.press_view_at(cell);
                        true
                    } else {
                        self.view.press = None;
                        self.view.selection = None;
                        false
                    }
                }
                MouseEventKind::Drag(MouseButton::Left)
                    if self.view.press.as_ref().is_some_and(|press| press.is_view) =>
                {
                    self.extend_selection(cell);
                    self.update_drag_scroll(cell);
                    true
                }
                MouseEventKind::Up(MouseButton::Left)
                    if self.view.press.as_ref().is_some_and(|press| press.is_view) =>
                {
                    self.view.drag_scroll = None;
                    self.extend_selection(cell);
                    if let Some(drag) = self.view.selection {
                        self.copy_selection(drag);
                    }
                    true
                }
                MouseEventKind::ScrollUp => {
                    self.view.drag_scroll = None;
                    self.on_usage_mouse(cell, false, -1)
                }
                MouseEventKind::ScrollDown => {
                    self.view.drag_scroll = None;
                    self.on_usage_mouse(cell, false, 1)
                }
                _ => false,
            };
        }
        // Dragging or releasing a sheet's right-edge scrollbar updates selection smoothly.
        if self.hits.sheet_scrollbar_dragging {
            match mouse.kind {
                MouseEventKind::Drag(MouseButton::Left) => {
                    if let Some(index) = self.hits.sheet_hit.scrollbar_index_at(cell.1) {
                        self.select_sheet_index(index);
                    }
                    return true;
                }
                MouseEventKind::Up(MouseButton::Left) => {
                    self.hits.sheet_scrollbar_dragging = false;
                    return true;
                }
                _ => {
                    self.hits.sheet_scrollbar_dragging = false;
                }
            }
        }
        // Single-click selects and double-click confirms on any bottom sheet
        // (Models, Agents, Reasoning, Approval, Unconfirmed, Inbox,
        // Workspace) and on the floating `/` command and `@` file semi-popups.
        if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left))
            && self.hits.sheet_hit.contains(cell.0, cell.1)
        {
            self.hits.composer_dragging = false;
            if self.is_sidebar_visible()
                && !self.tasks_fallback_active()
                && let Some(sb) = &mut self.sidebar
            {
                sb.set_focus(TaskFocus::Composer);
                sb.set_detail_open(true);
            }
            return self.click_sheet(cell);
        }
        if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left)) && self.overlay.is_none() {
            let pos = ratatui::layout::Position::new(cell.0, cell.1);
            if !self.hits.user_queue_hit.is_empty() && self.hits.user_queue_hit.contains(pos) {
                self.open_inbox(super::inbox::InboxTab::User, None);
                return true;
            }
            if !self.hits.inbox_badge_hit.is_empty() && self.hits.inbox_badge_hit.contains(pos) {
                self.open_inbox(super::inbox::InboxTab::Agent, None);
                return true;
            }
            if !self.hits.workspace_hit.is_empty() && self.hits.workspace_hit.contains(pos) {
                self.open_workspace_picker();
                return true;
            }
        }
        let uncertain_edit = matches!(
            self.overlay,
            Overlay::Unconfirmed {
                mode: super::unconfirmed::ReviewMode::Edit(_),
                ..
            }
        );
        let tasks_fallback = self.tasks_fallback_active();
        let editor = !tasks_fallback
            && (!self.has_interaction() || uncertain_edit)
            && matches!(
                self.overlay,
                Overlay::None
                    | Overlay::Palette { .. }
                    | Overlay::Unconfirmed {
                        mode: super::unconfirmed::ReviewMode::Edit(_),
                        ..
                    }
            )
            && (self.feedback.fatal.is_none() || uncertain_edit)
            && !self.hits.composer_area.is_empty();
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left)
                if editor
                    && self
                        .hits
                        .composer_area
                        .contains(ratatui::layout::Position::new(cell.0, cell.1)) =>
            {
                if self.is_sidebar_visible()
                    && let Some(sb) = &mut self.sidebar
                {
                    sb.set_focus(TaskFocus::Composer);
                    sb.set_detail_open(true);
                    self.hits.sheet_click = None;
                }
                self.view.press = None;
                self.view.selection = None;
                self.view.drag_scroll = None;
                self.view.scrollbar_grab = None;
                if let Some(tb) = self.tasks_sidebar_mut() {
                    tb.fallback.scrollbar_grab = None;
                }
                self.place_composer_cursor(cell, mouse.modifiers.contains(KeyModifiers::SHIFT));
                self.hits.composer_dragging = true;
                return true;
            }
            MouseEventKind::Drag(MouseButton::Left) | MouseEventKind::Up(MouseButton::Left)
                if self.hits.composer_dragging =>
            {
                if editor {
                    self.place_composer_cursor(cell, true);
                }
                // Like a transcript selection, a draft one is copied on release.
                if matches!(mouse.kind, MouseEventKind::Up(_)) {
                    self.hits.composer_dragging = false;
                    if let Some(text) = self.active_editor().selected_text() {
                        self.copy(text.to_owned());
                    }
                }
                return true;
            }
            MouseEventKind::Down(_) => {
                self.hits.composer_dragging = false;
                self.active_editor_mut().clear_selection();
            }
            _ => {}
        }
        if !tasks_fallback && let Some(tb) = self.tasks_sidebar_mut() {
            tb.fallback.scrollbar_grab = None;
        }
        // A full-screen view hides the transcript the press would land on.
        let view = self.overlay.is_view();
        match mouse.kind {
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                self.view.drag_scroll = None;
                let step = if mouse.modifiers.contains(KeyModifiers::ALT) {
                    5
                } else {
                    1
                };
                let delta = if mouse.kind == MouseEventKind::ScrollUp {
                    -step
                } else {
                    step
                };
                // The transcript scrolls only while it is the visible surface.
                match self.overlay {
                    Overlay::None | Overlay::Find { .. } => {
                        if self.is_sidebar_visible()
                            && self
                                .sidebar
                                .as_ref()
                                .is_some_and(|sb| sb.hit().in_list(cell.0, cell.1))
                        {
                            self.hits.sheet_click = None;
                            self.scroll_sidebar_list_by(delta);
                        } else if tasks_fallback {
                            self.hits.sheet_click = None;
                            self.tasks_fallback_scroll_by(delta);
                        } else {
                            self.scroll_by(delta);
                        }
                    }
                    Overlay::Diff(ref diff) => {
                        if diff.hit.in_list(cell.0, cell.1) {
                            self.overlay_move(delta.signum());
                        } else {
                            self.scroll_view(delta);
                        }
                    }
                    Overlay::Error { .. }
                    | Overlay::Help(_)
                    | Overlay::Context { .. }
                    | Overlay::SessionInfo { .. }
                    | Overlay::Remote { .. } => self.scroll_view(delta),
                    _ => self.overlay_move(delta.signum()),
                }
                true
            }
            MouseEventKind::Down(MouseButton::Left) if matches!(self.overlay, Overlay::Diff(_)) => {
                self.view.drag_scroll = None;
                let in_detail = self
                    .view
                    .view_surface
                    .as_ref()
                    .is_some_and(|s| s.area.contains(cell.into()));
                let handled = self.click_diff_view(cell);
                if in_detail {
                    self.press_view_at(cell);
                    true
                } else {
                    self.view.press = None;
                    self.view.selection = None;
                    handled
                }
            }
            MouseEventKind::Down(MouseButton::Left)
                if view
                    && self
                        .view
                        .view_surface
                        .as_ref()
                        .is_some_and(|s| s.area.contains(cell.into())) =>
            {
                self.view.drag_scroll = None;
                self.press_view_at(cell);
                true
            }
            MouseEventKind::Drag(MouseButton::Left)
                if view && self.view.press.as_ref().is_some_and(|press| press.is_view) =>
            {
                self.extend_selection(cell);
                self.update_drag_scroll(cell);
                true
            }
            MouseEventKind::Up(MouseButton::Left)
                if view && self.view.press.as_ref().is_some_and(|press| press.is_view) =>
            {
                self.view.drag_scroll = None;
                self.extend_selection(cell);
                if let Some(drag) = self.view.selection {
                    self.copy_selection(drag);
                }
                true
            }
            _ if view => false,
            MouseEventKind::Moved if tasks_fallback => {
                let on_thumb = self.tasks_fallback_scrollbar_thumb(cell).is_some();
                if on_thumb {
                    self.view.scrolled_at = Some(tokio::time::Instant::now());
                }
                on_thumb
            }
            MouseEventKind::Down(MouseButton::Left) if tasks_fallback => {
                self.view.drag_scroll = None;
                if self.click_sidebar_chrome(cell) {
                    if let Some(tb) = self.tasks_sidebar_mut() {
                        tb.fallback.scrollbar_grab = None;
                    }
                    self.view.press = None;
                    self.view.selection = None;
                    return true;
                }
                if let Some((origin_y, start, len)) = self.tasks_fallback_scrollbar_thumb(cell) {
                    if let Some(tb) = self.tasks_sidebar_mut() {
                        tb.focus = TaskFocus::Detail;
                        tb.detail_open = true;
                        let at = (cell.1 - origin_y) as usize;
                        let grab = if (start..start + len).contains(&at) {
                            at - start
                        } else {
                            len / 2
                        };
                        tb.fallback.scrollbar_grab = Some(grab);
                        self.view.press = None;
                        self.view.selection = None;
                        self.drag_tasks_fallback_scrollbar(cell.1, grab);
                    }
                    return true;
                }
                if let Some(tb) = self.tasks_sidebar_mut() {
                    tb.fallback.scrollbar_grab = None;
                }
                if self
                    .view
                    .view_surface
                    .as_ref()
                    .is_some_and(|s| s.area.contains(cell.into()))
                {
                    if let Some(tb) = self.tasks_sidebar_mut() {
                        tb.focus = TaskFocus::Detail;
                        tb.detail_open = true;
                    }
                    self.press_view_at(cell);
                    true
                } else if self.tasks_sidebar().is_some_and(|tb| {
                    tb.hit.in_detail(cell.0, cell.1)
                        && tb.fallback.layout.viewport.area().contains(cell.into())
                }) {
                    if let Some(tb) = self.tasks_sidebar_mut() {
                        tb.focus = TaskFocus::Detail;
                        tb.detail_open = true;
                    }
                    self.press_at(cell);
                    true
                } else {
                    self.view.press = None;
                    self.view.selection = None;
                    if let Some(tb) = self.tasks_sidebar_mut()
                        && tb.hit.in_detail(cell.0, cell.1)
                    {
                        tb.focus = TaskFocus::Detail;
                        tb.detail_open = true;
                    }
                    true
                }
            }
            MouseEventKind::Drag(MouseButton::Left) if tasks_fallback => {
                if let Some(grab) = self
                    .tasks_sidebar()
                    .and_then(|tb| tb.fallback.scrollbar_grab)
                {
                    self.drag_tasks_fallback_scrollbar(cell.1, grab);
                } else if self.view.press.is_some() {
                    self.extend_selection(cell);
                    self.update_drag_scroll(cell);
                }
                true
            }
            MouseEventKind::Up(MouseButton::Left) if tasks_fallback => {
                self.view.drag_scroll = None;
                if let Some(tb) = self.tasks_sidebar_mut()
                    && tb.fallback.scrollbar_grab.take().is_some()
                {
                    self.view.scrolled_at = Some(tokio::time::Instant::now());
                    return true;
                }
                self.extend_selection(cell);
                if let Some(drag) = self.view.selection {
                    self.copy_selection(drag);
                } else if self
                    .view
                    .press
                    .as_ref()
                    .is_some_and(|press| !press.is_view && press.clicks == 1 && press.cell == cell)
                    && self.on_tasks_fallback_jump_label(cell)
                {
                    if let Some(tb) = self.tasks_sidebar_mut() {
                        tb.fallback.scroll = Scroll::Follow;
                    }
                    self.view.press = None;
                }
                true
            }
            MouseEventKind::Moved => {
                let on_thumb = self.scrollbar_thumb(cell).is_some();
                if on_thumb {
                    self.view.scrolled_at = Some(tokio::time::Instant::now());
                }
                on_thumb
            }
            MouseEventKind::Down(MouseButton::Left) => {
                self.view.drag_scroll = None;
                if self.is_sidebar_visible() && self.click_sidebar_chrome(cell) {
                    self.view.press = None;
                    self.view.selection = None;
                    return true;
                }
                if self.is_sidebar_visible()
                    && self
                        .sidebar
                        .as_ref()
                        .is_some_and(|sb| sb.hit().in_detail(cell.0, cell.1))
                    && let Some(sb) = &mut self.sidebar
                {
                    sb.set_focus(TaskFocus::Detail);
                    sb.set_detail_open(true);
                    self.hits.sheet_click = None;
                }
                if let Some((start, len)) = self.scrollbar_thumb(cell) {
                    let at = (cell.1 - self.view.layout.viewport.origin.1) as usize;
                    // A press on the track jumps the thumb's centre there.
                    let grab = match (start..start + len).contains(&at) {
                        true => at - start,
                        false => len / 2,
                    };
                    self.view.scrollbar_grab = Some(grab);
                    self.drag_scrollbar(cell.1, grab);
                } else {
                    self.press_at(cell);
                }
                true
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                if let Some(grab) = self.view.scrollbar_grab {
                    self.drag_scrollbar(cell.1, grab);
                } else {
                    self.extend_selection(cell);
                    self.update_drag_scroll(cell);
                }
                true
            }
            MouseEventKind::Up(MouseButton::Left) => {
                self.view.drag_scroll = None;
                if self.view.scrollbar_grab.take().is_some() {
                    self.view.scrolled_at = Some(tokio::time::Instant::now());
                    return true;
                }
                self.extend_selection(cell);
                if let Some(drag) = self.view.selection {
                    self.copy_selection(drag);
                } else if self
                    .view
                    .press
                    .as_ref()
                    .is_some_and(|press| press.clicks == 1 && press.cell == cell)
                    && self.click_transcript(cell)
                {
                    // A click that toggled or followed a transcript control does
                    // not start a double-click word selection.
                    self.view.press = None;
                }
                true
            }
            _ => false,
        }
    }

    fn place_composer_cursor(&mut self, cell: (u16, u16), extend: bool) {
        let area = self.hits.composer_area;
        let row = (cell.1 as isize - area.y as isize).clamp(-1, area.height as isize);
        let column = cell
            .0
            .saturating_sub(area.x)
            .min(area.width.saturating_sub(1));
        let at = crate::ui::composer::hit_test_row(
            self.active_editor(),
            area.width,
            self.hits.composer_max_rows,
            row,
            column,
        );
        self.active_editor_mut().place_cursor(at, extend);
    }

    /// A left press inside the transcript or Tasks live pane: a click, or the
    /// second or third click on the same word, selecting the word or row.
    fn press_at(&mut self, cell: (u16, u16)) {
        let layout = self.selection_layout();
        let area = layout.viewport.area();
        let top = layout.viewport.top;
        let total = layout.total_rows();
        let Some(point) = selection::point_from_screen(area, top, total, cell) else {
            self.view.selection = None;
            self.view.press = None;
            return;
        };
        let text = layout.doc_text(point.row).unwrap_or_default();
        self.record_press(cell, point, area.x, &text, false);
    }

    /// A left press inside any full-screen scrollable page (`/diff`, `/help`,
    /// `/error`, `/context`, `/session`, `/usage`, `/remote`, Tasks fallback).
    fn press_view_at(&mut self, cell: (u16, u16)) {
        let Some(surface) = self.view.view_surface.clone() else {
            self.view.selection = None;
            self.view.press = None;
            return;
        };
        let Some(point) =
            selection::point_from_screen(surface.area, surface.scroll, surface.total_rows, cell)
        else {
            self.view.selection = None;
            self.view.press = None;
            return;
        };
        let text = surface.lines.get(point.row).cloned().unwrap_or_default();
        self.record_press(cell, point, surface.area.x, &text, true);
    }

    fn record_press(
        &mut self,
        cell: (u16, u16),
        point: selection::Point,
        area_x: u16,
        text: &str,
        is_view: bool,
    ) {
        let word = cell
            .0
            .checked_sub(area_x)
            .and_then(|column| selection::word_at(text, column));
        let now = tokio::time::Instant::now();
        let clicks = match &self.view.press {
            Some(last)
                if last.is_view == is_view
                    && word.is_some()
                    && last.word == word
                    && last.point.row == point.row
                    && now - last.at <= DOUBLE_CLICK =>
            {
                last.clicks % 3 + 1
            }
            _ => 1,
        };
        let cells = match clicks {
            2 => word.clone(),
            3 => Some(0..crate::wrap::width(text.trim_end()) as u16),
            _ => None,
        };
        self.view.selection =
            cells
                .filter(|cells| !cells.is_empty())
                .map(|cells| selection::Drag {
                    from: selection::Point {
                        col: cells.start,
                        row: point.row,
                    },
                    to: selection::Point {
                        col: cells.end - 1,
                        row: point.row,
                    },
                });
        self.view.press = Some(Press {
            cell,
            point,
            at: now,
            clicks,
            word,
            is_view,
        });
    }

    /// Geometry of the surface the active press belongs to:
    /// `(area, scroll_top, total_rows, can_load_older)`.
    fn selection_surface_bounds(
        &self,
        is_view: bool,
    ) -> Option<(ratatui::layout::Rect, usize, usize, bool)> {
        if is_view {
            let s = self.view.view_surface.as_ref()?;
            Some((s.area, s.scroll, s.total_rows, false))
        } else {
            let layout = self.selection_layout();
            let area = layout.viewport.area();
            let can_load_older = !self.tasks_fallback_active()
                && self.resident.current().is_some_and(|session| {
                    session
                        .history
                        .as_ref()
                        .is_some_and(|w| w.next_cursor.is_some())
                });
            Some((
                area,
                layout.viewport.top,
                layout.total_rows(),
                can_load_older,
            ))
        }
    }

    /// Moves a drag's moving end to `cell` in logical document coordinates;
    /// a word or line selection keeps the range its click picked.
    fn extend_selection(&mut self, cell: (u16, u16)) {
        let Some(press) = self.view.press.clone() else {
            return;
        };
        if press.clicks != 1 {
            return;
        }
        let Some((area, top, total, _)) = self.selection_surface_bounds(press.is_view) else {
            return;
        };
        let Some(to) = selection::point_from_screen(area, top, total, cell) else {
            return;
        };
        self.view.selection = if press.point == to && press.cell == cell {
            None
        } else {
            Some(selection::Drag {
                from: press.point,
                to,
            })
        };
    }

    /// Arms or updates accelerating edge auto-scroll whenever left-drag reaches
    /// or passes the top or bottom boundary of the active scrollable surface.
    fn update_drag_scroll(&mut self, cell: (u16, u16)) {
        let Some(press) = self.view.press.as_ref() else {
            self.view.drag_scroll = None;
            return;
        };
        if press.clicks != 1 {
            self.view.drag_scroll = None;
            return;
        }
        let is_view = press.is_view;
        let Some((area, top, total, can_load_older)) = self.selection_surface_bounds(is_view)
        else {
            self.view.drag_scroll = None;
            return;
        };
        if area.is_empty() || total == 0 {
            self.view.drag_scroll = None;
            return;
        }
        let visible = usize::from(area.height);
        let bottom_edge = area.bottom().saturating_sub(1);
        let edge_dir = if cell.1 >= bottom_edge && top.saturating_add(visible) < total {
            Some((1i8, cell.1.saturating_sub(bottom_edge)))
        } else if cell.1 <= area.y && (top > 0 || can_load_older) {
            Some((-1i8, area.y.saturating_sub(cell.1)))
        } else {
            None
        };
        let Some((dir, overscan)) = edge_dir else {
            self.view.drag_scroll = None;
            return;
        };
        let now = tokio::time::Instant::now();
        match &mut self.view.drag_scroll {
            Some(edge) if edge.dir == dir => {
                edge.overscan = overscan;
                edge.last_cell = cell;
            }
            slot => {
                *slot = Some(selection::EdgeScroll {
                    dir,
                    overscan,
                    started_at: now,
                    last_step_at: now,
                    last_cell: cell,
                });
                // Pulling strictly past the viewport edge advances immediately
                // so the first drag feels responsive before the tick cadence.
                if overscan > 0 {
                    self.apply_drag_scroll_step(dir, 1, cell, is_view);
                }
            }
        }
    }

    /// Advances an active edge auto-scroll by one accelerating step during
    /// `App::tick()`. Stops automatically at the document boundaries.
    pub(super) fn step_drag_scroll(&mut self) {
        let Some(edge) = self.view.drag_scroll else {
            return;
        };
        let Some(press) = self.view.press.as_ref() else {
            self.view.drag_scroll = None;
            return;
        };
        let is_view = press.is_view;
        let now = tokio::time::Instant::now();
        if now < edge.next_step_at() {
            return;
        }
        let step = edge.step_lines(now);
        if let Some(active) = &mut self.view.drag_scroll {
            active.last_step_at = now;
        }
        if !self.apply_drag_scroll_step(edge.dir, step, edge.last_cell, is_view) {
            self.view.drag_scroll = None;
        }
    }

    /// Scrolls the active selection surface by `step` lines in `dir` (`-1` or
    /// `+1`) and keeps the selection's moving endpoint anchored to the newly
    /// revealed edge row. Returns `true` if more scrolling remains possible.
    fn apply_drag_scroll_step(
        &mut self,
        dir: i8,
        step: usize,
        last_cell: (u16, u16),
        is_view: bool,
    ) -> bool {
        let delta = if dir < 0 {
            -(step as isize)
        } else {
            step as isize
        };
        if is_view {
            let Some((area, old_top, total)) = self
                .view
                .view_surface
                .as_ref()
                .map(|s| (s.area, s.scroll, s.total_rows))
            else {
                return false;
            };
            let max_top = total.saturating_sub(usize::from(area.height));
            let new_top = old_top.saturating_add_signed(delta).min(max_top);
            let actual_delta = new_top as isize - old_top as isize;
            if self.tasks_fallback_active() {
                if let Some(tb) = self.tasks_sidebar_mut() {
                    tb.fallback.fallback_scroll = new_top;
                }
                self.view.scrolled_at = Some(tokio::time::Instant::now());
            } else if actual_delta != 0 {
                self.scroll_view(actual_delta);
            }
            if let Some(surface) = &mut self.view.view_surface {
                surface.scroll = new_top;
            }
            self.extend_selection(last_cell);
            return if dir > 0 {
                new_top < max_top
            } else {
                new_top > 0
            };
        }
        let fallback = self.tasks_fallback_active();
        let (old_top, height, total) = {
            let layout = self.selection_layout();
            (
                layout.viewport.top,
                layout.viewport.height,
                layout.total_rows(),
            )
        };
        let max_top = total.saturating_sub(height);
        let new_top = old_top.saturating_add_signed(delta).min(max_top);
        if fallback {
            self.tasks_fallback_scroll_to(new_top);
            if let Some(tb) = self.tasks_sidebar_mut() {
                tb.fallback.layout.viewport.top = new_top;
            }
        } else {
            self.scroll_to(new_top);
            self.view.layout.viewport.top = new_top;
        }
        self.extend_selection(last_cell);
        let can_load_older = !fallback
            && self.resident.current().is_some_and(|session| {
                session
                    .history
                    .as_ref()
                    .is_some_and(|w| w.next_cursor.is_some())
            });
        if dir > 0 {
            new_top < max_top
        } else {
            new_top > 0 || can_load_older
        }
    }

    /// The thumb's rows when `cell` is on the transcript's scrollbar column
    /// and there is something to scroll.
    fn scrollbar_thumb(&self, (column, row): (u16, u16)) -> Option<(usize, usize)> {
        let viewport = self.view.layout.viewport;
        let area = viewport.area();
        let on_bar = column == viewport.scrollbar_x && row >= area.y && row < area.bottom();
        on_bar
            .then(|| scrollbar::thumb(viewport.height, self.view.layout.total_rows(), viewport.top))
            .flatten()
    }

    /// Scrolls so the held thumb, `grab` rows below its top, follows the pointer.
    fn drag_scrollbar(&mut self, row: u16, grab: usize) {
        let viewport = self.view.layout.viewport;
        let total = self.view.layout.total_rows();
        let Some((_, len)) = scrollbar::thumb(viewport.height, total, viewport.top) else {
            return;
        };
        let first = row as isize - viewport.origin.1 as isize - grab as isize;
        self.scroll_to(scrollbar::thumb_top(viewport.height, total, len, first));
    }

    /// The evicted/read-only Tasks fallback scrollbar's
    /// `(origin_y, thumb_start, thumb_len)` when `cell` lies on its right-hand
    /// scrollbar column and the pane overflows.
    fn tasks_fallback_scrollbar_thumb(
        &self,
        (column, row): (u16, u16),
    ) -> Option<(u16, usize, usize)> {
        let tb = self.tasks_sidebar()?;
        if let Some((area, total)) = tb.fallback.fallback_scrollbar {
            let scrollbar_x = area.right().saturating_sub(1);
            let on_bar = column == scrollbar_x && row >= area.y && row < area.bottom();
            return on_bar
                .then(|| {
                    scrollbar::thumb(usize::from(area.height), total, tb.fallback.fallback_scroll)
                        .map(|(start, len)| (area.y, start, len))
                })
                .flatten();
        }
        let viewport = tb.fallback.layout.viewport;
        let area = viewport.area();
        let on_bar = !area.is_empty()
            && column == viewport.scrollbar_x
            && row >= area.y
            && row < area.bottom();
        on_bar
            .then(|| {
                scrollbar::thumb(
                    viewport.height,
                    tb.fallback.layout.total_rows(),
                    viewport.top,
                )
                .map(|(start, len)| (viewport.origin.1, start, len))
            })
            .flatten()
    }

    /// Scrolls the evicted/read-only Tasks fallback pane so the held scrollbar
    /// thumb tracks the pointer row.
    fn drag_tasks_fallback_scrollbar(&mut self, row: u16, grab: usize) {
        let Some(tb) = self.tasks_sidebar() else {
            return;
        };
        if let Some((area, total)) = tb.fallback.fallback_scrollbar {
            let height = usize::from(area.height);
            let Some((_, len)) = scrollbar::thumb(height, total, tb.fallback.fallback_scroll)
            else {
                return;
            };
            let first = row as isize - area.y as isize - grab as isize;
            let top = scrollbar::thumb_top(height, total, len, first);
            if let Some(tb) = self.tasks_sidebar_mut() {
                tb.fallback.fallback_scroll = top;
            }
            self.view.scrolled_at = Some(tokio::time::Instant::now());
            return;
        }
        let viewport = tb.fallback.layout.viewport;
        let total = tb.fallback.layout.total_rows();
        let Some((_, len)) = scrollbar::thumb(viewport.height, total, viewport.top) else {
            return;
        };
        let first = row as isize - viewport.origin.1 as isize - grab as isize;
        self.tasks_fallback_scroll_to(scrollbar::thumb_top(viewport.height, total, len, first));
    }

    fn on_tasks_fallback_jump_label(&self, (column, row): (u16, u16)) -> bool {
        let Some(tb) = self.tasks_sidebar() else {
            return false;
        };
        let viewport = tb.fallback.layout.viewport;
        let area = viewport.area();
        viewport.top + viewport.height < tb.fallback.layout.total_rows()
            && row + 1 == area.bottom()
            && column
                .checked_sub(area.x)
                .is_some_and(|col| scrollbar::jump_label(area.width).contains(&col))
    }

    /// Whether `cell` is on the jump label, which shows while the view is
    /// detached from the tail.
    fn on_jump_label(&self, (column, row): (u16, u16)) -> bool {
        let viewport = self.view.layout.viewport;
        let area = viewport.area();
        viewport.top + viewport.height < self.view.layout.total_rows()
            && row + 1 == area.bottom()
            && column
                .checked_sub(area.x)
                .is_some_and(|column| scrollbar::jump_label(area.width).contains(&column))
    }

    /// Toggles cards and thinking, follows the tail, or opens the Git diff.
    /// Returns whether the click was handled by an interactive target.
    fn click_transcript(&mut self, (column, row): (u16, u16)) -> bool {
        if !self.overlay.is_none() {
            return false;
        }
        if self.on_jump_label((column, row)) {
            self.view.scroll = Scroll::Follow;
            return true;
        }
        let Some((index, line)) = self.view.layout.hit(column, row) else {
            return false;
        };
        // Block 0's rows start with the welcome header.
        let header = if index == 0 {
            self.view.layout.state.header_rows
        } else {
            0
        };
        if line < header {
            return false;
        }
        if self
            .view
            .layout
            .viewport
            .area()
            .contains((column, row).into())
            && let Some(columns) = self
                .view
                .layout
                .row_line(row)
                .and_then(crate::ui::markdown::preview_columns)
            && columns.contains(&usize::from(column - self.view.layout.viewport.origin.0))
            && let Some(Block::Assistant { text, .. }) = self
                .resident
                .current()
                .and_then(|session| session.transcript.blocks().get(index))
        {
            let ordinal = self
                .view
                .layout
                .block_lines(index)
                .take(line)
                .filter(|row| crate::ui::markdown::preview_columns(row).is_some())
                .count();
            if let Some(source) = crate::ui::markdown::preview_source(text, ordinal) {
                self.overlay = Overlay::Mermaid(Box::new(super::mermaid::Mermaid::new(source)));
                return true;
            }
        }
        let all_expanded = self.view.tools_expanded;
        let groups_expanded = self.view.groups_expanded;
        let text = self
            .view
            .layout
            .row_text(row)
            .unwrap_or_default()
            .trim()
            .to_owned();
        let height = self.view.layout.content_height(index);
        let async_target = self.resident.current().and_then(|session| {
            match session.transcript.blocks().get(index)? {
                Block::Tool(call) if call.agent_card.is_some() => {
                    let card = call.agent_card.as_deref()?;
                    Some(card.key.child.session_id.to_string())
                }
                Block::User {
                    kind: crate::transcript::UserKind::Delegated,
                    text,
                    ..
                } => crate::ui::delegated::summary(text).map(|summary| summary.session_id),
                Block::AgentMessage {
                    source:
                        minicore_host_protocol::MessageSource::Agent {
                            source,
                            relation: Some(minicore_host_protocol::AgentMessageRelation::Child),
                            ..
                        },
                    ..
                } => Some(source.session_id.to_string()),
                _ => None,
            }
        });
        // Clicking a delegated dispatch row (folded or on its footer) or an
        // expanded delegated-result / child-message footer opens the Ctrl+B Async
        // Tasks Inspector focused on that child Session. Clicking a header/body
        // toggles its inline card, just like `agent send`.
        let open_inspector = async_target.filter(|_| {
            let is_group_head = self.resident.current().is_some_and(|session| {
                matches!(
                    session.transcript.grouping(index),
                    crate::transcript::Grouping::Head { .. }
                ) && line == header
            });
            !is_group_head
                && self.resident.current().is_some_and(|session| {
                    match session.transcript.blocks().get(index) {
                        Some(Block::User {
                            kind: crate::transcript::UserKind::Delegated,
                            expanded,
                            ..
                        }) => expanded.unwrap_or(all_expanded) && line + 2 == height,
                        Some(Block::AgentMessage { expanded, .. }) => {
                            expanded.unwrap_or(all_expanded) && line + 2 == height
                        }
                        Some(Block::Tool(call)) if call.agent_card.is_some() => {
                            !call.is_expanded(all_expanded) || line + 2 == height
                        }
                        _ => false,
                    }
                })
        });
        if let Some(session_id) = open_inspector {
            self.open_delegation_for(&session_id);
            return true;
        }
        let following = matches!(self.view.scroll, Scroll::Follow);
        let Some(session) = self.resident.current_mut() else {
            return false;
        };
        if let Some(keep_follow) = toggle_fold(
            &mut session.transcript,
            index,
            line == header,
            &text,
            (all_expanded, groups_expanded),
            following,
        ) {
            if !keep_follow {
                self.pin_view();
            }
            return true;
        }
        match session.transcript.blocks().get(index) {
            Some(Block::User {
                kind: crate::transcript::UserKind::Delegated,
                ..
            }) => {
                if let Some(Block::User { expanded, .. }) = session.transcript.block_mut(index) {
                    let open = !expanded.unwrap_or(all_expanded);
                    *expanded = (open != all_expanded).then_some(open);
                    self.pin_view();
                    return true;
                }
            }
            Some(Block::TurnEnd {
                turn_id,
                reason: Some(reason),
                fault_code,
                ..
            }) if !reason.is_empty() => {
                let text = format!(
                    "Agent: {}\nSession: {}\nTurn: {turn_id}\n\n{}{reason}",
                    session.info.agent_id,
                    session.info.id,
                    fault_code
                        .map(|code| format!("[{code}] "))
                        .unwrap_or_default()
                );
                self.overlay = Overlay::Error {
                    text,
                    scroll: 0,
                    visible_rows: 0,
                };
                return true;
            }
            Some(Block::TurnEnd {
                changes: Some(changes),
                ..
            }) if !changes.is_empty() => {
                self.open_panel(Panel::Diff);
                return true;
            }
            _ => {}
        }
        false
    }

    /// Copies the selection that just ended; it stays highlighted until the
    /// next press, key or scroll.
    fn copy_selection(&mut self, drag: selection::Drag) {
        if let Some(text) = self
            .selected_text(drag)
            .filter(|text| !text.trim().is_empty())
        {
            self.copy(text);
        }
    }

    fn select_sheet_index(&mut self, index: usize) -> bool {
        let tasks_fallback = self.tasks_fallback_active();
        match &mut self.overlay {
            Overlay::Palette { selected }
            | Overlay::AgentDelete { selected, .. }
            | Overlay::Reasoning { selected }
            | Overlay::Unconfirmed { selected, .. } => {
                *selected = index;
                true
            }
            Overlay::Models(list)
            | Overlay::Network(list)
            | Overlay::Agents(list)
            | Overlay::Inbox { list, .. } => {
                list.select(index);
                true
            }
            Overlay::Files(browser) => {
                browser.list.select(index);
                true
            }
            Overlay::Workspace(picker) => {
                picker.list.select(index);
                true
            }
            Overlay::None if !tasks_fallback => {
                if let Some(session) = self.resident.current_mut()
                    && let Some(interaction) = session.interaction.as_mut()
                    && !interaction.submitted
                {
                    let last = interaction.options().len().saturating_sub(1);
                    interaction.selected = index.min(last);
                    return true;
                }
                false
            }
            _ => false,
        }
    }

    /// Handles left clicks on any bottom sheet or floating `/` / `@` completion
    /// popup: toolbar tab switches, filter focus, right-edge scrollbar scrub,
    /// and single-click select / double-click confirm on rows.
    fn click_sheet(&mut self, (column, row): (u16, u16)) -> bool {
        if self.hits.sheet_hit.in_scrollbar(column, row) {
            self.hits.sheet_click = None;
            self.hits.sheet_scrollbar_dragging = true;
            if let Some(index) = self.hits.sheet_hit.scrollbar_index_at(row) {
                self.select_sheet_index(index);
            }
            return true;
        }
        if let Some(tab_id) = self.hits.sheet_hit.tab_at(column, row) {
            self.hits.sheet_click = None;
            if let Overlay::Inbox { target_scope, .. } = &mut self.overlay {
                let scope_clone = target_scope.clone();
                let all = super::inbox::collect_items(self, scope_clone.as_ref());
                let tabs = super::inbox::tabs_for(&all, scope_clone.as_ref());
                if let Some((next_tab, _, _)) = tabs.into_iter().nth(tab_id)
                    && let Overlay::Inbox {
                        tab,
                        list,
                        confirm_delete,
                        ..
                    } = &mut self.overlay
                {
                    *tab = next_tab;
                    list.reset_selection();
                    *confirm_delete = None;
                }
            }
            return true;
        }
        if self.hits.sheet_hit.in_filter(column, row) {
            self.hits.sheet_click = None;
            if let Overlay::Inbox {
                filtering,
                confirm_delete,
                ..
            } = &mut self.overlay
            {
                *filtering = true;
                *confirm_delete = None;
            }
            return true;
        }

        let Some(index) = self.hits.sheet_hit.row_at(column, row) else {
            self.hits.sheet_click = None;
            return true;
        };
        let now = tokio::time::Instant::now();
        let confirmed = self
            .hits
            .sheet_click
            .is_some_and(|(prev, at)| prev == index && now - at <= DOUBLE_CLICK);
        self.hits.sheet_click = if confirmed { None } else { Some((index, now)) };

        if !self.select_sheet_index(index) {
            return true;
        }

        if !confirmed {
            return true;
        }
        match self.overlay {
            Overlay::Palette { .. } | Overlay::Files(_) => {
                if let Some(action) = self.accept_completion() {
                    self.on_action(action);
                }
            }
            Overlay::Workspace(_) => self.accept_workspace(),
            Overlay::Models(_)
            | Overlay::Network(_)
            | Overlay::Agents(_)
            | Overlay::Reasoning { .. } => {
                if let Some(action) = self.on_overlay_accept() {
                    self.on_action(action);
                }
            }
            Overlay::Inbox {
                ref tab,
                ref target_scope,
                ref list,
                ..
            } => {
                let all = super::inbox::collect_items(self, target_scope.as_ref());
                let shown = super::inbox::filter_items(&all, tab, &list.filter);
                if let Some(item) = shown.get(index) {
                    let target = item.target.clone();
                    self.jump_to_inbox_target(target);
                }
            }
            Overlay::None if !self.tasks_fallback_active() => {
                let answer = self.resident.current().and_then(|session| {
                    let interaction = session.interaction.as_ref()?;
                    if interaction.submitted || now < session.armed_at {
                        return None;
                    }
                    Some(if index == 0 {
                        super::Answer::Allow
                    } else {
                        super::Answer::Deny
                    })
                });
                if let Some(answer) = answer {
                    self.on_action(super::Action::Answer(answer));
                }
            }
            _ => {}
        }
        true
    }

    /// Handles left clicks inside the `/diff` split workspace using the shared
    /// [`crate::ui::views::split::SplitHitAreas`] geometry.
    fn click_diff_view(&mut self, (column, row): (u16, u16)) -> bool {
        use crate::ui::views::split::PaneFocus;
        let Overlay::Diff(diff) = &mut self.overlay else {
            return false;
        };
        if let Some((_, mode)) = diff
            .mode_tabs
            .iter()
            .find(|(area, _)| area.contains((column, row).into()))
        {
            let mode = *mode;
            self.select_diff_mode(mode);
            return true;
        }
        if let Some((_, location)) = diff
            .tabs
            .iter()
            .find(|(area, _)| area.contains((column, row).into()))
        {
            let location = *location;
            self.select_diff_location(location);
            return true;
        }
        if diff.hit.in_list(column, row) {
            diff.focus = PaneFocus::List;
            let matched_len = diff.matching_indices().len();
            if let Some(idx) = diff.hit.list_item_at(column, row, matched_len) {
                let changed = idx != diff.list.selected;
                diff.detail_open = true;
                if changed {
                    diff.select(idx);
                    self.load_selected_diff();
                }
            }
            return true;
        }
        if diff.hit.in_detail(column, row) {
            diff.focus = PaneFocus::Detail;
            diff.detail_open = true;
            return true;
        }
        false
    }

    fn scroll_sidebar_list_by(&mut self, delta: isize) {
        let Some(sidebar) = &self.sidebar else {
            return;
        };
        let (total, list_h, item_height) = match sidebar {
            Sidebar::Sessions(sb) => (
                self.picker_sessions_scoped(&sb.rows, sb.scope, &sb.list.filter)
                    .len(),
                usize::from(
                    sb.hit
                        .list_area
                        .height
                        .saturating_sub(sb.hit.list_header_rows),
                ),
                sb.hit.item_height.max(1),
            ),
            Sidebar::Tasks(tb) => {
                let all = async_tasks_for(self, &tb.root);
                let total = matching_async_tasks(self, &all, &tb.list.filter).len();
                let header_rows = if tb.hit.list_header_rows == 0 {
                    2
                } else {
                    tb.hit.list_header_rows
                };
                let list_h = usize::from(tb.hit.list_area.height.saturating_sub(header_rows));
                (total, list_h, tb.hit.item_height.max(1))
            }
        };
        let slots = (list_h / item_height).max(1);
        if let Some(sidebar) = &mut self.sidebar {
            sidebar.list_mut().scroll_viewport(delta, total, slots);
        }
    }

    /// Handles left clicks on `/sessions` or `/tasks` sidebar chrome (scope tabs,
    /// list items, and header `Tasks` / `Inbox` badges). Returns `false` for
    /// right-pane transcript body clicks so main `Ctrl+E` transcript selection
    /// and folding handle them directly.
    fn click_sidebar_chrome(&mut self, (column, row): (u16, u16)) -> bool {
        let pos = ratatui::layout::Position::new(column, row);
        match &self.sidebar {
            Some(Sidebar::Sessions(sb)) => {
                if let Some((_, scope)) = sb
                    .tab_hits
                    .iter()
                    .find(|(hit, _)| hit.contains(pos))
                    .copied()
                {
                    self.hits.sheet_click = None;
                    self.select_sessions_scope(scope);
                    return true;
                }
                if sb.tasks_hit.is_some_and(|hit| hit.contains(pos)) {
                    self.hits.sheet_click = None;
                    self.open_tasks_for_selected_session();
                    return true;
                }
                if sb.inbox_hit.is_some_and(|hit| hit.contains(pos)) {
                    self.hits.sheet_click = None;
                    self.open_inbox_for_selected_session();
                    return true;
                }
                if !sb.hit.in_list(column, row) {
                    return false;
                }
                let shown_targets: Vec<minicore_host_protocol::SessionRef> = self
                    .picker_sessions_scoped(&sb.rows, sb.scope, &sb.list.filter)
                    .into_iter()
                    .map(session_target)
                    .collect();
                let picked = sb
                    .hit
                    .list_item_at(column, row, shown_targets.len())
                    .map(|idx| (idx, shown_targets[idx].clone()));
                let prev_target = sb.selected_target.clone();
                if let Some(sb) = self.sessions_sidebar_mut() {
                    sb.focus = TaskFocus::List;
                }
                let Some((idx, target)) = picked else {
                    self.hits.sheet_click = None;
                    return true;
                };
                let now = tokio::time::Instant::now();
                let confirmed = prev_target.as_ref() == Some(&target)
                    && self
                        .hits
                        .sheet_click
                        .is_some_and(|(prev, at)| prev == idx && now - at <= DOUBLE_CLICK);
                self.hits.sheet_click = (!confirmed).then_some((idx, now));
                if let Some(sb) = self.sessions_sidebar_mut() {
                    sb.list.select(idx);
                    sb.selected_target = Some(target.clone());
                }
                self.activate_sidebar_session(target);
                if confirmed {
                    self.open_selected_session_full_view();
                }
                true
            }
            Some(Sidebar::Tasks(tb)) => {
                if tb.inbox_hit.is_some_and(|hit| hit.contains(pos)) {
                    self.hits.sheet_click = None;
                    self.open_inbox_for_selected_task();
                    return true;
                }
                if !tb.hit.in_list(column, row) {
                    return false;
                }
                let (picked, prev_target) = {
                    let all = async_tasks_for(self, &tb.root);
                    let shown = matching_async_tasks(self, &all, &tb.list.filter);
                    let picked = tb
                        .hit
                        .list_item_at(column, row, shown.len())
                        .map(|idx| (idx, shown[idx].open_target().map(|(child, _)| child)));
                    (picked, tb.selected_target.clone())
                };
                if let Some(tb) = self.tasks_sidebar_mut() {
                    tb.focus = TaskFocus::List;
                }
                let Some((idx, target)) = picked else {
                    self.hits.sheet_click = None;
                    return true;
                };
                let now = tokio::time::Instant::now();
                let confirmed = target == prev_target
                    && self
                        .hits
                        .sheet_click
                        .is_some_and(|(prev, at)| prev == idx && now - at <= DOUBLE_CLICK);
                self.hits.sheet_click = (!confirmed).then_some((idx, now));
                if let Some(tb) = self.tasks_sidebar_mut() {
                    tb.list.select(idx);
                    tb.selected_target = target;
                }
                self.activate_tasks_selection();
                if confirmed {
                    self.open_selected_delegation();
                }
                true
            }
            None => false,
        }
    }
}

/// The pane decides whether to pin its view; the transcript owns the fold.
fn toggle_fold(
    transcript: &mut Transcript,
    index: usize,
    header: bool,
    text: &str,
    (all_expanded, groups_expanded): (bool, bool),
    following: bool,
) -> Option<bool> {
    match transcript.grouping(index) {
        Grouping::Head { summary, open, .. }
            if header || (!(*open ^ groups_expanded) && summary.live) =>
        {
            let closed_live = !(*open ^ groups_expanded) && summary.live;
            let keep_follow = following && closed_live;
            let expand_search = closed_live
                && !header
                && summary
                    .latest
                    .as_ref()
                    .is_some_and(|(_, preview)| preview.starts_with("search "));
            transcript.toggle_group(index);
            if expand_search {
                transcript.expand_group_latest_web_search(index);
            }
            return Some(keep_follow);
        }
        Grouping::Tail {
            summary: Some(_), ..
        } if header => {
            transcript.toggle_group(index);
            return Some(false);
        }
        _ => {}
    }
    match transcript.blocks().get(index) {
        Some(Block::Tool(call)) if call.is_expanded(all_expanded) || !text.is_empty() => {
            if let Some(Block::Tool(call)) = transcript.block_mut(index) {
                call.toggle_expanded(all_expanded);
                return Some(false);
            }
        }
        Some(Block::WebSearch(step)) if step.is_expanded(all_expanded) || !text.is_empty() => {
            if let Some(Block::WebSearch(step)) = transcript.block_mut(index) {
                step.toggle_expanded(all_expanded);
                return Some(false);
            }
        }
        Some(Block::Assistant { .. })
            if text.starts_with(crate::ui::rails::RAIL) || text.starts_with('∴') =>
        {
            if let Some(Block::Assistant { expanded, .. }) = transcript.block_mut(index) {
                let open = !expanded.unwrap_or(all_expanded);
                *expanded = (open != all_expanded).then_some(open);
                return Some(false);
            }
        }
        Some(Block::Compaction { summary, .. })
            if (header || !text.is_empty()) && !summary.trim().is_empty() =>
        {
            if let Some(Block::Compaction { expanded, .. }) = transcript.block_mut(index) {
                let open = !expanded.unwrap_or(all_expanded);
                *expanded = (open != all_expanded).then_some(open);
                return Some(false);
            }
        }
        Some(Block::AgentMessage { .. }) => {
            if let Some(Block::AgentMessage { expanded, .. }) = transcript.block_mut(index) {
                let open = !expanded.unwrap_or(all_expanded);
                *expanded = (open != all_expanded).then_some(open);
                return Some(false);
            }
        }
        _ => {}
    }
    None
}
