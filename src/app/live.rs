//! Terminal selection changes no Host default or execution owner.

use super::{App, LiveStatus, NoticeLevel, Overlay, Scroll, Session, TaskFocus, overlay};
use minicore_host_protocol::*;
use std::collections::HashSet;

#[derive(Debug)]
pub enum ReturnOverlay {
    Conversation,
    Tasks {
        root: SessionRef,
        filter: String,
        selected_child: Option<SessionRef>,
        detail_open: bool,
        restore_sidebar: Option<Box<overlay::Sidebar>>,
    },
}

#[derive(Debug)]
pub struct ReturnEntry {
    pub active: SessionRef,
    pub host_session: SessionRef,
    pub restore: ReturnOverlay,
}

impl App {
    pub fn open_session(&mut self, target: SessionRef) {
        if self
            .nav
            .return_stack
            .last()
            .is_some_and(|entry| entry.active != target)
        {
            self.clear_return_stack();
        }
        self.open_session_keeping_stack(target);
    }

    pub(super) fn open_session_keeping_stack(&mut self, target: SessionRef) {
        self.nav.pending_restore = None;
        if self.current_ref().as_ref() == Some(&target) {
            self.cancel_navigation();
            return;
        }
        if let Some(epoch) = self.resident.find(&target).map(|s| s.epoch) {
            self.switch_to(epoch);
        } else {
            self.request_session_open(target);
        }
    }
    pub fn live(&self, target: &SessionRef) -> Option<&Session> {
        self.resident.find(target)
    }
    pub fn background_counts(&self) -> (usize, usize) {
        let mut counts = (0, 0);
        let mut residents = HashSet::new();
        for session in self.resident.iter() {
            residents.insert((&session.info.agent_id, &session.info.id));
            if !self.resident.is_current(session.epoch) {
                match session.live_status() {
                    LiveStatus::Idle => {}
                    LiveStatus::Approval => counts.1 += 1,
                    _ => counts.0 += 1,
                }
            }
        }
        for row in self.sessions() {
            if residents.contains(&(&row.agent_id, &row.id)) {
                continue;
            }
            match row.status {
                SessionStatus::WaitingInput => counts.1 += 1,
                SessionStatus::Running | SessionStatus::Compacting => counts.0 += 1,
                SessionStatus::Idle
                | SessionStatus::Paused
                | SessionStatus::Blocked
                | SessionStatus::Closing
                | SessionStatus::Closed => {}
            }
        }
        counts
    }
    pub(super) fn session_label(&self, epoch: u64) -> String {
        let s = self.resident.get(epoch).expect("resident label");
        s.info
            .title
            .clone()
            .or_else(|| s.auto_title())
            .unwrap_or_else(|| s.info.id.to_string())
    }
    pub(super) fn switch_to(&mut self, epoch: u64) {
        if self.resident.is_current(epoch) {
            return;
        }
        self.select_session(Some(epoch));
        self.refresh_session_details_for(epoch);
        self.refresh_workspace_for(epoch);
    }
    fn cancel_navigation(&mut self) {
        self.nav.cancel_navigation();
    }
    pub(super) fn select_session(&mut self, epoch: Option<u64>) {
        self.cancel_navigation();
        let text = self.composer.text().to_owned();
        match self.resident.current_mut() {
            Some(left) => {
                left.draft = (!text.is_empty()).then_some(text);
                left.scroll = self.view.scroll;
            }
            None => self.dock.draft_text = text,
        }
        self.resident.select(epoch);
        let text = match self.resident.current_mut() {
            Some(s) => {
                s.unseen = false;
                self.view.scroll = s.scroll;
                self.catalog.selected_agent = Some(s.info.agent_id.clone());
                if let Some(workspace) = &s.info.config.workspace {
                    self.nav.workspace = workspace.path.clone().into();
                }
                s.draft
                    .take()
                    .into_iter()
                    .chain(std::mem::take(&mut s.returned))
                    .collect::<Vec<_>>()
                    .join("\n\n")
            }
            None => {
                self.view.scroll = Scroll::Follow;
                std::mem::take(&mut self.dock.draft_text)
            }
        };
        self.composer.set_text(&text);
        self.view.reset_for_session();
        self.overlay = Overlay::None;
        self.sync_sidebar_to_current_session();
    }
    pub(super) fn scroll_for(&self, epoch: u64) -> Scroll {
        if self.resident.is_current(epoch) {
            self.view.scroll
        } else {
            self.resident.get(epoch).expect("resident scroll").scroll
        }
    }
    pub(super) fn set_scroll_for(&mut self, epoch: u64, scroll: Scroll) {
        if self.resident.is_current(epoch) {
            self.view.scroll = scroll;
        } else {
            self.session_mut(epoch).scroll = scroll;
        }
    }
    pub(super) fn background_turn_ended(&mut self, epoch: u64, outcome: TurnOutcome) {
        self.session_mut(epoch).unseen = true;
        let label = self.session_label(epoch);
        let status = match outcome {
            TurnOutcome::Completed => "finished",
            TurnOutcome::Cancelled => "cancelled",
            TurnOutcome::Failed => "failed",
        };
        self.push_notice(NoticeLevel::Info, format!("\"{label}\" {status} · ctrl+r"));
        self.feedback.ring = true;
    }
    pub(super) fn background_approval(&mut self, epoch: u64) {
        self.feedback.ring = true;
        self.push_notice(
            NoticeLevel::Info,
            format!("\"{}\" needs input · ctrl+r", self.session_label(epoch)),
        );
    }
}

impl App {
    pub(super) fn current_ref(&self) -> Option<SessionRef> {
        self.resident.current().map(Session::address)
    }

    pub(crate) fn open_child(&mut self, child: SessionRef) {
        self.open_child_with_return(child, ReturnOverlay::Conversation);
    }

    pub(crate) fn open_child_with_return(&mut self, child: SessionRef, restore: ReturnOverlay) {
        if let Some(parent) = self.current_ref() {
            self.nav.return_stack.push(ReturnEntry {
                active: child.clone(),
                host_session: parent,
                restore,
            });
        }
        self.open_session_keeping_stack(child);
    }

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
                sb.rows.insert(0, cur.clone());
            }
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
        if self.resident.find(&root).is_none() {
            self.sidebar = None;
            let detail_open = select_child.is_some();
            self.restore_overlay_at(
                root.clone(),
                ReturnOverlay::Tasks {
                    root,
                    filter: String::new(),
                    selected_child: None,
                    detail_open,
                    restore_sidebar: None,
                },
            );
            return;
        }
        if self.tasks_sidebar().is_some_and(|tb| tb.root == root) {
            if let Some(child_id) = select_child {
                let picked = {
                    let all = overlay::async_tasks_for(self, &root);
                    let idx = all
                        .iter()
                        .position(|item| item.session_id() == child_id)
                        .unwrap_or(0);
                    let target = all
                        .get(idx)
                        .and_then(|item| item.open_target().map(|(t, _)| t));
                    (idx, target)
                };
                if let Some(tb) = self.tasks_sidebar_mut() {
                    let changed = tb.selected_target != picked.1;
                    tb.list.filter.clear();
                    tb.list.select(picked.0);
                    tb.selected_target = picked.1;
                    tb.focus = TaskFocus::List;
                    tb.detail_open = true;
                    if changed {
                        tb.fallback.reset();
                    }
                }
            }
            self.activate_tasks_selection();
            return;
        }
        let all = overlay::async_tasks_for(self, &root);
        let selected = select_child
            .as_deref()
            .and_then(|id| all.iter().position(|item| item.session_id() == id))
            .unwrap_or(0);
        let selected_target = all
            .get(selected)
            .and_then(|item| item.open_target().map(|(t, _)| t));
        let mut tb = overlay::TasksSidebar::new(root);
        tb.list.selected = selected;
        tb.selected_target = selected_target;
        tb.detail_open = select_child.is_some();
        self.clear_return_stack();
        self.sidebar = Some(overlay::Sidebar::Tasks(tb));
        self.activate_tasks_selection();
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
    pub(crate) fn activate_tasks_selection(&mut self) {
        let Some((root, filter, selected, selected_target, unavailable_target)) =
            self.tasks_sidebar().map(|tb| {
                (
                    tb.root.clone(),
                    tb.list.filter.clone(),
                    tb.list.selected,
                    tb.selected_target.clone(),
                    tb.fallback.unavailable_target.clone(),
                )
            })
        else {
            return;
        };
        let (idx, picked) = {
            let all = overlay::async_tasks_for(self, &root);
            let matched = overlay::matching_async_tasks(self, &all, &filter);
            let idx = self.tasks_sidebar_index(&matched, selected, selected_target.as_ref());
            let picked = idx.and_then(|i| matched[i].open_target());
            (idx, picked)
        };
        // If an explicitly anchored child vanished in the background, keep the
        // foreground session and any unsent draft untouched instead of jumping
        // to another sibling.
        if idx.is_none() && selected_target.is_some() {
            self.cancel_navigation();
            return;
        }
        if let Some(tb) = self.tasks_sidebar_mut() {
            tb.list.selected = idx.unwrap_or(0);
            if tb.selected_target.is_none() {
                tb.selected_target = picked.as_ref().map(|(t, _)| t.clone());
            }
        }
        match picked {
            Some((target, false)) if unavailable_target.as_ref() != Some(&target) => {
                if self.current_ref().as_ref() == Some(&target) {
                    self.cancel_navigation();
                    self.load_session_usage(target, false);
                } else {
                    self.open_session_keeping_stack(target.clone());
                    if self.resident.find(&target).is_some() {
                        self.load_session_usage(target, false);
                    }
                }
            }
            _ => {
                if let Some(tb) = self.tasks_sidebar_mut()
                    && tb.focus == TaskFocus::Composer
                {
                    tb.focus = TaskFocus::List;
                }
                if self.current_ref().as_ref() != Some(&root) {
                    self.open_session_keeping_stack(root);
                } else {
                    self.cancel_navigation();
                }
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
        target
            .and_then(|target| {
                shown.iter().position(|info| {
                    info.agent_id == target.agent_id && info.id == target.session_id
                })
            })
            .or_else(|| (!shown.is_empty()).then(|| selected.min(shown.len() - 1)))
    }

    pub(crate) fn reconcile_sessions_sidebar(&mut self) {
        let Some(sb) = self.sessions_sidebar() else {
            return;
        };
        if sb.scope == overlay::SessionScope::Workspace
            && !self.sessions_scope_counts(&sb.rows).has_multi_workspace
            && let Some(sb) = self.sessions_sidebar_mut()
        {
            sb.scope = overlay::SessionScope::All;
        }
        let Some(sb) = self.sessions_sidebar() else {
            return;
        };
        let prev_target = sb.selected_target.clone();
        let shown = self.picker_sessions_scoped(&sb.rows, sb.scope, &sb.list.filter);
        let next_index =
            self.session_sidebar_index(&shown, sb.list.selected, sb.selected_target.as_ref());
        let next_target = next_index.map(|idx| overlay::session_target(shown[idx]));
        if let Some(sb) = self.sessions_sidebar_mut() {
            sb.list.selected = next_index.unwrap_or(0);
            if next_target.is_some() {
                sb.selected_target.clone_from(&next_target);
            }
            if next_target.is_some()
                && next_target != prev_target
                && sb.focus == overlay::TaskFocus::Composer
            {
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

    pub(crate) fn clear_return_stack(&mut self) {
        self.nav.clear_return_stack();
    }

    fn active_return_entry(&self) -> Option<&ReturnEntry> {
        let entry = self.nav.return_stack.last()?;
        (self.current_ref().as_ref() == Some(&entry.active)).then_some(entry)
    }

    pub fn return_target(&self) -> Option<&SessionRef> {
        self.active_return_entry().map(|entry| &entry.host_session)
    }

    pub fn return_hint_label(&self) -> Option<&'static str> {
        Some(match self.active_return_entry()?.restore {
            ReturnOverlay::Conversation => "↰ esc back",
            ReturnOverlay::Tasks { .. } => "↰ esc tasks",
        })
    }

    pub(super) fn restore_overlay_at(&mut self, host: SessionRef, restore: ReturnOverlay) {
        let resident = self.resident.find(&host).is_some();
        if matches!(restore, ReturnOverlay::Tasks { .. }) && resident {
            self.apply_return_overlay(restore);
            return;
        }
        self.open_session_keeping_stack(host.clone());
        if resident {
            self.apply_return_overlay(restore);
        } else {
            self.nav.pending_restore = Some((host, restore));
        }
    }

    pub(crate) fn apply_return_overlay(&mut self, restore: ReturnOverlay) {
        match restore {
            ReturnOverlay::Conversation => {
                self.overlay = Overlay::None;
            }
            ReturnOverlay::Tasks {
                root,
                filter,
                selected_child,
                detail_open,
                restore_sidebar,
            } => {
                self.overlay = Overlay::None;
                if let Some(sb) = restore_sidebar {
                    self.sidebar = Some(*sb);
                } else {
                    let mut tb = overlay::TasksSidebar::new(root);
                    tb.list.filter = filter;
                    tb.selected_target = selected_child;
                    tb.focus = TaskFocus::List;
                    tb.detail_open = detail_open;
                    self.sidebar = Some(overlay::Sidebar::Tasks(tb));
                }
                if self.tasks_sidebar().is_some() {
                    self.activate_tasks_selection();
                }
            }
        }
    }
}
