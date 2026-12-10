//! Keys for pickers, sheets and views.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use minicore_host_protocol::MessageSource;

use crate::app::filter_list::sanitize_single_line;
use crate::app::overlay::{
    SessionScope, Sidebar, TaskFocus, async_tasks_for, matching_agents, matching_async_tasks,
    matching_models, matching_networks, session_label, session_target,
};
use crate::app::picker;
use crate::app::{Action, App, Overlay, ReturnEntry, ReturnOverlay, find};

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
                                self.reconcile_sessions_sidebar();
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
                            tb.selected_target = None;
                            tb.fallback.reset();
                            self.activate_tasks_selection();
                        }
                        return true;
                    }
                    TaskFocus::Detail => return true,
                    TaskFocus::Composer => return self.tasks_fallback_active(),
                },
            }
        }
        match &mut self.overlay {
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
                    self.edit_overlay_filter(|query| {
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
        // Typing in help narrows it, like every other list that can be searched.
        if let Overlay::Help(list) = &mut self.overlay {
            if code == KeyCode::F(1) && plain {
                self.overlay = Overlay::None;
                return None;
            }
            if list.handle_filter_key(key).is_consumed() {
                return None;
            }
        }
        if matches!(self.overlay, Overlay::Confirm { .. }) {
            let confirm = code == KeyCode::Char('y') && plain;
            let dismiss = matches!(code, KeyCode::Esc | KeyCode::Enter)
                || (code == KeyCode::Char('n') && plain);
            if (confirm || dismiss)
                && let Overlay::Confirm {
                    action, return_to, ..
                } = std::mem::replace(&mut self.overlay, Overlay::None)
            {
                self.restore_parent_overlay(return_to);
                return confirm.then_some(action);
            }
            return None;
        }
        if matches!(self.overlay, Overlay::AgentDelete { .. }) {
            match code {
                KeyCode::Char('y') if plain => {
                    if let Overlay::AgentDelete {
                        agent_id,
                        sessions,
                        return_to,
                        ..
                    } = std::mem::replace(&mut self.overlay, Overlay::None)
                    {
                        self.overlay = return_to.map_or(Overlay::None, |parent| *parent);
                        return Some(Action::DeleteAgent {
                            agent_id,
                            session_ids: sessions.into_iter().map(|(id, _)| id).collect(),
                        });
                    }
                }
                KeyCode::Esc => {
                    if let Overlay::AgentDelete { return_to, .. } =
                        std::mem::replace(&mut self.overlay, Overlay::None)
                    {
                        self.overlay = return_to.map_or(Overlay::None, |parent| *parent);
                    }
                }
                KeyCode::Char('n') if plain => {
                    if let Overlay::AgentDelete { return_to, .. } =
                        std::mem::replace(&mut self.overlay, Overlay::None)
                    {
                        self.overlay = return_to.map_or(Overlay::None, |parent| *parent);
                    }
                }
                KeyCode::Up => self.overlay_move(-1),
                KeyCode::Down => self.overlay_move(1),
                KeyCode::PageUp => self.overlay_move(-10),
                KeyCode::PageDown => self.overlay_move(10),
                _ => {}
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
        match code {
            KeyCode::Esc => self.close_overlay(),
            KeyCode::Char('q') if plain && scrolling => self.close_overlay(),
            KeyCode::Char('k') if plain && scrolling => self.scroll_view(-3),
            KeyCode::Char('j') if plain && scrolling => self.scroll_view(3),
            KeyCode::PageUp if scrolling => self.scroll_view(-page),
            KeyCode::PageDown if scrolling => self.scroll_view(page),
            KeyCode::Home if scrolling => self.scroll_view(isize::MIN),
            KeyCode::End if scrolling => self.scroll_view(isize::MAX),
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
                self.edit_overlay_filter(|filter| {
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
            KeyCode::Backspace => self.overlay_filter_push(None),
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
                    self.overlay_filter_push(Some(character));
                }
            }
            _ => {}
        }
        None
    }

    /// Ctrl+D opens confirmation for the selected agent or session.
    fn delete_confirm(&mut self) {
        if let Overlay::Agents(list) = &self.overlay {
            let id = matching_agents(&self.catalog.agents, &list.filter)
                .get(list.selected)
                .map(|agent| agent.id.clone());
            if let Some(id) = id {
                self.confirm_agent_delete(id);
            }
            return;
        }
        let Some(info) = self.selected_session() else {
            return;
        };
        let target = session_target(info);
        let label = session_label(info).to_owned();
        let parent = std::mem::replace(&mut self.overlay, Overlay::None);
        let return_to = (!parent.is_none()).then(|| Box::new(parent));
        self.overlay = Overlay::Confirm {
            title: "Delete Session".into(),
            lines: vec![
                format!("{label} · {}", target.session_id),
                "Its stored history is deleted permanently.".into(),
            ],
            action: Action::DeleteSession(target),
            return_to,
        };
    }

    /// Enter / Shift+Enter in the find bar: jump to the next or previous match.
    fn find_step(&mut self, forward: bool) {
        let Overlay::Find {
            matches, current, ..
        } = &mut self.overlay
        else {
            return;
        };
        *current = find::step_match(*current, matches.len(), forward);
        self.show_match();
    }

    /// Moves the selected row of the active overlay by `delta`.
    pub fn overlay_move(&mut self, delta: isize) {
        let len = match &self.overlay {
            Overlay::Palette { .. } | Overlay::Files(_) => self.completion_len(),
            Overlay::Workspace(picker) => picker.rows().len(),
            Overlay::Models(list) => {
                let models = self.selectable_models();
                matching_models(&models, &list.filter).len()
            }
            Overlay::Network(list) => {
                let choices = self.network_choices();
                matching_networks(&choices, &list.filter).len()
            }
            Overlay::Agents(list) => matching_agents(&self.catalog.agents, &list.filter).len(),
            Overlay::Reasoning { .. } => self.reasoning_levels().len(),
            Overlay::AgentDelete { sessions, .. } => sessions.len(),
            Overlay::Inbox {
                tab,
                target_scope,
                list,
                ..
            } => {
                let all = crate::app::inbox::collect_items(self, target_scope.as_ref());
                crate::app::inbox::filter_items(&all, tab, &list.filter).len()
            }
            Overlay::Diff(diff) => diff.matching_indices().len(),
            _ => 0,
        };
        match &mut self.overlay {
            Overlay::Palette { selected }
            | Overlay::AgentDelete { selected, .. }
            | Overlay::Reasoning { selected } => *selected = picker::step(*selected, delta, len),
            Overlay::Models(list)
            | Overlay::Network(list)
            | Overlay::Agents(list)
            | Overlay::Inbox { list, .. } => {
                list.step(delta, len);
            }
            Overlay::Files(browser) => {
                browser.list.step(delta, len);
            }
            Overlay::Workspace(picker) => {
                picker.list.step(delta, len);
            }
            Overlay::Diff(diff) => {
                if diff.list.step_clamped(delta, len) {
                    diff.select(diff.list.selected);
                    self.load_selected_diff();
                }
            }
            Overlay::Help(list) => {
                list.scroll = list.scroll.saturating_add_signed(delta * 3);
            }
            Overlay::Error { scroll, .. }
            | Overlay::Context { scroll }
            | Overlay::SessionInfo { scroll }
            | Overlay::Remote { scroll, .. } => *scroll = scroll.saturating_add_signed(delta * 3),
            Overlay::Find { .. } => self.find_step(delta > 0),
            Overlay::Unconfirmed { .. } => self.move_local_input(delta),
            Overlay::Tree(tree) => tree.move_by(delta),
            Overlay::Confirm { .. } | Overlay::Usage(_) | Overlay::Mermaid(_) | Overlay::None => {}
        }
    }

    /// Scrolls the active view by `delta` rows, clamping at the ends.
    pub(crate) fn scroll_view(&mut self, delta: isize) {
        match &mut self.overlay {
            Overlay::Diff(diff) => diff.scroll = diff.scroll.saturating_add_signed(delta),
            Overlay::Help(list) => list.scroll = list.scroll.saturating_add_signed(delta),
            Overlay::Error { scroll, .. }
            | Overlay::Context { scroll }
            | Overlay::SessionInfo { scroll }
            | Overlay::Remote { scroll, .. } => *scroll = scroll.saturating_add_signed(delta),
            Overlay::Usage(u) => u.scroll = u.scroll.saturating_add_signed(delta),
            _ => {}
        }
    }

    fn on_diff_key(&mut self, key: KeyEvent, ctrl: bool, page: isize) {
        use crate::ui::views::split::{MIN_SPLIT_WIDTH, PaneFocus};
        let Overlay::Diff(diff) = &self.overlay else {
            return;
        };
        if matches!(key.code, KeyCode::Tab | KeyCode::BackTab) && !ctrl {
            let next = diff.mode.toggle();
            self.select_diff_mode(next);
            return;
        }
        if ctrl && matches!(key.code, KeyCode::Left | KeyCode::Right) && diff.has_location_tabs() {
            use crate::app::diff::DiffLocation;
            let index = DiffLocation::ALL
                .iter()
                .position(|&location| location == diff.location)
                .unwrap();
            let next = if key.code == KeyCode::Left {
                (index + 2) % 3
            } else {
                (index + 1) % 3
            };
            self.select_diff_location(DiffLocation::ALL[next]);
            return;
        }
        let focus = diff.focus;
        let code = super::ascii_key(key.code);
        let plain = super::is_plain(key);
        match focus {
            PaneFocus::Detail => match code {
                KeyCode::Esc | KeyCode::Left | KeyCode::Char('q') if plain => {
                    if let Overlay::Diff(diff) = &mut self.overlay {
                        diff.focus = PaneFocus::List;
                        diff.detail_open = false;
                    }
                }
                KeyCode::Up | KeyCode::Char('k') if plain => self.scroll_view(-3),
                KeyCode::Down | KeyCode::Char('j') if plain => self.scroll_view(3),
                KeyCode::PageUp => self.scroll_view(-page),
                KeyCode::PageDown => self.scroll_view(page),
                KeyCode::Home => self.scroll_view(isize::MIN),
                KeyCode::End => self.scroll_view(isize::MAX),
                KeyCode::Char('r') if plain => self.refresh_diff(),
                KeyCode::F(5) => self.refresh_diff(),
                KeyCode::Char('c') if plain => self.copy_view(),
                KeyCode::Char('y') if ctrl => self.copy_view(),
                _ => {}
            },
            PaneFocus::List => match code {
                KeyCode::Esc => {
                    let narrow = self.view.layout.viewport.width < MIN_SPLIT_WIDTH;
                    if let Overlay::Diff(diff) = &mut self.overlay
                        && narrow
                        && diff.detail_open
                    {
                        diff.detail_open = false;
                    } else {
                        self.close_overlay();
                    }
                }
                KeyCode::F(5) => self.refresh_diff(),
                KeyCode::Up => self.overlay_move(-1),
                KeyCode::Down => self.overlay_move(1),
                KeyCode::Right | KeyCode::Enter if !ctrl => {
                    let has_file =
                        matches!(&self.overlay, Overlay::Diff(d) if d.current().is_some());
                    if has_file && let Overlay::Diff(diff) = &mut self.overlay {
                        diff.focus = PaneFocus::Detail;
                        diff.detail_open = true;
                    }
                }
                KeyCode::PageUp => self.scroll_view(-page),
                KeyCode::PageDown => self.scroll_view(page),
                KeyCode::Home => self.scroll_view(isize::MIN),
                KeyCode::End => self.scroll_view(isize::MAX),
                KeyCode::Char('y') if ctrl => self.copy_view(),
                _ => {
                    if let Overlay::Diff(diff) = &mut self.overlay
                        && diff.list.apply_filter_key(key).1
                    {
                        diff.refresh_visible();
                        diff.select(0);
                        self.load_selected_diff();
                    }
                }
            },
        }
    }

    /// Types `character` into the overlay's filter, or deletes the last one.
    fn overlay_filter_push(&mut self, character: Option<char>) {
        self.edit_overlay_filter(|text| match character {
            Some(character) => {
                text.push(character);
                true
            }
            None => text.pop().is_some(),
        });
    }

    fn edit_overlay_filter(&mut self, edit: impl FnOnce(&mut String) -> bool) {
        let show_reasoning = self.view.show_reasoning;
        let transcript = self.resident.current().map(|session| &session.transcript);
        match &mut self.overlay {
            Overlay::Models(list) | Overlay::Network(list) | Overlay::Agents(list) => {
                if !edit(&mut list.filter) {
                    return;
                }
                list.reset_selection();
            }
            Overlay::Find {
                query,
                matches,
                current,
            } => {
                if !edit(query) {
                    return;
                }
                *matches = transcript
                    .map(|transcript| find::find_matches(transcript, query, show_reasoning))
                    .unwrap_or_default();
                *current = 0;
            }
            _ => return,
        }
        self.show_match();
    }

    pub(super) fn on_sidebar_key(&mut self, key: KeyEvent) -> Option<Action> {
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
        let ctrl = super::is_ctrl(key);
        let alt = super::is_alt(key);
        let plain = super::is_plain(key);
        let code = super::ascii_key(key.code);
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

    fn on_inbox_key(&mut self, key: KeyEvent) {
        use crate::app::inbox;
        let ctrl = super::is_ctrl(key);
        let plain = super::is_plain(key);
        let code = super::ascii_key(key.code);
        let Overlay::Inbox {
            tab,
            target_scope,
            list,
            filtering,
            confirm_delete,
            ..
        } = &self.overlay
        else {
            return;
        };
        let tab = tab.clone();
        let target_scope = target_scope.clone();
        let filter_snapshot = list.filter.clone();
        let filtering = *filtering;
        let selected_idx = list.selected;
        let pending_confirm = confirm_delete.clone();

        if let Some(entry_key) = pending_confirm {
            match code {
                KeyCode::Char('y') if plain => {
                    if let Overlay::Inbox { confirm_delete, .. } = &mut self.overlay {
                        *confirm_delete = None;
                    }
                    self.remove_inbox_item(entry_key.target, entry_key.message_id, None);
                }
                KeyCode::Esc | KeyCode::Enter => {
                    if let Overlay::Inbox { confirm_delete, .. } = &mut self.overlay {
                        *confirm_delete = None;
                    }
                }
                KeyCode::Char('n') if plain => {
                    if let Overlay::Inbox { confirm_delete, .. } = &mut self.overlay {
                        *confirm_delete = None;
                    }
                }
                _ => {}
            }
            return;
        }

        if filtering {
            match code {
                KeyCode::Esc | KeyCode::Enter => {
                    if let Overlay::Inbox { filtering, .. } = &mut self.overlay {
                        *filtering = false;
                    }
                }
                KeyCode::Tab | KeyCode::BackTab => {
                    self.cycle_inbox_tab(key.code == KeyCode::Tab);
                }
                KeyCode::Up => self.overlay_move(-1),
                KeyCode::Down => self.overlay_move(1),
                _ => {
                    if let Overlay::Inbox { list, .. } = &mut self.overlay {
                        list.handle_filter_key(key);
                    }
                }
            }
            return;
        }

        let current_item = {
            let all = inbox::collect_items(self, target_scope.as_ref());
            let shown = inbox::filter_items(&all, &tab, &filter_snapshot);
            let idx = selected_idx.min(shown.len().saturating_sub(1));
            shown.get(idx).copied().cloned()
        };

        match code {
            KeyCode::Esc | KeyCode::Char('q') if code == KeyCode::Esc || plain => {
                if let Overlay::Inbox { return_to, .. } =
                    std::mem::replace(&mut self.overlay, Overlay::None)
                {
                    self.restore_parent_overlay(return_to);
                }
            }
            KeyCode::Tab => self.cycle_inbox_tab(true),
            KeyCode::BackTab => self.cycle_inbox_tab(false),
            KeyCode::Char('/') if plain => {
                if let Overlay::Inbox { filtering, .. } = &mut self.overlay {
                    *filtering = true;
                }
            }
            KeyCode::Char('u') if ctrl => {
                if let Overlay::Inbox { list, .. } = &mut self.overlay {
                    list.clear_filter();
                }
            }
            KeyCode::Up | KeyCode::Char('k') if plain => self.overlay_move(-1),
            KeyCode::Down | KeyCode::Char('j') if plain => self.overlay_move(1),
            KeyCode::PageUp => self.overlay_move(-10),
            KeyCode::PageDown => self.overlay_move(10),
            KeyCode::Char('e') if plain => {
                if let Some(item) = current_item {
                    if matches!(item.record.source, MessageSource::Agent { .. }) {
                        self.notice(
                            crate::app::NoticeLevel::Info,
                            "Agent messages cannot be edited; use c to copy",
                        );
                        return;
                    }
                    let edit = inbox::PendingInboxEdit {
                        target_label: item.target_label.clone(),
                        original_mode: item.record.input.mode,
                        text: item.record.input.text.clone(),
                    };
                    self.remove_inbox_item(item.target, item.record.input.message_id, Some(edit));
                }
            }
            KeyCode::Char('d') if plain => {
                if let Some(item) = current_item
                    && let Overlay::Inbox { confirm_delete, .. } = &mut self.overlay
                {
                    *confirm_delete = Some(item.key());
                }
            }
            KeyCode::Char('c') if plain => {
                if let Some(item) = current_item {
                    self.copy(item.record.input.text);
                }
            }
            KeyCode::Char('y') if ctrl => {
                if let Some(item) = current_item {
                    self.copy(item.record.input.text);
                }
            }
            KeyCode::Enter => {
                if let Some(item) = current_item {
                    self.jump_to_inbox_target(item.target);
                }
            }
            _ => {}
        }
    }

    fn cycle_inbox_tab(&mut self, forward: bool) {
        let Overlay::Inbox {
            tab, target_scope, ..
        } = &self.overlay
        else {
            return;
        };
        let all = crate::app::inbox::collect_items(self, target_scope.as_ref());
        let tabs = crate::app::inbox::tabs_for(&all, target_scope.as_ref());
        if tabs.is_empty() {
            return;
        }
        let pos = tabs.iter().position(|(t, _, _)| t == tab).unwrap_or(0);
        let next = if forward {
            (pos + 1) % tabs.len()
        } else {
            (pos + tabs.len() - 1) % tabs.len()
        };
        if let Overlay::Inbox {
            tab,
            list,
            confirm_delete,
            ..
        } = &mut self.overlay
        {
            *tab = tabs[next].0.clone();
            list.reset_selection();
            *confirm_delete = None;
        }
    }

    pub(crate) fn jump_to_inbox_target(&mut self, target: minicore_host_protocol::SessionRef) {
        let current = self.resident.current().map(crate::app::Session::address);
        self.overlay = Overlay::None;
        if current.as_ref() != Some(&target) {
            self.open_child(target);
        }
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

    pub(crate) fn on_overlay_accept(&mut self) -> Option<Action> {
        match std::mem::replace(&mut self.overlay, Overlay::None) {
            tree @ Overlay::Tree(_) => {
                self.overlay = tree;
                self.on_tree_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
                None
            }
            review @ (Overlay::Unconfirmed { .. }
            | Overlay::AgentDelete { .. }
            | Overlay::Confirm { .. }) => {
                self.overlay = review;
                None
            }
            find @ Overlay::Find { .. } => {
                self.overlay = find;
                self.find_step(true);
                None
            }
            Overlay::Models(list) => {
                let models = self.selectable_models();
                matching_models(&models, &list.filter)
                    .get(list.selected)
                    .map(|model| Action::SwitchModel(model.model.to_string()))
            }
            Overlay::Network(list) => {
                let choices = self.network_choices();
                matching_networks(&choices, &list.filter)
                    .get(list.selected)
                    .map(|choice| Action::SetNetwork(Some(choice.name.clone())))
            }
            Overlay::Agents(list) => matching_agents(&self.catalog.agents, &list.filter)
                .get(list.selected)
                .map(|agent| Action::SelectAgent(agent.id.clone())),
            Overlay::Reasoning { selected } => self
                .reasoning_levels()
                .get(selected)
                .map(|level| Action::SetReasoning(*level)),
            Overlay::SessionInfo { .. } => {
                self.copy_session_id();
                None
            }
            Overlay::Palette { .. }
            | Overlay::Files(_)
            | Overlay::Workspace(_)
            | Overlay::Context { .. }
            | Overlay::Help(_)
            | Overlay::Error { .. }
            | Overlay::Remote { .. }
            | Overlay::Diff(_)
            | Overlay::Usage(_)
            | Overlay::Mermaid(_)
            | Overlay::Inbox { .. }
            | Overlay::None => None,
        }
    }

    fn on_remote_key(&mut self, key: KeyEvent, _ctrl: bool, page: isize) -> Option<Action> {
        let plain = super::is_plain(key);
        match super::ascii_key(key.code) {
            KeyCode::Esc => return Some(Action::RemoteStop),
            KeyCode::Char('q') if plain => return Some(Action::RemoteStop),
            KeyCode::Char('c') if plain => {
                if let Some(key_text) = self.host.remote.as_ref().map(|r| r.access_key.clone()) {
                    self.copy_with_label(key_text, "Access key copied");
                }
            }
            KeyCode::Char('u') if plain => {
                if let Some(url) = self.host.remote.as_ref().map(|r| r.display_url.clone()) {
                    self.copy_with_label(url, "Address copied");
                }
            }
            KeyCode::Char('s') if plain => {
                if let Overlay::Remote { show_key, .. } = &mut self.overlay {
                    *show_key = !*show_key;
                }
            }
            KeyCode::Char('r') if plain => return Some(Action::RemoteRotateKey),
            KeyCode::Up | KeyCode::Char('k') if plain => self.scroll_view(-1),
            KeyCode::Down | KeyCode::Char('j') if plain => self.scroll_view(1),
            KeyCode::PageUp => self.scroll_view(-page),
            KeyCode::PageDown => self.scroll_view(page),
            KeyCode::Home => self.scroll_view(isize::MIN),
            KeyCode::End => self.scroll_view(isize::MAX),
            _ => {}
        }
        None
    }
}
