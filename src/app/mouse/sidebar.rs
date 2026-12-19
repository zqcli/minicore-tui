//! Mouse scrolling, chrome clicks, and fallback scrollbar handling for sidebars.

use crate::app::overlay::{Sidebar, TaskFocus, session_target};
use crate::app::{App, DOUBLE_CLICK, scrollbar};

impl App {
    fn tasks_fallback_scrollbar_geom(&self) -> Option<scrollbar::ScrollbarGeom> {
        let tb = self.tasks_sidebar()?;
        if let Some((area, total)) = tb.fallback.fallback_scrollbar {
            return Some(scrollbar::ScrollbarGeom {
                origin_y: area.y,
                height: usize::from(area.height),
                total,
                top: tb.fallback.fallback_scroll,
                scrollbar_x: area.right().saturating_sub(1),
            });
        }
        let viewport = tb.fallback.layout.viewport;
        (!viewport.area().is_empty()).then_some(scrollbar::ScrollbarGeom {
            origin_y: viewport.origin.1,
            height: viewport.height,
            total: tb.fallback.layout.total_rows(),
            top: viewport.top,
            scrollbar_x: viewport.scrollbar_x,
        })
    }

    /// The evicted/read-only Tasks fallback scrollbar's
    /// `(origin_y, thumb_start, thumb_len)` when `cell` lies on its right-hand
    /// scrollbar column and the pane overflows.
    pub(super) fn tasks_fallback_scrollbar_thumb(
        &self,
        cell: (u16, u16),
    ) -> Option<(scrollbar::ScrollbarGeom, usize, usize)> {
        let geom = self.tasks_fallback_scrollbar_geom()?;
        let (start, len) = geom.hit_thumb(cell)?;
        Some((geom, start, len))
    }

    /// Scrolls the evicted/read-only Tasks fallback pane so the held scrollbar
    /// thumb tracks the pointer row.
    pub(super) fn drag_tasks_fallback_scrollbar(&mut self, row: u16, grab: usize) {
        let Some(geom) = self.tasks_fallback_scrollbar_geom() else {
            return;
        };
        let Some(top) = geom.drag_top(row, grab) else {
            return;
        };
        if self
            .tasks_sidebar()
            .is_some_and(|tb| tb.fallback.fallback_scrollbar.is_some())
        {
            if let Some(tb) = self.tasks_sidebar_mut() {
                tb.fallback.fallback_scroll = top;
            }
            self.view.scrolled_at = Some(tokio::time::Instant::now());
            return;
        }
        self.tasks_fallback_scroll_to(top);
    }

    pub(super) fn scroll_sidebar_list_by(&mut self, delta: isize) {
        let Some(sidebar) = &mut self.sidebar else {
            return;
        };
        let hit = sidebar.hit;
        let height = usize::from(hit.list_area.height.saturating_sub(hit.list_header_rows));
        let slots = height / hit.item_height.max(1);
        sidebar.list.scroll_viewport(delta, hit.list_len, slots);
    }

    /// The track is measured in terminal rows; the viewport starts on a whole item.
    pub(super) fn sidebar_scrollbar(
        &mut self,
        (col, row): (u16, u16),
        grab: Option<usize>,
    ) -> bool {
        let Some(sidebar) = &mut self.sidebar else {
            return false;
        };
        let hit = sidebar.hit;
        let y = hit.list_area.y.saturating_add(hit.list_header_rows);
        if grab.is_none() && (!hit.in_list(col, row) || col + 1 != hit.list_area.right() || row < y)
        {
            return false;
        }
        let height = usize::from(hit.list_area.bottom().saturating_sub(y));
        let item = hit.item_height.max(1);
        let geom = scrollbar::ScrollbarGeom {
            origin_y: y,
            height,
            total: hit.list_len * item,
            top: hit.list_first * item,
            scrollbar_x: hit.list_area.right().saturating_sub(1),
        };
        let Some((start, len)) = geom.thumb() else {
            return false;
        };
        let offset = match grab {
            Some(offset) => offset,
            None if (start..start + len).contains(&(row.saturating_sub(y) as usize)) => {
                self.hits.sidebar_scrollbar_grab = Some(geom.grab_offset(row, start, len));
                return true;
            }
            None => len / 2,
        };
        self.hits.sidebar_scrollbar_grab = Some(offset);
        let Some(top) = geom.drag_top(row, offset) else {
            return false;
        };
        let list = &mut sidebar.list;
        list.scroll = top.div_ceil(item).min(hit.list_len.saturating_sub(1));
        list.free_scroll = true;
        true
    }

    fn confirm_sidebar_click(&mut self, same_item: bool, idx: usize) -> bool {
        let now = tokio::time::Instant::now();
        let confirmed = same_item
            && self
                .hits
                .sheet_click
                .is_some_and(|(prev, at)| prev == idx && now - at <= DOUBLE_CLICK);
        self.hits.sheet_click = (!confirmed).then_some((idx, now));
        confirmed
    }

    /// Handles left clicks on `/sessions` or `/tasks` sidebar chrome (scope tabs,
    /// list items, and header `Tasks` / `Inbox` badges). Returns `false` for
    /// right-pane transcript body clicks so main `Ctrl+E` transcript selection
    /// and folding handle them directly.
    pub(super) fn click_sidebar_chrome(&mut self, (column, row): (u16, u16)) -> bool {
        let pos = ratatui::layout::Position::new(column, row);
        if let Some((_, scope)) = self.sidebar.as_ref().and_then(|sb| {
            sb.tab_hits
                .iter()
                .find(|(hit, _)| hit.contains(pos))
                .copied()
        }) {
            self.hits.sheet_click = None;
            self.select_sidebar_scope(scope);
            return true;
        }
        match &self.sidebar {
            Some(Sidebar::Sessions(sb)) => {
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
                    sb.detail_open = false;
                }
                let Some((idx, target)) = picked else {
                    self.hits.sheet_click = None;
                    return true;
                };
                let confirmed =
                    self.confirm_sidebar_click(prev_target.as_ref() == Some(&target), idx);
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
                    let all = self.task_sidebar_rows();
                    let shown = self.shown_tasks(&all);
                    let picked = tb
                        .hit
                        .list_item_at(column, row, shown.len())
                        .map(|idx| (idx, shown[idx].open_target().map(|(child, _)| child)));
                    (picked, tb.selected_target.clone())
                };
                if let Some(tb) = self.tasks_sidebar_mut() {
                    tb.focus = TaskFocus::List;
                    tb.detail_open = false;
                }
                let Some((idx, target)) = picked else {
                    self.hits.sheet_click = None;
                    return true;
                };
                let confirmed = self.confirm_sidebar_click(target == prev_target, idx);
                if let Some(tb) = self.tasks_sidebar_mut() {
                    tb.list.select(idx);
                    if target != prev_target || target.is_none() {
                        tb.fallback.reset();
                    }
                    tb.selected_target = target;
                }
                self.activate_tasks_selection(false);
                if confirmed {
                    self.open_selected_delegation();
                }
                true
            }
            None => false,
        }
    }
}
