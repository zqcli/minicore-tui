//! Terminal selection changes no Host default or execution owner.

use super::{App, LiveStatus, NoticeLevel, Overlay, Scroll, Session, TaskFocus, overlay};
use minicore_host_protocol::*;
use std::collections::HashSet;

#[derive(Debug)]
pub enum ReturnOverlay {
    Conversation,
    Tasks {
        filter: String,
        selected_child: SessionRef,
        detail_open: bool,
        parent_return: Option<Box<Overlay>>,
    },
    Sessions {
        filter: String,
        scope: overlay::SessionScope,
        selected_session: SessionRef,
        detail_open: bool,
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
            .return_stack
            .last()
            .is_some_and(|entry| entry.active != target)
        {
            self.clear_return_stack();
        }
        self.open_session_keeping_stack(target);
    }

    fn open_session_keeping_stack(&mut self, target: SessionRef) {
        self.pending_restore = None;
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
        self.open_generation += 1;
        self.opening_target = None;
        self.loading_session = false;
        self.pending_restore = None;
    }
    pub(super) fn select_session(&mut self, epoch: Option<u64>) {
        self.cancel_navigation();
        let text = self.composer.text().to_owned();
        match self.resident.current_mut() {
            Some(left) => {
                left.draft = (!text.is_empty()).then_some(text);
                left.scroll = self.scroll;
            }
            None => self.draft_text = text,
        }
        self.resident.select(epoch);
        let text = match self.resident.current_mut() {
            Some(s) => {
                s.unseen = false;
                self.scroll = s.scroll;
                self.selected_agent = Some(s.info.agent_id.clone());
                if let Some(workspace) = &s.info.config.workspace {
                    self.workspace = workspace.path.clone().into();
                }
                s.draft
                    .take()
                    .into_iter()
                    .chain(std::mem::take(&mut s.returned))
                    .collect::<Vec<_>>()
                    .join("\n\n")
            }
            None => {
                self.scroll = Scroll::Follow;
                std::mem::take(&mut self.draft_text)
            }
        };
        self.composer.set_text(&text);
        self.layout.clear();
        self.overlay = Overlay::None;
        self.ensure_inspector_session();
        self.selection = None;
        self.drag_scroll = None;
    }
    pub(super) fn scroll_for(&self, epoch: u64) -> Scroll {
        if self
            .inspected_session()
            .is_some_and(|session| session.epoch == epoch)
        {
            self.task_inspector.scroll
        } else if self.resident.is_current(epoch) {
            self.scroll
        } else {
            self.resident.get(epoch).expect("resident scroll").scroll
        }
    }
    pub(super) fn set_scroll_for(&mut self, epoch: u64, scroll: Scroll) {
        if self
            .inspected_session()
            .is_some_and(|session| session.epoch == epoch)
        {
            self.task_inspector.scroll = scroll;
        } else if self.resident.is_current(epoch) {
            self.scroll = scroll;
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
        self.ring = true;
    }
    pub(super) fn background_approval(&mut self, epoch: u64) {
        self.ring = true;
        self.push_notice(
            NoticeLevel::Info,
            format!("\"{}\" needs input · ctrl+r", self.session_label(epoch)),
        );
    }
}

impl App {
    fn current_ref(&self) -> Option<SessionRef> {
        self.resident.current().map(Session::address)
    }

    pub(crate) fn open_child(&mut self, child: SessionRef) {
        self.open_child_with_return(child, ReturnOverlay::Conversation);
    }

    pub(crate) fn open_child_with_return(&mut self, child: SessionRef, restore: ReturnOverlay) {
        if let Some(parent) = self.current_ref() {
            self.return_stack.push(ReturnEntry {
                active: child.clone(),
                host_session: parent,
                restore,
            });
        }
        self.open_session_keeping_stack(child);
    }

    pub(crate) fn open_session_from_workspace(
        &mut self,
        target: SessionRef,
        restore: ReturnOverlay,
    ) {
        self.return_stack.push(ReturnEntry {
            active: target.clone(),
            host_session: target.clone(),
            restore,
        });
        self.open_session_keeping_stack(target);
    }

    pub(crate) fn open_selected_session_full_view(&mut self) {
        let Some(target) = self.selected_session().map(overlay::session_target) else {
            return;
        };
        let Overlay::Sessions {
            filter,
            scope,
            detail_open,
            ..
        } = std::mem::replace(&mut self.overlay, Overlay::None)
        else {
            unreachable!("selected session belongs to Sessions");
        };
        self.ensure_inspector_session();
        self.open_session_from_workspace(
            target.clone(),
            ReturnOverlay::Sessions {
                filter,
                scope,
                selected_session: target,
                detail_open,
            },
        );
    }

    pub(crate) fn open_tasks_for_selected_session(&mut self) {
        let Some(target) = self.selected_session().map(overlay::session_target) else {
            return;
        };
        self.sync_inspector_selection();
        let parent = std::mem::replace(&mut self.overlay, Overlay::None);
        self.ensure_inspector_session();
        self.restore_overlay_at(
            target.clone(),
            ReturnOverlay::Tasks {
                filter: String::new(),
                // Opening a fresh list has no child selection to restore. The
                // host itself cannot match a child, so the list uses row zero.
                selected_child: target,
                detail_open: false,
                parent_return: Some(Box::new(parent)),
            },
        );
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
        self.return_stack.clear();
        self.pending_restore = None;
    }

    fn active_return_entry(&self) -> Option<&ReturnEntry> {
        let entry = self.return_stack.last()?;
        (self.current_ref().as_ref() == Some(&entry.active)).then_some(entry)
    }

    pub fn return_target(&self) -> Option<&SessionRef> {
        self.active_return_entry().map(|entry| &entry.host_session)
    }

    pub fn return_hint_label(&self) -> Option<&'static str> {
        Some(match self.active_return_entry()?.restore {
            ReturnOverlay::Conversation => "↰ esc back",
            ReturnOverlay::Tasks { .. } => "↰ esc tasks",
            ReturnOverlay::Sessions { .. } => "↰ esc sessions",
        })
    }

    pub(super) fn restore_overlay_at(&mut self, host: SessionRef, restore: ReturnOverlay) {
        let resident = self.resident.find(&host).is_some();
        self.open_session_keeping_stack(host.clone());
        if resident {
            self.apply_return_overlay(restore);
        } else {
            self.pending_restore = Some((host, restore));
        }
    }

    pub(crate) fn apply_return_overlay(&mut self, restore: ReturnOverlay) {
        let target = match restore {
            ReturnOverlay::Conversation => {
                self.overlay = Overlay::None;
                None
            }
            ReturnOverlay::Tasks {
                filter,
                selected_child,
                detail_open,
                parent_return,
            } => {
                self.overlay = Overlay::Delegations {
                    filter,
                    selected: 0,
                    focus: TaskFocus::List,
                    detail_open,
                    return_to: parent_return,
                };
                Some(selected_child)
            }
            ReturnOverlay::Sessions {
                filter,
                scope,
                selected_session,
                detail_open,
            } => {
                self.overlay = Overlay::Sessions {
                    filter,
                    selected: 0,
                    rows: self.session_rows(),
                    scope,
                    focus: TaskFocus::List,
                    detail_open,
                    renaming: None,
                };
                Some(selected_session)
            }
        };
        self.set_inspector_target(target);
        self.sync_inspector_selection();
        self.ensure_inspector_session();
    }
}
