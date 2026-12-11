//! Keyboard handlers for full-screen views and bottom sheets (`/diff`, `/inbox`, `/remote`).

use crossterm::event::{KeyCode, KeyEvent};
use minicore_host_protocol::MessageSource;

use crate::app::keys::{ascii_key, is_ctrl, is_plain};
use crate::app::{Action, App, Overlay};

impl App {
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

    pub(super) fn on_diff_key(&mut self, key: KeyEvent, ctrl: bool, page: isize) {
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
        let code = ascii_key(key.code);
        let plain = is_plain(key);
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

    pub(super) fn on_inbox_key(&mut self, key: KeyEvent) {
        use crate::app::inbox;
        let ctrl = is_ctrl(key);
        let plain = is_plain(key);
        let code = ascii_key(key.code);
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
                    self.remove_inbox_item(
                        item.target,
                        item.record.input.message_id.clone(),
                        Some(edit),
                    );
                }
            }
            KeyCode::Char('d') if plain => {
                if let Some(key) = current_item.map(|item| item.key())
                    && let Overlay::Inbox { confirm_delete, .. } = &mut self.overlay
                {
                    *confirm_delete = Some(key);
                }
            }
            KeyCode::Char('c') if plain => {
                if let Some(item) = current_item {
                    self.copy(item.record.input.text.clone());
                }
            }
            KeyCode::Char('y') if ctrl => {
                if let Some(item) = current_item {
                    self.copy(item.record.input.text.clone());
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

    pub(super) fn on_remote_key(
        &mut self,
        key: KeyEvent,
        _ctrl: bool,
        page: isize,
    ) -> Option<Action> {
        let plain = is_plain(key);
        match ascii_key(key.code) {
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
