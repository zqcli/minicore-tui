//! Mouse selection and clicks on bottom sheets, completion popups, and `/diff`.

use crate::app::tree::TreeFilter;
use crate::app::{Action, Answer, App, DOUBLE_CLICK, Overlay, inbox};

impl App {
    pub(super) fn select_sheet_index(&mut self, index: usize) -> bool {
        let tasks_fallback = self.tasks_fallback_active();
        let model_count = if let Overlay::Models(list) = &self.overlay {
            Some(
                crate::app::overlay::matching_models(&self.selectable_models(), &list.filter).len(),
            )
        } else {
            None
        };
        match &mut self.overlay {
            Overlay::Palette { selected }
            | Overlay::AgentDelete { selected, .. }
            | Overlay::Reasoning { selected }
            | Overlay::Unconfirmed { selected, .. } => {
                *selected = index;
                true
            }
            Overlay::Models(list) => {
                if index >= model_count.unwrap_or(0) {
                    return false;
                }
                list.select(index);
                true
            }
            Overlay::Inbox {
                list,
                confirm_delete,
                ..
            } => {
                *confirm_delete = None;
                list.select(index);
                true
            }
            Overlay::Network(list) | Overlay::Agents(list) => {
                list.select(index);
                true
            }
            Overlay::Files(browser) => {
                browser.list.select(index);
                true
            }
            Overlay::Workspace(picker) => {
                picker.list.select(index);
                true
            }
            Overlay::Tree(tree) => {
                if tree.pending || tree.loading || tree.visible.is_empty() {
                    return false;
                }
                tree.list.select(index.min(tree.visible.len() - 1));
                true
            }
            Overlay::None if !tasks_fallback => {
                if let Some(session) = self.resident.current_mut()
                    && let Some(interaction) = session.interaction.as_mut()
                    && !interaction.submitted
                {
                    let last = interaction.options().len().saturating_sub(1);
                    interaction.selected = index.min(last);
                    return true;
                }
                false
            }
            _ => false,
        }
    }

    /// Handles left clicks on any bottom sheet or floating `/` / `@` completion
    /// popup: toolbar tab switches, filter focus, right-edge scrollbar scrub,
    /// and single-click select / double-click confirm on rows.
    pub(super) fn click_sheet(&mut self, (column, row): (u16, u16)) -> bool {
        if matches!(&self.overlay, Overlay::Tree(tree) if tree.pending || tree.loading) {
            self.hits.sheet_click = None;
            return true;
        }
        if self.hits.sheet_hit.in_scrollbar(column, row) {
            self.hits.sheet_click = None;
            self.hits.sheet_scrollbar_dragging = true;
            if let Some(index) = self.hits.sheet_hit.scrollbar_index_at(row) {
                self.select_sheet_index(index);
            }
            return true;
        }
        if let Some(tab_id) = self.hits.sheet_hit.tab_at(column, row) {
            self.hits.sheet_click = None;
            match &mut self.overlay {
                Overlay::Tree(tree) => {
                    if let Some(&filter) = TreeFilter::ALL.get(tab_id) {
                        tree.set_view_filter(filter);
                    }
                }
                Overlay::Inbox { target_scope, .. } => {
                    let scope_clone = target_scope.clone();
                    let all = inbox::collect_items(self, scope_clone.as_ref());
                    let tabs = inbox::tabs_for(&all, scope_clone.as_ref());
                    if let Some((next_tab, _, _)) = tabs.into_iter().nth(tab_id)
                        && let Overlay::Inbox {
                            tab,
                            list,
                            confirm_delete,
                            ..
                        } = &mut self.overlay
                    {
                        *tab = next_tab;
                        list.reset_selection();
                        *confirm_delete = None;
                    }
                }
                _ => {}
            }
            return true;
        }
        if self.hits.sheet_hit.in_filter(column, row) {
            self.hits.sheet_click = None;
            match &mut self.overlay {
                Overlay::Inbox {
                    filtering,
                    confirm_delete,
                    ..
                } => {
                    *filtering = true;
                    *confirm_delete = None;
                }
                Overlay::Tree(tree) => {
                    tree.filtering = true;
                }
                _ => {}
            }
            return true;
        }

        let Some(index) = self.hits.sheet_hit.row_at(column, row) else {
            self.hits.sheet_click = None;
            return true;
        };
        let now = tokio::time::Instant::now();
        let confirmed = self
            .hits
            .sheet_click
            .is_some_and(|(prev, at)| prev == index && now - at <= DOUBLE_CLICK);
        self.hits.sheet_click = if confirmed { None } else { Some((index, now)) };

        if !self.select_sheet_index(index) {
            return true;
        }

        if !confirmed {
            return true;
        }
        match self.overlay {
            Overlay::Palette { .. } | Overlay::Files(_) => {
                if let Some(action) = self.accept_completion() {
                    self.on_action(action);
                }
            }
            Overlay::Workspace(_) => self.accept_workspace(),
            Overlay::Models(_)
            | Overlay::Network(_)
            | Overlay::Agents(_)
            | Overlay::Reasoning { .. } => {
                if let Some(action) = self.on_overlay_accept() {
                    self.on_action(action);
                }
            }
            Overlay::Tree(ref tree) => {
                let placement = tree.mode.placement();
                self.choose_tree_row(placement);
            }
            Overlay::Inbox {
                ref tab,
                ref target_scope,
                ref list,
                ..
            } => {
                let all = inbox::collect_items(self, target_scope.as_ref());
                let shown = inbox::filter_items(&all, tab, &list.filter);
                if let Some(item) = shown.get(index) {
                    let target = item.target.clone();
                    self.jump_to_inbox_target(target);
                }
            }
            Overlay::None if !self.tasks_fallback_active() => {
                let answer = self.resident.current().and_then(|session| {
                    let interaction = session.interaction.as_ref()?;
                    if interaction.submitted || now < session.armed_at {
                        return None;
                    }
                    Some(if index == 0 {
                        Answer::Allow
                    } else {
                        Answer::Deny
                    })
                });
                if let Some(answer) = answer {
                    self.on_action(Action::Answer(answer));
                }
            }
            _ => {}
        }
        true
    }

    /// Handles left clicks inside the `/diff` split workspace using the shared
    /// [`crate::ui::views::split::SplitHitAreas`] geometry.
    pub(super) fn click_diff_view(&mut self, (column, row): (u16, u16)) -> bool {
        use crate::ui::views::split::PaneFocus;
        let Overlay::Diff(diff) = &mut self.overlay else {
            return false;
        };
        if let Some((_, mode)) = diff
            .mode_tabs
            .iter()
            .find(|(area, _)| area.contains((column, row).into()))
        {
            let mode = *mode;
            self.select_diff_mode(mode);
            return true;
        }
        if let Some((_, location)) = diff
            .tabs
            .iter()
            .find(|(area, _)| area.contains((column, row).into()))
        {
            let location = *location;
            self.select_diff_location(location);
            return true;
        }
        if diff.hit.in_list(column, row) {
            diff.focus = PaneFocus::List;
            let matched_len = diff.matching_indices().len();
            if let Some(idx) = diff.hit.list_item_at(column, row, matched_len) {
                let changed = idx != diff.list.selected;
                diff.detail_open = true;
                if changed {
                    diff.select(idx);
                    self.load_selected_diff();
                }
            }
            return true;
        }
        if diff.hit.in_detail(column, row) {
            diff.focus = PaneFocus::Detail;
            diff.detail_open = true;
            return true;
        }
        false
    }
}
