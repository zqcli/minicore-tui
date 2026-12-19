use super::is_plain;
use crate::{
    app::{
        App, NoticeLevel, Overlay,
        overlay::PanelSwitcherState,
        panels::{PanelCatalogState, PanelState},
    },
    pty::{encode_key, encode_paste},
};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind};
use tokio::time::{Duration, Instant};

impl App {
    pub(super) fn route_panel_key(&mut self, key: KeyEvent) -> bool {
        if key.code == KeyCode::F(6) && is_plain(key) {
            if key.kind != KeyEventKind::Press {
                return true;
            }
            // Legacy terminals send a stream of presses. Require a quiet gap.
            let now = Instant::now();
            if self
                .panels
                .last_f6_at
                .replace(now)
                .is_some_and(|last| now.duration_since(last) < Duration::from_millis(180))
            {
                return true;
            }
            if self.focused_panel().is_some() || matches!(self.overlay, Overlay::PanelSwitcher(_)) {
                self.leave_panel();
            } else if self.overlay.is_none() || matches!(self.overlay, Overlay::Palette { .. }) {
                let rows = self.panels.choices("");
                if rows.is_empty() {
                    match &self.panels.catalog {
                        PanelCatalogState::Failed(e) => self.error(e.clone()),
                        PanelCatalogState::Loading => {
                            self.notice(NoticeLevel::Info, "Local panels are loading")
                        }
                        PanelCatalogState::Ready(_) => {
                            self.notice(NoticeLevel::Info, "No local panels available")
                        }
                    }
                } else {
                    self.overlay = Overlay::PanelSwitcher(PanelSwitcherState {
                        list: Default::default(),
                        rows,
                    });
                }
            }
            return true;
        }
        if matches!(self.overlay, Overlay::PanelSwitcher(_)) {
            match key.code {
                KeyCode::Esc if is_plain(key) => self.leave_panel(),
                KeyCode::Up => self.overlay_move(-1),
                KeyCode::Down => self.overlay_move(1),
                KeyCode::Enter if key.kind == KeyEventKind::Press && key.modifiers.is_empty() => {
                    let _ = self.on_overlay_accept();
                }
                _ => {}
            }
            return true;
        }
        let Some(id) = self.focused_panel() else {
            return false;
        };
        let p = &self.panels.instances[&id];
        if let Overlay::PtyPasteConfirm { text, .. } = &self.overlay {
            if key.kind == KeyEventKind::Press && is_plain(key) {
                match key.code {
                    KeyCode::Char('y') | KeyCode::Enter => {
                        let bytes = matches!(p.state, PanelState::Running)
                            .then(|| encode_paste(text, p.snapshot.bracketed_paste));
                        if let Some(bytes) = bytes {
                            self.commit_panel_bytes(id, bytes, true);
                        }
                        self.focus_panel(id);
                    }
                    KeyCode::Char('n') | KeyCode::Esc => self.focus_panel(id),
                    _ => {}
                }
            }
            return true;
        }
        match p.state {
            PanelState::Running => {
                if let Some(bytes) = encode_key(key) {
                    self.commit_panel_bytes(id, bytes, true);
                }
            }
            PanelState::Exited { .. } | PanelState::Failed(_)
                if is_plain(key) && key.kind == KeyEventKind::Press =>
            {
                match key.code {
                    KeyCode::Char('r') => self.restart_instance(id, p.arg.clone()),
                    KeyCode::Esc | KeyCode::Char('q') => self.leave_panel(),
                    _ => {}
                }
            }
            _ => {}
        }
        true
    }

    pub(super) fn paste_panel(&mut self, text: &str) -> bool {
        let Some(id) = self.focused_panel() else {
            return false;
        };
        let p = &self.panels.instances[&id];
        if !matches!(self.overlay, Overlay::PtyPasteConfirm { .. })
            && matches!(p.state, PanelState::Running)
            && p.handle.is_some()
        {
            if !p.snapshot.bracketed_paste && text.chars().any(char::is_control) {
                self.overlay = Overlay::PtyPasteConfirm {
                    instance_id: id,
                    text: text.to_owned(),
                };
            } else {
                let bytes = encode_paste(text, p.snapshot.bracketed_paste);
                self.commit_panel_bytes(id, bytes, true);
            }
        }
        true
    }
}
