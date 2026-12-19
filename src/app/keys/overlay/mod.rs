//! Keys for pickers, sheets and views.

mod pickers;
mod sidebar;
mod views;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::app::filter_list::sanitize_single_line;
use crate::app::overlay::{Sidebar, TaskFocus};
use crate::app::{Action, App, Overlay};

impl App {
    pub(super) fn on_overlay_paste(&mut self, text: &str) -> bool {
        if let Overlay::Inbox {
            list,
            filtering: true,
            ..
        } = &mut self.overlay
        {
            list.paste_single_line(text);
            return true;
        }
        if let Overlay::Tree(tree) = &mut self.overlay {
            if tree.filtering && !tree.pending && tree.list.paste_single_line(text) {
                tree.filter_changed();
            }
            return true;
        }
        if matches!(self.overlay, Overlay::Files(_)) {
            self.edit_file_filter(text);
            return true;
        }
        if matches!(self.overlay, Overlay::Workspace(_)) {
            self.edit_workspace_filter(text);
            return true;
        }
        if self.overlay.is_none()
            && let Some(sidebar) = &mut self.sidebar
        {
            match sidebar {
                Sidebar::Sessions(sb) => {
                    if let Some((_, title)) = &mut sb.renaming {
                        title.push_str(&sanitize_single_line(text));
                        return true;
                    }
                    match sb.focus {
                        TaskFocus::List => {
                            if sb.list.paste_single_line(text) {
                                self.reconcile_sessions_selection(true);
                            }
                            return true;
                        }
                        TaskFocus::Detail => return true,
                        TaskFocus::Composer => return false,
                    }
                }
                Sidebar::Tasks(tb) => match tb.focus {
                    TaskFocus::List => {
                        if tb.list.paste_single_line(text) {
                            self.activate_tasks_selection(true);
                        }
                        return true;
                    }
                    TaskFocus::Detail => return true,
                    TaskFocus::Composer => return self.tasks_fallback_active(),
                },
            }
        }
        match &mut self.overlay {
            Overlay::ExtensionView(_) => true,
            Overlay::Diff(diff) => {
                if diff.focus == crate::ui::views::split::PaneFocus::List
                    && diff.list.paste_single_line(text)
                {
                    diff.refresh_visible();
                    diff.select(0);
                    self.load_selected_diff();
                }
                true
            }
            Overlay::Models(list)
            | Overlay::Network(list)
            | Overlay::Agents(list)
            | Overlay::Help(list) => {
                list.paste_single_line(text);
                true
            }
            Overlay::Find { .. } => {
                let clean = sanitize_single_line(text);
                if !clean.is_empty() {
                    self.edit_find_query(|query| {
                        query.push_str(&clean);
                        true
                    });
                }
                true
            }
            _ => false,
        }
    }

    pub(super) fn on_overlay_key(&mut self, key: KeyEvent) -> Option<Action> {
        if matches!(self.overlay, Overlay::ExtensionView(_)) {
            self.on_extension_key(key);
            return None;
        }
        if matches!(self.overlay, Overlay::Mermaid(_)) {
            self.on_mermaid_key(key);
            return None;
        }
        if matches!(self.overlay, Overlay::Tree(_)) {
            self.on_tree_key(key);
            return None;
        }
        if matches!(self.overlay, Overlay::Usage(_)) {
            self.on_usage_key(key);
            return None;
        }
        if matches!(self.overlay, Overlay::Inbox { .. }) {
            self.on_inbox_key(key);
            return None;
        }
        if matches!(self.overlay, Overlay::Workspace(_)) {
            self.on_workspace_key(key);
            return None;
        }
        let ctrl = super::is_ctrl(key);
        let plain = super::is_plain(key);
        let code = super::ascii_key(key.code);
        if let Overlay::Agents(list) = &self.overlay
            && ((list.filter.is_empty() && plain && key.code == KeyCode::Char('n'))
                || (ctrl && code == KeyCode::Char('n')))
        {
            return crate::app::overlay::matching_agents(&self.catalog.agents, &list.filter)
                .get(list.selected)
                .map(|a| Action::NewSessionForAgent(a.id.clone()));
        }
        if let Overlay::AgentRebind(panel) = &mut self.overlay {
            if !plain || panel.submitting {
                return None;
            }
            let scroll = match code {
                KeyCode::Up => Some(-1),
                KeyCode::Down => Some(1),
                KeyCode::PageUp => Some(-10),
                KeyCode::PageDown => Some(10),
                _ => None,
            };
            if let Some(delta) = scroll {
                self.scroll_view(delta);
                return None;
            }
            if panel.confirm_retire {
                return match code {
                    KeyCode::Char('y') => Some(Action::RetireTeamScope),
                    KeyCode::Char('n') | KeyCode::Esc => {
                        panel.confirm_retire = false;
                        panel.scroll = 0;
                        None
                    }
                    _ => None,
                };
            }
            return match code {
                KeyCode::Esc => {
                    let parent = panel.return_to.take();
                    self.restore_parent_overlay(parent);
                    None
                }
                KeyCode::Enter | KeyCode::Char('y') => Some(Action::ConfirmRebind),
                KeyCode::Char('n') => {
                    Some(Action::NewSessionForAgent(panel.target_agent_id.clone()))
                }
                KeyCode::Char('t') if panel.team_active() => {
                    panel.confirm_retire = true;
                    panel.scroll = 0;
                    None
                }
                KeyCode::Char('m') => {
                    self.use_suggested_model();
                    None
                }
                KeyCode::Char('r') => Some(Action::ReconcileSession),
                _ => None,
            };
        }
        // Typing in help narrows it, like every other list that can be searched.
        if matches!(self.overlay, Overlay::Help(_)) && code == KeyCode::F(1) && plain {
            self.overlay = Overlay::None;
            return None;
        }
        if let Overlay::Models(list)
        | Overlay::Network(list)
        | Overlay::Agents(list)
        | Overlay::Help(list) = &mut self.overlay
            && list.apply_filter_key(key).0.is_consumed()
        {
            return None;
        }
        if matches!(
            self.overlay,
            Overlay::Confirm { .. } | Overlay::AgentDelete { .. }
        ) {
            let is_confirm = matches!(self.overlay, Overlay::Confirm { .. });
            let accept = code == KeyCode::Char('y') && plain;
            let dismiss = code == KeyCode::Esc
                || (code == KeyCode::Char('n') && plain)
                || (is_confirm && code == KeyCode::Enter);
            if accept || dismiss {
                let (action, return_to) = match std::mem::replace(&mut self.overlay, Overlay::None)
                {
                    Overlay::Confirm {
                        action, return_to, ..
                    } => (action, return_to),
                    Overlay::AgentDelete {
                        agent_id,
                        sessions,
                        return_to,
                        ..
                    } => (
                        Action::DeleteAgent {
                            agent_id,
                            session_ids: sessions.into_iter().map(|(id, _)| id).collect(),
                        },
                        return_to,
                    ),
                    _ => unreachable!(),
                };
                self.restore_parent_overlay(return_to);
                return accept.then_some(action);
            }
            if !is_confirm {
                match code {
                    KeyCode::Up => self.overlay_move(-1),
                    KeyCode::Down => self.overlay_move(1),
                    KeyCode::PageUp => self.overlay_move(-10),
                    KeyCode::PageDown => self.overlay_move(10),
                    _ => {}
                }
            }
            return None;
        }
        if matches!(self.overlay, Overlay::Palette { .. } | Overlay::Files(_)) {
            return self.on_completion_key(key);
        }
        let scrolling = matches!(
            self.overlay,
            Overlay::Error { .. } | Overlay::Context { .. } | Overlay::SessionInfo { .. }
        );
        let page = match &self.overlay {
            Overlay::Error { visible_rows, .. } => *visible_rows,
            Overlay::Diff(diff) => diff.visible_rows.saturating_sub(2).max(1),
            _ => self.viewport_rows().saturating_sub(2),
        }
        .max(1) as isize;
        if matches!(self.overlay, Overlay::Diff(_)) {
            self.on_diff_key(key, ctrl, page);
            return None;
        }
        if matches!(self.overlay, Overlay::Remote { .. }) {
            return self.on_remote_key(key, ctrl, page);
        }
        if scrolling && let Some(delta) = views::view_scroll_delta(key, 3, page, true) {
            self.scroll_view(delta);
            return None;
        }
        match code {
            KeyCode::Esc => self.close_overlay(),
            KeyCode::Char('q') if plain && scrolling => self.close_overlay(),
            KeyCode::Char('c')
                if plain
                    && matches!(
                        self.overlay,
                        Overlay::Error { .. } | Overlay::Context { .. }
                    ) =>
            {
                self.copy_view();
            }
            KeyCode::Char('u') if ctrl => {
                self.edit_find_query(|filter| {
                    let had = !filter.is_empty();
                    filter.clear();
                    had
                });
            }
            KeyCode::Enter if key.modifiers.contains(KeyModifiers::SHIFT) => self.find_step(false),
            KeyCode::Enter => return self.on_overlay_accept(),
            KeyCode::Up => self.overlay_move(-1),
            KeyCode::Tab | KeyCode::Down => self.overlay_move(1),
            KeyCode::PageUp => self.overlay_move(-10),
            KeyCode::PageDown => self.overlay_move(10),
            KeyCode::Backspace => self.edit_find_char(None),
            KeyCode::Char('d') if ctrl => self.delete_confirm(),
            KeyCode::Char('c') if plain && matches!(self.overlay, Overlay::SessionInfo { .. }) => {
                self.copy_session_id();
            }
            KeyCode::Char('r')
                if plain
                    && matches!(
                        self.overlay,
                        Overlay::Error { .. } | Overlay::SessionInfo { .. }
                    ) =>
            {
                return Some(Action::RetryRecovery);
            }
            KeyCode::Char('l') if plain && matches!(self.overlay, Overlay::SessionInfo { .. }) => {
                return Some(Action::Load);
            }
            KeyCode::Char('u') if plain && matches!(self.overlay, Overlay::SessionInfo { .. }) => {
                return Some(Action::Unload);
            }
            KeyCode::Char('x') if plain && matches!(self.overlay, Overlay::SessionInfo { .. }) => {
                return Some(Action::ConfirmClose);
            }
            KeyCode::Char('r') if plain && matches!(self.overlay, Overlay::Context { .. }) => {
                self.refresh_context();
            }
            KeyCode::Char(_) if !ctrl => {
                if let KeyCode::Char(character) = key.code {
                    self.edit_find_char(Some(character));
                }
            }
            _ => {}
        }
        None
    }
}
