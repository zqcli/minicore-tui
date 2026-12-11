//! Terminal selection changes no Host default or execution owner.

mod sidebar;

use std::collections::HashSet;

use minicore_host_protocol::*;

use super::{App, LiveStatus, NoticeLevel, Overlay, Scroll, Session, TaskFocus, overlay};

#[derive(Debug)]
pub enum ReturnOverlay {
    Conversation {
        sidebar: Option<Box<overlay::Sidebar>>,
    },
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
        if !self.session_mut(epoch).is_reclaimed_memory() {
            self.refresh_session_details_for(epoch);
            self.refresh_workspace_for(epoch);
        }
    }

    fn cancel_navigation(&mut self) {
        self.nav.cancel_navigation();
    }

    pub(super) fn select_session(&mut self, epoch: Option<u64>) {
        let _ = self.suspend_inbox_edit();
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

    pub(super) fn current_ref(&self) -> Option<SessionRef> {
        self.resident.current().map(Session::address)
    }

    pub(crate) fn open_child(&mut self, child: SessionRef) {
        if let Some(parent) = self.current_ref() {
            let restore = ReturnOverlay::Conversation {
                sidebar: self.sidebar.take().map(Box::new),
            };
            self.nav.return_stack.push(ReturnEntry {
                active: child.clone(),
                host_session: parent,
                restore,
            });
        }
        self.open_session_keeping_stack(child);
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
            ReturnOverlay::Conversation { .. } => "↰ esc back",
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
            ReturnOverlay::Conversation { sidebar } => {
                self.overlay = Overlay::None;
                self.sidebar = sidebar.map(|sidebar| *sidebar);
                if self.sessions_sidebar().is_some() {
                    let rows = self.session_rows();
                    self.sessions_sidebar_mut().expect("restored sessions").rows = rows;
                    self.reconcile_sessions_sidebar();
                } else if self.tasks_sidebar().is_some() {
                    self.activate_tasks_selection();
                }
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
