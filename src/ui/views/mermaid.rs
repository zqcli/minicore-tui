//! A single-pane diagram viewer using the standard view chrome.

use ratatui::{Frame, layout::Rect, text::Line};
use unicode_segmentation::UnicodeSegmentation;

use super::ViewFeedback;
use crate::app::{mermaid::Mermaid, scrollbar};
use crate::ui::{chrome, theme::Styles};
use crate::wrap;

pub fn render(
    frame: &mut Frame,
    area: Rect,
    styles: Styles,
    view: &mut Mermaid,
    feedback: Option<&ViewFeedback>,
) {
    let title = if view.showing_source {
        "Mermaid · source"
    } else {
        "Mermaid · diagram"
    };
    let mut hints = vec![("←→/↑↓", "scroll")];
    if !view.lines.is_empty() {
        hints.push(("s", "source/diagram"));
    }
    hints.extend([("c", "copy source"), ("esc", "back")]);
    super::chrome(frame, area, styles, title, &hints, feedback);

    let top = super::top_chrome_rows(area.height);
    let mut body = Rect {
        y: area.y + top,
        height: area.height.saturating_sub(top + 1),
        ..area
    };
    view.back = Rect::new(area.x, area.y, 2.min(area.width), 1.min(area.height));
    view.track = Rect::default();
    let total_rows = view.total_rows();
    let horizontal = view.width
        > usize::from(
            body.width
                .saturating_sub(2 * u16::from(total_rows > usize::from(body.height))),
        );
    if horizontal && body.height > 1 {
        body.height -= 1;
    }
    let vertical = total_rows > usize::from(body.height) && body.width > 2;
    if vertical {
        body.width -= 2;
    }
    if horizontal && area.height > top + 2 && body.width > 0 {
        view.track = Rect::new(body.x, body.bottom(), body.width, 1);
    }
    view.body = body;
    view.clamp();
    if body.is_empty() {
        return;
    }

    let buf = frame.buffer_mut();
    let width = usize::from(body.width);
    for (y, text) in (body.y..body.bottom()).zip(view.rows().skip(view.y)) {
        let line = if view.width <= width {
            Line::styled(text, styles.text())
        } else {
            Line::styled(cells(text, view.x, width), styles.text())
        };
        buf.set_line(body.x, y, &line, body.width);
    }
    if vertical && let Some(thumb) = scrollbar::thumb(usize::from(body.height), total_rows, view.y)
    {
        chrome::draw_scrollbar(
            buf,
            area.right() - 1,
            body.y,
            usize::from(body.height),
            thumb,
            styles,
        );
    }
    if let Some((start, len)) = scrollbar::thumb(usize::from(view.track.width), view.width, view.x)
    {
        for col in 0..view.track.width {
            let on = (start..start + len).contains(&usize::from(col));
            let (glyph, style) = if on {
                ("━", styles.dim())
            } else {
                ("─", styles.faint())
            };
            buf[(view.track.x + col, view.track.y)]
                .set_symbol(glyph)
                .set_style(style);
        }
    }
}

/// Crop by terminal cells; replace only a clipped wide grapheme with blanks,
/// keeping the next complete grapheme in the same column as every other row.
fn cells(line: &str, start: usize, width: usize) -> String {
    let end = start + width;
    let mut out = String::new();
    let mut left = 0;
    for grapheme in line.graphemes(true) {
        let right = left + wrap::width(grapheme);
        if left >= end {
            break;
        }
        if right > start {
            if left < start || right > end {
                out.push_str(&" ".repeat(right.min(end) - left.max(start)));
            } else {
                out.push_str(grapheme);
            }
        }
        left = right;
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn clipping_keeps_diagram_columns_when_a_chinese_cell_hits_either_edge() {
        assert_eq!(super::cells("│中文 A", 2, 4), " 文 ");
        assert_eq!(super::cells("│中文 A", 0, 2), "│ ");
        assert_eq!(super::cells("│中文 A", 5, 3), " A");
    }
}
