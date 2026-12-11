//! Keyboard routing and task/session actions for the `/sessions` and `/tasks` sidebars.

use crossterm::event::{KeyCode, KeyEvent};

use crate::app::keys::{ascii_key, is_alt, is_ctrl, is_plain};
use crate::app::overlay::{
    SessionScope, Sidebar, TaskFocus, async_tasks_for, matching_async_tasks, session_target,
};
use crate::app::picker;
use crate::app::{Action, App, Overlay, ReturnEntry, ReturnOverlay};

impl App {
    pub(in crate::app::keys) fn on_sidebar_key(&mut self, key: KeyEvent) -> Option<Action> {
        if self
            .sessions_sidebar()
            .is_some_and(|sb| sb.renaming.is_some())
        {
            return self.on_rename_key(key);
        }
        let is_tasks = matches!(self.sidebar, Some(Sidebar::Tasks(_)));
        let focus = self.sidebar.as_ref()?.focus();
        if focus == TaskFocus::Composer {
            if is_tasks && self.tasks_fallback_active() {
                if let Some(sb) = &mut self.sidebar {
                    sb.set_focus(TaskFocus::List);
                }
                return None;
            }
            if self.has_interaction() {
                return self.on_interaction_key(key);
            }
            return self.on_composer_input(key);
        }
        let ctrl = is_ctrl(key);
        let alt = is_alt(key);
        let plain = is_plain(key);
        let code = ascii_key(key.code);
        if focus == TaskFocus::List && matches!(code, KeyCode::Up | KeyCode::Down) && !ctrl && !alt
        {
            let delta = if code == KeyCode::Up { -1 } else { 1 };
            if is_tasks {
                self.tasks_sidebar_move(delta);
            } else {
                self.sessions_sidebar_move(delta);
            }
            return None;
        }
        let has_selection = if is_tasks {
            self.has_selected_delegation()
        } else {
            self.selected_session().is_some()
        };
        let can_focus_composer = if is_tasks {
            !self.tasks_fallback_active()
                && self
                    .resident
                    .current()
                    .is_some_and(|s| s.status().can_send() || s.interaction.is_some())
        } else {
            self.selected_session().is_some_and(|info| {
                let target = session_target(info);
                self.resident.current().is_some_and(|s| {
                    s.address() == target && (s.status().can_send() || s.interaction.is_some())
                })
            })
        };
        let fallback_active = is_tasks && self.tasks_fallback_active();
        let page = if fallback_active {
            self.tasks_sidebar()
                .map_or(1, |tb| tb.fallback.layout.viewport.height.saturating_sub(2))
                .max(1) as isize
        } else {
            self.page_rows()
        };
        match code {
            KeyCode::Esc | KeyCode::Left if focus == TaskFocus::Detail && plain => {
                if let Some(sb) = &mut self.sidebar {
                    sb.set_focus(TaskFocus::List);
                    sb.set_detail_open(false);
                }
            }
            KeyCode::Esc if focus == TaskFocus::List => {
                let narrow = if let Some(sb) = &self.sidebar {
                    let hit = sb.hit();
                    if !hit.list_area.is_empty() || !hit.detail_area.is_empty() {
                        hit.list_area.is_empty()
                    } else {
                        self.view.layout.viewport.width > 0
                            && self.view.layout.viewport.width
                                < crate::ui::views::split::MIN_SPLIT_WIDTH
                    }
                } else {
                    false
                };
                if narrow
                    && let Some(sb) = &mut self.sidebar
                    && sb.detail_open()
                {
                    sb.set_detail_open(false);
                } else {
                    self.close_sidebar();
                }
            }
            KeyCode::Up | KeyCode::Char('k') if focus == TaskFocus::Detail && plain => {
                if fallback_active {
                    self.tasks_fallback_scroll_by(-3);
                } else {
                    self.scroll_by(-3);
                }
            }
            KeyCode::Down | KeyCode::Char('j') if focus == TaskFocus::Detail && plain => {
                if fallback_active {
                    self.tasks_fallback_scroll_by(3);
                } else {
                    self.scroll_by(3);
                }
            }
            KeyCode::PageUp => {
                if fallback_active {
                    self.tasks_fallback_scroll_by(-page);
                } else {
                    self.scroll_by(-page);
                }
            }
            KeyCode::PageDown => {
                if fallback_active {
                    self.tasks_fallback_scroll_by(page);
                } else {
                    self.scroll_by(page);
                }
            }
            KeyCode::Home => {
                if fallback_active {
                    self.tasks_fallback_jump_to_top();
                } else {
                    self.jump_to_top();
                }
            }
            KeyCode::End => {
                if fallback_active {
                    self.tasks_fallback_scroll_by(isize::MAX);
                } else {
                    self.scroll_by(isize::MAX);
                }
            }
            KeyCode::Enter | KeyCode::Tab if focus == TaskFocus::Detail && !ctrl => {
                if can_focus_composer && let Some(sb) = &mut self.sidebar {
                    sb.set_focus(TaskFocus::Composer);
                }
            }
            KeyCode::Right | KeyCode::Tab if focus == TaskFocus::List && !ctrl => {
                if has_selection && let Some(sb) = &mut self.sidebar {
                    sb.set_focus(TaskFocus::Detail);
                    sb.set_detail_open(true);
                }
            }
            KeyCode::Enter if focus == TaskFocus::List && !ctrl => {
                if has_selection && let Some(sb) = &mut self.sidebar {
                    sb.set_focus(if can_focus_composer {
                        TaskFocus::Composer
                    } else {
                        TaskFocus::Detail
                    });
                    sb.set_detail_open(true);
                }
            }
            KeyCode::BackTab if !is_tasks && focus == TaskFocus::List && !ctrl => {
                self.cycle_sessions_scope();
            }
            KeyCode::Char('e') if ctrl => {
                if is_tasks {
                    self.open_selected_delegation();
                } else {
                    self.open_selected_session_full_view();
                }
            }
            KeyCode::Char('i') if ctrl => {
                if is_tasks {
                    self.open_inbox_for_selected_task();
                } else {
                    self.open_inbox_for_selected_session();
                }
            }
            KeyCode::Char('g') if ctrl && is_tasks => self.goto_selected_delegation(),
            KeyCode::Char('n') if ctrl && !is_tasks => self.start_rename(),
            KeyCode::Char('d') if ctrl && !is_tasks => self.delete_confirm(),
            KeyCode::Char('y') if ctrl => {
                if is_tasks {
                    self.copy_selected_delegation();
                } else {
                    self.copy_selected_session();
                }
            }
            KeyCode::Char('f') if ctrl && !fallback_active => {
                self.open_panel(crate::app::Panel::Find);
            }
            KeyCode::Char('x') if ctrl => self.interrupt_active(),
            KeyCode::Char('o') if ctrl => {
                if fallback_active {
                    self.tasks_fallback_pin_view();
                } else {
                    self.pin_view();
                }
                let state = self.cycle_conversation_details();
                self.flash_text(format!("Conversation details: {state}"));
            }
            KeyCode::Char('t') if ctrl => {
                if fallback_active {
                    self.tasks_fallback_pin_view();
                } else {
                    self.pin_view();
                }
                self.view.show_reasoning = !self.view.show_reasoning;
                let state = if self.view.show_reasoning {
                    "visible"
                } else {
                    "hidden"
                };
                self.flash_text(format!("Thinking blocks: {state}"));
            }
            KeyCode::F(1) => self.open_panel(crate::app::Panel::Help),
            _ if focus == TaskFocus::List => {
                let changed = self
                    .sidebar
                    .as_mut()
                    .is_some_and(|sidebar| sidebar.list_mut().apply_filter_key(key).1);
                if changed {
                    if let Some(tb) = self.tasks_sidebar_mut() {
                        tb.selected_target = None;
                        tb.fallback.reset();
                        self.activate_tasks_selection();
                    } else {
                        self.reconcile_sessions_sidebar();
                    }
                }
            }
            _ => {}
        }
        None
    }

    pub(crate) fn sessions_sidebar_move(&mut self, delta: isize) {
        let Some(sb) = self.sessions_sidebar() else {
            return;
        };
        let shown = self.picker_sessions_scoped(&sb.rows, sb.scope, &sb.list.filter);
        if shown.is_empty() {
            return;
        }
        let current = self
            .session_sidebar_index(&shown, sb.list.selected, sb.selected_target.as_ref())
            .unwrap_or(0);
        let next = picker::step(current, delta, shown.len());
        let target = session_target(shown[next]);
        if let Some(sb) = self.sessions_sidebar_mut() {
            sb.list.select(next);
            sb.selected_target = Some(target.clone());
        }
        self.activate_sidebar_session(target);
    }

    pub(crate) fn tasks_sidebar_move(&mut self, delta: isize) {
        let Some((root, filter, selected, selected_target)) = self.tasks_sidebar().map(|tb| {
            (
                tb.root.clone(),
                tb.list.filter.clone(),
                tb.list.selected,
                tb.selected_target.clone(),
            )
        }) else {
            return;
        };
        let picked = {
            let all = async_tasks_for(self, &root);
            let matched = matching_async_tasks(self, &all, &filter);
            if matched.is_empty() {
                return;
            }
            let current = self
                .tasks_sidebar_index(&matched, selected, selected_target.as_ref())
                .unwrap_or(0);
            let next = picker::step(current, delta, matched.len());
            let target = matched[next].open_target().map(|(t, _)| t);
            (next, target)
        };
        if let Some(tb) = self.tasks_sidebar_mut() {
            tb.list.select(picked.0);
            tb.selected_target = picked.1;
            tb.fallback.reset();
        }
        self.activate_tasks_selection();
    }

    fn cycle_sessions_scope(&mut self) {
        let Some(sb) = self.sessions_sidebar() else {
            return;
        };
        let next = match sb.scope {
            SessionScope::All => SessionScope::Running,
            SessionScope::Running if self.sessions_scope_counts(&sb.rows).has_multi_workspace => {
                SessionScope::Workspace
            }
            SessionScope::Running | SessionScope::Workspace => SessionScope::All,
        };
        self.select_sessions_scope(next);
    }

    pub(crate) fn select_sessions_scope(&mut self, next: SessionScope) {
        if let Some(sb) = self.sessions_sidebar_mut() {
            sb.scope = next;
            sb.list.reset_selection();
            sb.selected_target = None;
        }
        self.reconcile_sessions_sidebar();
    }

    pub(crate) fn open_inbox_for_selected_task(&mut self) {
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
        let picked = {
            let all = async_tasks_for(self, &root);
            let matched = matching_async_tasks(self, &all, &filter);
            self.tasks_sidebar_index(&matched, selected, selected_target.as_ref())
                .and_then(|idx| {
                    let item = matched[idx];
                    let (session, unavailable) = item.open_target()?;
                    if unavailable || unavailable_target.as_ref() == Some(&session) {
                        return None;
                    }
                    let label = item
                        .task_name()
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("#{}", item.short_id()));
                    Some((session, label))
                })
        };
        let Some((session, label)) = picked else {
            self.notice(
                crate::app::NoticeLevel::Info,
                "Selected task has no live session inbox",
            );
            return;
        };
        let parent = std::mem::replace(&mut self.overlay, Overlay::None);
        let return_to = (!parent.is_none()).then(|| Box::new(parent));
        self.open_inbox(
            crate::app::inbox::InboxTab::Target { session, label },
            return_to,
        );
    }

    fn has_selected_delegation(&self) -> bool {
        let Some(tb) = self.tasks_sidebar() else {
            return false;
        };
        let all = async_tasks_for(self, &tb.root);
        let matched = matching_async_tasks(self, &all, &tb.list.filter);
        self.tasks_sidebar_index(&matched, tb.list.selected, tb.selected_target.as_ref())
            .is_some()
    }

    pub(crate) fn open_selected_delegation(&mut self) {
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
        let picked = {
            let all = async_tasks_for(self, &root);
            let matched = matching_async_tasks(self, &all, &filter);
            self.tasks_sidebar_index(&matched, selected, selected_target.as_ref())
                .and_then(|idx| matched[idx].open_target())
        };
        match picked {
            Some((child, false)) if unavailable_target.as_ref() != Some(&child) => {
                let Some(Sidebar::Tasks(tb)) = self.sidebar.take() else {
                    return;
                };
                self.nav.return_stack.push(ReturnEntry {
                    active: child.clone(),
                    host_session: tb.root.clone(),
                    restore: ReturnOverlay::Tasks {
                        root: tb.root,
                        filter: tb.list.filter,
                        selected_child: Some(child.clone()),
                        detail_open: tb.detail_open,
                        restore_sidebar: None,
                    },
                });
                self.open_session_keeping_stack(child);
            }
            other => {
                let message = if other.is_some() {
                    "Child history is unavailable; its observed preview remains in Ctrl+B"
                } else {
                    "Origin Session is in earlier unloaded history; press Home to load it"
                };
                self.notice(crate::app::NoticeLevel::Info, message);
            }
        }
    }

    pub(crate) fn copy_selected_delegation(&mut self) {
        let Some((root, filter, selected, selected_target)) = self.tasks_sidebar().map(|tb| {
            (
                tb.root.clone(),
                tb.list.filter.clone(),
                tb.list.selected,
                tb.selected_target.clone(),
            )
        }) else {
            return;
        };
        let text = {
            let all = async_tasks_for(self, &root);
            let matched = matching_async_tasks(self, &all, &filter);
            self.tasks_sidebar_index(&matched, selected, selected_target.as_ref())
                .map(|idx| matched[idx].copy_text())
        };
        if let Some(text) = text.filter(|t| !t.trim().is_empty()) {
            self.copy(text);
        }
    }

    fn goto_selected_delegation(&mut self) {
        let Some((root, filter, selected, selected_target)) = self.tasks_sidebar().map(|tb| {
            (
                tb.root.clone(),
                tb.list.filter.clone(),
                tb.list.selected,
                tb.selected_target.clone(),
            )
        }) else {
            return;
        };
        let origin = {
            let all = async_tasks_for(self, &root);
            let matched = matching_async_tasks(self, &all, &filter);
            self.tasks_sidebar_index(&matched, selected, selected_target.as_ref())
                .and_then(|idx| matched[idx].origin_target())
        };
        if let Some((parent, origin_ref)) = origin {
            self.sidebar = None;
            self.overlay = Overlay::None;
            self.locate_agent_card(parent, origin_ref);
        } else {
            self.notice(
                crate::app::NoticeLevel::Info,
                "Origin dispatch is in earlier unloaded history",
            );
        }
    }
}
