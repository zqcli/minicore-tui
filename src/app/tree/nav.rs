//! Tree filtering, selection, and keyboard/mouse navigation.

use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use minicore_host_protocol::SessionForkPlacement;

use super::{PAGE, PageFocus, RowKind, TreeFilter, TreeMode, TreeState};
use crate::app::{App, NoticeLevel, Overlay, keys, picker};

const DOUBLE_CLICK: Duration = Duration::from_millis(400);

impl TreeState {
    pub fn set_view_filter(&mut self, filter: TreeFilter) {
        if self.mode != TreeMode::Browse || self.view_filter == filter {
            return;
        }
        let previous = self.current().map(|row| (row.turn_id.clone(), row.kind));
        self.view_filter = filter;
        self.filter_changed();
        if let Some((turn_id, kind)) = previous
            && let Some(pos) = self
                .visible
                .iter()
                .position(|&i| self.rows[i].turn_id == turn_id && self.rows[i].kind == kind)
                .or_else(|| {
                    self.visible
                        .iter()
                        .position(|&i| self.rows[i].turn_id == turn_id)
                })
        {
            self.list.selected = pos;
        }
    }

    pub fn move_by(&mut self, delta: isize) {
        self.list.step_clamped(delta, self.visible.len());
    }

    pub fn filter_changed(&mut self) {
        let view_filter = self.effective_filter();
        let query = self.list.filter.trim();
        self.visible = self
            .rows
            .iter()
            .enumerate()
            .filter_map(|(i, row)| {
                let kind_ok = match view_filter {
                    TreeFilter::All => true,
                    TreeFilter::User => row.kind != RowKind::Assistant,
                    TreeFilter::Replies => row.kind != RowKind::User,
                };
                (kind_ok && picker::fuzzy_match(&row.text, query)).then_some(i)
            })
            .collect();
        self.list.selected = 0;
    }
}

impl App {
    fn move_tree(&mut self, delta: isize) {
        let Overlay::Tree(tree) = &mut self.overlay else {
            return;
        };
        let edge = if delta < 0 {
            tree.list.selected == 0
        } else {
            tree.list.selected + 1 >= tree.visible.len()
        };
        if edge && tree.list.filter.trim().is_empty() {
            self.tree_page(delta > 0);
        } else {
            tree.move_by(delta);
        }
    }

    pub(in crate::app) fn on_tree_key(&mut self, key: KeyEvent) {
        let Overlay::Tree(tree) = &mut self.overlay else {
            return;
        };
        if tree.pending {
            return;
        }
        if tree.loading {
            if key.code == KeyCode::Esc {
                self.overlay = Overlay::None;
            }
            return;
        }
        if matches!(key.code, KeyCode::Left | KeyCode::Right) {
            self.tree_page(key.code == KeyCode::Right);
            return;
        }
        let plain = keys::is_plain(key);
        let code = keys::ascii_key(key.code);
        if tree.filtering {
            match code {
                KeyCode::Esc => {
                    tree.list.filter.clear();
                    tree.filter_changed();
                    tree.filtering = false;
                }
                KeyCode::Enter => tree.filtering = false,
                KeyCode::Up => tree.move_by(-1),
                KeyCode::Down => tree.move_by(1),
                _ => {
                    if tree.list.apply_filter_key(key).1 {
                        tree.filter_changed();
                    }
                }
            }
            return;
        }
        let page = tree.area.height.max(1) as isize;
        match code {
            KeyCode::Esc => self.close_overlay(),
            KeyCode::Char('q') if plain => self.close_overlay(),
            KeyCode::Up | KeyCode::Char('k') if plain => self.move_tree(-1),
            KeyCode::Down | KeyCode::Char('j') if plain => self.move_tree(1),
            KeyCode::PageUp => self.move_tree(-page),
            KeyCode::PageDown => self.move_tree(page),
            KeyCode::Home => {
                tree.list.filter.clear();
                tree.filter_changed();
                if tree.start_offset != 0 {
                    self.load_tree_page(Some(0), PAGE, PageFocus::First);
                }
            }
            KeyCode::End => tree.move_by(isize::MAX),
            KeyCode::Char('/') if plain => tree.filtering = true,
            KeyCode::Tab => {
                let next = tree.view_filter.next();
                tree.set_view_filter(next);
            }
            KeyCode::Char('c') if plain => {
                tree.list.filter.clear();
                self.load_tree_page(None, PAGE, PageFocus::Current);
            }
            KeyCode::Char('r') if plain => {
                let offset = tree.start_offset;
                let limit = if tree.turn_count == 0 {
                    PAGE
                } else {
                    tree.turn_count as u16
                };
                let focus = tree.current().map_or(PageFocus::First, |row| {
                    PageFocus::Row(row.turn_id.clone(), row.kind)
                });
                self.load_tree_page(Some(offset), limit, focus);
            }
            KeyCode::Enter => {
                let placement = tree.mode.placement();
                self.choose_tree_row(placement);
            }
            KeyCode::Char('f') if plain => self.choose_tree_row(Some(SessionForkPlacement::Child)),
            KeyCode::Char('d') if plain => {
                self.choose_tree_row(Some(SessionForkPlacement::Sibling))
            }
            KeyCode::Char('g') if plain => {
                if let Some(source) = tree.source.clone() {
                    self.change_tree(source.session, source.turn_id, false, None);
                }
            }
            _ => {}
        }
    }

    pub(in crate::app) fn on_tree_mouse(&mut self, event: MouseEvent) -> bool {
        let Overlay::Tree(tree) = &mut self.overlay else {
            return false;
        };
        if tree.pending || tree.loading {
            return false;
        }
        match event.kind {
            MouseEventKind::ScrollUp => self.move_tree(-1),
            MouseEventKind::ScrollDown => self.move_tree(1),
            MouseEventKind::Down(MouseButton::Left) => {
                let pos = (event.column, event.row).into();
                if let Some(&(_, filter)) =
                    tree.mode_tabs.iter().find(|(rect, _)| rect.contains(pos))
                {
                    tree.set_view_filter(filter);
                    return true;
                }
                if tree.area.contains(pos) && !tree.visible.is_empty() {
                    let row = (tree.list.scroll + usize::from(event.row - tree.area.y))
                        .min(tree.visible.len().saturating_sub(1));
                    let now = Instant::now();
                    let double = tree.last_click.is_some_and(|(prev, at)| {
                        prev == row && now.duration_since(at) <= DOUBLE_CLICK
                    });
                    tree.list.selected = row;
                    tree.last_click = if double { None } else { Some((row, now)) };
                    if double {
                        let placement = tree.mode.placement();
                        self.choose_tree_row(placement);
                    }
                    return true;
                }
                return false;
            }
            _ => return false,
        }
        true
    }

    fn choose_tree_row(&mut self, placement: Option<SessionForkPlacement>) {
        let Overlay::Tree(tree) = &self.overlay else {
            return;
        };
        if tree.loading || tree.pending || tree.error.is_some() {
            return;
        }
        let Some(row) = tree.current() else { return };
        if placement.is_some() && row.kind == RowKind::User {
            self.notice(
                NoticeLevel::Info,
                "Select a completed reply to copy through that Turn, or the previous reply to copy before this prompt",
            );
            return;
        }
        let edit_prompt = row.kind == RowKind::User;
        if edit_prompt && !self.composer.text().is_empty() {
            self.notice(
                NoticeLevel::Info,
                "Save or clear your draft before restoring a historical prompt",
            );
            return;
        }
        self.change_tree(
            tree.target.clone(),
            row.turn_id.clone(),
            edit_prompt,
            placement,
        );
    }
}
