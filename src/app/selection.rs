//! Turning a mouse drag into document text, anchored to logical document rows
//! rather than screen cells so dragging past the viewport edges scrolls
//! smoothly and copies the complete multi-screen range on release.

use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use ratatui::layout::Rect;
use unicode_segmentation::UnicodeSegmentation;

use crate::wrap::width;

/// Tick cadence while the pointer is held at or past a scrollable edge.
/// Never armed when idle.
pub const DRAG_SCROLL_TICK: Duration = Duration::from_millis(45);

/// A logical cell inside a scrollable surface: `(col, row)`.
/// `col` is counted in terminal cells from the viewport's left edge;
/// `row` is the 0-based logical row index from the top of the document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Point {
    pub col: u16,
    pub row: usize,
}

/// Two logical cells in a scrollable document; both ends are selected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Drag {
    pub from: Point,
    pub to: Point,
}

impl Drag {
    /// The same drag with its ends in reading order.
    pub fn ordered(self) -> (Point, Point) {
        let (from, to) = (self.from, self.to);
        if (from.row, from.col) <= (to.row, to.col) {
            (from, to)
        } else {
            (to, from)
        }
    }
}

/// Maps a terminal cell to a logical document point inside `area` (whose first
/// visible logical row is `scroll_top`). Clamps dragging above the top edge to
/// the start of the top visible row and dragging below the bottom edge to the
/// end of the bottom visible row.
pub fn point_from_screen(
    area: Rect,
    scroll_top: usize,
    total_rows: usize,
    cell: (u16, u16),
) -> Option<Point> {
    if area.is_empty() || total_rows == 0 {
        return None;
    }
    let last_col = area.width.saturating_sub(1);
    let max_row = total_rows.saturating_sub(1);
    if cell.1 < area.y {
        return Some(Point {
            col: 0,
            row: scroll_top.min(max_row),
        });
    }
    if cell.1 >= area.bottom() {
        let visible_last = scroll_top
            .saturating_add(usize::from(area.height).saturating_sub(1))
            .min(max_row);
        return Some(Point {
            col: last_col,
            row: visible_last,
        });
    }
    let offset = usize::from(cell.1 - area.y);
    let doc_row = scroll_top.saturating_add(offset).min(max_row);
    let col = if cell.0 < area.x {
        0
    } else {
        (cell.0 - area.x).min(last_col)
    };
    Some(Point { col, row: doc_row })
}

/// Active auto-scroll state while holding left-mouse drag at or past the top
/// or bottom edge of a scrollable surface.
#[derive(Clone, Copy, Debug)]
pub struct EdgeScroll {
    /// `-1` scrolls toward earlier content (up), `+1` scrolls toward later content (down).
    pub dir: i8,
    /// Rows beyond the edge (`0` when resting directly on the top/bottom row).
    pub overscan: u16,
    pub started_at: tokio::time::Instant,
    pub last_step_at: tokio::time::Instant,
    pub last_cell: (u16, u16),
}

impl EdgeScroll {
    /// Accelerating step size (in lines per [`DRAG_SCROLL_TICK`]): starts gentle
    /// for fine selection and speeds up progressively with hold duration and
    /// distance past the viewport edge.
    pub fn step_lines(&self, now: tokio::time::Instant) -> usize {
        let held_ms = now.saturating_duration_since(self.started_at).as_millis() as u64;
        let base = match held_ms {
            0..350 => 1,
            350..900 => 2,
            900..1600 => 4,
            1600..2500 => 8,
            _ => 14,
        };
        let extra = usize::from(self.overscan.min(6)) * 2;
        (base + extra).min(24)
    }

    pub fn next_step_at(&self) -> tokio::time::Instant {
        self.last_step_at + DRAG_SCROLL_TICK
    }
}

/// Snapshot of the last drawn full-screen scrollable page (`/diff`, `/help`,
/// `/error`, `/context`, `/session`, `/usage`, `/remote`, Tasks fallback) so
/// mouse drag selection and edge auto-scroll work uniformly across views.
#[derive(Clone, Debug, Default)]
pub struct ViewSurface {
    pub area: Rect,
    pub scroll: usize,
    pub total_rows: usize,
    pub lines: Arc<[String]>,
}

/// The logical text of `drag` across rows `[from.row..=to.row]`, joined with
/// newlines; `row` gives a logical document row's text and content cell range.
pub fn text(row: impl Fn(usize) -> Option<(String, Range<u16>)>, width: u16, drag: Drag) -> String {
    let (from, to) = drag.ordered();
    let lines: Vec<String> = (from.row..=to.row)
        .filter_map(|doc_row| {
            let (text, content) = row(doc_row)?;
            let span = row_span(doc_row, drag, width, content)?;
            Some(slice_cells(&text, span.start, span.end))
        })
        .collect();
    lines.join("\n").trim_end().to_owned()
}

/// One row sliced to `[from, to)` terminal cells. Columns are cells, so wide
/// characters are never split.
fn slice_cells(text: &str, from: u16, to: u16) -> String {
    let mut out = String::new();
    let mut column = 0u16;
    for grapheme in text.graphemes(true) {
        let cells = width(grapheme) as u16;
        let end = column + cells.max(1);
        if end > from && column < to {
            out.push_str(grapheme);
        }
        column = end;
        if column >= to {
            break;
        }
    }
    out.trim_end().to_owned()
}

/// The content cells a drag covers on one logical document row, counted from
/// the viewport's left edge.
pub fn row_span(
    doc_row: usize,
    drag: Drag,
    area_width: u16,
    content: Range<u16>,
) -> Option<Range<u16>> {
    if area_width == 0 {
        return None;
    }
    let (from, to) = drag.ordered();
    if doc_row < from.row || doc_row > to.row {
        return None;
    }
    let start = if doc_row == from.row {
        from.col.min(area_width)
    } else {
        0
    };
    let end = if doc_row == to.row {
        to.col.saturating_add(1).min(area_width)
    } else {
        area_width
    };
    let start = start.max(content.start);
    let end = end.min(content.end);
    (end > start).then_some(start..end)
}

/// The cells of the word under `column`, as a double-click selects it: paths
/// and kebab-case names stay whole. `None` past the end of the row.
pub fn word_at(text: &str, column: u16) -> Option<Range<u16>> {
    struct Segment {
        cells: Range<u16>,
        word: bool,
        joiner: bool,
    }
    let mut start = 0u16;
    let segments: Vec<Segment> = text
        .split_word_bounds()
        .map(|segment| {
            let end = start + width(segment) as u16;
            let joiner = matches!(segment, "/" | "-");
            let word = joiner || segment.chars().any(char::is_alphanumeric);
            let cells = start..end;
            start = end;
            Segment {
                cells,
                word,
                joiner,
            }
        })
        .collect();
    let clicked = segments
        .iter()
        .position(|segment| segment.cells.contains(&column))?;
    let joins =
        |left: &Segment, right: &Segment| left.word && right.word && (left.joiner || right.joiner);
    let mut first = clicked;
    while first > 0 && joins(&segments[first - 1], &segments[first]) {
        first -= 1;
    }
    let mut last = clicked;
    while last + 1 < segments.len() && joins(&segments[last], &segments[last + 1]) {
        last += 1;
    }
    Some(segments[first].cells.start..segments[last].cells.end)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The text lookup of a logical document.
    fn doc(rows: &[&str]) -> impl Fn(usize) -> Option<(String, Range<u16>)> {
        let rows: Vec<String> = rows.iter().map(|row| (*row).to_owned()).collect();
        move |row| Some((rows.get(row)?.clone(), ALL))
    }

    /// Every cell of a row is content.
    const ALL: Range<u16> = 0..u16::MAX;

    #[test]
    fn a_drag_across_one_line_copies_that_slice() {
        let lookup = doc(&["hello world"]);
        let drag = Drag {
            from: Point { col: 2, row: 0 },
            to: Point { col: 7, row: 0 },
        };
        assert_eq!(text(&lookup, 40, drag), "llo wo", "both ends included");
    }

    #[test]
    fn a_drag_across_rows_joins_them_with_newlines() {
        let lookup = doc(&["first", "second"]);
        let drag = Drag {
            from: Point { col: 1, row: 0 },
            to: Point { col: 3, row: 1 },
        };
        assert_eq!(text(&lookup, 40, drag), "irst\nseco");
    }

    #[test]
    fn a_backwards_drag_copies_in_reading_order() {
        let lookup = doc(&["first", "second"]);
        let forwards = Drag {
            from: Point { col: 1, row: 0 },
            to: Point { col: 3, row: 1 },
        };
        let backwards = Drag {
            from: Point { col: 3, row: 1 },
            to: Point { col: 1, row: 0 },
        };
        assert_eq!(text(&lookup, 40, forwards), text(&lookup, 40, backwards));
    }

    #[test]
    fn rows_without_content_contribute_nothing() {
        let lookup = doc(&["one"]);
        let drag = Drag {
            from: Point { col: 0, row: 5 },
            to: Point { col: 2, row: 7 },
        };
        assert_eq!(text(&lookup, 40, drag), "");
    }

    #[test]
    fn a_drag_past_the_last_block_stops_there() {
        let lookup = doc(&["only"]);
        let drag = Drag {
            from: Point { col: 0, row: 0 },
            to: Point { col: 39, row: 9 },
        };
        assert_eq!(text(&lookup, 40, drag), "only");
    }

    #[test]
    fn multi_screen_logical_drag_copies_all_rows_even_when_scrolled() {
        let rows: Vec<String> = (0..50).map(|i| format!("line-{i:02}")).collect();
        let lookup = |r: usize| Some((rows.get(r)?.clone(), ALL));
        let drag = Drag {
            from: Point { col: 0, row: 2 },
            to: Point { col: 6, row: 47 },
        };
        let copied = text(lookup, 40, drag);
        let copied_lines: Vec<&str> = copied.lines().collect();
        assert_eq!(copied_lines.len(), 46);
        assert_eq!(copied_lines.first().copied(), Some("line-02"));
        assert_eq!(copied_lines.last().copied(), Some("line-47"));
    }

    #[test]
    fn edge_scroll_accelerates_with_duration_and_overscan() {
        let t0 = tokio::time::Instant::now();
        let edge = EdgeScroll {
            dir: 1,
            overscan: 0,
            started_at: t0,
            last_step_at: t0,
            last_cell: (5, 20),
        };
        assert_eq!(edge.step_lines(t0), 1);
        assert_eq!(edge.step_lines(t0 + Duration::from_millis(500)), 2);
        assert_eq!(edge.step_lines(t0 + Duration::from_millis(1200)), 4);
        assert_eq!(edge.step_lines(t0 + Duration::from_millis(2000)), 8);
        assert_eq!(edge.step_lines(t0 + Duration::from_millis(3000)), 14);
        let fast = EdgeScroll {
            overscan: 3,
            ..edge
        };
        assert!(fast.step_lines(t0) > edge.step_lines(t0));
        assert!(fast.step_lines(t0 + Duration::from_millis(3000)) <= 24);
    }

    #[test]
    fn word_selection_keeps_paths_and_kebab_names_together() {
        let line = "  edit src/app/mouse.rs --dry-run";
        let span = word_at(line, 12).expect("word");
        assert_eq!(slice_cells(line, span.start, span.end), "src/app/mouse.rs");
        let flag = word_at(line, 27).expect("flag");
        assert_eq!(slice_cells(line, flag.start, flag.end), "--dry-run");
    }

    #[test]
    fn wide_characters_are_never_split_and_never_shifted() {
        let lookup = doc(&["中文abc"]);
        let drag = Drag {
            from: Point { col: 0, row: 0 },
            to: Point { col: 3, row: 0 },
        };
        assert_eq!(text(&lookup, 40, drag), "中文");
    }

    #[test]
    fn chrome_margins_are_excluded_from_copied_text() {
        let drag = Drag {
            from: Point { col: 0, row: 0 },
            to: Point { col: 39, row: 0 },
        };
        let copied = text(|_| Some(("▎ hello".to_owned(), 2..7)), 40, drag);
        assert_eq!(copied, "hello");
    }
}
