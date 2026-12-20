//! Terminal lifecycle: raw mode, the alternate screen, bracketed paste, mouse
//! capture, keyboard enhancement and a panic hook that restores the terminal
//! before the previously installed hook runs.

use std::io::{self, Write};
use std::sync::atomic::{AtomicU8, Ordering};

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

// The fullscreen guard and the process-wide panic hook own the same terminal.
// Transitions hold stdout's lock. Taking the state makes panic + Drop idempotent.
#[derive(Default)]
struct ScreenModes(AtomicU8);

static SCREEN: ScreenModes = ScreenModes(AtomicU8::new(0));

impl ScreenModes {
    const ALTERNATE: u8 = 1;
    const WITH_KEYS: u8 = 2;

    fn active(&self) -> bool {
        self.0.load(Ordering::Relaxed) != 0
    }

    fn enter(&self, out: &mut impl Write) -> io::Result<()> {
        // A later setup command may fail after the terminal has already switched.
        self.0.store(Self::ALTERNATE, Ordering::Relaxed);
        execute!(
            out,
            EnterAlternateScreen,
            SetCursorStyle::SteadyBlock,
            EnableBracketedPaste,
            EnableMouseCapture,
            Hide
        )?;
        // Kitty maintains separate keyboard stacks for the main and alternate screens.
        match push_keyboard_flags(out) {
            Ok(()) => self.0.store(Self::WITH_KEYS, Ordering::Relaxed),
            Err(e) if e.kind() == io::ErrorKind::Unsupported => {}
            Err(e) => return Err(e),
        }
        Ok(())
    }

    fn leave(&self, out: &mut impl Write) -> Option<io::Result<()>> {
        let keys = match self.0.swap(0, Ordering::Relaxed) {
            0 => return None,
            Self::WITH_KEYS => execute!(out, PopKeyboardEnhancementFlags),
            _ => Ok(()),
        };
        Some(keys.and(execute!(
            out,
            DisableMouseCapture,
            DisableBracketedPaste,
            LeaveAlternateScreen,
            SetCursorStyle::DefaultUserShape,
            Show
        )))
    }
}

fn enter_terminal<T>(ready: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    let mut out = io::stdout().lock();
    enable_raw_mode()?;
    SCREEN
        .enter(&mut out)
        .and_then(|()| ready())
        .inspect_err(|_| {
            let _ = restore_terminal();
        })
}

fn restore_terminal() -> io::Result<()> {
    let mut out = io::stdout().lock();
    match SCREEN.leave(&mut out) {
        Some(result) => result.and(disable_raw_mode()),
        None => Ok(()),
    }
}

/// Owns the fullscreen terminal and restores it on drop.
pub struct Guard {
    terminal: Term,
    /// Collects each frame for one write, when the console speaks ANSI.
    #[cfg(windows)]
    frame: Option<windows_frames::FrameBuffer>,
}

impl Guard {
    pub fn enter() -> io::Result<Self> {
        #[cfg(windows)]
        let frame = windows_frames::FrameBuffer::default();
        let terminal = enter_terminal(|| {
            let stdout = io::stdout();
            #[cfg(windows)]
            let stdout = windows_frames::FrameWriter::new(stdout, frame.clone());
            Terminal::new(CrosstermBackend::new(stdout))
        })?;
        Ok(Self {
            terminal,
            // The WinAPI console takes cursor commands outside `Write`.
            #[cfg(windows)]
            frame: crossterm::ansi_support::supports_ansi().then_some(frame),
        })
    }

    pub fn draw(&mut self, render: impl FnOnce(&mut Frame) -> Option<Position>) -> io::Result<()> {
        #[cfg(windows)]
        if let Some(frame) = &self.frame {
            return windows_frames::draw(&mut self.terminal, frame, render);
        }
        draw_frame(&mut self.terminal, render)
    }

    pub fn is_active(&self) -> bool {
        SCREEN.active()
    }

    /// Hands the real terminal to a child process: an editor needs the normal
    /// screen and cooked input. Drawing and input pause until [`Self::resume`].
    pub fn suspend(&mut self) -> io::Result<()> {
        self.restore()
    }

    /// Takes the alternate screen back after [`Self::suspend`].
    pub fn resume(&mut self) -> io::Result<()> {
        if self.is_active() {
            return Ok(());
        }
        enter_terminal(|| refresh_screen(&mut self.terminal))
    }

    pub fn restore(&mut self) -> io::Result<()> {
        restore_terminal()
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
        let _ = restore_terminal();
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

    #[test]
    fn fullscreen_and_editor_round_trips_balance_keys_on_the_alternate_screen() {
        let modes = ScreenModes::default();
        let mut bytes = Vec::new();
        assert!(modes.leave(&mut bytes).is_none());
        // Suspend for an editor, then resume and exit; a panic hook followed by
        // Guard::drop must not emit a second pop/leave on the shell's screen.
        for _ in 0..2 {
            modes.enter(&mut bytes).unwrap();
            modes.leave(&mut bytes).unwrap().unwrap();
            assert!(modes.leave(&mut bytes).is_none());
            let stream = std::str::from_utf8(&bytes).unwrap();
            let expected = [
                "\x1b[?1049h",
                "\x1b[2 q",
                "\x1b[?2004h",
                "\x1b[?1000h",
                "\x1b[?25l",
                "\x1b[>3u",
                "\x1b[<1u",
                "\x1b[?1000l",
                "\x1b[?2004l",
                "\x1b[?1049l",
                "\x1b[0 q",
                "\x1b[?25h",
            ];
            let mut tail = stream;
            for token in expected {
                tail = tail
                    .split_once(token)
                    .unwrap_or_else(|| panic!("missing or out of order: {token:?} in {stream:?}"))
                    .1;
            }
            assert_eq!(stream.matches("\x1b[<1u").count(), 1);
            bytes.clear();
        }
    }

    #[test]
    fn setup_error_before_keyboard_push_does_not_pop_the_callers_stack() {
        let modes = ScreenModes::default();
        let mut no_space = &mut [0u8; 8][..]; // just enough for EnterAlternateScreen
        assert!(modes.enter(&mut no_space).is_err());
        let mut bytes = Vec::new();
        modes.leave(&mut bytes).unwrap().unwrap();
        let stream = std::str::from_utf8(&bytes).unwrap();
        assert!(stream.contains("\x1b[?1049l"));
        assert!(!stream.contains("\x1b[<1u"));
    }
}
