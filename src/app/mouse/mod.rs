//! Mouse: wheel scrolling, the scrollbar, click-to-open, and drag, word or
//! line selection that copies on release.

mod panels;
mod selection;
mod sheet;
mod sidebar;
mod transcript;

#[cfg(test)]
mod links;

use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};

use super::overlay::TaskFocus;
use super::{App, Overlay, Press, Scroll};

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
        // Workspace, Tree) and on the floating `/` command and `@` file semi-popups.
        if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left))
            && self.hits.sheet_hit.contains(cell.0, cell.1)
        {
            self.hits.composer_dragging = false;
            if self.is_sidebar_visible()
                && !self.sidebar_fallback_active()
                && let Some(sb) = &mut self.sidebar
            {
                sb.set_focus(TaskFocus::Composer);
                sb.set_detail_open(true);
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
                                .is_some_and(|sb| sb.hit().in_list(cell.0, cell.1))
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
            MouseEventKind::Moved if sidebar_fallback => {
                let on_thumb = self.tasks_fallback_scrollbar_thumb(cell).is_some();
                if on_thumb {
                    self.view.scrolled_at = Some(tokio::time::Instant::now());
                }
                on_thumb
            }
            MouseEventKind::Down(MouseButton::Left) if sidebar_fallback => {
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
            MouseEventKind::Drag(MouseButton::Left) if sidebar_fallback => {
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
            MouseEventKind::Up(MouseButton::Left) if sidebar_fallback => {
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
                    && self
                        .jump_label_at_row(cell.1)
                        .is_some_and(|label| label.contains(&cell.0))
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
                    && self.click_transcript(cell, link)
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
}
