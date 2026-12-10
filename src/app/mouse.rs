//! Mouse: wheel scrolling, the scrollbar, click-to-open, and drag, word or
//! line selection that copies on release.

use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};

use super::overlay::{TaskFocus, async_tasks, matching_async_tasks, session_target};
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
                    self.drag_scroll = None;
                    if self.on_usage_mouse(cell, true, 0) {
                        self.press = None;
                        self.selection = None;
                        true
                    } else if self
                        .view_surface
                        .as_ref()
                        .is_some_and(|s| s.area.contains(cell.into()))
                    {
                        self.press_view_at(cell);
                        true
                    } else {
                        self.press = None;
                        self.selection = None;
                        false
                    }
                }
                MouseEventKind::Drag(MouseButton::Left)
                    if self.press.as_ref().is_some_and(|press| press.is_view) =>
                {
                    self.extend_selection(cell);
                    self.update_drag_scroll(cell);
                    true
                }
                MouseEventKind::Up(MouseButton::Left)
                    if self.press.as_ref().is_some_and(|press| press.is_view) =>
                {
                    self.drag_scroll = None;
                    self.extend_selection(cell);
                    if let Some(drag) = self.selection {
                        self.copy_selection(drag);
                    }
                    true
                }
                MouseEventKind::ScrollUp => {
                    self.drag_scroll = None;
                    self.on_usage_mouse(cell, false, -1)
                }
                MouseEventKind::ScrollDown => {
                    self.drag_scroll = None;
                    self.on_usage_mouse(cell, false, 1)
                }
                _ => false,
            };
        }
        // Dragging or releasing a sheet's right-edge scrollbar updates selection smoothly.
        if self.sheet_scrollbar_dragging {
            match mouse.kind {
                MouseEventKind::Drag(MouseButton::Left) => {
                    if let Some(index) = self.sheet_hit.scrollbar_index_at(cell.1) {
                        self.select_sheet_index(index);
                    }
                    return true;
                }
                MouseEventKind::Up(MouseButton::Left) => {
                    self.sheet_scrollbar_dragging = false;
                    return true;
                }
                _ => {
                    self.sheet_scrollbar_dragging = false;
                }
            }
        }
        // Single-click selects and double-click confirms on any bottom sheet
        // (Models, Agents, Reasoning, Approval, Unconfirmed, Inbox,
        // Workspace) and on the floating `/` command and `@` file semi-popups.
        if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left))
            && self.sheet_hit.contains(cell.0, cell.1)
        {
            self.composer_dragging = false;
            if self.sessions_sidebar_visible()
                && let Some(sb) = &mut self.sessions_sidebar
            {
                sb.focus = TaskFocus::Composer;
                sb.detail_open = true;
            }
            if let Some((focus, detail_open)) = self.overlay.split_focus_mut() {
                *focus = TaskFocus::Composer;
                *detail_open = true;
            }
            return self.click_sheet(cell);
        }
        if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left)) && self.overlay.is_none() {
            let pos = ratatui::layout::Position::new(cell.0, cell.1);
            if !self.user_queue_hit.is_empty() && self.user_queue_hit.contains(pos) {
                self.open_inbox(super::inbox::InboxTab::User, None);
                return true;
            }
            if !self.inbox_badge_hit.is_empty() && self.inbox_badge_hit.contains(pos) {
                self.open_inbox(super::inbox::InboxTab::Agent, None);
                return true;
            }
            if !self.workspace_hit.is_empty() && self.workspace_hit.contains(pos) {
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
        let split_conversation = self.overlay.is_split_conversation();
        let inspector_text_interaction = split_conversation
            && self.inspected_session().is_some_and(|session| {
                session
                    .interaction
                    .as_ref()
                    .is_some_and(|pending| pending.is_text() && !pending.submitted)
            });
        let inspector_editor = split_conversation
            && ((!self.inspected_has_interaction() && self.inspected_can_send())
                || inspector_text_interaction);
        let editor = (inspector_editor
            || ((!self.has_interaction()
                || uncertain_edit
                || self.resident.current().is_some_and(|session| {
                    session
                        .interaction
                        .as_ref()
                        .is_some_and(|pending| pending.is_text())
                }))
                && matches!(
                    self.overlay,
                    Overlay::None
                        | Overlay::Palette { .. }
                        | Overlay::Unconfirmed {
                            mode: super::unconfirmed::ReviewMode::Edit(_),
                            ..
                        }
                )))
            && (self.fatal.is_none() || uncertain_edit)
            && !self.composer_area.is_empty();
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left)
                if editor
                    && self
                        .composer_area
                        .contains(ratatui::layout::Position::new(cell.0, cell.1)) =>
            {
                if self.sessions_sidebar_visible()
                    && let Some(sb) = &mut self.sessions_sidebar
                {
                    sb.focus = TaskFocus::Composer;
                    sb.detail_open = true;
                    self.sheet_click = None;
                }
                if let Some((focus, detail_open)) = self.overlay.split_focus_mut() {
                    *focus = TaskFocus::Composer;
                    *detail_open = true;
                    self.sheet_click = None;
                }
                self.press = None;
                self.selection = None;
                self.drag_scroll = None;
                self.scrollbar_grab = None;
                self.task_inspector.scrollbar_grab = None;
                self.place_composer_cursor(cell, mouse.modifiers.contains(KeyModifiers::SHIFT));
                self.composer_dragging = true;
                return true;
            }
            MouseEventKind::Drag(MouseButton::Left) | MouseEventKind::Up(MouseButton::Left)
                if self.composer_dragging =>
            {
                if editor {
                    self.place_composer_cursor(cell, true);
                }
                // Like a transcript selection, a draft one is copied on release.
                if matches!(mouse.kind, MouseEventKind::Up(_)) {
                    self.composer_dragging = false;
                    if let Some(text) = self.active_editor().selected_text() {
                        self.copy(text.to_owned());
                    }
                }
                return true;
            }
            MouseEventKind::Down(_) => {
                self.composer_dragging = false;
                self.active_editor_mut().clear_selection();
            }
            _ => {}
        }
        if !split_conversation {
            self.task_inspector.scrollbar_grab = None;
        }
        // A full-screen view hides the transcript the press would land on.
        let view = self.overlay.is_view();
        match mouse.kind {
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                self.drag_scroll = None;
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
                        if self.sessions_sidebar_visible()
                            && self
                                .sessions_sidebar
                                .as_ref()
                                .is_some_and(|sb| sb.hit.in_list(cell.0, cell.1))
                        {
                            self.sheet_click = None;
                            self.scroll_sessions_list_by(delta);
                        } else {
                            self.scroll_by(delta);
                        }
                    }
                    _ if split_conversation => {
                        self.sheet_click = None;
                        if self.task_inspector.hit.in_list(cell.0, cell.1) {
                            self.scroll_tasks_list_by(delta);
                        } else {
                            self.inspector_scroll_by(delta);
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
                    | Overlay::Help { .. }
                    | Overlay::Context { .. }
                    | Overlay::SessionInfo { .. }
                    | Overlay::Remote { .. } => self.scroll_view(delta),
                    _ => self.overlay_move(delta.signum()),
                }
                true
            }
            MouseEventKind::Down(MouseButton::Left) if split_conversation => {
                self.drag_scroll = None;
                if !self.task_inspector.hit.in_list(cell.0, cell.1) {
                    self.sheet_click = None;
                }
                if let Some((origin_y, start, len)) = self.inspector_scrollbar_thumb(cell) {
                    if let Some((focus, detail_open)) = self.overlay.split_focus_mut() {
                        *focus = TaskFocus::Detail;
                        *detail_open = true;
                    }
                    self.press = None;
                    self.selection = None;
                    let at = (cell.1 - origin_y) as usize;
                    // Clicking on the track jumps the thumb's centre there;
                    // pressing on the thumb grabs it at the clicked offset.
                    let grab = if (start..start + len).contains(&at) {
                        at - start
                    } else {
                        len / 2
                    };
                    self.task_inspector.scrollbar_grab = Some(grab);
                    self.drag_inspector_scrollbar(cell.1, grab);
                    true
                } else if self
                    .view_surface
                    .as_ref()
                    .is_some_and(|s| s.area.contains(cell.into()))
                {
                    self.task_inspector.scrollbar_grab = None;
                    if let Some((focus, detail_open)) = self.overlay.split_focus_mut() {
                        *focus = TaskFocus::Detail;
                        *detail_open = true;
                    }
                    self.press_view_at(cell);
                    true
                } else if self.task_inspector.hit.in_detail(cell.0, cell.1)
                    && self
                        .task_inspector
                        .layout
                        .viewport
                        .area()
                        .contains(cell.into())
                {
                    self.task_inspector.scrollbar_grab = None;
                    if let Some((focus, detail_open)) = self.overlay.split_focus_mut() {
                        *focus = TaskFocus::Detail;
                        *detail_open = true;
                    }
                    self.press_at(cell);
                    true
                } else {
                    self.task_inspector.scrollbar_grab = None;
                    self.press = None;
                    self.selection = None;
                    self.click_task_inspector(cell);
                    true
                }
            }
            MouseEventKind::Drag(MouseButton::Left)
                if split_conversation && self.task_inspector.scrollbar_grab.is_some() =>
            {
                if let Some(grab) = self.task_inspector.scrollbar_grab {
                    self.drag_inspector_scrollbar(cell.1, grab);
                }
                true
            }
            MouseEventKind::Up(MouseButton::Left)
                if split_conversation && self.task_inspector.scrollbar_grab.take().is_some() =>
            {
                self.scrolled_at = Some(tokio::time::Instant::now());
                true
            }
            MouseEventKind::Drag(MouseButton::Left) | MouseEventKind::Up(MouseButton::Left)
                if split_conversation
                    && self.press.as_ref().is_some_and(|press| {
                        press.is_view
                            || (self
                                .task_inspector
                                .hit
                                .in_detail(press.cell.0, press.cell.1)
                                && self
                                    .task_inspector
                                    .layout
                                    .viewport
                                    .area()
                                    .contains(press.cell.into()))
                    }) =>
            {
                self.extend_selection(cell);
                if matches!(mouse.kind, MouseEventKind::Up(_)) {
                    self.drag_scroll = None;
                    if let Some(drag) = self.selection {
                        self.copy_selection(drag);
                    } else if self
                        .press
                        .as_ref()
                        .is_some_and(|press| !press.is_view && press.clicks == 1)
                        && self.click_task_inspector(cell)
                    {
                        self.press = None;
                    }
                } else {
                    self.update_drag_scroll(cell);
                }
                true
            }
            MouseEventKind::Moved if split_conversation => {
                let on_thumb = self.inspector_scrollbar_thumb(cell).is_some();
                if on_thumb {
                    self.scrolled_at = Some(tokio::time::Instant::now());
                }
                on_thumb
            }
            MouseEventKind::Down(MouseButton::Left) if matches!(self.overlay, Overlay::Diff(_)) => {
                self.drag_scroll = None;
                let in_detail = self
                    .view_surface
                    .as_ref()
                    .is_some_and(|s| s.area.contains(cell.into()));
                let handled = self.click_diff_view(cell);
                if in_detail {
                    self.press_view_at(cell);
                    true
                } else {
                    self.press = None;
                    self.selection = None;
                    handled
                }
            }
            MouseEventKind::Down(MouseButton::Left)
                if view
                    && self
                        .view_surface
                        .as_ref()
                        .is_some_and(|s| s.area.contains(cell.into())) =>
            {
                self.drag_scroll = None;
                self.press_view_at(cell);
                true
            }
            MouseEventKind::Drag(MouseButton::Left)
                if view && self.press.as_ref().is_some_and(|press| press.is_view) =>
            {
                self.extend_selection(cell);
                self.update_drag_scroll(cell);
                true
            }
            MouseEventKind::Up(MouseButton::Left)
                if view && self.press.as_ref().is_some_and(|press| press.is_view) =>
            {
                self.drag_scroll = None;
                self.extend_selection(cell);
                if let Some(drag) = self.selection {
                    self.copy_selection(drag);
                }
                true
            }
            _ if view => false,
            MouseEventKind::Moved => {
                let on_thumb = self.scrollbar_thumb(cell).is_some();
                if on_thumb {
                    self.scrolled_at = Some(tokio::time::Instant::now());
                }
                on_thumb
            }
            MouseEventKind::Down(MouseButton::Left) => {
                self.drag_scroll = None;
                if self.sessions_sidebar_visible() && self.click_sessions_sidebar_chrome(cell) {
                    self.press = None;
                    self.selection = None;
                    return true;
                }
                if self.sessions_sidebar_visible()
                    && self
                        .sessions_sidebar
                        .as_ref()
                        .is_some_and(|sb| sb.hit.in_detail(cell.0, cell.1))
                    && let Some(sb) = &mut self.sessions_sidebar
                {
                    sb.focus = TaskFocus::Detail;
                    sb.detail_open = true;
                    self.sheet_click = None;
                }
                if let Some((start, len)) = self.scrollbar_thumb(cell) {
                    let at = (cell.1 - self.layout.viewport.origin.1) as usize;
                    // A press on the track jumps the thumb's centre there.
                    let grab = match (start..start + len).contains(&at) {
                        true => at - start,
                        false => len / 2,
                    };
                    self.scrollbar_grab = Some(grab);
                    self.drag_scrollbar(cell.1, grab);
                } else {
                    self.press_at(cell);
                }
                true
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                if let Some(grab) = self.scrollbar_grab {
                    self.drag_scrollbar(cell.1, grab);
                } else {
                    self.extend_selection(cell);
                    self.update_drag_scroll(cell);
                }
                true
            }
            MouseEventKind::Up(MouseButton::Left) => {
                self.drag_scroll = None;
                if self.scrollbar_grab.take().is_some() {
                    self.scrolled_at = Some(tokio::time::Instant::now());
                    return true;
                }
                self.extend_selection(cell);
                if let Some(drag) = self.selection {
                    self.copy_selection(drag);
                } else if self
                    .press
                    .as_ref()
                    .is_some_and(|press| press.clicks == 1 && press.cell == cell)
                    && self.click_transcript(cell)
                {
                    // A click that toggled or followed a transcript control does
                    // not start a double-click word selection.
                    self.press = None;
                }
                true
            }
            _ => false,
        }
    }

    fn place_composer_cursor(&mut self, cell: (u16, u16), extend: bool) {
        let area = self.composer_area;
        let row = (cell.1 as isize - area.y as isize).clamp(-1, area.height as isize);
        let column = cell
            .0
            .saturating_sub(area.x)
            .min(area.width.saturating_sub(1));
        let at = crate::ui::composer::hit_test_row(
            self.active_editor(),
            area.width,
            self.composer_max_rows,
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
            self.selection = None;
            self.press = None;
            return;
        };
        let text = layout.doc_text(point.row).unwrap_or_default();
        self.record_press(cell, point, area.x, &text, false);
    }

    /// A left press inside any full-screen scrollable page (`/diff`, `/help`,
    /// `/error`, `/context`, `/session`, `/usage`, `/remote`, Tasks fallback).
    fn press_view_at(&mut self, cell: (u16, u16)) {
        let Some(surface) = self.view_surface.clone() else {
            self.selection = None;
            self.press = None;
            return;
        };
        let Some(point) =
            selection::point_from_screen(surface.area, surface.scroll, surface.total_rows, cell)
        else {
            self.selection = None;
            self.press = None;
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
        let clicks = match &self.press {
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
        self.selection = cells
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
        self.press = Some(Press {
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
            let s = self.view_surface.as_ref()?;
            Some((s.area, s.scroll, s.total_rows, false))
        } else {
            let layout = self.selection_layout();
            let area = layout.viewport.area();
            let can_load_older = if self.overlay.is_split_conversation() {
                self.inspected_session().is_some_and(|session| {
                    session
                        .history
                        .as_ref()
                        .is_some_and(|w| w.next_cursor.is_some())
                })
            } else {
                self.resident.current().is_some_and(|session| {
                    session
                        .history
                        .as_ref()
                        .is_some_and(|w| w.next_cursor.is_some())
                })
            };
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
        let Some(press) = self.press.clone() else {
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
        self.selection = if press.point == to && press.cell == cell {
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
        let Some(press) = self.press.as_ref() else {
            self.drag_scroll = None;
            return;
        };
        if press.clicks != 1 {
            self.drag_scroll = None;
            return;
        }
        let is_view = press.is_view;
        let Some((area, top, total, can_load_older)) = self.selection_surface_bounds(is_view)
        else {
            self.drag_scroll = None;
            return;
        };
        if area.is_empty() || total == 0 {
            self.drag_scroll = None;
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
            self.drag_scroll = None;
            return;
        };
        let now = tokio::time::Instant::now();
        match &mut self.drag_scroll {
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
        let Some(edge) = self.drag_scroll else {
            return;
        };
        let Some(press) = self.press.as_ref() else {
            self.drag_scroll = None;
            return;
        };
        let is_view = press.is_view;
        let now = tokio::time::Instant::now();
        if now < edge.next_step_at() {
            return;
        }
        let step = edge.step_lines(now);
        if let Some(active) = &mut self.drag_scroll {
            active.last_step_at = now;
        }
        if !self.apply_drag_scroll_step(edge.dir, step, edge.last_cell, is_view) {
            self.drag_scroll = None;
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
                .view_surface
                .as_ref()
                .map(|s| (s.area, s.scroll, s.total_rows))
            else {
                return false;
            };
            let max_top = total.saturating_sub(usize::from(area.height));
            let new_top = old_top.saturating_add_signed(delta).min(max_top);
            let actual_delta = new_top as isize - old_top as isize;
            if self.overlay.is_split_conversation() {
                self.task_inspector.fallback_scroll = new_top;
                self.scrolled_at = Some(tokio::time::Instant::now());
            } else if actual_delta != 0 {
                self.scroll_view(actual_delta);
            }
            if let Some(surface) = &mut self.view_surface {
                surface.scroll = new_top;
            }
            self.extend_selection(last_cell);
            return if dir > 0 {
                new_top < max_top
            } else {
                new_top > 0
            };
        }
        let inspector = self.overlay.is_split_conversation();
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
        if inspector {
            self.inspector_scroll_to(new_top);
            self.task_inspector.layout.viewport.top = new_top;
        } else {
            self.scroll_to(new_top);
            self.layout.viewport.top = new_top;
        }
        self.extend_selection(last_cell);
        let can_load_older = if inspector {
            self.inspected_session().is_some_and(|session| {
                session
                    .history
                    .as_ref()
                    .is_some_and(|w| w.next_cursor.is_some())
            })
        } else {
            self.resident.current().is_some_and(|session| {
                session
                    .history
                    .as_ref()
                    .is_some_and(|w| w.next_cursor.is_some())
            })
        };
        if dir > 0 {
            new_top < max_top
        } else {
            new_top > 0 || can_load_older
        }
    }

    /// The thumb's rows when `cell` is on the transcript's scrollbar column
    /// and there is something to scroll.
    fn scrollbar_thumb(&self, (column, row): (u16, u16)) -> Option<(usize, usize)> {
        let viewport = self.layout.viewport;
        let area = viewport.area();
        let on_bar = column == viewport.scrollbar_x && row >= area.y && row < area.bottom();
        on_bar
            .then(|| scrollbar::thumb(viewport.height, self.layout.total_rows(), viewport.top))
            .flatten()
    }

    /// Scrolls so the held thumb, `grab` rows below its top, follows the pointer.
    fn drag_scrollbar(&mut self, row: u16, grab: usize) {
        let viewport = self.layout.viewport;
        let total = self.layout.total_rows();
        let Some((_, len)) = scrollbar::thumb(viewport.height, total, viewport.top) else {
            return;
        };
        let first = row as isize - viewport.origin.1 as isize - grab as isize;
        self.scroll_to(scrollbar::thumb_top(viewport.height, total, len, first));
    }

    /// The Tasks inspector detail scrollbar's `(origin_y, thumb_start, thumb_len)`
    /// when `cell` lies on its right-hand scrollbar column and the pane overflows.
    fn inspector_scrollbar_thumb(&self, (column, row): (u16, u16)) -> Option<(u16, usize, usize)> {
        if let Some((area, total)) = self.task_inspector.fallback_scrollbar {
            let scrollbar_x = area.right().saturating_sub(1);
            let on_bar = column == scrollbar_x && row >= area.y && row < area.bottom();
            return on_bar
                .then(|| {
                    scrollbar::thumb(
                        usize::from(area.height),
                        total,
                        self.task_inspector.fallback_scroll,
                    )
                    .map(|(start, len)| (area.y, start, len))
                })
                .flatten();
        }
        let viewport = self.task_inspector.layout.viewport;
        let area = viewport.area();
        let on_bar = !area.is_empty()
            && column == viewport.scrollbar_x
            && row >= area.y
            && row < area.bottom();
        on_bar
            .then(|| {
                scrollbar::thumb(
                    viewport.height,
                    self.task_inspector.layout.total_rows(),
                    viewport.top,
                )
                .map(|(start, len)| (viewport.origin.1, start, len))
            })
            .flatten()
    }

    /// Scrolls the Tasks inspector detail pane so the held scrollbar thumb
    /// tracks the pointer row.
    fn drag_inspector_scrollbar(&mut self, row: u16, grab: usize) {
        if let Some((area, total)) = self.task_inspector.fallback_scrollbar {
            let height = usize::from(area.height);
            let Some((_, len)) =
                scrollbar::thumb(height, total, self.task_inspector.fallback_scroll)
            else {
                return;
            };
            let first = row as isize - area.y as isize - grab as isize;
            self.task_inspector.fallback_scroll = scrollbar::thumb_top(height, total, len, first);
            self.scrolled_at = Some(tokio::time::Instant::now());
            return;
        }
        let viewport = self.task_inspector.layout.viewport;
        let total = self.task_inspector.layout.total_rows();
        let Some((_, len)) = scrollbar::thumb(viewport.height, total, viewport.top) else {
            return;
        };
        let first = row as isize - viewport.origin.1 as isize - grab as isize;
        self.inspector_scroll_to(scrollbar::thumb_top(viewport.height, total, len, first));
    }

    /// Whether `cell` is on the jump label, which shows while the view is
    /// detached from the tail.
    fn on_jump_label(&self, (column, row): (u16, u16)) -> bool {
        let viewport = self.layout.viewport;
        let area = viewport.area();
        viewport.top + viewport.height < self.layout.total_rows()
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
            self.scroll = Scroll::Follow;
            return true;
        }
        let Some((index, line)) = self.layout.hit(column, row) else {
            return false;
        };
        // Block 0's rows start with the welcome header.
        let header = if index == 0 {
            self.layout.state.header_rows
        } else {
            0
        };
        if line < header {
            return false;
        }
        if self.layout.viewport.area().contains((column, row).into())
            && let Some(columns) = self
                .layout
                .row_line(row)
                .and_then(crate::ui::markdown::preview_columns)
            && columns.contains(&usize::from(column - self.layout.viewport.origin.0))
            && let Some(Block::Assistant { text, .. }) = self
                .resident
                .current()
                .and_then(|session| session.transcript.blocks().get(index))
        {
            let ordinal = self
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
        let all_expanded = self.tools_expanded;
        let groups_expanded = self.groups_expanded;
        let text = self
            .layout
            .row_text(row)
            .unwrap_or_default()
            .trim()
            .to_owned();
        let height = self.layout.content_height(index);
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
        let following = matches!(self.scroll, Scroll::Follow);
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
                persistence_fault,
                ..
            }) if !reason.is_empty() => {
                let mut text = format!(
                    "Agent: {}\nSession: {}\nTurn: {turn_id}\n\n{}{reason}",
                    session.info.agent_id,
                    session.info.id,
                    fault_code
                        .map(|code| format!("[{code}] "))
                        .unwrap_or_default()
                );
                if let Some(save) = persistence_fault {
                    text.push_str("\n\nPersistence fault:\n");
                    text.push_str(save);
                }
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
        if self.task_palette_open() {
            self.task_inspector.slash_selected = index;
            return true;
        }
        match &mut self.overlay {
            Overlay::Palette { selected }
            | Overlay::Files { selected, .. }
            | Overlay::Workspace { selected, .. }
            | Overlay::Models { selected, .. }
            | Overlay::Network { selected, .. }
            | Overlay::Agents { selected, .. }
            | Overlay::AgentDelete { selected, .. }
            | Overlay::Reasoning { selected }
            | Overlay::Inbox { selected, .. }
            | Overlay::Unconfirmed { selected, .. } => {
                *selected = index;
                true
            }
            Overlay::None => {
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
            Overlay::Delegations { .. } => {
                if let Some(session) = self.inspected_session_mut()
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
        if self.sheet_hit.in_scrollbar(column, row) {
            self.sheet_click = None;
            self.sheet_scrollbar_dragging = true;
            if let Some(index) = self.sheet_hit.scrollbar_index_at(row) {
                self.select_sheet_index(index);
            }
            return true;
        }
        if let Some(tab_id) = self.sheet_hit.tab_at(column, row) {
            self.sheet_click = None;
            if let Overlay::Inbox { target_scope, .. } = &mut self.overlay {
                let scope_clone = target_scope.clone();
                let all = super::inbox::collect_items(self, scope_clone.as_ref());
                let tabs = super::inbox::tabs_for(&all, scope_clone.as_ref());
                if let Some((next_tab, _, _)) = tabs.into_iter().nth(tab_id)
                    && let Overlay::Inbox {
                        tab,
                        selected,
                        confirm_delete,
                        ..
                    } = &mut self.overlay
                {
                    *tab = next_tab;
                    *selected = 0;
                    *confirm_delete = None;
                }
            }
            return true;
        }
        if self.sheet_hit.in_filter(column, row) {
            self.sheet_click = None;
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

        let Some(index) = self.sheet_hit.row_at(column, row) else {
            self.sheet_click = None;
            return true;
        };
        let now = tokio::time::Instant::now();
        let confirmed = self
            .sheet_click
            .is_some_and(|(prev, at)| prev == index && now - at <= DOUBLE_CLICK);
        self.sheet_click = if confirmed { None } else { Some((index, now)) };

        if !self.select_sheet_index(index) {
            return true;
        }

        if !confirmed {
            return true;
        }
        match self.overlay {
            Overlay::Palette { .. } | Overlay::Files { .. } => {
                if let Some(action) = self.accept_completion() {
                    self.on_action(action);
                }
            }
            _ if self.task_palette_open() => {
                self.accept_task_completion(true);
            }
            Overlay::Workspace { .. } => self.accept_workspace(),
            Overlay::Models { .. }
            | Overlay::Network { .. }
            | Overlay::Agents { .. }
            | Overlay::Reasoning { .. } => {
                if let Some(action) = self.on_overlay_accept() {
                    self.on_action(action);
                }
            }
            Overlay::Inbox {
                ref tab,
                ref target_scope,
                ref filter,
                ..
            } => {
                let all = super::inbox::collect_items(self, target_scope.as_ref());
                let shown = super::inbox::filter_items(&all, tab, filter);
                if let Some(item) = shown.get(index) {
                    let target = item.target.clone();
                    self.jump_to_inbox_target(target);
                }
            }
            Overlay::None | Overlay::Delegations { .. } => {
                let target_session = if matches!(self.overlay, Overlay::Delegations { .. }) {
                    self.inspected_session()
                } else {
                    self.resident.current()
                };
                let answer = target_session.and_then(|session| {
                    let interaction = session.interaction.as_ref()?;
                    if interaction.submitted || now < session.armed_at {
                        return None;
                    }
                    let approval = matches!(
                        interaction.request(),
                        minicore_host_core::InteractionRequestData::Approval { .. }
                    );
                    Some(if approval {
                        if index == 0 {
                            super::Answer::Allow
                        } else {
                            super::Answer::Deny
                        }
                    } else {
                        super::Answer::Choice(index)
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
                let changed = idx != diff.selected;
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

    fn scroll_sessions_list_by(&mut self, delta: isize) {
        let Some(sb) = &self.sessions_sidebar else {
            return;
        };
        let total = self
            .picker_sessions_scoped(&sb.rows, sb.scope, &sb.filter)
            .len();
        let list_h = usize::from(
            sb.hit
                .list_area
                .height
                .saturating_sub(sb.hit.list_header_rows),
        );
        let slots = (list_h / sb.hit.item_height.max(1)).max(1);
        let max_first = total.saturating_sub(slots);
        if let Some(sb) = &mut self.sessions_sidebar {
            sb.list_scroll = sb.list_scroll.saturating_add_signed(delta).min(max_first);
            sb.list_free_scroll = true;
        }
    }

    fn scroll_tasks_list_by(&mut self, delta: isize) {
        let Overlay::Delegations { filter, .. } = &self.overlay else {
            return;
        };
        let all = async_tasks(self);
        let total = matching_async_tasks(self, &all, filter).len();
        let hit = &self.task_inspector.hit;
        let header_rows = if hit.list_header_rows == 0 {
            2
        } else {
            hit.list_header_rows
        };
        let list_h = usize::from(hit.list_area.height.saturating_sub(header_rows));
        let slots = (list_h / hit.item_height.max(1)).max(1);
        let max_first = total.saturating_sub(slots);
        self.task_inspector.list_scroll = self
            .task_inspector
            .list_scroll
            .saturating_add_signed(delta)
            .min(max_first);
        self.task_inspector.list_free_scroll = true;
    }

    /// Handles left clicks on `/sessions` sidebar chrome (scope tabs, list items,
    /// and header `Tasks` / `Inbox` badges). Returns `false` for right-pane
    /// transcript body clicks so main `Ctrl+E` transcript selection/folding handles them.
    fn click_sessions_sidebar_chrome(&mut self, (column, row): (u16, u16)) -> bool {
        let pos = ratatui::layout::Position::new(column, row);
        let Some(sb) = &self.sessions_sidebar else {
            return false;
        };
        if let Some((_, scope)) = sb
            .tab_hits
            .iter()
            .find(|(hit, _)| hit.contains(pos))
            .copied()
        {
            self.sheet_click = None;
            self.select_sessions_scope(scope);
            return true;
        }
        if sb.tasks_hit.is_some_and(|hit| hit.contains(pos)) {
            self.sheet_click = None;
            self.open_tasks_for_selected_session();
            return true;
        }
        if sb.inbox_hit.is_some_and(|hit| hit.contains(pos)) {
            self.sheet_click = None;
            self.open_inbox_for_selected_session();
            return true;
        }
        if !sb.hit.in_list(column, row) {
            return false;
        }
        let shown_targets: Vec<minicore_host_protocol::SessionRef> = self
            .picker_sessions_scoped(&sb.rows, sb.scope, &sb.filter)
            .into_iter()
            .map(session_target)
            .collect();
        let picked = sb
            .hit
            .list_item_at(column, row, shown_targets.len())
            .map(|idx| (idx, shown_targets[idx].clone()));
        let prev_target = sb.selected_target.clone();
        if let Some(sb) = &mut self.sessions_sidebar {
            sb.focus = TaskFocus::List;
        }
        let Some((idx, target)) = picked else {
            self.sheet_click = None;
            return true;
        };
        let now = tokio::time::Instant::now();
        let confirmed = prev_target.as_ref() == Some(&target)
            && self
                .sheet_click
                .is_some_and(|(prev, at)| prev == idx && now - at <= DOUBLE_CLICK);
        self.sheet_click = (!confirmed).then_some((idx, now));
        if let Some(sb) = &mut self.sessions_sidebar {
            sb.selected = idx;
            sb.selected_target = Some(target.clone());
            sb.list_free_scroll = false;
        }
        self.activate_sidebar_session(target);
        if confirmed {
            self.open_selected_session_full_view();
        }
        true
    }

    /// Handles left clicks in `Ctrl+B` Tasks: list rows, header actions,
    /// focusing the right conversation, jumping to tail, or toggling folds.
    /// Plain text returns false so successive clicks can select a word or row.
    fn click_task_inspector(&mut self, (column, row): (u16, u16)) -> bool {
        let pos = ratatui::layout::Position::new(column, row);
        if let Some(hit) = self.task_inspector.inbox_hit
            && hit.contains(pos)
        {
            self.sheet_click = None;
            self.open_inbox_for_selected_task();
            return true;
        }
        if self.task_inspector.hit.in_list(column, row) {
            self.click_inspector_list(column, row);
            return true;
        }
        if !self.task_inspector.hit.in_detail(column, row) {
            return false;
        }
        if let Some((focus, detail_open)) = self.overlay.split_focus_mut() {
            *focus = TaskFocus::Detail;
            *detail_open = true;
        }
        if self.on_inspector_jump_label((column, row)) {
            self.task_inspector.scroll = Scroll::Follow;
            return true;
        }
        let Some((index, line)) = self.task_inspector.layout.hit(column, row) else {
            return false;
        };
        let all_expanded = self.tools_expanded;
        let groups_expanded = self.groups_expanded;
        let text = self
            .task_inspector
            .layout
            .row_text(row)
            .unwrap_or_default()
            .trim()
            .to_owned();
        let following = matches!(self.task_inspector.scroll, Scroll::Follow);
        let Some(session) = self.inspected_session_mut() else {
            return false;
        };
        if let Some(keep_follow) = toggle_fold(
            &mut session.transcript,
            index,
            line == 0,
            &text,
            (all_expanded, groups_expanded),
            following,
        ) {
            if !keep_follow {
                self.inspector_pin_view();
            }
            return true;
        }
        false
    }

    fn click_inspector_list(&mut self, column: u16, row: u16) {
        let Overlay::Delegations { filter, .. } = &self.overlay else {
            return;
        };
        let all = async_tasks(self);
        let shown = matching_async_tasks(self, &all, filter);
        let picked = self
            .task_inspector
            .hit
            .list_item_at(column, row, shown.len())
            .map(|idx| (idx, shown[idx].open_target().map(|(child, _)| child)));
        if let Some((focus, _)) = self.overlay.split_focus_mut() {
            *focus = TaskFocus::List;
        }
        let Some((idx, target)) = picked else {
            self.sheet_click = None;
            return;
        };
        let now = tokio::time::Instant::now();
        let confirmed = target == self.task_inspector.target
            && self
                .sheet_click
                .is_some_and(|(prev, at)| prev == idx && now - at <= DOUBLE_CLICK);
        self.sheet_click = (!confirmed).then_some((idx, now));
        if let Overlay::Delegations { selected, .. } = &mut self.overlay {
            *selected = idx;
        }
        self.task_inspector.list_free_scroll = false;
        self.ensure_inspector_session();
        if confirmed {
            self.open_selected_delegation();
        }
    }

    fn on_inspector_jump_label(&self, (column, row): (u16, u16)) -> bool {
        let viewport = self.task_inspector.layout.viewport;
        let area = viewport.area();
        viewport.top + viewport.height < self.task_inspector.layout.total_rows()
            && row + 1 == area.bottom()
            && column
                .checked_sub(area.x)
                .is_some_and(|col| scrollbar::jump_label(area.width).contains(&col))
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
