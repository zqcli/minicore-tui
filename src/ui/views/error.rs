//! Complete terminal-safe error text, independent of transient notices,
//! rendered through the shared [`super::page`] scrollable page engine.

use ratatui::{Frame, layout::Rect};

use super::{ViewFeedback, page};
use crate::ui::chrome;
use crate::ui::theme::Styles;
use crate::wrap;

#[allow(clippy::too_many_arguments)]
pub fn render(
    frame: &mut Frame,
    area: Rect,
    styles: Styles,
    text: &str,
    scroll: &mut usize,
    visible_rows: &mut usize,
    selection: Option<crate::app::selection::Drag>,
    feedback: Option<&ViewFeedback>,
) -> crate::app::selection::ViewSurface {
    let wrap_w = usize::from(area.width.saturating_sub(2)).max(1);
    let lines: Vec<_> = wrap::wrap(&wrap::sanitize(text), wrap_w)
        .into_iter()
        .map(|row| chrome::styled(&row, styles.text()))
        .collect();
    let (clamped, rows, surface) = page::render(
        frame,
        area,
        styles,
        page::Page {
            title: "Error details",
            hints: &[
                ("↑↓/pgup/pgdn", "scroll"),
                ("c", "copy full message"),
                ("r", "retry recovery"),
                ("esc", "back"),
            ],
            filter: None,
            lines: &lines,
            scroll: *scroll,
            selection,
            feedback,
        },
    );
    *scroll = clamped;
    *visible_rows = rows;
    surface
}
