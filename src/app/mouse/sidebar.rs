//! Mouse scrolling, chrome clicks, and fallback scrollbar handling for sidebars.

use crate::app::overlay::{
    Sidebar, TaskFocus, async_tasks_for, matching_async_tasks, session_target,
};
use crate::app::{App, DOUBLE_CLICK, scrollbar};

impl App {
    /// The evicted/read-only Tasks fallback scrollbar's
    /// `(origin_y, thumb_start, thumb_len)` when `cell` lies on its right-hand
    /// scrollbar column and the pane overflows.
    pub(super) fn tasks_fallback_scrollbar_thumb(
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
    pub(super) fn drag_tasks_fallback_scrollbar(&mut self, row: u16, grab: usize) {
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

    pub(super) fn on_tasks_fallback_jump_label(&self, (column, row): (u16, u16)) -> bool {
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

    pub(super) fn scroll_sidebar_list_by(&mut self, delta: isize) {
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
    pub(super) fn click_sidebar_chrome(&mut self, (column, row): (u16, u16)) -> bool {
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
