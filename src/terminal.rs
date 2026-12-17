//! Terminal lifecycle: raw mode, the alternate screen, bracketed paste, mouse
//! capture, keyboard enhancement and a panic hook that restores the terminal
//! before the previously installed hook runs.

use std::io::{self, Write};

use crossterm::cursor::{Hide, SetCursorStyle, Show};
use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::backend::{Backend, CrosstermBackend};
use ratatui::layout::Position;
use ratatui::{Frame, Terminal};

pub mod input;
pub mod windows_frames;

#[cfg(not(windows))]
pub type Term = Terminal<CrosstermBackend<io::Stdout>>;
#[cfg(windows)]
pub type Term = Terminal<CrosstermBackend<windows_frames::FrameWriter<io::Stdout>>>;

/// Draws with the cursor hidden and shows it only once it is at the caret.
// Ratatui shows a requested cursor before moving it, which flashes the cursor
// where painting stopped, so `render` returns the caret instead of setting it.
pub fn draw_frame<B: Backend>(
    terminal: &mut Terminal<B>,
    render: impl FnOnce(&mut Frame) -> Option<Position>,
) -> Result<(), B::Error> {
    terminal.hide_cursor()?;
    let mut cursor = None;
    terminal.draw(|frame| cursor = render(frame))?;
    if let Some(position) = cursor {
        terminal.set_cursor_position(position)?;
        terminal.show_cursor()?;
    }
    Ok(())
}

/// Requests disambiguation and distinct repeat events. Legacy Alt+Enter
/// also works through ESC-prefixed input. The push is unconditional: terminals
/// without support ignore it, and probing costs a blocking startup round trip.
fn push_keyboard_flags<W: Write>(writer: &mut W) -> io::Result<()> {
    execute!(
        writer,
        PushKeyboardEnhancementFlags(
            KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
                | KeyboardEnhancementFlags::REPORT_EVENT_TYPES
        )
    )
}

fn enter_screen<W: Write>(writer: &mut W) -> io::Result<()> {
    execute!(
        writer,
        EnterAlternateScreen,
        SetCursorStyle::SteadyBlock,
        EnableBracketedPaste,
        EnableMouseCapture,
        Hide
    )
}

fn leave_screen<W: Write>(writer: &mut W) -> io::Result<()> {
    execute!(
        writer,
        DisableMouseCapture,
        DisableBracketedPaste,
        LeaveAlternateScreen,
        SetCursorStyle::DefaultUserShape,
        Show
    )
}

/// Owns the fullscreen terminal and restores it on drop.
pub struct Guard {
    terminal: Term,
    /// Collects each frame for one write, when the console speaks ANSI.
    #[cfg(windows)]
    frame: Option<windows_frames::FrameBuffer>,
    /// False while the screen is handed to a child process (the editor) or
    /// after a completed restore.
    active: bool,
    /// Whether this process pushed the enhancement flags, so [`Self::restore`]
    /// pops exactly what it pushed.
    enhanced_keys: bool,
}

impl Guard {
    pub fn enter() -> io::Result<Self> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        let enhanced_keys = push_keyboard_flags(&mut stdout).is_ok();
        let screen = enter_screen(&mut stdout);
        #[cfg(windows)]
        let frame = windows_frames::FrameBuffer::default();
        let terminal = screen.and_then(|()| {
            let stdout = io::stdout();
            #[cfg(windows)]
            let stdout = windows_frames::FrameWriter::new(stdout, frame.clone());
            Terminal::new(CrosstermBackend::new(stdout)).inspect_err(|_| {
                let mut stdout = io::stdout();
                let _ = leave_screen(&mut stdout);
            })
        });
        match terminal {
            Ok(terminal) => Ok(Self {
                terminal,
                // The WinAPI console takes cursor commands outside `Write`.
                #[cfg(windows)]
                frame: crossterm::ansi_support::supports_ansi().then_some(frame),
                active: true,
                enhanced_keys,
            }),
            Err(error) => {
                let _ = disable_raw_mode();
                Err(error)
            }
        }
    }

    pub fn draw(&mut self, render: impl FnOnce(&mut Frame) -> Option<Position>) -> io::Result<()> {
        #[cfg(windows)]
        if let Some(frame) = &self.frame {
            return windows_frames::draw(&mut self.terminal, frame, render);
        }
        draw_frame(&mut self.terminal, render)
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    /// Hands the real terminal to a child process: an editor needs the normal
    /// screen and cooked input. Drawing and input pause until [`Self::resume`].
    pub fn suspend(&mut self) -> io::Result<()> {
        if !self.active {
            return Ok(());
        }
        self.restore()
    }

    /// Takes the alternate screen back after [`Self::suspend`].
    pub fn resume(&mut self) -> io::Result<()> {
        if self.active {
            return Ok(());
        }
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        self.enhanced_keys = push_keyboard_flags(&mut stdout).is_ok();
        enter_screen(&mut stdout)?;
        self.active = true;
        refresh_screen(&mut self.terminal)
    }

    pub fn restore(&mut self) -> io::Result<()> {
        if !self.active {
            return Ok(());
        }
        let mut stdout = io::stdout();
        if self.enhanced_keys {
            let _ = execute!(stdout, PopKeyboardEnhancementFlags);
            self.enhanced_keys = false;
        }
        leave_screen(&mut stdout)?;
        stdout.flush()?;
        disable_raw_mode()?;
        self.active = false;
        Ok(())
    }
}

fn refresh_screen<B: Backend>(terminal: &mut Terminal<B>) -> Result<(), B::Error> {
    // Fullscreen resize clears and invalidates the previous frame without clear()'s
    // cursor query. The editor's cursor position is irrelevant to our next frame.
    terminal.resize(terminal.size()?.into())
}

impl Drop for Guard {
    fn drop(&mut self) {
        let _ = self.restore();
    }
}

/// Restores the terminal before the previous hook runs, so a panic never
/// leaves the shell in raw mode on the alternate screen.
pub fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let mut stdout = io::stdout();
        let _ = leave_screen(&mut stdout);
        let _ = stdout.flush();
        let _ = disable_raw_mode();
        previous(info);
    }));
}

#[cfg(test)]
mod frame_tests {
    use ratatui::backend::{ClearType, TestBackend, WindowSize};
    use ratatui::buffer::Cell;
    use ratatui::layout::Size;

    use super::*;

    #[derive(Debug, PartialEq)]
    enum Op {
        Hide,
        Paint { cursor_visible: bool },
        Move { cursor_visible: bool },
        Show(Position),
        Flush,
    }

    struct RecordingBackend {
        inner: TestBackend,
        ops: Vec<Op>,
        fail_paint: bool,
        fail_move: bool,
    }

    impl RecordingBackend {
        fn new() -> Self {
            Self {
                inner: TestBackend::new(40, 10),
                ops: Vec::new(),
                fail_paint: false,
                fail_move: false,
            }
        }
    }

    impl Backend for RecordingBackend {
        type Error = io::Error;

        fn draw<'a, I>(&mut self, content: I) -> io::Result<()>
        where
            I: Iterator<Item = (u16, u16, &'a Cell)>,
        {
            self.ops.push(Op::Paint {
                cursor_visible: self.inner.cursor_visible(),
            });
            if self.fail_paint {
                return Err(io::Error::other("injected paint failure"));
            }
            // Like a real terminal, printing advances its output cursor.
            let mut after_last_cell = None;
            self.inner
                .draw(content.inspect(|(x, y, _)| {
                    after_last_cell = Some(Position::new(x + 1, *y));
                }))
                .unwrap();
            if let Some(position) = after_last_cell {
                self.inner.set_cursor_position(position).unwrap();
            }
            Ok(())
        }

        fn hide_cursor(&mut self) -> io::Result<()> {
            self.ops.push(Op::Hide);
            self.inner.hide_cursor().unwrap();
            Ok(())
        }

        fn show_cursor(&mut self) -> io::Result<()> {
            self.ops.push(Op::Show(self.inner.cursor_position()));
            self.inner.show_cursor().unwrap();
            Ok(())
        }

        fn get_cursor_position(&mut self) -> io::Result<Position> {
            Err(io::Error::other("cursor queries are unavailable"))
        }

        fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> io::Result<()> {
            self.ops.push(Op::Move {
                cursor_visible: self.inner.cursor_visible(),
            });
            if self.fail_move {
                return Err(io::Error::other("injected move failure"));
            }
            self.inner.set_cursor_position(position).unwrap();
            Ok(())
        }

        fn clear(&mut self) -> io::Result<()> {
            self.inner.clear().unwrap();
            Ok(())
        }

        fn clear_region(&mut self, kind: ClearType) -> io::Result<()> {
            self.inner.clear_region(kind).unwrap();
            Ok(())
        }

        fn size(&self) -> io::Result<Size> {
            Ok(self.inner.size().unwrap())
        }

        fn window_size(&mut self) -> io::Result<WindowSize> {
            Ok(self.inner.window_size().unwrap())
        }

        fn flush(&mut self) -> io::Result<()> {
            self.ops.push(Op::Flush);
            Ok(())
        }
    }

    #[test]
    fn editor_return_refreshes_size_and_repaints_without_cursor_queries() {
        let mut terminal = Terminal::new(RecordingBackend::new()).unwrap();
        draw_frame(&mut terminal, |frame| {
            paint(frame, 0);
            None
        })
        .unwrap();
        terminal.backend_mut().inner.clear().unwrap();
        refresh_screen(&mut terminal).unwrap();
        draw_frame(&mut terminal, |frame| {
            paint(frame, 0);
            None
        })
        .unwrap();
        assert_eq!(terminal.backend().inner.buffer()[(0, 0)].symbol(), "s");
        terminal.backend_mut().inner.resize(60, 20);
        refresh_screen(&mut terminal).unwrap();
        assert_eq!(
            terminal.get_frame().area(),
            ratatui::layout::Rect::new(0, 0, 60, 20)
        );
    }

    fn paint(frame: &mut Frame, step: u16) {
        frame.render_widget(format!("spinner {step}s"), frame.area());
    }

    #[test]
    fn every_frame_paints_hidden_and_moves_before_showing() {
        let mut terminal = Terminal::new(RecordingBackend::new()).unwrap();
        for step in 0..3 {
            terminal.backend_mut().ops.clear();
            let caret = Position::new(2 + step, 8);
            draw_frame(&mut terminal, |frame| {
                paint(frame, step);
                Some(caret)
            })
            .unwrap();
            assert_eq!(
                terminal.backend().ops,
                [
                    Op::Hide,
                    Op::Paint {
                        cursor_visible: false
                    },
                    Op::Hide,
                    Op::Flush,
                    Op::Move {
                        cursor_visible: false
                    },
                    Op::Show(caret),
                ]
            );
            assert!(terminal.backend().inner.cursor_visible());
            assert_eq!(terminal.backend().inner.cursor_position(), caret);
        }
    }

    #[test]
    fn a_view_without_a_caret_keeps_the_cursor_hidden() {
        let mut terminal = Terminal::new(RecordingBackend::new()).unwrap();
        draw_frame(&mut terminal, |frame| {
            paint(frame, 0);
            None
        })
        .unwrap();
        assert!(!terminal.backend().inner.cursor_visible());
        assert!(
            !terminal
                .backend()
                .ops
                .iter()
                .any(|op| matches!(op, Op::Show(_)))
        );
    }

    #[test]
    fn a_failed_paint_or_move_never_shows_the_cursor() {
        for (fail_paint, fail_move) in [(true, false), (false, true)] {
            let mut backend = RecordingBackend::new();
            backend.fail_paint = fail_paint;
            backend.fail_move = fail_move;
            let mut terminal = Terminal::new(backend).unwrap();
            let result = draw_frame(&mut terminal, |frame| {
                paint(frame, 0);
                Some(Position::new(2, 8))
            });
            assert!(result.is_err());
            assert!(!terminal.backend().inner.cursor_visible());
            assert!(
                !terminal
                    .backend()
                    .ops
                    .iter()
                    .any(|op| matches!(op, Op::Show(_)))
            );
        }
    }
}

// Without ANSI support crossterm drives the Windows console API instead of
// writing escape sequences, so there are no bytes to compare.
#[cfg(all(test, not(windows)))]
mod tests {
    use super::*;

    fn bytes(run: impl FnOnce(&mut Vec<u8>) -> io::Result<()>) -> String {
        let mut out = Vec::new();
        run(&mut out).expect("writing to a Vec never fails");
        String::from_utf8(out).expect("escape sequences are ASCII")
    }

    #[test]
    fn entering_sets_every_mode_it_restores() {
        let entered = bytes(|out| {
            push_keyboard_flags(out)?;
            enter_screen(out)
        });
        for sequence in [
            "\x1b[>3u",    // disambiguate escape codes and report event types
            "\x1b[?1049h", // alternate screen
            "\x1b[2 q",    // steady block cursor
            "\x1b[?2004h", // bracketed paste
            "\x1b[?1000h", // mouse capture
            "\x1b[?25l",   // hide cursor
        ] {
            assert!(
                entered.contains(sequence),
                "missing {sequence:?} in {entered:?}"
            );
        }

        let left = bytes(leave_screen);
        for sequence in [
            "\x1b[?1000l", // mouse capture off
            "\x1b[?2004l", // bracketed paste off
            "\x1b[?1049l", // alternate screen off
            "\x1b[0 q",    // user's default cursor shape
            "\x1b[?25h",   // show cursor
        ] {
            assert!(left.contains(sequence), "missing {sequence:?} in {left:?}");
        }
    }
}
