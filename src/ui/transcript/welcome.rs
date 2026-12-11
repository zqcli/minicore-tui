//! Welcome header card and home-relative workspace path formatting.

use std::path::{Path, PathBuf};

use ratatui::style::Style;
use ratatui::text::{Line, Span};

use crate::ui::rails;
use crate::ui::theme::Styles;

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
    let card = (width as usize).saturating_sub(1).min(76);
    if card < 20 {
        return vec![Line::styled("minicore-tui", styles.title())]
            .into_iter()
            .map(rails::chrome)
            .collect();
    }
    let border = styles.faint();
    let inside = card - 4;
    let title = format!(" minicore-tui {} ", env!("CARGO_PKG_VERSION"));
    let top = format!(
        "╭─{title}{}╮",
        "─".repeat(card.saturating_sub(3 + crate::wrap::width(&title)))
    );
    let body = |text: String, style: Style| {
        let text = crate::wrap::truncate(&text, inside);
        let pad = inside - crate::wrap::width(&text);
        Line::from(vec![
            Span::styled("│ ", border),
            Span::styled(text, style),
            Span::styled(format!("{} │", " ".repeat(pad)), border),
        ])
    };
    let place = workspace.map_or_else(
        || "No workspace".to_owned(),
        |path| home_relative(path).display().to_string(),
    );
    vec![
        Line::default(),
        Line::styled(top, border),
        body(place, styles.text()),
        body(
            "f1 keys and commands · / commands · @ files".to_owned(),
            styles.meta(),
        ),
        Line::styled(format!("╰{}╯", "─".repeat(card.saturating_sub(2))), border),
        Line::default(),
    ]
    .into_iter()
    .map(rails::chrome)
    .collect()
}
