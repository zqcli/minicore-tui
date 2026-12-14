//! Persistent `/sessions` and `/tasks` sidebar lifecycle, selection activation,
//! reconciliation, and delegated child counts.

use std::collections::HashSet;

use minicore_host_protocol::*;

use super::ReturnOverlay;
use crate::app::{App, NoticeLevel, Overlay, Session, TaskFocus, overlay};
use crate::transcript::Block;

enum TaskLinkSelection {
    Row(usize, Option<SessionRef>),
    ChildMessage(SessionRef),
}

impl App {
    pub(crate) fn sync_sidebar_to_current_session(&mut self) {
        let Some(cur) = self.current_ref() else {
            return;
        };
        match &self.sidebar {
            None => return,
            Some(overlay::Sidebar::Tasks(tb)) => {
                let belongs = cur == tb.root
                    || tb.selected_target.as_ref() == Some(&cur)
                    || self.resident.find(&cur).is_some_and(|s| {
                        s.info.delegation_root.as_ref() == Some(&tb.root)
                            || s.info.delegated_by.as_ref() == Some(&tb.root)
                    });
                if !belongs {
                    self.sidebar = None;
                }
                return;
            }
            Some(overlay::Sidebar::Sessions(_)) => {}
        }
        let is_delegated = self
            .resident
            .find(&cur)
            .is_some_and(|s| s.info.delegated_by.is_some())
            || self
                .session_summary(&cur)
                .is_some_and(|s| s.delegated_by.is_some());
        if is_delegated {
            return;
        }
        if let Some(sb) = self.sessions_sidebar_mut() {
            if !sb.rows.contains(&cur) {
                sb.rows.push(cur.clone());
            }
            sb.renaming.take_if(|(target, _)| *target != cur);
            sb.selected_target = Some(cur.clone());
        }
        let idx = self.sessions_sidebar().and_then(|sb| {
            let shown = self.picker_sessions_scoped(&sb.rows, sb.scope, &sb.list.filter);
            shown
                .iter()
                .position(|info| info.agent_id == cur.agent_id && info.id == cur.session_id)
        });
        if let Some(idx) = idx
            && let Some(sb) = self.sessions_sidebar_mut()
        {
            sb.list.selected = idx;
        }
        self.load_session_usage(cur, false);
    }

    pub(crate) fn resolve_tasks_root(&self) -> Option<SessionRef> {
        if let Some(tb) = self.tasks_sidebar() {
            return Some(tb.root.clone());
        }
        if self.sessions_sidebar().is_some()
            && let Some(info) = self.selected_session()
        {
            return Some(overlay::session_target(info));
        }
        let session = self.resident.current()?;
        Some(
            session
                .info
                .delegation_root
                .clone()
                .or_else(|| session.info.delegated_by.clone())
                .unwrap_or_else(|| session.address()),
        )
    }

    pub(crate) fn open_sessions_sidebar(&mut self) {
        self.overlay = Overlay::None;
        // Swapping from Tasks returns foreground to the anchored root first so
        // /sessions highlights the root session rather than a hidden delegated child.
        if let Some(overlay::Sidebar::Tasks(tb)) = self.sidebar.take() {
            self.open_session_keeping_stack(tb.root);
        }
        let rows = self.session_rows();
        let current = self.current_ref();
        let seed = match current.as_ref() {
            Some(cur) if rows.contains(cur) => Some(cur.clone()),
            Some(cur) => self
                .return_target()
                .cloned()
                .filter(|host| rows.contains(host))
                .or_else(|| {
                    self.resident
                        .find(cur)
                        .and_then(|s| {
                            s.info
                                .delegation_root
                                .clone()
                                .or_else(|| s.info.delegated_by.clone())
                        })
                        .filter(|root| rows.contains(root))
                })
                .or_else(|| rows.first().cloned()),
            None => rows.first().cloned(),
        };
        let sb = overlay::SessionsSidebar::new(rows, seed);
        let target = sb.selected_target.clone();
        self.sidebar = Some(overlay::Sidebar::Sessions(sb));
        if let Some(target) = target {
            if self.current_ref().as_ref() != Some(&target) {
                self.clear_return_stack();
                self.activate_sidebar_session(target);
            } else {
                self.cancel_navigation();
                self.load_session_usage(target, false);
            }
        }
    }

    pub(crate) fn close_sessions_sidebar(&mut self) {
        if matches!(self.sidebar, Some(overlay::Sidebar::Tasks(_))) {
            self.close_tasks_sidebar();
            return;
        }
        self.sidebar = None;
        if !self.overlay.is_view() {
            self.overlay = Overlay::None;
        }
    }

    pub(crate) fn open_tasks_sidebar(
        &mut self,
        root_override: Option<SessionRef>,
        select_child: Option<String>,
    ) {
        self.overlay = Overlay::None;
        let Some(root) = root_override.or_else(|| self.resolve_tasks_root()) else {
            self.notice(NoticeLevel::Info, "No session is open");
            return;
        };
        let detail_open = select_child.is_some();
        let (selected, selected_target) = if let Some(child_id) = select_child {
            match self.task_link_selection(&root, &child_id) {
                Some(TaskLinkSelection::Row(index, target)) => (index, target),
                Some(TaskLinkSelection::ChildMessage(child)) => {
                    self.open_task_child_message(child);
                    return;
                }
                None => {
                    self.cancel_navigation();
                    self.notice(NoticeLevel::Info, "Selected child is unavailable");
                    return;
                }
            }
        } else {
            (0, None)
        };
        self.show_tasks_sidebar(root, selected, selected_target, detail_open);
    }

    /// Inspect the exact sender of an incoming message Host marked as `Child`.
    pub(crate) fn open_task_child_message(&mut self, child: SessionRef) {
        if let Some(root) = self.resolve_tasks_root()
            && overlay::task_card_for(&self.resident, &self.agent_cards, &root, &child).is_some()
        {
            self.show_tasks_sidebar(root, 0, Some(child), true);
        } else if self
            .resident
            .find(&child)
            .is_some_and(Session::is_reclaimed_memory)
        {
            self.notice(NoticeLevel::Info, "Selected child is unavailable");
        } else {
            // The message identifies a real Host Session even when the dispatch
            // is outside the loaded history. Open it without synthesizing a row.
            self.open_child(child);
        }
    }

    fn show_tasks_sidebar(
        &mut self,
        root: SessionRef,
        selected: usize,
        selected_target: Option<SessionRef>,
        detail_open: bool,
    ) {
        self.overlay = Overlay::None;
        if self.resident.find(&root).is_none() {
            self.sidebar = None;
            let mut tb = overlay::TasksSidebar::new(root.clone());
            tb.list.selected = selected;
            tb.selected_target = selected_target;
            tb.detail_open = detail_open;
            self.restore_overlay_at(root, ReturnOverlay::Tasks(Box::new(tb)));
            return;
        }
        if let Some(tb) = self.tasks_sidebar_mut().filter(|tb| tb.root == root) {
            if detail_open {
                let changed = tb.selected_target != selected_target;
                tb.scope = overlay::SessionScope::All;
                tb.selected_history = None;
                tb.list.filter.clear();
                tb.list.select(selected);
                tb.selected_target = selected_target;
                tb.focus = TaskFocus::List;
                tb.detail_open = true;
                if changed {
                    tb.fallback.reset();
                }
                self.snapshot_task_order();
            }
        } else {
            let mut tb = overlay::TasksSidebar::new(root);
            tb.list.selected = selected;
            tb.selected_target = selected_target;
            tb.detail_open = detail_open;
            self.clear_return_stack();
            self.sidebar = Some(overlay::Sidebar::Tasks(tb));
            self.snapshot_task_order();
        }
        self.activate_tasks_selection(false);
    }

    fn task_link_selection(&self, root: &SessionRef, child_id: &str) -> Option<TaskLinkSelection> {
        if let Some((index, item)) = overlay::async_tasks_for(self, root)
            .into_iter()
            .enumerate()
            .find(|(_, item)| item.session_id() == child_id)
        {
            return Some(TaskLinkSelection::Row(
                index,
                item.open_target().map(|(target, _)| target),
            ));
        }

        // A transcript link carries only the Session ID. The foreground child
        // or the original link can still supply its full identity before the
        // root history is resident. Keep that identity through the pending open.
        let linked = self.resident.current().and_then(|session| {
            let current = session.address();
            if current != *root {
                if session.info.delegation_root.as_ref() != Some(root)
                    && session.info.delegated_by.as_ref() != Some(root)
                {
                    return None;
                }
                if current.session_id.as_str() == child_id {
                    return Some(TaskLinkSelection::Row(0, Some(current)));
                }
            }
            session
                .transcript
                .blocks()
                .iter()
                .rev()
                .find_map(|block| match block {
                    Block::Tool(call) => {
                        let child = &call.agent_card.as_ref()?.association.child;
                        (child.session_id.as_str() == child_id)
                            .then(|| TaskLinkSelection::Row(0, Some(child.clone())))
                    }
                    Block::AgentMessage {
                        source:
                            MessageSource::Agent {
                                source,
                                relation: Some(AgentMessageRelation::Child),
                                ..
                            },
                        ..
                    } if source.session_id.as_str() == child_id => {
                        Some(TaskLinkSelection::ChildMessage(source.clone()))
                    }
                    _ => None,
                })
        });
        linked.or_else(|| {
            self.sessions()
                .find(|row| {
                    row.id.as_str() == child_id
                        && (row.delegation_root.as_ref() == Some(root)
                            || row.delegated_by.as_ref() == Some(root))
                })
                .map(|row| TaskLinkSelection::Row(0, Some(overlay::session_target(row))))
        })
    }

    pub(crate) fn close_tasks_sidebar(&mut self) {
        let Some(overlay::Sidebar::Tasks(tb)) = self.sidebar.take() else {
            return;
        };
        if !self.overlay.is_view() {
            self.overlay = Overlay::None;
        }
        self.open_session_keeping_stack(tb.root);
    }

    pub(crate) fn close_sidebar(&mut self) {
        match self.sidebar {
            Some(overlay::Sidebar::Tasks(_)) => self.close_tasks_sidebar(),
            Some(overlay::Sidebar::Sessions(_)) => self.close_sessions_sidebar(),
            None => {}
        }
    }

    /// Activates the currently selected task in `Sidebar::Tasks`: live/retained
    /// children switch into `app.resident.current()` (reusing `Ctrl+E` directly),
    /// while evicted/standalone/empty selections keep the read-only fallback view.
    pub(in crate::app) fn activate_tasks_selection(&mut self, filter_changed: bool) {
        let Some(tb) = self.tasks_sidebar() else {
            return;
        };
        if !filter_changed && tb.selected_target.is_some() {
            let Some(item) = self.tasks_selected_item() else {
                self.cancel_navigation();
                return;
            };
            self.activate_task_target(item.open_target());
            return;
        }
        let rows = self.task_sidebar_rows();
        let shown = self.shown_tasks(&rows);
        let index = self
            .tasks_sidebar_index(&shown, tb.list.selected, tb.selected_target.as_ref())
            .or_else(|| (filter_changed && !shown.is_empty()).then_some(0));
        let picked = index.and_then(|i| shown[i].open_target());
        let history = index
            .filter(|_| picked.is_none())
            .map(|i| shown[i].session_id().to_owned());
        let Some(tb) = self.tasks_sidebar_mut() else {
            return;
        };
        if filter_changed {
            tb.detail_open = false;
        }
        tb.list.selected = index.unwrap_or(0);
        if index.is_some() {
            let target = picked.as_ref().map(|(target, _)| target.clone());
            if target != tb.selected_target || history != tb.selected_history {
                tb.fallback.reset();
            }
            tb.selected_target = target;
            tb.selected_history = history;
        } else if tb.selected_target.is_some() || tb.selected_history.is_some() {
            // A hidden or vanished child must never redirect its draft to a neighbour.
            self.cancel_navigation();
            return;
        }
        self.activate_task_target(picked);
    }

    fn activate_task_target(&mut self, picked: Option<(SessionRef, bool)>) {
        let Some(tb) = self.tasks_sidebar() else {
            return;
        };
        match picked {
            Some((target, false)) if tb.fallback.unavailable_target.as_ref() != Some(&target) => {
                if self.current_ref().as_ref() == Some(&target) {
                    self.cancel_navigation();
                    return;
                }
                self.open_session_keeping_stack(target.clone());
                if self.resident.find(&target).is_some() {
                    self.load_session_usage(target, false);
                }
            }
            _ => {
                let root = tb.root.clone();
                if let Some(tb) = self.tasks_sidebar_mut()
                    && tb.focus == TaskFocus::Composer
                {
                    tb.focus = TaskFocus::List;
                }
                self.open_session_keeping_stack(root);
            }
        }
    }

    pub(crate) fn toggle_sessions_global(&mut self) {
        if self.is_sessions_sidebar_visible() {
            self.close_sessions_sidebar();
        } else {
            self.open_sessions_sidebar();
        }
    }

    pub(crate) fn toggle_tasks_global(&mut self) {
        if self.is_tasks_sidebar_visible() {
            self.close_tasks_sidebar();
        } else if self.is_sessions_sidebar_visible() {
            if let Some(sb) = self.sessions_sidebar_mut() {
                sb.renaming = None;
            }
            self.open_tasks_for_selected_session();
        } else {
            self.open_tasks_sidebar(None, None);
        }
    }

    pub(crate) fn activate_sidebar_session(&mut self, target: SessionRef) {
        self.clear_return_stack();
        if self.current_ref().as_ref() == Some(&target) {
            self.cancel_navigation();
            self.load_session_usage(target, false);
            return;
        }
        self.open_session_keeping_stack(target.clone());
        if self.resident.find(&target).is_some() {
            self.load_session_usage(target, false);
        }
    }

    pub(crate) fn open_selected_session_full_view(&mut self) {
        if let Some(target) = self.selected_session().map(overlay::session_target) {
            self.activate_sidebar_session(target);
        }
        self.close_sessions_sidebar();
    }

    pub(crate) fn session_sidebar_index(
        &self,
        shown: &[&minicore_host_core::SessionSummary],
        selected: usize,
        target: Option<&SessionRef>,
    ) -> Option<usize> {
        if let Some(target) = target {
            return shown
                .iter()
                .position(|info| info.agent_id == target.agent_id && info.id == target.session_id);
        }
        (!shown.is_empty()).then(|| selected.min(shown.len() - 1))
    }

    /// A passive catalog refresh can add or remove rows but must not rerank
    /// existing ones, including when coming back from a nested view.
    pub(in crate::app) fn sync_sessions_catalog(&mut self) {
        let Some(overlay::Sidebar::Sessions(sb)) = &mut self.sidebar else {
            return;
        };
        let mut added: HashSet<_> = self
            .catalog
            .sessions()
            .filter(|info| info.delegated_by.is_none())
            .map(overlay::session_target)
            .collect();
        sb.rows.retain(|row| added.remove(row));
        if !added.is_empty() {
            sb.rows.extend(
                self.catalog
                    .sessions()
                    .map(overlay::session_target)
                    .filter(|row| added.contains(row)),
            );
        }
        self.reconcile_sessions_sidebar();
    }

    pub(crate) fn reconcile_sessions_sidebar(&mut self) {
        self.reconcile_sessions_selection(false);
    }

    pub(in crate::app) fn reconcile_sessions_selection(&mut self, filter_changed: bool) {
        let Some(sb) = self.sessions_sidebar() else {
            return;
        };
        let prev_target = sb.selected_target.clone();
        let shown = self.picker_sessions_scoped(&sb.rows, sb.scope, &sb.list.filter);
        // Only an explicit filter change may replace an excluded selection.
        let next_index = self
            .session_sidebar_index(&shown, sb.list.selected, prev_target.as_ref())
            .or_else(|| (filter_changed && !shown.is_empty()).then_some(0));
        let next_target = next_index.map(|idx| overlay::session_target(shown[idx]));
        if let Some(sb) = self.sessions_sidebar_mut() {
            sb.renaming
                .take_if(|(target, _)| next_target.as_ref() != Some(&*target));
            sb.list.selected = next_index.unwrap_or(0);
            if next_target.is_some() {
                sb.selected_target.clone_from(&next_target);
            }
            if next_target != prev_target && sb.focus != overlay::TaskFocus::List {
                sb.focus = overlay::TaskFocus::List;
                sb.detail_open = false;
            }
        }
        if let Some(target) = next_target
            && Some(&target) != prev_target.as_ref()
        {
            self.activate_sidebar_session(target);
        }
    }

    pub(crate) fn copy_selected_session(&mut self) {
        let Some(info) = self.selected_session() else {
            return;
        };
        let target = overlay::session_target(info);
        if let Some(answer) = self
            .resident
            .find(&target)
            .and_then(|session| session.transcript.last_answer())
            .map(str::to_owned)
        {
            self.copy(answer);
        } else {
            self.copy_with_label(target.session_id.to_string(), "Session ID copied");
        }
    }

    pub(crate) fn open_tasks_for_selected_session(&mut self) {
        let Some(target) = self
            .selected_session()
            .map(overlay::session_target)
            .or_else(|| self.current_ref())
        else {
            return;
        };
        if let Some(sb) = self.sessions_sidebar_mut() {
            sb.renaming = None;
        }
        self.open_tasks_sidebar(Some(target), None);
    }

    pub(crate) fn session_child_counts(&self, root: &SessionRef) -> (usize, usize, usize) {
        let mut seen = std::collections::HashSet::new();
        let (mut total, mut running, mut needs_input) = (0, 0, 0);
        let mut tally = |target: SessionRef, fallback: Option<SessionStatus>| {
            if !seen.insert(target.clone()) {
                return;
            }
            total += 1;
            let status = self
                .resident
                .find(&target)
                .map(Session::status)
                .or_else(|| self.session_summary(&target).map(|row| row.status))
                .or(fallback);
            match status {
                Some(SessionStatus::Running | SessionStatus::Compacting) => running += 1,
                Some(SessionStatus::WaitingInput) => needs_input += 1,
                _ => {}
            }
        };
        for row in self.sessions() {
            if row.delegation_root.as_ref() != Some(root) && row.delegated_by.as_ref() != Some(root)
            {
                continue;
            }
            tally(overlay::session_target(row), Some(row.status));
        }
        if let Some(session) = self.resident.find(root) {
            for block in session.transcript.blocks() {
                if let crate::transcript::Block::Tool(call) = block
                    && let Some(card) = call.agent_card.as_deref()
                {
                    let fallback = card
                        .state
                        .as_ref()
                        .map(|s| s.data.status)
                        .or_else(|| card.live_status());
                    tally(card.key.child.clone(), fallback);
                }
            }
        }
        (total, running, needs_input)
    }
}
