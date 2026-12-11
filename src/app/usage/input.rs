//! Keyboard, mouse, session-jump, and clipboard-export handlers for `/usage`.

use crossterm::event::{KeyCode, KeyEvent};
use minicore_host_protocol::SessionRef;
use ratatui::layout::Position;

use super::UsageSessionTarget;
use crate::app::{App, NoticeLevel, Overlay};
use crate::usage::{
    OverallPane, UsageRange, UsageTab, format_overall_summary_text,
    format_session_summary_text_scoped,
};

impl App {
    pub(in crate::app) fn on_usage_key(&mut self, key: KeyEvent) {
        let ctrl = crate::app::keys::is_ctrl(key);
        let plain = crate::app::keys::is_plain(key);
        let code = crate::app::keys::ascii_key(key.code);
        let (session_targets_len, target_index) = if matches!(
            &self.overlay,
            Overlay::Usage(u) if u.tab == UsageTab::Session
        ) {
            let (targets, index) = self.selected_usage_target();
            (targets.len(), index)
        } else {
            (0, 0)
        };
        match code {
            KeyCode::Esc => self.close_usage(),
            KeyCode::Char('q') if plain => self.close_usage(),
            KeyCode::Char('c') if ctrl => self.close_usage(),
            KeyCode::Tab | KeyCode::BackTab if !ctrl => self.toggle_usage_tab(),
            KeyCode::Left | KeyCode::Char('[') if plain && session_targets_len > 1 => {
                self.select_usage_target(
                    (target_index + session_targets_len - 1) % session_targets_len,
                );
            }
            KeyCode::Right | KeyCode::Char(']') if plain && session_targets_len > 1 => {
                self.select_usage_target((target_index + 1) % session_targets_len);
            }
            KeyCode::Left | KeyCode::Right if plain => self.toggle_usage_tab(),
            KeyCode::Char('a') if plain && session_targets_len > 1 => {
                let all = session_targets_len - 1;
                self.select_usage_target(if target_index == all { 0 } else { all });
            }
            KeyCode::Char(ch @ '0'..='9') if plain && session_targets_len > 1 => {
                self.select_usage_target((ch as u8 - b'0') as usize);
            }
            KeyCode::Char('m') if plain => {
                if let Overlay::Usage(u) = &mut self.overlay
                    && u.tab == UsageTab::Overall
                {
                    u.metric = u.metric.next();
                }
            }
            KeyCode::Char('t') if plain => {
                let changed = if let Overlay::Usage(u) = &mut self.overlay
                    && u.tab == UsageTab::Overall
                {
                    u.range = u.range.next();
                    u.selected_session = 0;
                    true
                } else {
                    false
                };
                if changed {
                    self.start_overall_usage_scan();
                }
            }
            KeyCode::Char(ch @ '1'..='5') if plain => {
                let target_range = match ch {
                    '1' => UsageRange::Days7,
                    '2' => UsageRange::Days30,
                    '3' => UsageRange::Days90,
                    '4' => UsageRange::Year1,
                    _ => UsageRange::AllTime,
                };
                let changed = if let Overlay::Usage(u) = &mut self.overlay
                    && u.tab == UsageTab::Overall
                    && u.range != target_range
                {
                    u.range = target_range;
                    u.selected_session = 0;
                    true
                } else {
                    false
                };
                if changed {
                    self.start_overall_usage_scan();
                }
            }
            KeyCode::Char('k') if plain => {
                if let Overlay::Usage(u) = &mut self.overlay
                    && u.tab == UsageTab::Overall
                {
                    u.pane = u.pane.next();
                    u.selected_session = 0;
                }
            }
            KeyCode::Char('d') if plain => {
                let changed = if let Overlay::Usage(u) = &mut self.overlay
                    && u.tab == UsageTab::Overall
                {
                    u.include_delegated = !u.include_delegated;
                    u.selected_session = 0;
                    true
                } else {
                    false
                };
                if changed {
                    self.start_overall_usage_scan();
                }
            }
            KeyCode::Char('r') if plain => {
                let tab = match &self.overlay {
                    Overlay::Usage(u) => Some(u.tab),
                    _ => None,
                };
                if let Some(tab) = tab {
                    match tab {
                        UsageTab::Session => self.scan_selected_session_target(),
                        UsageTab::Overall => self.start_overall_usage_scan_inner(true),
                    }
                }
            }
            KeyCode::Char('c') if plain => self.copy_usage_summary(),
            KeyCode::Enter if plain => self.open_selected_usage_session(),
            KeyCode::Up => {
                let sessions_mode = self.is_overall_sessions_pane();
                if let Overlay::Usage(u) = &mut self.overlay {
                    if sessions_mode {
                        u.selected_session = u.selected_session.saturating_sub(1);
                    } else {
                        u.scroll = u.scroll.saturating_sub(1);
                    }
                }
            }
            KeyCode::Down => {
                let sessions_mode = self.is_overall_sessions_pane();
                if sessions_mode {
                    let count = self
                        .overall_usage_result()
                        .map_or(0, |h| h.top_sessions.len().min(8));
                    if let Overlay::Usage(u) = &mut self.overlay
                        && count > 0
                    {
                        u.selected_session = (u.selected_session + 1).min(count - 1);
                    }
                } else if let Overlay::Usage(u) = &mut self.overlay {
                    u.scroll = u.scroll.saturating_add(1);
                }
            }
            KeyCode::PageUp => {
                if let Overlay::Usage(u) = &mut self.overlay {
                    u.scroll = u.scroll.saturating_sub(8);
                }
            }
            KeyCode::PageDown => {
                if let Overlay::Usage(u) = &mut self.overlay {
                    u.scroll = u.scroll.saturating_add(8);
                }
            }
            _ => {}
        }
    }

    fn is_overall_sessions_pane(&self) -> bool {
        matches!(
            &self.overlay,
            Overlay::Usage(u) if u.tab == UsageTab::Overall && u.pane == OverallPane::Sessions
        )
    }

    fn toggle_usage_tab(&mut self) {
        let next_tab = if let Overlay::Usage(u) = &mut self.overlay {
            u.tab = u.tab.toggle();
            u.scroll = 0;
            Some(u.tab)
        } else {
            None
        };
        if let Some(tab) = next_tab {
            match tab {
                UsageTab::Session => self.scan_selected_session_target(),
                UsageTab::Overall => self.start_overall_usage_scan_inner(true),
            }
        }
    }

    fn select_usage_tab(&mut self, tab: UsageTab) -> bool {
        let changed = if let Overlay::Usage(u) = &mut self.overlay
            && u.tab != tab
        {
            u.tab = tab;
            u.scroll = 0;
            true
        } else {
            false
        };
        if changed {
            match tab {
                UsageTab::Session => self.scan_selected_session_target(),
                UsageTab::Overall => self.start_overall_usage_scan(),
            }
        }
        changed
    }

    fn open_selected_usage_session(&mut self) {
        let Overlay::Usage(state) = &self.overlay else {
            return;
        };
        if state.tab != UsageTab::Overall || state.pane != OverallPane::Sessions {
            return;
        }
        let selected = state.selected_session;
        let Some(host) = self.overall_usage_result() else {
            return;
        };
        let Some(row) = host.top_sessions.get(selected) else {
            return;
        };
        let target = SessionRef {
            agent_id: row.agent_id.clone(),
            session_id: row.session_id.clone(),
        };
        self.close_usage();
        self.open_session(target);
    }

    pub(in crate::app) fn on_usage_mouse(
        &mut self,
        cell: (u16, u16),
        click: bool,
        scroll_delta: isize,
    ) -> bool {
        if scroll_delta != 0 {
            if let Overlay::Usage(u) = &mut self.overlay {
                u.scroll = u.scroll.saturating_add_signed(scroll_delta);
            }
            return true;
        }
        if !click {
            return false;
        }
        let pos = Position::new(cell.0, cell.1);
        let back_btn = self.hits.usage_hit.back_btn;
        let session_tab = self.hits.usage_hit.session_tab;
        let overall_tab = self.hits.usage_hit.overall_tab;
        if let Some((_, target_idx)) = self
            .hits
            .usage_hit
            .target_hits
            .iter()
            .find(|(rect, _)| rect.contains(pos))
            .copied()
        {
            if let Some(target) = self.usage_cache.target_hits.get(target_idx).cloned() {
                self.select_usage_target_key(target);
            }
            return true;
        }
        if session_tab.contains(pos) {
            return self.select_usage_tab(UsageTab::Session);
        }
        if overall_tab.contains(pos) {
            return self.select_usage_tab(UsageTab::Overall);
        }
        if back_btn.contains(pos) {
            self.close_usage();
            return true;
        }
        false
    }

    fn copy_usage_summary(&mut self) {
        let Overlay::Usage(state) = &self.overlay else {
            return;
        };
        let tab = state.tab;
        let metric = state.metric;
        let range = state.range;
        let text = match tab {
            UsageTab::Session => {
                let (targets, idx) = self.selected_usage_target();
                let target = targets
                    .get(idx)
                    .cloned()
                    .unwrap_or(UsageSessionTarget::Main);
                let Some(stats) = self.compute_session_target_stats(&target) else {
                    return;
                };
                let combined = matches!(target, UsageSessionTarget::Combined { .. });
                format_session_summary_text_scoped(&stats, combined)
            }
            UsageTab::Overall => {
                let Some(stats) = self.compute_current_overall_stats(metric, 24) else {
                    return;
                };
                format_overall_summary_text(&stats, metric, range)
            }
        };
        if let Err(error) = crate::clipboard::check(&text) {
            self.notice(NoticeLevel::Error, error);
            return;
        }
        self.copy_with_label(text, "Copied usage summary");
    }
}
