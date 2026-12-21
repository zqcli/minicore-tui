//! Keyboard handlers for full-screen views and bottom sheets (`/diff`, `/inbox`, `/remote`).

use crossterm::event::{KeyCode, KeyEvent};

use crate::app::keys::{ascii_key, is_ctrl, is_plain};
use crate::app::{Action, App, NoticeLevel, Overlay};

pub(super) fn view_scroll_delta(
    key: KeyEvent,
    line_step: isize,
    page: isize,
    vim_only: bool,
) -> Option<isize> {
    let plain = is_plain(key);
    match ascii_key(key.code) {
        KeyCode::Char('j') if plain => Some(line_step),
        KeyCode::Char('k') if plain => Some(-line_step),
        KeyCode::Down if plain && !vim_only => Some(line_step),
        KeyCode::Up if plain && !vim_only => Some(-line_step),
        KeyCode::PageDown => Some(page),
        KeyCode::PageUp => Some(-page),
        KeyCode::Home => Some(isize::MIN),
        KeyCode::End => Some(isize::MAX),
        _ => None,
    }
}

impl App {
    /// Scrolls the active view by `delta` rows, clamping at the ends.
    pub(crate) fn scroll_view(&mut self, delta: isize) {
        match &mut self.overlay {
            Overlay::ExtensionView(panel) if !panel.loading() => {
                panel.scroll = panel.scroll.saturating_add_signed(delta);
            }
            Overlay::AgentRebind(panel) => panel.scroll = panel.scroll.saturating_add_signed(delta),
            Overlay::Diff(diff) => diff.scroll = diff.scroll.saturating_add_signed(delta),
            Overlay::Help(list) => list.scroll = list.scroll.saturating_add_signed(delta),
            Overlay::Error { scroll, .. }
            | Overlay::Context { scroll }
            | Overlay::SessionInfo { scroll }
            | Overlay::Remote { scroll, .. } => *scroll = scroll.saturating_add_signed(delta),
            Overlay::Usage(_) => self.scroll_usage(delta),
            _ => {}
        }
    }

    pub(super) fn on_extension_key(&mut self, key: KeyEvent) {
        let Overlay::ExtensionView(panel) = &mut self.overlay else {
            return;
        };
        let code = ascii_key(key.code);
        if code == KeyCode::Esc || (is_plain(key) && code == KeyCode::Char('q')) {
            if panel.loading() {
                self.notice(
                    NoticeLevel::Info,
                    "View closed · sent extension operations are not cancelled",
                );
            }
            self.close_overlay();
            return;
        }
        if panel.loading() || !is_plain(key) {
            return;
        }
        let page = panel.visible_rows.max(1) as isize;
        if let Some(delta) = view_scroll_delta(key, 1, page, false) {
            self.scroll_view(delta);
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
                KeyCode::Char('r') if plain => self.refresh_diff(),
                KeyCode::F(5) => self.refresh_diff(),
                KeyCode::Char('c') if plain => self.copy_view(),
                KeyCode::Char('y') if ctrl => self.copy_view(),
                _ => {
                    if let Some(delta) = view_scroll_delta(key, 3, page, false) {
                        self.scroll_view(delta);
                    }
                }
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
                    if let Overlay::Diff(diff) = &mut self.overlay
                        && diff.current().is_some()
                    {
                        let hit = diff.hit;
                        let slots =
                            usize::from(hit.list_area.height.saturating_sub(hit.list_header_rows));
                        diff.list.free_scroll = false;
                        if slots > 0
                            && !(hit.list_first..hit.list_first + slots)
                                .contains(&diff.list.selected)
                        {
                            return;
                        }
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
            list,
            filtering,
            confirm_delete,
            ..
        } = &mut self.overlay
        else {
            return;
        };
        if *filtering {
            match code {
                KeyCode::Esc | KeyCode::Enter => *filtering = false,
                KeyCode::Tab | KeyCode::BackTab => {
                    self.cycle_inbox_tab(key.code == KeyCode::Tab);
                }
                KeyCode::Up => self.overlay_move(-1),
                KeyCode::Down => self.overlay_move(1),
                _ => {
                    list.handle_filter_key(key);
                }
            }
            return;
        }

        let pending = confirm_delete.take();
        let current_item = self.selected_inbox_item();

        if let Some(pending) = pending {
            // The queue can change between drawing the preview and receiving y.
            let valid = current_item
                .as_ref()
                .is_some_and(|item| item.matches_removal(&pending));
            match code {
                KeyCode::Char('y') if plain && valid => {
                    self.remove_inbox_item(pending.target, pending.message_id, None);
                    return;
                }
                KeyCode::Esc | KeyCode::Enter => return,
                KeyCode::Char('j' | 'k' | '/') if plain => {}
                KeyCode::Char('u') if ctrl => {}
                KeyCode::Char(_) => return,
                _ => {}
            }
        }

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
                    if !item.record.source.is_user() {
                        self.notice(
                            NoticeLevel::Info,
                            format!(
                                "{} messages cannot be edited; use c to copy",
                                item.source_label()
                            ),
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
                if let Some(key) = current_item
                    .filter(|item| item.record.source.is_user())
                    .map(|item| item.key())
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

    pub(in crate::app) fn select_inbox_tab(&mut self, next: crate::app::inbox::InboxTab) {
        if let Overlay::Inbox {
            tab,
            list,
            confirm_delete,
            ..
        } = &mut self.overlay
        {
            *tab = next;
            list.reset_selection();
            *confirm_delete = None;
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
        let next = tabs[next].0.clone();
        self.select_inbox_tab(next);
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
            _ => {
                if let Some(delta) = view_scroll_delta(key, 1, page, false) {
                    self.scroll_view(delta);
                }
            }
        }
        None
    }
}
