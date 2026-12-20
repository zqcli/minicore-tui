//! Mouse: wheel scrolling, the scrollbar, click-to-open, and drag, word or
//! line selection that copies on release.

mod drag;
mod selection;
mod sheet;
mod sidebar;
mod transcript;

#[cfg(test)]
mod links;

use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};

use super::overlay::TaskFocus;
use super::{App, Overlay, Press};

impl Press {
    /// A drag, a different button or a changed modifier cancels the gesture.
    fn release_link(&mut self, mouse: MouseEvent) -> Option<std::sync::Arc<str>> {
        if mouse.kind == MouseEventKind::Moved {
            return None;
        }
        let href = self.link.take()?;
        (mouse.kind == MouseEventKind::Up(MouseButton::Left)
            && mouse.modifiers == KeyModifiers::CONTROL
            && self.cell == (mouse.column, mouse.row))
            .then_some(href)
    }
}

impl App {
    /// Mouse: wheel scrolling, the scrollbar, click-to-open, and drag, word or
    /// line selection that copies on release. Returns whether the screen may
    /// have changed; plain pointer motion elsewhere does not.
    pub fn on_mouse(&mut self, mouse: MouseEvent) -> bool {
        let link = self
            .view
            .press
            .as_mut()
            .and_then(|press| press.release_link(mouse));
        if self.panels.auto_close_guard {
            return false;
        }
        if let Some(id) = self.focused_panel() {
            return self.on_panel_mouse(id, mouse);
        }
        let cell = (mouse.column, mouse.row);
        if matches!(mouse.kind, MouseEventKind::Down(_)) || !self.is_sidebar_visible() {
            self.hits.sidebar_scrollbar_grab = None;
        }
        if self.overlay.is_none()
            && let Some(sb) = self.sessions_sidebar()
            && sb.renaming.is_some()
            && match mouse.kind {
                MouseEventKind::Down(MouseButton::Left)
                | MouseEventKind::Drag(MouseButton::Left)
                | MouseEventKind::Up(MouseButton::Left) => true,
                MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                    sb.hit.in_list(cell.0, cell.1)
                }
                _ => false,
            }
        {
            self.hits.sidebar_scrollbar_grab = None;
            return true;
        }
        if let Some(grab) = self.hits.sidebar_scrollbar_grab {
            match mouse.kind {
                MouseEventKind::Drag(MouseButton::Left) => {
                    self.sidebar_scrollbar(cell, Some(grab));
                    return true;
                }
                MouseEventKind::Up(MouseButton::Left) => {
                    self.hits.sidebar_scrollbar_grab = None;
                    return true;
                }
                _ => {}
            }
        }
        if matches!(self.overlay, Overlay::Mermaid(_)) {
            return self.on_mermaid_mouse(mouse);
        }
        if matches!(self.overlay, Overlay::Usage(_)) {
            return self.usage_pointer(mouse);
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
        // Workspace, Tree) and on the floating `/` command and `@` file semi-popups.
        if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left))
            && self.hits.sheet_hit.contains(cell.0, cell.1)
        {
            self.hits.composer_dragging = false;
            if self.is_sidebar_visible()
                && !self.sidebar_fallback_active()
                && let Some(sb) = &mut self.sidebar
            {
                sb.focus = TaskFocus::Composer;
                sb.detail_open = true;
            }
            return self.click_sheet(cell);
        }
        // Tree navigation owns pointer input while its sheet is open. Only
        // its shared sheet hit areas and paging wheel may act on that input.
        if matches!(self.overlay, Overlay::Tree(_))
            && !matches!(
                mouse.kind,
                MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
            )
        {
            return false;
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
        if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left))
            && self.is_sidebar_visible()
            && self.sidebar_scrollbar(cell, None)
        {
            self.hits.sheet_click = None;
            self.hits.composer_dragging = false;
            self.view.press = None;
            self.view.clear_selection();
            self.view.scrollbar_grab = None;
            if let Some(tb) = self.tasks_sidebar_mut() {
                tb.fallback.scrollbar_grab = None;
            }
            return true;
        }
        let uncertain_edit = matches!(
            self.overlay,
            Overlay::Unconfirmed {
                mode: super::unconfirmed::ReviewMode::Edit(_),
                ..
            }
        );
        let sidebar_fallback = self.sidebar_fallback_active();
        let editor = !sidebar_fallback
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
                    sb.focus = TaskFocus::Composer;
                    sb.detail_open = true;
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
        if !self.tasks_fallback_active()
            && let Some(tb) = self.tasks_sidebar_mut()
        {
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
                                .is_some_and(|sb| sb.hit.in_list(cell.0, cell.1))
                        {
                            self.hits.sheet_click = None;
                            self.scroll_sidebar_list_by(delta);
                        } else if sidebar_fallback {
                            self.hits.sheet_click = None;
                            self.tasks_fallback_scroll_by(delta);
                        } else {
                            self.scroll_by(delta);
                        }
                    }
                    Overlay::Diff(ref mut diff) => {
                        if diff.hit.in_list(cell.0, cell.1) {
                            let slots = diff
                                .hit
                                .list_area
                                .height
                                .saturating_sub(diff.hit.list_header_rows);
                            let total = diff.matching_indices().len();
                            diff.list.scroll_viewport(delta, total, usize::from(slots));
                        } else {
                            self.scroll_view(delta);
                        }
                    }
                    Overlay::Tree(ref tree) => {
                        if tree.pending || tree.loading {
                            return false;
                        }
                        self.move_tree(delta.signum());
                    }
                    Overlay::AgentRebind(_)
                    | Overlay::Error { .. }
                    | Overlay::ExtensionView(_)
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
                let in_detail = self.in_view_surface(cell);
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
            MouseEventKind::Down(MouseButton::Left) if view && self.in_view_surface(cell) => {
                self.view.drag_scroll = None;
                self.press_view_at(cell);
                true
            }
            _ if view => self.view_drag(mouse),
            MouseEventKind::Moved if sidebar_fallback => {
                let on_thumb = self.tasks_fallback_scrollbar_thumb(cell).is_some();
                if on_thumb {
                    self.view.scrolled_at = Some(tokio::time::Instant::now());
                }
                on_thumb
            }
            MouseEventKind::Down(MouseButton::Left) if sidebar_fallback => {
                self.press_fallback(cell)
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
                        .is_some_and(|sb| sb.hit.in_detail(cell.0, cell.1))
                    && let Some(sb) = &mut self.sidebar
                {
                    sb.focus = TaskFocus::Detail;
                    sb.detail_open = true;
                    self.hits.sheet_click = None;
                }
                if let Some((start, len)) = self.scrollbar_thumb(cell) {
                    let grab = self
                        .transcript_scrollbar_geom()
                        .grab_offset(cell.1, start, len);
                    self.view.scrollbar_grab = Some(grab);
                    self.drag_scrollbar(cell.1, grab);
                } else {
                    self.press_at(cell);
                    if mouse.modifiers == KeyModifiers::CONTROL
                        && self.jump_label_at_row(cell.1).is_none()
                        && let Some(press) = &mut self.view.press
                        && press.clicks == 1
                    {
                        press.link = self.view.layout.link_at(cell.0, cell.1).cloned();
                    }
                }
                true
            }
            MouseEventKind::Drag(MouseButton::Left) => self.drag_transcript(cell, sidebar_fallback),
            MouseEventKind::Up(MouseButton::Left) => {
                self.release_transcript(cell, sidebar_fallback, link)
            }
            _ => false,
        }
    }

    fn on_panel_mouse(&mut self, id: crate::pty::PanelInstanceId, mouse: MouseEvent) -> bool {
        let Some((hit, area)) = self.hits.pty_viewport else {
            return false;
        };
        if hit != id || self.feedback.fatal.is_some() {
            return false;
        }
        let pos = (mouse.column, mouse.row).into();
        if mouse.kind == MouseEventKind::Down(MouseButton::Left)
            && (self.hits.pty_exit_rect.contains(pos)
                || self
                    .hits
                    .pty_modal_outer
                    .is_some_and(|outer| !outer.contains(pos)))
        {
            self.leave_panel();
            return true;
        }
        let p = &self.panels.instances[&id];
        if area.contains(pos)
            && !matches!(self.overlay, Overlay::PtyPasteConfirm { .. })
            && matches!(p.state, crate::app::panels::PanelState::Running)
            && let Some(handle) = &p.handle
        {
            let snapshot = &p.snapshot;
            if snapshot.mouse_mode == crate::pty::MouseMode::None {
                match mouse.kind {
                    MouseEventKind::ScrollUp => handle.scroll(3),
                    MouseEventKind::ScrollDown => handle.scroll(-3),
                    _ => {}
                }
            } else if let Some(bytes) = crate::pty::encode_mouse(
                mouse,
                pos.x - area.x,
                pos.y - area.y,
                snapshot.mouse_mode,
                snapshot.mouse_encoding,
            ) {
                // Motion is lossy; never replay input, including clicks and wheel events.
                let report_error =
                    !matches!(mouse.kind, MouseEventKind::Moved | MouseEventKind::Drag(_));
                if !self.commit_panel_bytes(id, bytes, report_error) && report_error {
                    return true;
                }
            }
        }
        // Only a resulting PTY snapshot needs a redraw.
        false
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
}
