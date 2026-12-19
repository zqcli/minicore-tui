//! Pointer capture and selection across scrollable views and transcripts.

use std::sync::Arc;

use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};

use crate::app::{App, Scroll, TaskFocus};

impl App {
    pub(super) fn in_view_surface(&self, cell: (u16, u16)) -> bool {
        self.view
            .view_surface
            .as_ref()
            .is_some_and(|s| s.area.contains(cell.into()))
    }

    pub(super) fn usage_pointer(&mut self, mouse: MouseEvent) -> bool {
        let cell = (mouse.column, mouse.row);
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                self.view.drag_scroll = None;
                let handled = self.on_usage_mouse(cell, true, 0);
                if !handled && self.in_view_surface(cell) {
                    self.press_view_at(cell);
                    return true;
                }
                self.view.press = None;
                self.view.selection = None;
                handled
            }
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                self.view.drag_scroll = None;
                let delta = if mouse.kind == MouseEventKind::ScrollUp {
                    -1
                } else {
                    1
                };
                self.on_usage_mouse(cell, false, delta)
            }
            _ => self.view_drag(mouse),
        }
    }

    pub(super) fn view_drag(&mut self, mouse: MouseEvent) -> bool {
        if !self.view.press.as_ref().is_some_and(|press| press.is_view) {
            return false;
        }
        let cell = (mouse.column, mouse.row);
        match mouse.kind {
            MouseEventKind::Drag(MouseButton::Left) => self.drag_selection(cell),
            MouseEventKind::Up(MouseButton::Left) => {
                self.view.drag_scroll = None;
                self.finish_selection(cell);
            }
            _ => return false,
        }
        true
    }

    fn drag_selection(&mut self, cell: (u16, u16)) {
        self.extend_selection(cell);
        self.update_drag_scroll(cell);
    }

    fn finish_selection(&mut self, cell: (u16, u16)) -> bool {
        self.extend_selection(cell);
        if let Some(drag) = self.view.selection {
            self.copy_selection(drag);
            return true;
        }
        false
    }

    pub(super) fn press_fallback(&mut self, cell: (u16, u16)) -> bool {
        self.view.drag_scroll = None;
        if self.click_sidebar_chrome(cell) {
            if let Some(tb) = self.tasks_sidebar_mut() {
                tb.fallback.scrollbar_grab = None;
            }
            self.view.press = None;
            self.view.selection = None;
            return true;
        }
        if let Some((geom, start, len)) = self.tasks_fallback_scrollbar_thumb(cell) {
            if let Some(tb) = self.tasks_sidebar_mut() {
                tb.focus = TaskFocus::Detail;
                tb.detail_open = true;
                let grab = geom.grab_offset(cell.1, start, len);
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
        let in_view = self.in_view_surface(cell);
        let mut in_transcript = false;
        if let Some(tb) = self.tasks_sidebar_mut() {
            let in_detail = tb.hit.in_detail(cell.0, cell.1);
            if in_view || in_detail {
                tb.focus = TaskFocus::Detail;
                tb.detail_open = true;
            }
            in_transcript = in_detail && tb.fallback.layout.viewport.area().contains(cell.into());
        }
        if in_view {
            self.press_view_at(cell);
        } else if in_transcript {
            self.press_at(cell);
        } else {
            self.view.press = None;
            self.view.selection = None;
        }
        true
    }

    pub(super) fn drag_transcript(&mut self, cell: (u16, u16), fallback: bool) -> bool {
        if fallback {
            if let Some(grab) = self
                .tasks_sidebar()
                .and_then(|tb| tb.fallback.scrollbar_grab)
            {
                self.drag_tasks_fallback_scrollbar(cell.1, grab);
            } else if self.view.press.is_some() {
                self.drag_selection(cell);
            }
        } else if let Some(grab) = self.view.scrollbar_grab {
            self.drag_scrollbar(cell.1, grab);
        } else {
            self.drag_selection(cell);
        }
        true
    }

    pub(super) fn release_transcript(
        &mut self,
        cell: (u16, u16),
        fallback: bool,
        link: Option<Arc<str>>,
    ) -> bool {
        self.view.drag_scroll = None;
        let grab = if fallback {
            self.tasks_sidebar_mut()
                .and_then(|tb| tb.fallback.scrollbar_grab.take())
        } else {
            self.view.scrollbar_grab.take()
        };
        if grab.is_some() {
            self.view.scrolled_at = Some(tokio::time::Instant::now());
            return true;
        }
        if self.finish_selection(cell)
            || !self.view.press.as_ref().is_some_and(|press| {
                press.clicks == 1 && press.cell == cell && !(fallback && press.is_view)
            })
        {
            return true;
        }
        if fallback {
            if self
                .jump_label_at_row(cell.1)
                .is_some_and(|label| label.contains(&cell.0))
            {
                if let Some(tb) = self.tasks_sidebar_mut() {
                    tb.fallback.scroll = Scroll::Follow;
                }
                self.view.press = None;
            }
        } else if self.click_transcript(cell, link) {
            // Following a control must not start a double-click word selection.
            self.view.press = None;
        }
        true
    }
}
