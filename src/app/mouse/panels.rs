use crate::{
    app::{App, Overlay, panels::PanelState},
    pty::{MouseMode, PanelInstanceId, encode_mouse},
};
use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};

impl App {
    pub(super) fn on_panel_mouse(&mut self, id: PanelInstanceId, mouse: MouseEvent) -> bool {
        let Some((hit, area)) = self.hits.pty_viewport else {
            return false;
        };
        if hit != id || self.feedback.fatal.is_some() {
            return false;
        }
        let pos = (mouse.column, mouse.row).into();
        if mouse.kind == MouseEventKind::Down(MouseButton::Left)
            && self.hits.pty_exit_rect.contains(pos)
        {
            self.leave_panel();
            return true;
        }
        let p = &self.panels.instances[&id];
        if area.contains(pos)
            && !matches!(self.overlay, Overlay::PtyPasteConfirm { .. })
            && matches!(p.state, PanelState::Running)
            && let Some(handle) = &p.handle
        {
            let snapshot = &p.snapshot;
            if snapshot.mouse_mode == MouseMode::None {
                match mouse.kind {
                    MouseEventKind::ScrollUp => handle.scroll(3),
                    MouseEventKind::ScrollDown => handle.scroll(-3),
                    _ => {}
                }
            } else if let Some(bytes) = encode_mouse(
                mouse,
                pos.x - area.x,
                pos.y - area.y,
                snapshot.mouse_mode,
                snapshot.mouse_encoding,
            ) {
                handle.write_bytes(bytes);
            }
        }
        // Only a resulting PTY snapshot needs a redraw.
        false
    }
}
