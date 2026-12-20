//! Embedded terminal panels. Only immutable, sanitized cells reach the UI.
mod input;
#[cfg(any(unix, windows))]
mod session;
#[cfg(not(any(unix, windows)))]
mod stub;
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;
#[cfg(all(test, windows))]
mod windows_tests;

pub use input::{encode_key, encode_mouse, encode_paste};
use ratatui::style::Color;
#[cfg(any(unix, windows))]
pub use session::PtySession;
#[cfg(not(any(unix, windows)))]
pub use stub::PtySession;

pub(crate) const MIN_ROWS: u16 = 1;
pub(crate) const MIN_COLS: u16 = 2;

/// Clamp PTY and `vt100::Parser` dimensions so single-column wide clusters
/// cannot panic `vt100 0.18.1`.
pub(crate) fn clamp_size(rows: u16, cols: u16) -> (u16, u16) {
    (rows.max(MIN_ROWS), cols.max(MIN_COLS))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PtyWriteError {
    Full,
    Closed,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct PanelKey {
    pub extension: String,
    pub panel_id: String,
}

impl PanelKey {
    pub fn new(extension: impl Into<String>, panel_id: impl Into<String>) -> Self {
        Self {
            extension: extension.into(),
            panel_id: panel_id.into(),
        }
    }

    pub fn slash_command(&self) -> String {
        format!("/{}:ui:{}", self.extension, self.panel_id)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct PanelInstanceId(pub u64);

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum MouseMode {
    #[default]
    None,
    Press,
    PressRelease,
    ButtonMotion,
    AnyMotion,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum MouseEncoding {
    #[default]
    Default,
    Utf8,
    Sgr,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PtyCell {
    pub text: String,
    pub fg: Color,
    pub bg: Color,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub inverse: bool,
    pub wide_continuation: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PtySnapshot {
    pub rows: u16,
    pub cols: u16,
    pub cells: Vec<PtyCell>,
    /// Zero-based (row, column) within the visible viewport.
    pub cursor: Option<(u16, u16)>,
    pub bracketed_paste: bool,
    pub mouse_mode: MouseMode,
    pub mouse_encoding: MouseEncoding,
    pub scrollback_offset: usize,
}

impl PtySnapshot {
    pub fn blank(rows: u16, cols: u16) -> Self {
        Self {
            rows,
            cols,
            cells: vec![PtyCell::default(); usize::from(rows) * usize::from(cols)],
            cursor: None,
            bracketed_paste: false,
            mouse_mode: MouseMode::None,
            mouse_encoding: MouseEncoding::Default,
            scrollback_offset: 0,
        }
    }

    pub fn cell(&self, row: u16, col: u16) -> Option<&PtyCell> {
        if row >= self.rows || col >= self.cols {
            return None;
        }
        self.cells
            .get(usize::from(row) * usize::from(self.cols) + usize::from(col))
    }
}

#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum LaunchStage {
    BeforeEnvironment,
    BeforeSpawn,
}

#[cfg(test)]
pub(crate) type LaunchHook = std::sync::Arc<dyn Fn(LaunchStage) + Send + Sync>;

#[derive(Clone)]
pub struct PtyLaunch {
    pub command: String,
    pub args: Vec<String>,
    pub cwd: Option<std::path::PathBuf>,
    pub rows: u16,
    pub cols: u16,
    pub exclusions: minicore_host_core::ToolEnvironmentExclusions,
    #[cfg(test)]
    pub(crate) hook: Option<LaunchHook>,
}

#[cfg(any(unix, windows))]
impl PtyLaunch {
    fn environment_exclusions(&self) -> Vec<String> {
        #[cfg(test)]
        if let Some(hook) = &self.hook {
            hook(LaunchStage::BeforeEnvironment);
        }
        self.exclusions.names()
    }

    fn verify_exclusions(&self, before: &[String]) -> Result<(), String> {
        #[cfg(test)]
        if let Some(hook) = &self.hook {
            hook(LaunchStage::BeforeSpawn);
        }
        if self.exclusions.names() != before {
            return Err("Panel environment exclusions changed during startup; retry launch".into());
        }
        Ok(())
    }
}

#[cfg(all(test, any(unix, windows)))]
fn test_exclusions(names: &[&str]) -> minicore_host_core::ToolEnvironmentExclusions {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let fixture = crate::testing::NativeHost::new().await;
            let host = fixture.client.host().unwrap();
            for name in names {
                host.exclude_tool_environment_variable(name);
            }
            let exclusions = host.tool_environment_exclusions();
            fixture.finish().await;
            exclusions
        })
}

#[derive(Clone, Debug)]
pub enum PtySignal {
    Dirty {
        key: PanelKey,
        instance_id: PanelInstanceId,
        config_epoch: u64,
    },
    Exited {
        key: PanelKey,
        instance_id: PanelInstanceId,
        config_epoch: u64,
        code: Option<i32>,
        summary: String,
        clean: bool,
    },
}

fn color(value: vt100::Color) -> Color {
    match value {
        vt100::Color::Default => Color::Reset,
        vt100::Color::Idx(index) => Color::Indexed(index),
        vt100::Color::Rgb(r, g, b) => Color::Rgb(r, g, b),
    }
}

fn cell_text(text: &str) -> String {
    text.chars()
        .filter(|&ch| {
            !ch.is_control()
                && !matches!(ch,
                    '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}'
                    | '\u{2066}'..='\u{2069}' | '\u{feff}'
                )
        })
        .collect()
}

impl From<&vt100::Screen> for PtySnapshot {
    fn from(screen: &vt100::Screen) -> Self {
        use vt100::{MouseProtocolEncoding as Encoding, MouseProtocolMode as Mode};
        let (rows, cols) = screen.size();
        let (rows, cols) = (rows.get(), cols.get());
        let mut cells = Vec::with_capacity(usize::from(rows) * usize::from(cols));
        for row in 0..rows {
            for col in 0..cols {
                cells.push(
                    screen
                        .cell(row, col)
                        .map(|cell| PtyCell {
                            text: cell_text(cell.contents()),
                            fg: color(cell.fgcolor()),
                            bg: color(cell.bgcolor()),
                            bold: cell.bold(),
                            italic: cell.italic(),
                            underline: cell.underline(),
                            inverse: cell.inverse(),
                            wide_continuation: cell.is_wide_continuation(),
                        })
                        .unwrap_or_default(),
                );
            }
        }
        let scrollback_offset = screen.scrollback();
        let (row, col) = screen.cursor_position();
        let row = usize::from(row) + scrollback_offset;
        Self {
            rows,
            cols,
            cells,
            cursor: (!screen.hide_cursor() && row < usize::from(rows) && col < cols)
                .then_some((row as u16, col)),
            bracketed_paste: screen.bracketed_paste(),
            mouse_mode: match screen.mouse_protocol_mode() {
                Mode::None => MouseMode::None,
                Mode::Press => MouseMode::Press,
                Mode::PressRelease => MouseMode::PressRelease,
                Mode::ButtonMotion => MouseMode::ButtonMotion,
                Mode::AnyMotion => MouseMode::AnyMotion,
            },
            mouse_encoding: match screen.mouse_protocol_encoding() {
                Encoding::Default => MouseEncoding::Default,
                Encoding::Utf8 => MouseEncoding::Utf8,
                Encoding::Sgr => MouseEncoding::Sgr,
            },
            scrollback_offset,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_strips_control_and_bidi_from_cells() {
        assert_eq!(cell_text("a\x1b\x07\n\u{9b}\u{202e}\u{2066}b"), "ab");
        let mut parser = vt100::Parser::default();
        parser.process("\x1b[1;38;2;10;20;30m中\u{202e}".as_bytes());
        let frame = PtySnapshot::from(parser.screen());
        let cell = frame.cell(0, 0).unwrap();
        assert_eq!(cell.text, "中");
        assert_eq!(cell.fg, Color::Rgb(10, 20, 30));
        assert!(cell.bold && frame.cell(0, 1).unwrap().wide_continuation);
        assert!(frame.cell(0, frame.cols).is_none());
    }

    #[test]
    fn unterminated_osc_stays_bounded_and_recovers() {
        // vt100 without `std` uses vte's fixed 1024-byte OSC ArrayVec.
        struct Probe(usize);
        impl vt100::Callbacks for Probe {
            fn copy_to_clipboard(&mut self, _: &mut vt100::Screen, _: &[u8], data: &[u8]) {
                self.0 = data.len();
            }
        }
        let mut parser = vt100::Parser::new_with_callbacks(
            vt100::Parser::DEFAULT_ROWS,
            vt100::Parser::DEFAULT_COLS,
            0,
            Probe(0),
        );
        parser.process(b"\x1b]52;c;");
        for _ in 0..128 {
            parser.process(&[b'A'; 8192]);
        }
        assert_eq!(parser.screen().contents(), "");
        parser.process(b"\x07recovered");
        assert!((1..=1024).contains(&parser.callbacks().0));
        assert_eq!(parser.screen().contents(), "recovered");
    }

    #[test]
    fn min_two_cols_prevents_wide_keycap_panic_and_clips_safely() {
        let (rows, cols) = clamp_size(0, 1);
        assert_eq!((rows, cols), (1, 2));
        let mut parser = vt100::Parser::new(
            std::num::NonZeroU16::new(rows).unwrap(),
            std::num::NonZeroU16::new(cols).unwrap(),
            0,
        );
        parser.process("#\u{fe0f}\u{20e3}".as_bytes());
        let frame = PtySnapshot::from(parser.screen());
        assert_eq!((frame.rows, frame.cols), (1, 2));
        assert!(frame.cell(0, 0).is_some());
        assert!(frame.cell(0, 1).is_some());
        assert!(frame.cell(0, 2).is_none());
    }
}
