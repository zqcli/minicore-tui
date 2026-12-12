//! Draws the composer: the rail, the draft with its paste chips and the cursor.
//! The editing model lives in [`crate::app::composer`].

use std::cell::Ref;
use std::ops::Range;

use ratatui::text::{Line, Span};
use unicode_segmentation::UnicodeSegmentation;

use super::theme::Styles;
use crate::app::composer::Composer;
use crate::wrap;

/// The editor body is never shorter than this many rows when active.
pub const MIN_ROWS: usize = 4;

/// The editor body is never taller than this many rows; completions come on top.
const MAX_ROWS: usize = 12;

/// Rows the editor body may take on a terminal `height` rows tall.
pub fn max_rows(height: u16) -> usize {
    (usize::from(height) * 32 / 100).clamp(MIN_ROWS, MAX_ROWS)
}

/// What the editor is doing with the keys, which decides how it is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Editor {
    Live,
    /// Session is running or compacting; enter steers, alt+enter queues a follow-up.
    LiveBusy,
    /// Session is passively waiting on background tasks (`agent(wait)`); enter wakes main immediately.
    LiveWaiting,
    /// Session queue is paused; enter resumes or sends a draft.
    LivePaused,
    /// The `Ctrl+B` child message composer when the task list or detail has focus.
    TaskInactive,
    /// The current session is closed and takes no input.
    Closed,
}

impl Editor {
    /// Shown in place of an empty draft.
    fn placeholder(self) -> &'static str {
        match self {
            Self::Live => "Message… · / commands · @ files",
            Self::LiveBusy => "Steer… · alt+enter follow-up",
            Self::LiveWaiting => "Message… (wakes main) · alt+enter follow-up",
            Self::LivePaused => "Session paused · /continue resumes or type to queue",
            Self::TaskInactive => "Message… (enter or click)",
            Self::Closed => "session closed · /new starts a new one",
        }
    }
}

/// The sanitized draft and its editing stops, of which a paste chip has only two.
#[derive(Default)]
struct Shown {
    text: String,
    chips: Vec<Range<usize>>,
    stops: Vec<(usize, usize)>, // (display byte, buffer byte)
}

impl Shown {
    fn new(composer: &Composer) -> Self {
        let mut out = Self {
            text: String::new(),
            chips: Vec::new(),
            stops: vec![(0, 0)],
        };
        let mut at = 0;
        for (index, end) in composer
            .pastes()
            .iter()
            .map(|p| p.range.start)
            .chain([composer.text().len()])
            .enumerate()
        {
            let raw = &composer.text()[at..end];
            let safe = wrap::sanitize(raw);
            let base = out.text.len();
            // The common printable path is linear. Only sanitized control text
            // needs prefix projection to keep escape sequences indivisible.
            let unchanged = safe.as_ref() == raw;
            for (offset, grapheme) in raw.grapheme_indices(true) {
                let end = offset + grapheme.len();
                let display = if unchanged {
                    end
                } else {
                    wrap::sanitize(&raw[..end]).len()
                };
                out.stops.push((base + display, at + end));
            }
            out.text.push_str(&safe);
            if let Some(paste) = composer.pastes().get(index) {
                let start = out.text.len();
                out.text.push_str(&paste.label(index + 1));
                out.chips.push(start..out.text.len());
                out.stops.push((out.text.len(), paste.range.end));
                at = paste.range.end;
            }
        }
        out
    }

    fn display(&self, raw: usize) -> usize {
        let index = self.stops.partition_point(|(_, at)| *at <= raw);
        self.stops[index.saturating_sub(1)].0
    }

    fn raw(&self, display: usize) -> usize {
        let index = self.stops.partition_point(|(at, _)| *at <= display);
        let left = self.stops[index.saturating_sub(1)];
        match self.stops.get(index) {
            Some(right) if display - left.0 > right.0 - display => right.1,
            _ => left.1,
        }
    }
}

/// Text/width layout shared by painting and pointer hit-testing. Cursor and
/// selection remain live and never invalidate the immutable rows.
#[derive(Default)]
pub(crate) struct Layout {
    key: Option<(u64, u16)>,
    shown: Shown,
    rows: Vec<Range<usize>>,
    limit: usize,
}

struct Geometry<'a> {
    layout: Ref<'a, Layout>,
    cursor: (usize, usize),
    target: usize,
    top: usize,
    blank: usize,
}

fn visible_end(text: &str, range: &Range<usize>, limit: usize) -> usize {
    let mut used = 0;
    for (at, grapheme) in text[range.clone()].grapheme_indices(true) {
        used += wrap::width(grapheme);
        if used > limit {
            return range.start + at;
        }
    }
    range.end
}

fn layout(composer: &Composer, width: u16) -> Ref<'_, Layout> {
    let key = (composer.version(), width);
    if composer.layout.borrow().key != Some(key) {
        // Column 0 is the rail, column 1 left padding, and one right pad.
        let limit = usize::from(width).max(4) - 3;
        let shown = Shown::new(composer);
        let mut shape = shown.text.clone().into_bytes();
        for chip in &shown.chips {
            for byte in &mut shape[chip.clone()] {
                if *byte == b' ' {
                    *byte = b'_';
                }
            }
        }
        let shape = String::from_utf8(shape).expect("only ASCII spaces were replaced");
        let mut rows = Vec::new();
        let mut offset = 0;
        for line in shape.split('\n') {
            rows.extend(
                wrap::breaks(line, limit)
                    .into_iter()
                    .map(|r| offset + r.start..offset + r.end),
            );
            offset += line.len() + 1;
        }
        *composer.layout.borrow_mut() = Layout {
            key: Some(key),
            shown,
            rows,
            limit,
        };
    }
    composer.layout.borrow()
}

fn geometry(composer: &Composer, width: u16, max_rows: usize) -> Geometry<'_> {
    let layout = layout(composer, width);
    let caret = layout.shown.display(composer.cursor());
    let index = layout
        .rows
        .partition_point(|r| r.start <= caret)
        .saturating_sub(1);
    let cursor = (
        index,
        wrap::width(&layout.shown.text[layout.rows[index].start..caret]).min(layout.limit),
    );
    let rows = &layout.rows;
    let target = rows.len().clamp(MIN_ROWS, max_rows.max(MIN_ROWS));
    let top = if rows.len() > target {
        composer
            .view_top
            .get()
            .min(rows.len() - target)
            .min(cursor.0)
            .max((cursor.0 + 1).saturating_sub(target))
    } else {
        0
    };
    let blank = target.saturating_sub(rows.len()) / 2;
    Geometry {
        layout,
        cursor,
        target,
        top,
        blank,
    }
}

/// The editing stop under an editor cell; a `row` just outside the viewport
/// reaches the adjacent wrapped row, so a drag there scrolls the draft.
pub fn hit_test_row(
    composer: &Composer,
    width: u16,
    max_rows: usize,
    row: isize,
    column: u16,
) -> usize {
    let g = geometry(composer, width, max_rows);
    let index = (g.top as isize + row - g.blank as isize).clamp(0, g.layout.rows.len() as isize - 1)
        as usize;
    let range = &g.layout.rows[index];
    let text =
        &g.layout.shown.text[range.start..visible_end(&g.layout.shown.text, range, g.layout.limit)];
    let column = usize::from(column.saturating_sub(2)).min(g.layout.limit);
    let mut used = 0;
    let mut display = range.start + text.len();
    for (at, grapheme) in text.grapheme_indices(true) {
        let cells = wrap::width(grapheme);
        if used + cells > column {
            display = range.start + at;
            break;
        }
        used += cells;
    }
    g.layout.shown.raw(display)
}

/// The editor rows and caret (row, column), including padding and scrolling.
pub fn render(
    composer: &Composer,
    styles: Styles,
    width: u16,
    max_rows: usize,
    editor: Editor,
) -> (Vec<Line<'static>>, (u16, u16)) {
    let g = geometry(composer, width, max_rows);
    composer.view_top.set(g.top);
    let selection = composer
        .selection()
        .map(|r| g.layout.shown.display(r.start)..g.layout.shown.display(r.end));
    let mut body: Vec<Vec<Span<'static>>> = g
        .layout
        .rows
        .iter()
        .skip(g.top)
        .take(g.target)
        .map(|range| {
            let text = &g.layout.shown.text
                [range.start..visible_end(&g.layout.shown.text, range, g.layout.limit)];
            let end = range.start + text.len();
            let mut boundaries = vec![range.start, end];
            for chip in &g.layout.shown.chips {
                boundaries.extend([
                    chip.start.clamp(range.start, end),
                    chip.end.clamp(range.start, end),
                ]);
            }
            if let Some(selected) = &selection {
                boundaries.extend([
                    selected.start.clamp(range.start, end),
                    selected.end.clamp(range.start, end),
                ]);
            }
            boundaries.sort_unstable();
            boundaries.dedup();
            let mut spans: Vec<_> = boundaries
                .windows(2)
                .map(|pair| {
                    let from = pair[0];
                    let to = pair[1];
                    let mut style = if g.layout.shown.chips.iter().any(|r| r.contains(&from)) {
                        styles.paste_chip()
                    } else {
                        styles.text()
                    };
                    if selection
                        .as_ref()
                        .is_some_and(|r| r.start < to && r.end > from)
                    {
                        style = style.patch(styles.selection());
                    }
                    Span::styled(g.layout.shown.text[from..to].to_owned(), style)
                })
                .collect();
            // A selected newline has one visible cell even on an otherwise empty row.
            if g.layout.shown.text.as_bytes().get(range.end) == Some(&b'\n')
                && selection.as_ref().is_some_and(|r| r.contains(&range.end))
            {
                spans.push(Span::styled(" ", styles.selection()));
            }
            spans
        })
        .collect();
    if composer.is_empty() {
        let placeholder = editor.placeholder();
        body = vec![vec![Span::styled(
            wrap::truncate(placeholder, g.layout.limit),
            styles.dim(),
        )]];
    }
    let width = usize::from(width).max(4);
    let mut lines: Vec<_> = (0..g.blank)
        .map(|_| row(Vec::new(), width, styles))
        .collect();
    lines.extend(body.into_iter().map(|spans| row(spans, width, styles)));
    lines.resize_with(g.target, || row(Vec::new(), width, styles));
    if matches!(editor, Editor::TaskInactive) && !composer.is_empty() {
        for span in lines.iter_mut().flat_map(|line| &mut line.spans) {
            span.style = span.style.patch(styles.faint());
        }
    }
    let cursor = (
        (g.blank + g.cursor.0 - g.top) as u16,
        (2 + g.cursor.1) as u16,
    );
    (lines, cursor)
}

/// One editor row exactly `width` cells wide: the rail, 1-cell inner pad, then
/// `spans` on the composer tint up to the last column.
pub fn row(spans: Vec<Span<'static>>, width: usize, styles: Styles) -> Line<'static> {
    let used: usize = spans.iter().map(|span| wrap::width(&span.content)).sum();
    let mut out = vec![
        Span::styled("▎", styles.user_rail()),
        Span::styled(" ", styles.composer()),
    ];
    out.extend(spans.into_iter().map(|span| {
        let style = styles.composer().patch(span.style);
        span.style(style)
    }));
    out.push(Span::styled(
        " ".repeat(width.saturating_sub(2 + used)),
        styles.composer(),
    ));
    Line::from(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn composer(text: &str) -> Composer {
        let mut composer = Composer::new();
        composer.set_text(text);
        composer
    }

    fn big_paste(lines: usize) -> String {
        (0..lines).map(|i| format!("line {i}\n")).collect()
    }

    fn styles() -> Styles {
        Styles::of(crate::ui::theme::Palette::dark())
    }

    /// Typed key by key, so control characters skip the paste normalization.
    fn typed(text: &str) -> Composer {
        let mut c = Composer::new();
        for ch in text.chars() {
            c.type_char(ch);
        }
        c
    }

    fn drawn(c: &Composer, width: u16) -> (Vec<String>, (u16, u16)) {
        let (lines, caret) = render(c, styles(), width, 12, Editor::Live);
        let rows = lines
            .iter()
            .map(|line| line.to_string().trim_end().to_owned())
            .collect();
        (rows, caret)
    }

    #[test]
    fn click_geometry_round_trips_rendered_carets_including_unicode_wraps_and_scroll() {
        for text in [
            "",
            "abc  ",
            "a中e\u{301}👨‍👩‍👧‍👦z",
            "aaa bbb ccc ddd",
            "one\n\nthree",
            "row\n".repeat(20).as_str(),
        ] {
            for width in [8, 16, 50] {
                let mut c = composer(text);
                loop {
                    let (_, caret) = render(&c, styles(), width, 4, Editor::Live);
                    let at = hit_test_row(&c, width, 4, caret.0 as isize, caret.1);
                    assert_eq!(at, c.cursor(), "{text:?} width={width} caret={caret:?}");
                    if c.cursor() == 0 {
                        break;
                    }
                    c.move_left();
                }
            }
        }
    }

    #[test]
    fn layout_refreshes_for_width_edits_undo_and_independent_editors() {
        let mut a = composer("alpha beta 中文 gamma delta");
        let b = composer("a second independent draft");
        assert_eq!(a.version(), b.version());
        for c in [&a, &b, &a] {
            for width in [12, 36, 12] {
                let cached = drawn(c, width);
                c.layout.borrow_mut().key = None;
                assert_eq!(drawn(c, width), cached);
            }
        }
        for operation in 0..6 {
            match operation {
                0 => a.insert(&big_paste(15)),
                1 => {
                    a.undo();
                }
                2 => {
                    a.redo();
                }
                3 => a.restore_text("external editor result"),
                4 => a.clear(),
                _ => a.set_text("new draft"),
            }
            let cached = drawn(&a, 30);
            a.layout.borrow_mut().key = None;
            assert_eq!(drawn(&a, 30), cached, "operation {operation}");
        }
    }

    #[test]
    fn a_paste_chip_click_snaps_to_its_nearest_edge() {
        let mut c = composer("see ");
        let payload = big_paste(12);
        c.insert(&payload);
        let (_, caret) = render(&c, styles(), 60, 12, Editor::Live);
        assert_eq!(hit_test_row(&c, 60, 12, caret.0 as isize, 7), 4);
        assert_eq!(
            hit_test_row(&c, 60, 12, caret.0 as isize, caret.1 - 1),
            c.text().len()
        );
    }

    #[test]
    fn selected_unicode_and_newlines_are_highlighted_in_every_palette() {
        let mut c = composer("a中\n\nlast");
        c.place_cursor(1, false);
        c.place_cursor("a中\n\n".len(), true);
        for palette in [
            crate::ui::theme::Palette::dark(),
            crate::ui::theme::Palette::light(),
            crate::ui::theme::Palette::plain(),
        ] {
            let styles = Styles::of(palette);
            let (rows, _) = render(&c, styles, 40, 12, Editor::Live);
            let selected: String = rows
                .iter()
                .flat_map(|r| &r.spans)
                .filter(|s| {
                    s.style
                        == styles
                            .composer()
                            .patch(styles.text())
                            .patch(styles.selection())
                        || s.style == styles.composer().patch(styles.selection())
                })
                .map(|s| s.content.as_ref())
                .collect();
            assert_eq!(selected, "中  ");
        }
    }

    #[test]
    fn an_escape_sequence_is_shown_as_text_and_never_reaches_the_terminal() {
        let (rows, _) = drawn(&typed("safe\u{1b}[31mred"), 40);
        let joined = rows.join("\n");
        assert!(
            !joined.contains('\u{1b}'),
            "no escape survives into the frame: {joined:?}"
        );
        assert!(joined.contains("safe"), "{joined:?}");
        assert!(joined.contains("red"), "{joined:?}");
    }

    #[test]
    fn the_cursor_keeps_its_cell_after_sanitizing() {
        let (_, plain) = drawn(&typed("ab"), 40);
        assert_eq!(plain, (1, 4), "second row; rail, pad and two cells");

        // A tab shows as four cells, so the caret after it moves by four.
        let mut tabbed = typed("ab\tc");
        tabbed.move_left();
        let (_, caret) = drawn(&tabbed, 40);
        assert_eq!(caret, (1, 8), "rail, pad, ab and the tab's four cells");

        // An escape sequence collapses to one picture glyph; the caret after it
        // counts the visible cell, not the eight source bytes.
        let (rows, escaped) = drawn(&typed("a\u{1b}[31mb"), 40);
        assert_eq!(escaped, (1, 4), "the escape takes no cell");
        assert_eq!(rows[1], "▎ ab", "the escape is dropped, not painted");
    }

    #[test]
    fn a_control_character_becomes_a_picture() {
        let (rows, _) = drawn(&typed("a\u{7}b"), 40);
        let joined = rows.join("\n");
        assert!(joined.contains('\u{2407}'), "{joined:?}");
    }

    #[test]
    fn the_cursor_lands_after_a_large_paste() {
        let mut c = composer("see ");
        c.insert(&big_paste(12));
        let (rows, cursor) = drawn(&c, 60);
        assert_eq!(rows[1], "▎ see [paste #1 +12 lines]", "{rows:?}");
        assert_eq!(cursor, (1, 2 + "see [paste #1 +12 lines]".len() as u16));
        let (lines, _) = render(&c, styles(), 60, 12, Editor::Live);
        let chip = lines[1]
            .spans
            .iter()
            .find(|span| span.content.starts_with("[paste"))
            .expect("the chip is its own span");
        assert_eq!(chip.style, styles().composer().patch(styles().paste_chip()));
    }

    #[test]
    fn the_cursor_lands_at_the_end_of_a_multi_line_paste() {
        let mut c = composer("head ");
        c.insert("one\ntwo\nthree");
        let (rows, cursor) = drawn(&c, 40);
        assert_eq!(rows[..3], ["▎ head one", "▎ two", "▎ three"]);
        assert_eq!(cursor, (2, 7));
    }

    #[test]
    fn the_editor_pads_short_drafts_and_starts_text_on_column_two() {
        let (rows, cursor) = drawn(&Composer::new(), 50);
        assert_eq!(rows.len(), MIN_ROWS);
        assert_eq!(rows[0], "▎");
        assert_eq!(rows[1], "▎ Message… · / commands · @ files");
        assert_eq!(cursor, (1, 2), "the cursor sits on column 2 of row 1");
        let (lines, _) = render(&Composer::new(), styles(), 50, 12, Editor::Live);
        assert!(lines.iter().all(|line| line.width() == 50), "full rows");
    }

    #[test]
    fn an_empty_editor_shows_contextual_placeholder_within_any_width() {
        for width in [4, 8, 30, 80] {
            let (rows, cursor) = drawn(&Composer::new(), width);
            assert_eq!(rows.len(), MIN_ROWS, "{width}: {rows:?}");
            assert_eq!(cursor, (1, 2), "{width}: empty-draft caret");
            assert!(
                rows.iter()
                    .all(|row| wrap::width(row) <= usize::from(width)),
                "{width}: {rows:?}"
            );
        }
        for editor in [Editor::Live, Editor::TaskInactive] {
            let (rows, _) = render(&Composer::new(), styles(), 60, 12, editor);
            let hint = rows[1]
                .spans
                .iter()
                .find(|span| span.content.starts_with("Message…"))
                .unwrap();
            assert_eq!(hint.style, styles().composer().patch(styles().dim()));
        }
        let (busy, _) = render(&Composer::new(), styles(), 50, 12, Editor::LiveBusy);
        assert!(busy[1].to_string().contains("Steer…"));
        let (waiting, _) = render(&Composer::new(), styles(), 60, 12, Editor::LiveWaiting);
        assert!(waiting[1].to_string().contains("Message… (wakes main)"));
        let (paused, _) = render(&Composer::new(), styles(), 60, 12, Editor::LivePaused);
        assert!(paused[1].to_string().contains("Session paused"));
    }

    #[test]
    fn clearing_a_draft_restores_the_contextual_placeholder() {
        let mut c = composer("hello 中文");
        let (rows, _) = drawn(&c, 50);
        assert_eq!(rows[1], "▎ hello 中文");

        c.set_text("");
        let (rows, cursor) = drawn(&c, 50);
        assert_eq!(rows[1], "▎ Message… · / commands · @ files", "{rows:?}");
        assert_eq!(cursor, (1, 2));
    }

    #[test]
    fn a_draft_wraps_by_word_and_the_cursor_follows_the_wrapped_word() {
        // The cursor never sits on the row a word left when it wrapped.
        let (rows, cursor) = drawn(&composer("hello wonderful"), 15);
        assert_eq!(rows[1..3], ["▎ hello", "▎ wonderful"]);
        assert_eq!(cursor, (2, 11));
    }

    #[test]
    fn a_tall_draft_scrolls_to_keep_the_cursor_visible() {
        let lines: Vec<String> = (0..20).map(|index| format!("line {index}")).collect();
        let mut c = composer(&lines.join("\n"));
        let (rows, cursor) = drawn(&c, 40);
        assert_eq!(rows.len(), 12, "capped");
        assert_eq!(rows[11], "▎ line 19");
        assert_eq!(cursor.0, 11, "typing at the end keeps the last row");
        for _ in 0..5 {
            c.move_up();
        }
        let (rows, cursor) = drawn(&c, 40);
        assert_eq!(
            rows[11], "▎ line 19",
            "moving inside the window does not scroll"
        );
        assert_eq!(cursor.0, 6);
        for _ in 0..10 {
            c.move_up();
        }
        let (rows, cursor) = drawn(&c, 40);
        assert_eq!((rows[0].as_str(), cursor.0), ("▎ line 4", 0));
    }

    #[test]
    fn the_body_height_follows_the_terminal() {
        assert_eq!(max_rows(10), MIN_ROWS);
        assert_eq!(max_rows(30), 9);
        assert_eq!(max_rows(100), 12);
    }
}
