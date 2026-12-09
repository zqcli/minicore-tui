//! The Mermaid viewer owns its pan coordinates and scrollbar hit targets.

use crossterm::event::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;

use super::{App, Overlay, scrollbar};
use crate::{ui::markdown, wrap};

#[derive(Debug)]
pub struct Mermaid {
    pub source: String,
    pub lines: Vec<String>,
    pub showing_source: bool,
    pub x: usize,
    pub y: usize,
    pub body: Rect,
    pub track: Rect,
    pub back: Rect,
    pub width: usize,
    diagram_width: usize,
    source_width: usize,
    pub grab: Option<usize>,
}

impl Mermaid {
    pub fn new(source: String) -> Self {
        let diagram = markdown::diagram_lines(&source, 0);
        let showing_source = diagram.is_none();
        let lines = diagram.unwrap_or_default();
        let diagram_width = lines
            .iter()
            .map(|line| wrap::width(line))
            .max()
            .unwrap_or(0);
        let source_width = source.lines().map(wrap::width).max().unwrap_or(0);
        Self {
            source,
            lines,
            showing_source,
            x: 0,
            y: 0,
            body: Rect::default(),
            track: Rect::default(),
            back: Rect::default(),
            width: if showing_source {
                source_width
            } else {
                diagram_width
            },
            diagram_width,
            source_width,
            grab: None,
        }
    }

    pub fn rows(&self) -> Box<dyn Iterator<Item = &str> + '_> {
        if self.showing_source {
            Box::new(self.source.lines())
        } else {
            Box::new(self.lines.iter().map(String::as_str))
        }
    }

    pub fn total_rows(&self) -> usize {
        if self.showing_source {
            self.source.lines().count()
        } else {
            self.lines.len()
        }
    }

    pub fn clamp(&mut self) {
        self.x = self
            .x
            .min(self.width.saturating_sub(usize::from(self.body.width)));
        self.y = self.y.min(
            self.total_rows()
                .saturating_sub(usize::from(self.body.height)),
        );
    }

    fn pan_track(&mut self, column: u16, grab: usize, len: usize) {
        let column = column as isize - self.track.x as isize - grab as isize;
        self.x = scrollbar::thumb_top(usize::from(self.track.width), self.width, len, column);
    }

    fn mouse(&mut self, event: MouseEvent) -> bool {
        let cell = (event.column, event.row).into();
        let thumb = scrollbar::thumb(usize::from(self.track.width), self.width, self.x);
        match event.kind {
            MouseEventKind::Down(MouseButton::Left) if self.track.contains(cell) => {
                let Some((start, len)) = thumb else {
                    return false;
                };
                let at = usize::from(event.column - self.track.x);
                let grab = if (start..start + len).contains(&at) {
                    at - start
                } else {
                    len / 2
                };
                self.grab = Some(grab);
                self.pan_track(event.column, grab, len);
            }
            MouseEventKind::Drag(MouseButton::Left) | MouseEventKind::Up(MouseButton::Left)
                if self.grab.is_some() =>
            {
                if let (Some(grab), Some((_, len))) = (self.grab, thumb) {
                    self.pan_track(event.column, grab, len);
                }
                if matches!(event.kind, MouseEventKind::Up(_)) {
                    self.grab = None;
                }
            }
            MouseEventKind::ScrollLeft if self.body.contains(cell) => {
                self.x = self.x.saturating_sub(4)
            }
            MouseEventKind::ScrollRight if self.body.contains(cell) => self.x += 4,
            MouseEventKind::ScrollUp if self.body.contains(cell) => {
                self.y = self.y.saturating_sub(3)
            }
            MouseEventKind::ScrollDown if self.body.contains(cell) => self.y += 3,
            _ => return false,
        }
        self.clamp();
        true
    }
}

impl App {
    pub(super) fn on_mermaid_key(&mut self, key: KeyEvent) {
        let Overlay::Mermaid(view) = &mut self.overlay else {
            return;
        };
        let code = super::keys::ascii_key(key.code);
        let plain = super::keys::is_plain(key);
        match code {
            KeyCode::Esc => self.overlay = Overlay::None,
            KeyCode::Char('c') if plain => {
                let source = view.source.clone();
                self.copy(source);
            }
            KeyCode::Char('s') if plain && !view.lines.is_empty() => {
                view.showing_source = !view.showing_source;
                view.width = if view.showing_source {
                    view.source_width
                } else {
                    view.diagram_width
                };
                view.x = 0;
                view.y = 0;
                view.grab = None;
            }
            _ => {
                let page = usize::from(view.body.height).max(1);
                match code {
                    KeyCode::Left => view.x = view.x.saturating_sub(4),
                    KeyCode::Right => view.x += 4,
                    KeyCode::Up => view.y = view.y.saturating_sub(1),
                    KeyCode::Down => view.y += 1,
                    KeyCode::PageUp => view.y = view.y.saturating_sub(page),
                    KeyCode::PageDown => view.y += page,
                    _ => return,
                }
                view.clamp();
            }
        }
    }

    pub(super) fn on_mermaid_mouse(&mut self, event: MouseEvent) -> bool {
        let Overlay::Mermaid(view) = &mut self.overlay else {
            return false;
        };
        if event.kind == MouseEventKind::Down(MouseButton::Left)
            && view.back.contains((event.column, event.row).into())
        {
            self.overlay = Overlay::None;
            return true;
        }
        view.mouse(event)
    }
}

#[cfg(test)]
mod tests {
    use crossterm::event::KeyModifiers;
    use tokio::sync::mpsc;

    use super::*;
    use crate::testing::NativeHost;

    #[tokio::test]
    async fn viewer_shortcuts_ignore_ctrl_alt_and_keep_plain_uppercase() {
        let native = NativeHost::new().await;
        let (tx, messages) = mpsc::channel(16);
        let mut app = App::new(native.client.clone(), tx, std::env::temp_dir());
        app.overlay = Overlay::Mermaid(Box::new(Mermaid::new("flowchart LR\nA --> B".into())));
        assert!(matches!(&app.overlay, Overlay::Mermaid(view) if !view.lines.is_empty()));

        // On this current-thread runtime, a queued copy owns one sender until
        // polled. Check dispatch without running any system clipboard writes.
        for modifiers in [
            KeyModifiers::CONTROL,
            KeyModifiers::ALT,
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
            KeyModifiers::ALT | KeyModifiers::SHIFT,
            KeyModifiers::NONE,
            KeyModifiers::SHIFT,
        ] {
            let plain = !modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
            for letter in ['c', 'C'] {
                let before = messages.sender_strong_count();
                assert!(
                    app.on_key(KeyEvent::new(KeyCode::Char(letter), modifiers))
                        .is_none()
                );
                assert_eq!(messages.sender_strong_count(), before + usize::from(plain));
            }
            for letter in ['s', 'S'] {
                assert!(
                    app.on_key(KeyEvent::new(KeyCode::Char(letter), modifiers))
                        .is_none()
                );
                assert!(matches!(&app.overlay, Overlay::Mermaid(view)
                    if view.showing_source == (plain && letter == 's')));
            }
        }

        app.on_key(KeyEvent::new(KeyCode::Right, KeyModifiers::CONTROL));
        assert!(matches!(&app.overlay, Overlay::Mermaid(view) if view.x > 0));
        app.on_key(KeyEvent::new(KeyCode::Left, KeyModifiers::ALT));
        assert!(matches!(&app.overlay, Overlay::Mermaid(view) if view.x == 0));
        // Ctrl+Esc globally interrupts the active session instead of closing the viewer.
        app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::CONTROL));
        assert!(matches!(&app.overlay, Overlay::Mermaid(_)));
        app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.overlay.is_none());
        drop(app); // Abort the queued copy jobs before the runtime can poll them.
        native.finish().await;
    }
}
