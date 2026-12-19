//! Picker, filter, confirmation, and find-bar key helpers.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::app::overlay::{
    matching_agents, matching_models, matching_networks, session_label, session_target,
};
use crate::app::{Action, App, FilterList, Overlay, filter_list, find};

#[derive(Clone, Copy)]
enum RowInput {
    Step(isize),
    Select(usize),
}

impl RowInput {
    fn on_sheet(self, sheet: &mut Overlay, app: &App) -> bool {
        match sheet {
            Overlay::Palette { selected } => self.index(selected, || app.palette_rows().len()),
            Overlay::PanelSwitcher(state) => self.apply(&mut state.list, |_| state.rows.len()),
            Overlay::Reasoning { selected } => {
                self.index(selected, || app.reasoning_levels().len())
            }
            Overlay::AgentDelete {
                selected, sessions, ..
            } => self.index(selected, || sessions.len()),
            Overlay::Models(list) => {
                let len = matching_models(&app.selectable_models(), &list.filter).len();
                match self {
                    RowInput::Select(index) if index >= len => return false,
                    RowInput::Step(_) => list.clamp(len),
                    RowInput::Select(_) => {}
                }
                self.apply(list, |_| len);
            }
            Overlay::Agents(list) => self.apply(list, |list| {
                matching_agents(&app.catalog.agents, &list.filter).len()
            }),
            Overlay::Network(list) => self.apply(list, |list| {
                matching_networks(app.network_choices(), &list.filter).count()
            }),
            Overlay::Inbox {
                tab,
                target_scope,
                list,
                confirm_delete,
                ..
            } => {
                *confirm_delete = None;
                self.apply(list, |list| {
                    let all = crate::app::inbox::collect_items(app, target_scope.as_ref());
                    crate::app::inbox::filter_items(&all, tab, &list.filter).len()
                });
            }
            Overlay::Files(browser) => {
                let len = browser.rows().len();
                self.apply(&mut browser.list, |_| len);
            }
            Overlay::Workspace(picker) => match self {
                Self::Step(delta) => {
                    let len = picker.rows().len();
                    picker.list.step(delta, len);
                }
                Self::Select(index) => picker.list.select(index),
            },
            _ => return false,
        }
        true
    }

    fn apply(self, list: &mut FilterList, len: impl FnOnce(&FilterList) -> usize) {
        match self {
            Self::Step(delta) => {
                list.step(delta, len(list));
            }
            Self::Select(index) => list.select(index),
        }
    }

    fn index(self, selected: &mut usize, len: impl FnOnce() -> usize) {
        *selected = match self {
            Self::Step(delta) => filter_list::step(*selected, delta, len()),
            Self::Select(index) => index,
        };
    }
}

impl App {
    /// Ctrl+D opens confirmation for the selected agent or session.
    pub(super) fn delete_confirm(&mut self) {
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
        let Some(target) = self.capture_target(&session_target(info)) else {
            self.notice(
                crate::app::NoticeLevel::Error,
                "Session binding changed · action cancelled",
            );
            return;
        };
        let label = session_label(info).to_owned();
        let parent = std::mem::replace(&mut self.overlay, Overlay::None);
        let return_to = (!parent.is_none()).then(|| Box::new(parent));
        self.overlay = Overlay::Confirm {
            title: "Delete Session".into(),
            lines: vec![
                format!("{label} · {}", target.session.session_id),
                "Its stored history is deleted permanently.".into(),
            ],
            action: Action::DeleteSession(target),
            return_to,
        };
    }

    /// Enter / Shift+Enter in the find bar: jump to the next or previous match.
    pub(super) fn find_step(&mut self, forward: bool) {
        let Overlay::Find {
            matches, current, ..
        } = &mut self.overlay
        else {
            return;
        };
        *current = find::step_match(*current, matches.len(), forward);
        self.show_match();
    }

    /// Resolve each picker's rows against the catalog only when needed. The
    /// sheet owns the cursor; row providers borrow the rest of the app.
    fn picker_input(&mut self, input: RowInput) -> bool {
        let mut sheet = std::mem::replace(&mut self.overlay, Overlay::None);
        let accepted = input.on_sheet(&mut sheet, self);
        self.overlay = sheet;
        accepted
    }

    pub(in crate::app) fn select_picker_index(&mut self, index: usize) -> bool {
        self.picker_input(RowInput::Select(index))
    }

    pub fn overlay_move(&mut self, delta: isize) {
        match &mut self.overlay {
            Overlay::Diff(diff) => {
                let len = diff.matching_indices().len();
                if diff.list.step_clamped(delta, len) {
                    diff.select(diff.list.selected);
                    self.load_selected_diff();
                }
            }
            Overlay::Help(_)
            | Overlay::Error { .. }
            | Overlay::Context { .. }
            | Overlay::SessionInfo { .. }
            | Overlay::Remote { .. } => self.scroll_view(delta * 3),
            Overlay::Find { .. } => self.find_step(delta > 0),
            Overlay::Unconfirmed { .. } => self.move_local_input(delta),
            Overlay::Tree(tree) => tree.move_by(delta),
            _ => {
                self.picker_input(RowInput::Step(delta));
            }
        }
    }

    pub(super) fn edit_find_char(&mut self, character: Option<char>) {
        self.edit_find_query(|text| match character {
            Some(ch) => {
                text.push(ch);
                true
            }
            None => text.pop().is_some(),
        });
    }

    pub(super) fn edit_find_query(&mut self, edit: impl FnOnce(&mut String) -> bool) {
        let Overlay::Find {
            query,
            matches,
            current,
        } = &mut self.overlay
        else {
            return;
        };
        if !edit(query) {
            return;
        }
        let show_reasoning = self.view.show_reasoning;
        *matches = self
            .resident
            .current()
            .map(|session| find::find_matches(&session.transcript, query, show_reasoning))
            .unwrap_or_default();
        *current = 0;
        self.show_match();
    }

    pub(crate) fn on_overlay_accept(&mut self) -> Option<Action> {
        match std::mem::replace(&mut self.overlay, Overlay::None) {
            tree @ Overlay::Tree(_) => {
                self.overlay = tree;
                self.on_tree_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
                None
            }
            review @ (Overlay::Unconfirmed { .. }
            | Overlay::AgentRebind(_)
            | Overlay::PtyModal(_)
            | Overlay::PtyPasteConfirm { .. }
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
            Overlay::PanelSwitcher(state) => {
                let selected = state
                    .rows
                    .get(state.list.selected)
                    .map(|(key, _)| key.clone());
                // Keep ownership of input until launch checks succeed and focus moves.
                self.overlay = Overlay::PanelSwitcher(state);
                self.open_pty_panel(selected?, String::new(), false);
                None
            }
            Overlay::Models(list) => {
                let models = self.selectable_models();
                let shown = matching_models(&models, &list.filter);
                let selected = list.selected_clamped(shown.len())?;
                Some(Action::SelectModel(shown[selected].model.clone()))
            }
            Overlay::Network(list) => matching_networks(self.network_choices(), &list.filter)
                .nth(list.selected)
                .map(|choice| Action::SetNetwork(Some(choice.name.clone()))),
            Overlay::Agents(list) => {
                let id = matching_agents(&self.catalog.agents, &list.filter)
                    .get(list.selected)?
                    .id
                    .clone();
                if self
                    .resident
                    .current()
                    .is_some_and(|s| s.info.agent_id != id)
                {
                    self.overlay = Overlay::Agents(list);
                    Some(Action::PreviewRebind(id))
                } else {
                    Some(Action::SelectAgent(id))
                }
            }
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
            | Overlay::ExtensionView(_)
            | Overlay::Inbox { .. }
            | Overlay::None => None,
        }
    }
}
