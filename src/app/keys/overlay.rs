//! Keys for pickers, sheets and views.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use minicore_host_protocol::MessageSource;

use crate::app::overlay::{
    TaskFocus, async_tasks, matching_agents, matching_async_tasks, matching_models,
    matching_networks, session_label, session_target,
};
use crate::app::picker;
use crate::app::{Action, App, Overlay, find};

impl App {
    pub(super) fn on_overlay_paste(&mut self, text: &str) -> bool {
        if let Overlay::Inbox {
            filter,
            filtering: true,
            selected,
            ..
        } = &mut self.overlay
        {
            let flat = text.replace(['\r', '\n'], " ");
            let clean = crate::wrap::sanitize(&flat);
            if !clean.is_empty() {
                filter.push_str(&clean);
                *selected = 0;
            }
            return true;
        }
        if let Overlay::Tree(tree) = &mut self.overlay {
            if tree.filtering && !tree.pending {
                tree.filter
                    .push_str(&crate::wrap::sanitize(&text.replace(['\r', '\n'], " ")));
                tree.filter_changed();
            }
            return true;
        }
        if matches!(self.overlay, Overlay::Files { .. }) {
            self.edit_file_filter(text);
            return true;
        }
        if matches!(self.overlay, Overlay::Workspace { .. }) {
            self.edit_workspace_filter(text);
            return true;
        }
        if let Overlay::Delegations { focus, .. } = self.overlay {
            match focus {
                TaskFocus::Composer => {
                    if self.inspected_can_send() {
                        self.task_inspector.composer.insert(text);
                        self.sync_task_palette();
                    }
                    return true;
                }
                TaskFocus::Detail => return true,
                TaskFocus::List => {}
            }
        }
        if let Overlay::Diff(diff) = &self.overlay
            && diff.focus == crate::ui::views::split::PaneFocus::Detail
        {
            return true;
        }
        if !matches!(
            self.overlay,
            Overlay::Find { .. }
                | Overlay::Sessions { renaming: None, .. }
                | Overlay::Models { .. }
                | Overlay::Network { .. }
                | Overlay::Agents { .. }
                | Overlay::Delegations { .. }
                | Overlay::Diff(_)
                | Overlay::Help { .. }
        ) {
            return false;
        }
        let single_line = text.replace("\r\n", " ").replace(['\r', '\n'], " ");
        let text = crate::wrap::sanitize(&single_line);
        if !text.is_empty() {
            if let Overlay::Help { filter, scroll } = &mut self.overlay {
                filter.push_str(&text);
                *scroll = 0;
                return true;
            }
            if let Overlay::Diff(diff) = &mut self.overlay {
                diff.filter.push_str(&text);
                diff.refresh_visible();
                diff.select(0);
                self.load_selected_diff();
                return true;
            }
            self.edit_overlay_filter(|filter| {
                filter.push_str(&text);
                true
            });
        }
        true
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
        if matches!(self.overlay, Overlay::Workspace { .. }) {
            self.on_workspace_key(key);
            return None;
        }
        let ctrl = super::is_ctrl(key);
        let plain = super::is_plain(key);
        let code = super::ascii_key(key.code);
        // Typing in help narrows it, like every other list that can be searched.
        if let Overlay::Help { scroll, filter } = &mut self.overlay {
            match code {
                KeyCode::F(1) if plain => {
                    self.overlay = Overlay::None;
                    return None;
                }
                KeyCode::Char('u') if ctrl => {
                    filter.clear();
                    *scroll = 0;
                    return None;
                }
                KeyCode::Char(_) if plain => {
                    if let KeyCode::Char(ch) = key.code {
                        filter.push(ch);
                        *scroll = 0;
                    }
                    return None;
                }
                KeyCode::Backspace if !filter.is_empty() => {
                    filter.pop();
                    *scroll = 0;
                    return None;
                }
                _ => {}
            }
        }
        if matches!(self.overlay, Overlay::Confirm { .. }) {
            match code {
                KeyCode::Char('y') if plain => {
                    if let Overlay::Confirm {
                        action, return_to, ..
                    } = std::mem::replace(&mut self.overlay, Overlay::None)
                    {
                        self.overlay = return_to.map_or(Overlay::None, |parent| *parent);
                        return Some(action);
                    }
                }
                KeyCode::Esc | KeyCode::Enter => {
                    if let Overlay::Confirm { return_to, .. } =
                        std::mem::replace(&mut self.overlay, Overlay::None)
                    {
                        self.overlay = return_to.map_or(Overlay::None, |parent| *parent);
                    }
                }
                KeyCode::Char('n') if plain => {
                    if let Overlay::Confirm { return_to, .. } =
                        std::mem::replace(&mut self.overlay, Overlay::None)
                    {
                        self.overlay = return_to.map_or(Overlay::None, |parent| *parent);
                    }
                }
                _ => {}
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
        if matches!(
            self.overlay,
            Overlay::Palette { .. } | Overlay::Files { .. }
        ) {
            return self.on_completion_key(key);
        }
        if matches!(
            self.overlay,
            Overlay::Sessions {
                renaming: Some(_),
                ..
            }
        ) {
            return self.on_rename_key(key);
        }
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let scrolling = matches!(
            self.overlay,
            Overlay::Error { .. } | Overlay::Context { .. } | Overlay::SessionInfo { .. }
        );
        let page = match &self.overlay {
            Overlay::Error { visible_rows, .. } => *visible_rows,
            Overlay::Diff(diff) => diff.visible_rows.saturating_sub(2).max(1),
            Overlay::Delegations { .. } => self
                .task_inspector
                .layout
                .viewport
                .height
                .saturating_sub(2)
                .max(1),
            _ => self.viewport_rows().saturating_sub(2),
        }
        .max(1) as isize;
        if matches!(self.overlay, Overlay::Delegations { .. }) {
            self.on_delegations_key(key, ctrl, alt, shift, page);
            return None;
        }
        if matches!(self.overlay, Overlay::Diff(_)) {
            self.on_diff_key(key, ctrl, page);
            return None;
        }
        if matches!(self.overlay, Overlay::Remote { .. }) {
            return self.on_remote_key(key, ctrl, page);
        }
        match code {
            KeyCode::Esc => self.overlay = Overlay::None,
            KeyCode::Char('q') if plain && scrolling => self.overlay = Overlay::None,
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
            KeyCode::Tab => {
                let sessions_multi_ws = match &self.overlay {
                    Overlay::Sessions { rows, .. } => {
                        Some(self.sessions_scope_counts(rows).has_multi_workspace)
                    }
                    _ => None,
                };
                if let Some(has_multi_ws) = sessions_multi_ws {
                    if let Overlay::Sessions {
                        scope, selected, ..
                    } = &mut self.overlay
                    {
                        *scope = match *scope {
                            crate::app::overlay::SessionScope::All => {
                                crate::app::overlay::SessionScope::Running
                            }
                            crate::app::overlay::SessionScope::Running => {
                                if has_multi_ws {
                                    crate::app::overlay::SessionScope::Workspace
                                } else {
                                    crate::app::overlay::SessionScope::All
                                }
                            }
                            crate::app::overlay::SessionScope::Workspace => {
                                crate::app::overlay::SessionScope::All
                            }
                        };
                        *selected = 0;
                    }
                } else {
                    self.overlay_move(1);
                }
            }
            KeyCode::Down => self.overlay_move(1),
            KeyCode::PageUp => self.overlay_move(-10),
            KeyCode::PageDown => self.overlay_move(10),
            KeyCode::Backspace => self.overlay_filter_push(None),
            KeyCode::Char('d') if ctrl => self.delete_confirm(),
            KeyCode::Char('n') if ctrl => self.start_rename(),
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

    /// Ctrl+D in the sessions picker: the first press arms the delete, the
    /// second deletes the selected session.
    fn delete_confirm(&mut self) {
        if let Overlay::Agents { filter, selected } = &self.overlay {
            let id = matching_agents(&self.agents, filter)
                .get(*selected)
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
        self.sync_inspector_selection();
        let len = match &self.overlay {
            Overlay::Palette { .. } | Overlay::Files { .. } => self.completion_len(),
            Overlay::Workspace { picker, .. } => picker.rows().len(),
            Overlay::Sessions {
                rows,
                scope,
                filter,
                ..
            } => self.picker_sessions_scoped(rows, *scope, filter).len(),
            Overlay::Models { filter, .. } => {
                let models = self.selectable_models();
                matching_models(&models, filter).len()
            }
            Overlay::Network { filter, .. } => {
                let choices = self.network_choices();
                matching_networks(&choices, filter).len()
            }
            Overlay::Agents { filter, .. } => matching_agents(&self.agents, filter).len(),
            Overlay::Reasoning { .. } => self.reasoning_levels().len(),
            Overlay::AgentDelete { sessions, .. } => sessions.len(),
            Overlay::Delegations { filter, .. } => {
                let all = async_tasks(self);
                matching_async_tasks(self, &all, filter).len()
            }
            Overlay::Inbox {
                tab,
                target_scope,
                filter,
                ..
            } => {
                let all = crate::app::inbox::collect_items(self, target_scope.as_ref());
                crate::app::inbox::filter_items(&all, tab, filter).len()
            }
            Overlay::Diff(diff) => diff.matching_indices().len(),
            _ => 0,
        };
        match &mut self.overlay {
            Overlay::Palette { selected }
            | Overlay::Sessions { selected, .. }
            | Overlay::Models { selected, .. }
            | Overlay::Network { selected, .. }
            | Overlay::Agents { selected, .. }
            | Overlay::AgentDelete { selected, .. }
            | Overlay::Reasoning { selected }
            | Overlay::Files { selected, .. }
            | Overlay::Workspace { selected, .. }
            | Overlay::Inbox { selected, .. } => *selected = picker::step(*selected, delta, len),
            Overlay::Delegations { selected, .. } => {
                let next = picker::step(*selected, delta, len);
                if next != *selected {
                    *selected = next;
                }
            }
            Overlay::Diff(diff) => {
                let next = (diff.selected as isize + delta).clamp(0, len.saturating_sub(1) as isize)
                    as usize;
                if next != diff.selected {
                    diff.select(next);
                    self.load_selected_diff();
                }
            }
            Overlay::Help { scroll, .. }
            | Overlay::Error { scroll, .. }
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
            Overlay::Error { scroll, .. }
            | Overlay::Help { scroll, .. }
            | Overlay::Context { scroll }
            | Overlay::SessionInfo { scroll }
            | Overlay::Remote { scroll, .. } => *scroll = scroll.saturating_add_signed(delta),
            Overlay::Delegations { .. } => self.inspector_scroll_by(delta),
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
                KeyCode::Char('c') if plain => self.copy_view(),
                KeyCode::Char('y') if ctrl => self.copy_view(),
                _ => {}
            },
            PaneFocus::List => match code {
                KeyCode::Esc => {
                    let narrow = self.layout.viewport.width < MIN_SPLIT_WIDTH;
                    if let Overlay::Diff(diff) = &mut self.overlay
                        && narrow
                        && diff.detail_open
                    {
                        diff.detail_open = false;
                    } else {
                        self.overlay = Overlay::None;
                    }
                }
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
                KeyCode::Char('u') if ctrl => {
                    if let Overlay::Diff(diff) = &mut self.overlay
                        && !diff.filter.is_empty()
                    {
                        diff.filter.clear();
                        diff.refresh_visible();
                        diff.select(0);
                        self.load_selected_diff();
                    }
                }
                KeyCode::Char('r') if ctrl => self.refresh_diff(),
                KeyCode::Char('y') if ctrl => self.copy_view(),
                KeyCode::Backspace => {
                    if let Overlay::Diff(diff) = &mut self.overlay
                        && diff.filter.pop().is_some()
                    {
                        diff.refresh_visible();
                        diff.select(0);
                        self.load_selected_diff();
                    }
                }
                KeyCode::Char(_) if !ctrl => {
                    if let KeyCode::Char(ch) = key.code
                        && let Overlay::Diff(diff) = &mut self.overlay
                    {
                        diff.filter.push(ch);
                        diff.refresh_visible();
                        diff.select(0);
                        self.load_selected_diff();
                    }
                }
                _ => {}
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
        let show_reasoning = self.show_reasoning;
        let transcript = self.resident.current().map(|session| &session.transcript);
        let mut refresh_inspector = false;
        match &mut self.overlay {
            Overlay::Sessions {
                filter, selected, ..
            } => {
                if !edit(filter) {
                    return;
                }
                *selected = 0;
            }
            Overlay::Models { filter, selected }
            | Overlay::Network { filter, selected }
            | Overlay::Agents { filter, selected } => {
                if !edit(filter) {
                    return;
                }
                *selected = 0;
            }
            Overlay::Delegations {
                filter,
                selected,
                focus,
                detail_open,
            } => {
                if !edit(filter) {
                    return;
                }
                *selected = 0;
                *focus = TaskFocus::List;
                *detail_open = false;
                refresh_inspector = true;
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
        if refresh_inspector {
            self.ensure_inspector_session();
        }
        self.show_match();
    }

    fn on_delegations_key(
        &mut self,
        key: KeyEvent,
        ctrl: bool,
        alt: bool,
        shift: bool,
        page: isize,
    ) {
        let Overlay::Delegations { focus, .. } = self.overlay else {
            return;
        };
        if focus != TaskFocus::Composer {
            self.sync_inspector_selection();
        }
        let code = super::ascii_key(key.code);
        let plain = super::is_plain(key);
        match focus {
            TaskFocus::Composer => {
                if self.task_palette_open() {
                    let count = self.task_palette_rows().len();
                    match code {
                        KeyCode::Up if !ctrl && count > 0 => {
                            self.task_inspector.slash_selected =
                                picker::step(self.task_inspector.slash_selected, -1, count);
                            return;
                        }
                        KeyCode::Down if !ctrl && count > 0 => {
                            self.task_inspector.slash_selected =
                                picker::step(self.task_inspector.slash_selected, 1, count);
                            return;
                        }
                        KeyCode::PageUp if count > 0 => {
                            self.task_inspector.slash_selected =
                                self.task_inspector.slash_selected.saturating_sub(8);
                            return;
                        }
                        KeyCode::PageDown if count > 0 => {
                            self.task_inspector.slash_selected =
                                (self.task_inspector.slash_selected + 8).min(count - 1);
                            return;
                        }
                        KeyCode::Tab if !ctrl => {
                            self.accept_task_completion(false);
                            return;
                        }
                        KeyCode::Enter if !alt && !ctrl && !shift => {
                            if count > 0 {
                                self.accept_task_completion(true);
                            } else {
                                self.submit_inspector_composer(false);
                            }
                            return;
                        }
                        KeyCode::Esc => {
                            self.task_inspector.slash_dismissed = true;
                            return;
                        }
                        _ => {}
                    }
                }
                match code {
                    KeyCode::Enter if alt || ctrl => self.submit_inspector_composer(true),
                    KeyCode::Char('j') if alt && ctrl => self.submit_inspector_composer(true),
                    KeyCode::Enter if shift => {
                        self.task_inspector.composer.newline();
                        self.sync_task_palette();
                    }
                    KeyCode::Char('j') if ctrl => {
                        self.task_inspector.composer.newline();
                        self.sync_task_palette();
                    }
                    KeyCode::Enter => self.submit_inspector_composer(false),
                    KeyCode::Esc => {
                        if let Overlay::Delegations { focus, .. } = &mut self.overlay {
                            *focus = TaskFocus::List;
                        }
                    }
                    KeyCode::Tab if self.task_inspector.composer.is_empty() => {
                        if let Overlay::Delegations { focus, .. } = &mut self.overlay {
                            *focus = TaskFocus::List;
                        }
                    }
                    KeyCode::PageUp => self.inspector_scroll_by(-page),
                    KeyCode::PageDown => self.inspector_scroll_by(page),
                    KeyCode::Char('v') if ctrl || alt => self.paste_clipboard(),
                    KeyCode::Char('o') if ctrl => {
                        self.cycle_conversation_details();
                        self.inspector_pin_view();
                    }
                    KeyCode::Char('t') if ctrl => {
                        self.show_reasoning = !self.show_reasoning;
                        self.inspector_pin_view();
                    }
                    _ => {
                        if self.inspected_can_send() {
                            super::edit_text(&mut self.task_inspector.composer, key);
                            self.sync_task_palette();
                        }
                    }
                }
            }
            TaskFocus::Detail => match code {
                KeyCode::Esc | KeyCode::Left if plain => {
                    if let Overlay::Delegations {
                        focus, detail_open, ..
                    } = &mut self.overlay
                    {
                        *focus = TaskFocus::List;
                        *detail_open = false;
                    }
                }
                KeyCode::Up | KeyCode::Char('k') if plain => self.inspector_scroll_by(-3),
                KeyCode::Down | KeyCode::Char('j') if plain => self.inspector_scroll_by(3),
                KeyCode::PageUp => self.inspector_scroll_by(-page),
                KeyCode::PageDown => self.inspector_scroll_by(page),
                KeyCode::Home => self.inspector_jump_to_top(),
                KeyCode::End => self.inspector_scroll_by(isize::MAX),
                KeyCode::Char('o') if ctrl => {
                    self.cycle_conversation_details();
                    self.inspector_pin_view();
                }
                KeyCode::Char('t') if ctrl => {
                    self.show_reasoning = !self.show_reasoning;
                    self.inspector_pin_view();
                }
                KeyCode::Enter | KeyCode::Tab if !ctrl => {
                    if self.inspected_can_send()
                        && let Overlay::Delegations { focus, .. } = &mut self.overlay
                    {
                        *focus = TaskFocus::Composer;
                    }
                }
                KeyCode::Char('x') if ctrl => {
                    if let Some(epoch) = self.inspected_session().map(|session| session.epoch) {
                        self.interrupt_session(epoch);
                    }
                }
                KeyCode::Char('i') if ctrl => self.open_inbox_for_selected_task(),
                KeyCode::Char('e') if ctrl => self.open_selected_delegation(),
                KeyCode::Char('y') if ctrl => self.copy_selected_delegation(),
                KeyCode::Char('g') if ctrl => self.goto_selected_delegation(),
                _ => {}
            },
            TaskFocus::List => match code {
                KeyCode::Esc => {
                    let narrow =
                        self.layout.viewport.width < crate::ui::views::tasks::MIN_SPLIT_WIDTH;
                    if let Overlay::Delegations { detail_open, .. } = &mut self.overlay
                        && narrow
                        && *detail_open
                    {
                        *detail_open = false;
                    } else {
                        self.overlay = Overlay::None;
                    }
                }
                KeyCode::Up => {
                    self.overlay_move(-1);
                    self.ensure_inspector_session();
                }
                KeyCode::Down => {
                    self.overlay_move(1);
                    self.ensure_inspector_session();
                }
                KeyCode::Right | KeyCode::Tab if !ctrl => {
                    let has_match = self.has_selected_delegation();
                    if has_match {
                        if let Overlay::Delegations {
                            focus, detail_open, ..
                        } = &mut self.overlay
                        {
                            *focus = TaskFocus::Detail;
                            *detail_open = true;
                        }
                        self.ensure_inspector_session();
                    }
                }
                KeyCode::Enter => {
                    let has_match = self.has_selected_delegation();
                    if has_match {
                        let next_focus = if self.inspected_can_send() {
                            TaskFocus::Composer
                        } else {
                            TaskFocus::Detail
                        };
                        if let Overlay::Delegations {
                            focus, detail_open, ..
                        } = &mut self.overlay
                        {
                            *focus = next_focus;
                            *detail_open = true;
                        }
                        self.ensure_inspector_session();
                    }
                }
                KeyCode::PageUp => self.inspector_scroll_by(-page),
                KeyCode::PageDown => self.inspector_scroll_by(page),
                KeyCode::Home => self.inspector_jump_to_top(),
                KeyCode::End => self.inspector_scroll_by(isize::MAX),
                KeyCode::Char('u') if ctrl => {
                    if let Overlay::Delegations {
                        filter, selected, ..
                    } = &mut self.overlay
                    {
                        filter.clear();
                        *selected = 0;
                    }
                    self.ensure_inspector_session();
                }
                KeyCode::Char('o') if ctrl => {
                    self.cycle_conversation_details();
                    self.inspector_pin_view();
                }
                KeyCode::Char('t') if ctrl => {
                    self.show_reasoning = !self.show_reasoning;
                    self.inspector_pin_view();
                }
                KeyCode::Char('x') if ctrl => {
                    if let Some(epoch) = self.inspected_session().map(|session| session.epoch) {
                        self.interrupt_session(epoch);
                    }
                }
                KeyCode::Char('i') if ctrl => self.open_inbox_for_selected_task(),
                KeyCode::Char('e') if ctrl => self.open_selected_delegation(),
                KeyCode::Char('y') if ctrl => self.copy_selected_delegation(),
                KeyCode::Char('g') if ctrl => self.goto_selected_delegation(),
                KeyCode::Backspace => self.overlay_filter_push(None),
                KeyCode::Char(_) if !ctrl => {
                    if let KeyCode::Char(ch) = key.code {
                        self.overlay_filter_push(Some(ch));
                    }
                }
                _ => {}
            },
        }
    }

    pub(crate) fn open_inbox_for_selected_task(&mut self) {
        let Overlay::Delegations {
            filter, selected, ..
        } = &self.overlay
        else {
            return;
        };
        let filter = filter.clone();
        let selected = *selected;
        let picked = {
            let all = async_tasks(self);
            let matched = matching_async_tasks(self, &all, &filter);
            self.inspector_index(&matched, selected).and_then(|idx| {
                let item = matched[idx];
                let (session, unavailable) = item.open_target()?;
                if unavailable {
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
        self.open_inbox(
            crate::app::inbox::InboxTab::Target { session, label },
            Some(Box::new(parent)),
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
            filter,
            filtering,
            selected,
            confirm_delete,
            ..
        } = &self.overlay
        else {
            return;
        };
        let tab = tab.clone();
        let target_scope = target_scope.clone();
        let filter_snapshot = filter.clone();
        let filtering = *filtering;
        let selected_idx = *selected;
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
                KeyCode::Char('u') if ctrl => {
                    if let Overlay::Inbox {
                        filter, selected, ..
                    } = &mut self.overlay
                    {
                        filter.clear();
                        *selected = 0;
                    }
                }
                KeyCode::Backspace => {
                    if let Overlay::Inbox {
                        filter, selected, ..
                    } = &mut self.overlay
                    {
                        filter.pop();
                        *selected = 0;
                    }
                }
                KeyCode::Tab | KeyCode::BackTab => {
                    self.cycle_inbox_tab(key.code == KeyCode::Tab);
                }
                KeyCode::Up => self.overlay_move(-1),
                KeyCode::Down => self.overlay_move(1),
                KeyCode::Char(_) if !ctrl => {
                    if let KeyCode::Char(ch) = key.code
                        && let Overlay::Inbox {
                            filter, selected, ..
                        } = &mut self.overlay
                    {
                        filter.push(ch);
                        *selected = 0;
                    }
                }
                _ => {}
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
            KeyCode::Esc => {
                if let Overlay::Inbox { return_to, .. } =
                    std::mem::replace(&mut self.overlay, Overlay::None)
                {
                    self.overlay = return_to.map_or(Overlay::None, |parent| *parent);
                }
            }
            KeyCode::Char('q') if plain => {
                if let Overlay::Inbox { return_to, .. } =
                    std::mem::replace(&mut self.overlay, Overlay::None)
                {
                    self.overlay = return_to.map_or(Overlay::None, |parent| *parent);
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
                if let Overlay::Inbox {
                    filter, selected, ..
                } = &mut self.overlay
                {
                    filter.clear();
                    *selected = 0;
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
            selected,
            confirm_delete,
            ..
        } = &mut self.overlay
        {
            *tab = tabs[next].0.clone();
            *selected = 0;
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
        let Overlay::Delegations {
            filter, selected, ..
        } = &self.overlay
        else {
            return false;
        };
        let all = async_tasks(self);
        self.inspector_index(&matching_async_tasks(self, &all, filter), *selected)
            .is_some()
    }

    pub(crate) fn open_selected_delegation(&mut self) {
        let Overlay::Delegations {
            filter, selected, ..
        } = &self.overlay
        else {
            return;
        };
        let filter = filter.clone();
        let selected = *selected;
        let picked = {
            let all = async_tasks(self);
            let matched = matching_async_tasks(self, &all, &filter);
            self.inspector_index(&matched, selected)
                .and_then(|idx| matched[idx].open_target())
        };
        self.overlay = Overlay::None;
        match picked {
            Some((_, true)) => self.notice(
                crate::app::NoticeLevel::Info,
                "Child history is unavailable; its observed preview remains in Ctrl+B",
            ),
            Some((child, false)) => self.open_child(child),
            None => self.notice(
                crate::app::NoticeLevel::Info,
                "Origin Session is in earlier unloaded history; press Home to load it",
            ),
        }
    }

    pub(crate) fn copy_selected_delegation(&mut self) {
        let Overlay::Delegations {
            filter, selected, ..
        } = &self.overlay
        else {
            return;
        };
        let filter = filter.clone();
        let selected = *selected;
        let text = {
            let all = async_tasks(self);
            let matched = matching_async_tasks(self, &all, &filter);
            self.inspector_index(&matched, selected)
                .map(|idx| matched[idx].copy_text())
        };
        if let Some(text) = text.filter(|t| !t.trim().is_empty()) {
            self.copy(text);
        }
    }

    fn goto_selected_delegation(&mut self) {
        let Overlay::Delegations {
            filter, selected, ..
        } = &self.overlay
        else {
            return;
        };
        let filter = filter.clone();
        let selected = *selected;
        let origin = {
            let all = async_tasks(self);
            let matched = matching_async_tasks(self, &all, &filter);
            self.inspector_index(&matched, selected)
                .and_then(|idx| matched[idx].origin_target())
        };
        if let Some((parent, origin_ref)) = origin {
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
            Overlay::Sessions {
                selected,
                filter,
                rows,
                scope,
                ..
            } => self
                .picker_sessions_scoped(&rows, scope, &filter)
                .get(selected)
                .map(|info| Action::OpenSession(session_target(info))),
            find @ Overlay::Find { .. } => {
                self.overlay = find;
                self.find_step(true);
                None
            }
            Overlay::Models { filter, selected } => {
                let models = self.selectable_models();
                matching_models(&models, &filter)
                    .get(selected)
                    .map(|model| Action::SwitchModel(model.model.to_string()))
            }
            Overlay::Network { filter, selected } => {
                let choices = self.network_choices();
                matching_networks(&choices, &filter)
                    .get(selected)
                    .map(|choice| Action::SetNetwork(Some(choice.name.clone())))
            }
            Overlay::Agents { filter, selected } => matching_agents(&self.agents, &filter)
                .get(selected)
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
            | Overlay::Delegations { .. }
            | Overlay::Files { .. }
            | Overlay::Workspace { .. }
            | Overlay::Context { .. }
            | Overlay::Help { .. }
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
                if let Some(key_text) = self.remote.as_ref().map(|r| r.access_key.clone()) {
                    self.copy_with_label(key_text, "Access key copied");
                }
            }
            KeyCode::Char('u') if plain => {
                if let Some(url) = self.remote.as_ref().map(|r| r.display_url.clone()) {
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
