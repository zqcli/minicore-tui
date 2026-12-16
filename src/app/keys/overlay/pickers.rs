//! Picker, filter, confirmation, and find-bar key helpers.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::app::overlay::{
    matching_agents, matching_models, matching_networks, session_label, session_target,
};
use crate::app::picker;
use crate::app::{Action, App, Overlay, find};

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
                matching_networks(self.network_choices(), &list.filter).count()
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
            Overlay::Models(list) => {
                list.clamp(len);
                list.step(delta, len);
            }
            Overlay::Inbox {
                list,
                confirm_delete,
                ..
            } => {
                *confirm_delete = None;
                list.step(delta, len);
            }
            Overlay::Network(list) | Overlay::Agents(list) => {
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
            Overlay::ExtensionView(_)
            | Overlay::Confirm { .. }
            | Overlay::Usage(_)
            | Overlay::Mermaid(_)
            | Overlay::None => {}
        }
    }

    /// Types `character` into the overlay's filter, or deletes the last one.
    pub(super) fn overlay_filter_push(&mut self, character: Option<char>) {
        self.edit_overlay_filter(|text| match character {
            Some(character) => {
                text.push(character);
                true
            }
            None => text.pop().is_some(),
        });
    }

    pub(super) fn edit_overlay_filter(&mut self, edit: impl FnOnce(&mut String) -> bool) {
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
                let shown = matching_models(&models, &list.filter);
                let selected = list.selected_clamped(shown.len())?;
                Some(Action::SwitchModel(shown[selected].model.to_string()))
            }
            Overlay::Network(list) => matching_networks(self.network_choices(), &list.filter)
                .nth(list.selected)
                .map(|choice| Action::SetNetwork(Some(choice.name.clone()))),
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
            | Overlay::ExtensionView(_)
            | Overlay::Inbox { .. }
            | Overlay::None => None,
        }
    }
}
