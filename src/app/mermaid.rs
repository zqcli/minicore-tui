//! The Mermaid viewer owns its pan coordinates and scrollbar hit targets.

use crossterm::event::{KeyCode, MouseButton, MouseEvent, MouseEventKind};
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
    pub(super) fn on_mermaid_key(&mut self, code: KeyCode) {
        let Overlay::Mermaid(view) = &mut self.overlay else {
            return;
        };
        match code {
            KeyCode::Esc => self.overlay = Overlay::None,
            KeyCode::Char('c') => {
                let source = view.source.clone();
                self.copy(source);
            }
            KeyCode::Char('s') if !view.lines.is_empty() => {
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
