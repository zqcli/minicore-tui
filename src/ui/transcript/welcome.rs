//! Scrollable MiniCore banner and home-relative workspace path formatting.

use std::path::{Path, PathBuf};

use crate::ui::panel::elide_path_left;
use crate::ui::rails;
use crate::ui::theme::Styles;
use ratatui::text::{Line, Span};

/// `path` with the home directory written `~`.
pub fn home_relative(path: &Path) -> PathBuf {
    let home = crate::config::home_dir();
    match home
        .as_deref()
        .and_then(|home| path.strip_prefix(home).ok())
    {
        Some(rest) => Path::new("~").join(rest),
        None => path.to_path_buf(),
    }
}

/// Three aligned rows with one blank line on each side. All five rows are
/// presentation only, including the workspace path and shortcut hints.
pub(super) fn header(styles: Styles, width: u16, workspace: Option<&Path>) -> Vec<Line<'static>> {
    const MARK: [&str; 3] = ["██▄  ▄██  ", "██ ▀▀ ██  ", "██    ██  "];
    let width = usize::from(width);
    let inset = crate::wrap::width(MARK[0]);
    let show_mark = width >= inset + "MiniCore".len();
    let room = if show_mark { width - inset } else { width };
    let path = workspace.map(home_relative);
    let place = path.as_deref().map_or_else(
        || "No workspace".to_owned(),
        |p| elide_path_left(&p.to_string_lossy(), room),
    );
    let row = |mark: &'static str, mut text: Vec<Span<'static>>| {
        if show_mark {
            text.insert(0, Span::styled(mark, styles.accent()));
        }
        Line::from(rails::clip(text, width))
    };
    vec![
        Line::default(),
        row(
            MARK[0],
            vec![
                Span::styled("MiniCore", styles.bold()),
                Span::styled(concat!("  v", env!("CARGO_PKG_VERSION")), styles.meta()),
            ],
        ),
        row(MARK[1], vec![Span::styled(place, styles.dim())]),
        row(
            MARK[2],
            vec![
                Span::styled("ctrl+r", styles.title()),
                Span::styled(" sessions   ", styles.dim()),
                Span::styled("f1", styles.title()),
                Span::styled(" help", styles.dim()),
            ],
        ),
        Line::default(),
    ]
    .into_iter()
    .map(rails::chrome)
    .collect()
}
