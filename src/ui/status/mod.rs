//! The dock under the transcript: queued messages, the Working line, the key
//! hint, the notice, the editor with its completion rows, and the footer. Rows
//! are built for the band right of the 1-column gutter.

mod dock;
mod footer;
mod keys;
#[cfg(test)]
mod tests;
mod working;

use ratatui::text::Span;

use crate::wrap;

pub use dock::{Dock, dock, dock_with_footer};
pub use footer::others;
pub use working::{PULSE_FRAME, SPINNER_FRAME, pulse, spinner};

pub(super) use keys::sidebar_hints;
pub(super) use working::minutes;

pub(super) fn spans_width(spans: &[Span<'_>]) -> usize {
    spans.iter().map(|span| wrap::width(&span.content)).sum()
}

/// Cuts `spans` to `width` cells, ending in `…` when anything was cut.
fn fit(spans: Vec<Span<'static>>, width: usize) -> Vec<Span<'static>> {
    if spans_width(&spans) <= width {
        return spans;
    }
    let mut out = Vec::new();
    let mut left = width;
    for span in spans {
        let own = wrap::width(&span.content);
        if own < left {
            left -= own;
            out.push(span);
            continue;
        }
        // A span that exactly fills the room still needs the ellipsis.
        let text = format!("{}…", span.content);
        out.push(Span::styled(wrap::truncate(&text, left), span.style));
        break;
    }
    out
}
