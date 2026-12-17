use crossterm::event::{KeyCode, KeyEvent};

use crate::app::keys::{ascii_key, is_plain};
use crate::app::{App, NoticeLevel, Overlay};

impl App {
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
        let page = panel.visible_rows.max(1);
        match code {
            KeyCode::Char('j') | KeyCode::Down => panel.scroll = panel.scroll.saturating_add(1),
            KeyCode::Char('k') | KeyCode::Up => panel.scroll = panel.scroll.saturating_sub(1),
            KeyCode::PageDown => panel.scroll = panel.scroll.saturating_add(page),
            KeyCode::PageUp => panel.scroll = panel.scroll.saturating_sub(page),
            KeyCode::Home => panel.scroll = 0,
            KeyCode::End => panel.scroll = usize::MAX,
            _ => {}
        }
    }
}
