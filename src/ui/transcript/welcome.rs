//! Welcome header card and home-relative workspace path formatting.

use std::path::{Path, PathBuf};

use crate::ui::panel::elide_path_left;
use crate::ui::rails;
use crate::ui::theme::Styles;
use crate::wrap;
use ratatui::style::Style;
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

/// The welcome card: name, version and current workspace.
/// Sits flush with Column 0 (`╭`) so its inner text (`│ `) aligns on Column 2.
pub(super) fn header(styles: Styles, width: u16, workspace: Option<&Path>) -> Vec<Line<'static>> {
    if width == 0 {
        return Vec::new();
    }
    let card = (width as usize - 1).min(76);
    let title = concat!(" minicore-tui ", env!("CARGO_PKG_VERSION"), " ");
    let title_width = 3 + wrap::width(title);
    let compact = card < title_width;
    let inside = if compact { width as usize } else { card - 4 };
    let place = workspace.map_or_else(
        || "No workspace".to_owned(),
        |path| elide_path_left(&home_relative(path).to_string_lossy(), inside),
    );
    let help = "f1 keys and commands";
    if compact {
        return vec![
            Line::styled("minicore-tui", styles.title()),
            Line::styled(place, styles.text()),
            Line::styled(help, styles.meta()),
        ]
        .into_iter()
        .map(rails::chrome)
        .collect();
    }
    let border = styles.faint();
    let top = format!("╭─{title}{}╮", "─".repeat(card - title_width));
    let body = |text: String, style: Style| {
        let text = wrap::truncate(&text, inside);
        let pad = inside - wrap::width(&text);
        Line::from(vec![
            Span::styled("│ ", border),
            Span::styled(text, style),
            Span::styled(format!("{} │", " ".repeat(pad)), border),
        ])
    };
    vec![
        Line::default(),
        Line::styled(top, border),
        body(place, styles.text()),
        body(help.to_owned(), styles.meta()),
        Line::styled(format!("╰{}╯", "─".repeat(card.saturating_sub(2))), border),
        Line::default(),
    ]
    .into_iter()
    .map(rails::chrome)
    .collect()
}
