//! Mouse press, word/line/drag selection, edge auto-scroll, and selection copy.

use crate::app::{App, DOUBLE_CLICK, Press, selection};

impl App {
    /// A left press inside the transcript or Tasks live pane: a click, or the
    /// second or third click on the same word, selecting the word or row.
    pub(super) fn press_at(&mut self, cell: (u16, u16)) {
        let layout = self.selection_layout();
        let area = layout.viewport.area();
        let top = layout.viewport.top;
        let total = layout.total_rows();
        let Some(point) = selection::point_from_screen(area, top, total, cell) else {
            self.view.selection = None;
            self.view.press = None;
            return;
        };
        if let Some(label) = self.jump_label_at_row(cell.1) {
            self.view.press = None;
            self.view.selection = None;
            if label.contains(&cell.0) {
                self.record_press(cell, point, area.x, "", false);
            }
            return;
        }
        let text = layout.doc_text(point.row).unwrap_or_default();
        self.record_press(cell, point, area.x, &text, false);
    }

    /// A left press inside any full-screen scrollable page (`/diff`, `/help`,
    /// `/error`, `/context`, `/session`, `/usage`, `/remote`, Tasks fallback).
    pub(super) fn press_view_at(&mut self, cell: (u16, u16)) {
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
            link: None,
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
        press: &Press,
    ) -> Option<(ratatui::layout::Rect, usize, usize, bool)> {
        if press.is_view {
            let s = self.view.view_surface.as_ref()?;
            Some((s.area, s.scroll, s.total_rows, false))
        } else {
            // Scrolling up can paint Jump over the start of an existing drag.
            if self.view.selection.is_none() && self.jump_label_at_row(press.cell.1).is_some() {
                return None;
            }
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
    pub(super) fn extend_selection(&mut self, cell: (u16, u16)) {
        let Some(press) = self.view.press.clone() else {
            return;
        };
        if press.clicks != 1 {
            return;
        }
        let Some((mut area, top, total, _)) = self.selection_surface_bounds(&press) else {
            return;
        };
        // Clamp to the last readable row, but keep the actual edge for auto-scroll.
        if !press.is_view && top + usize::from(area.height) < total {
            area.height = area.height.saturating_sub(1);
        }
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
    pub(super) fn update_drag_scroll(&mut self, cell: (u16, u16)) {
        let Some(press) = self.view.press.as_ref() else {
            self.view.drag_scroll = None;
            return;
        };
        if press.clicks != 1 {
            self.view.drag_scroll = None;
            return;
        }
        let is_view = press.is_view;
        let Some((area, top, total, can_load_older)) = self.selection_surface_bounds(press) else {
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
    pub(in crate::app) fn step_drag_scroll(&mut self) {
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

    /// Copies the selection that just ended; it stays highlighted until the
    /// next press, key or scroll.
    pub(super) fn copy_selection(&mut self, drag: selection::Drag) {
        if let Some(text) = self
            .selected_text(drag)
            .filter(|text| !text.trim().is_empty())
        {
            self.copy(text);
        }
    }
}
