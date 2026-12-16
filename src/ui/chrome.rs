//! Shared UI chrome primitives reused across bottom sheets, inline popups,
//! split workspaces (`Ctrl+B`, `/diff`) and scrollable single-pane views.

use std::sync::Arc;

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_segmentation::UnicodeSegmentation;

use crate::app::{FeedbackState, NoticeLevel, scrollbar, selection};
use crate::ui::panel::truncate;
use crate::ui::theme::Styles;
use crate::wrap;

/// One row in one style. The style sits on the span, which is what `set_line` paints.
pub fn styled(text: &str, style: Style) -> Line<'static> {
    Line::from(Span::styled(text.to_owned(), style))
}

/// Unified uppercase section header shared across full-screen views (`/usage`,
/// `/session`, `/context`, `/remote`, `F1` Help).
pub fn section_header(title: &str, styles: Styles) -> Line<'static> {
    Line::from(Span::styled(
        title.to_uppercase(),
        styles.meta().add_modifier(Modifier::BOLD),
    ))
}

/// One footer slot on every surface. Keep the route to full error details
/// visible even when a long message is clipped.
pub fn feedback_badge(
    feedback: &FeedbackState,
    width: usize,
    styles: Styles,
) -> Option<Vec<Span<'static>>> {
    let (prefix, text, style, suffix) = if let Some((flash, _)) = &feedback.flash {
        (
            "✓ ",
            flash.as_str(),
            styles.success().add_modifier(Modifier::BOLD),
            "",
        )
    } else {
        let notice = feedback.notices.back()?;
        let text = notice.text.as_str();
        match notice.level {
            NoticeLevel::Error => (
                "✗ ",
                crate::fault::strip_target_header(text),
                styles.failure(),
                " · /error",
            ),
            NoticeLevel::Usage => ("⚠ ", text, styles.warning(), ""),
            NoticeLevel::Info => ("", text, styles.dim(), ""),
        }
    };
    let clean = wrap::sanitize(&text.replace('\n', " ")).into_owned();
    let room = width.saturating_sub(wrap::width(suffix));
    let mut spans = vec![Span::styled(
        wrap::truncate(&format!("{prefix}{clean}"), room),
        style,
    )];
    if !suffix.is_empty() {
        spans.push(Span::styled(wrap::truncate(suffix, width), styles.dim()));
    }
    Some(spans)
}

/// Key hints: scannable bold-dim key, quiet faint verb, two spaces between pairs.
pub fn key_hints(hints: &[(&str, &str)], styles: Styles) -> Vec<Span<'static>> {
    let key_style = styles.dim().add_modifier(Modifier::BOLD);
    let mut spans = Vec::with_capacity(hints.len() * 3);
    for (index, (key, action)) in hints.iter().enumerate() {
        if index > 0 {
            spans.push(Span::raw("  "));
        }
        spans.push(Span::styled((*key).to_owned(), key_style));
        if !action.is_empty() {
            spans.push(Span::styled(format!(" {action}"), styles.faint()));
        }
    }
    spans
}

/// Unified input/filter prompt (`prefix` + `query▌` or faint placeholder).
pub fn prompt_line(
    prefix: &str,
    query: &str,
    placeholder: &str,
    focused: bool,
    width: usize,
    styles: Styles,
) -> Line<'static> {
    let lead_style = if focused {
        styles.accent()
    } else {
        styles.meta()
    };
    let lead_w = wrap::width(prefix);
    if query.is_empty() {
        Line::from(vec![
            Span::styled(prefix.to_owned(), lead_style),
            Span::styled(
                truncate(placeholder, width.saturating_sub(lead_w)),
                styles.faint(),
            ),
        ])
    } else {
        let mut spans = vec![
            Span::styled(prefix.to_owned(), lead_style),
            Span::styled(
                truncate(query, width.saturating_sub(lead_w + usize::from(focused))),
                styles.text(),
            ),
        ];
        if focused {
            spans.push(Span::styled("▌", styles.accent()));
        }
        Line::from(spans)
    }
}

/// Unified `/ query▌` filter prompt for split workspaces.
pub fn filter_line(
    query: &str,
    placeholder: &str,
    focused: bool,
    width: usize,
    styles: Styles,
) -> Line<'static> {
    prompt_line("/ ", query, placeholder, focused, width, styles)
}

/// Full-width horizontal divider rule, accented when its owning pane has focus.
pub fn draw_rule(buf: &mut Buffer, x: u16, y: u16, width: u16, focused: bool, styles: Styles) {
    if width == 0 {
        return;
    }
    let rule = "─".repeat(usize::from(width));
    let style = if focused {
        styles.accent()
    } else {
        styles.card_rail()
    };
    buf.set_line(x, y, &styled(&rule, style), width);
}

/// Draws a two-row filter header (prompt + rule) at the top of `area`
/// and returns the remaining body rect below it.
pub fn draw_filter_header(
    frame: &mut Frame,
    area: Rect,
    line: Line<'_>,
    focused: bool,
    styles: Styles,
) -> Rect {
    if area.height == 0 || area.width == 0 {
        return Rect::default();
    }
    let buf = frame.buffer_mut();
    buf.set_line(area.x, area.y, &line, area.width);
    if area.height == 1 {
        return Rect::default();
    }
    draw_rule(buf, area.x, area.y + 1, area.width, focused, styles);
    Rect {
        x: area.x,
        y: area.y + 2,
        width: area.width,
        height: area.height.saturating_sub(2),
    }
}

/// Paints the full-width selection surface behind a highlighted list row.
pub fn paint_highlight_band(buf: &mut Buffer, area: Rect, styles: Styles) {
    if !area.is_empty() {
        buf.set_style(area, styles.highlight());
    }
}

/// Paints the unified right-edge tracked scrollbar (`┃` thumb over `│` track).
pub fn draw_scrollbar(
    buf: &mut Buffer,
    x: u16,
    y: u16,
    height: usize,
    (thumb_start, thumb_len): (usize, usize),
    styles: Styles,
) {
    if x >= buf.area.right() {
        return;
    }
    for row in 0..height {
        let (glyph, style) = if (thumb_start..thumb_start + thumb_len).contains(&row) {
            ("┃", styles.dim())
        } else {
            ("│", styles.faint())
        };
        buf.set_string(x, y + row as u16, glyph, style);
    }
}

/// Cell width of a tab strip rendered by [`render_tabs`] (`[Active]` / ` Inactive `).
pub fn tabs_width(labels: &[&str]) -> u16 {
    labels
        .iter()
        .map(|label| (wrap::width(label) + 2) as u16)
        .sum()
}

/// Renders a unified clickable `[Active]` / ` Inactive ` tab strip starting at
/// `(x, y)` up to `max_x`. Returns `(next_x, hit_rects)`.
pub fn render_tabs<T: Copy + Eq>(
    buf: &mut Buffer,
    mut x: u16,
    y: u16,
    max_x: u16,
    items: &[(T, &str)],
    active: T,
    styles: Styles,
) -> (u16, Vec<(Rect, T)>) {
    let mut hits = Vec::with_capacity(items.len());
    for &(value, label) in items {
        let text = if value == active {
            format!("[{label}]")
        } else {
            format!(" {label} ")
        };
        let w = (wrap::width(&text) as u16).min(max_x.saturating_sub(x));
        if w == 0 {
            break;
        }
        let style = if value == active {
            styles.accent().add_modifier(Modifier::BOLD)
        } else {
            styles.dim()
        };
        buf.set_line(x, y, &styled(&text, style), w);
        hits.push((Rect::new(x, y, w, 1), value));
        x += w;
    }
    (x, hits)
}

/// Reverses cells `[from, to)` of one row, splitting spans at cell boundaries;
/// a wide character is highlighted whole when any of its cells is covered.
pub fn highlight_line(line: &Line<'static>, from: u16, to: u16) -> Line<'static> {
    let reversed = |style: Style| style.add_modifier(Modifier::REVERSED);
    let mut spans = Vec::with_capacity(line.spans.len() + 2);
    let mut column = 0u16;
    for span in &line.spans {
        let mut run = String::new();
        let mut run_selected: Option<bool> = None;
        for grapheme in span.content.graphemes(true) {
            let cells = (wrap::width(grapheme) as u16).max(1);
            let selected = column + cells > from && column < to;
            if let Some(picked) = run_selected.filter(|current| *current != selected) {
                spans.push(Span::styled(
                    std::mem::take(&mut run),
                    if picked {
                        reversed(span.style)
                    } else {
                        span.style
                    },
                ));
            }
            run_selected = Some(selected);
            run.push_str(grapheme);
            column += cells;
        }
        if let Some(selected) = run_selected {
            let style = if selected {
                reversed(span.style)
            } else {
                span.style
            };
            spans.push(Span::styled(run, style));
        }
    }
    Line {
        spans,
        style: line.style,
        alignment: line.alignment,
    }
}

/// Styled content and a matching immutable snapshot for offscreen copy.
#[derive(Debug, Default)]
pub(crate) struct LaidOutLines {
    pub lines: Vec<Line<'static>>,
    copy_text: Arc<[String]>,
}

impl LaidOutLines {
    pub fn new(lines: Vec<Line<'static>>) -> Self {
        let copy_text = lines.iter().map(ToString::to_string).collect();
        Self { lines, copy_text }
    }

    pub fn replace(&mut self, row: usize, line: Line<'static>) {
        Arc::make_mut(&mut self.copy_text)[row] = line.to_string();
        self.lines[row] = line;
    }
}

impl<'a> From<&'a LaidOutLines> for ScrollLines<'a> {
    fn from(body: &'a LaidOutLines) -> Self {
        Self {
            styled: &body.lines,
            copy_text: Some(&body.copy_text),
        }
    }
}

impl<'a> From<&'a Vec<Line<'static>>> for ScrollLines<'a> {
    fn from(lines: &'a Vec<Line<'static>>) -> Self {
        lines.as_slice().into()
    }
}

/// The visible styled rows and, for cached layouts, their shared copy text.
pub struct ScrollLines<'a> {
    pub styled: &'a [Line<'static>],
    pub copy_text: Option<&'a Arc<[String]>>,
}

impl<'a> From<&'a [Line<'static>]> for ScrollLines<'a> {
    fn from(styled: &'a [Line<'static>]) -> Self {
        Self {
            styled,
            copy_text: None,
        }
    }
}

/// Renders scrollable `lines` with optional logical-row selection highlight and
/// returns `(clamped_scroll, ViewSurface)` for mouse selection and edge auto-scroll.
pub fn render_scrollable_lines_selected(
    frame: &mut Frame,
    area: Rect,
    lines: ScrollLines<'_>,
    scroll: usize,
    show_scrollbar: bool,
    selection: Option<selection::Drag>,
    styles: Styles,
) -> (usize, selection::ViewSurface) {
    if area.is_empty() {
        return (0, selection::ViewSurface::default());
    }
    let ScrollLines {
        styled: lines,
        copy_text,
    } = lines;
    let visible = usize::from(area.height);
    let start = scroll.min(lines.len().saturating_sub(visible));
    let thumb = scrollbar::thumb(visible, lines.len(), start);
    let content_width = if thumb.is_some() {
        area.width.saturating_sub(2).max(1)
    } else {
        area.width
    };
    let buf = frame.buffer_mut();
    for (offset, line) in lines.iter().skip(start).take(visible).enumerate() {
        let doc_row = start + offset;
        if let Some(drag) = selection
            && let Some(span) = selection::row_span(doc_row, drag, content_width, 0..content_width)
        {
            let marked = highlight_line(line, span.start, span.end);
            buf.set_line(area.x, area.y + offset as u16, &marked, content_width);
        } else {
            buf.set_line(area.x, area.y + offset as u16, line, content_width);
        }
    }
    if show_scrollbar && let Some(thumb) = thumb {
        draw_scrollbar(
            buf,
            area.right().saturating_sub(1),
            area.y,
            visible,
            thumb,
            styles,
        );
    }
    let surface = selection::ViewSurface {
        area: Rect::new(area.x, area.y, content_width, area.height),
        scroll: start,
        total_rows: lines.len(),
        lines: copy_text
            .cloned()
            .unwrap_or_else(|| lines.iter().map(ToString::to_string).collect()),
    };
    (start, surface)
}

/// Renders aligned `label  value` rows with clean hanging-indent wrapping.
pub fn kv_lines(
    rows: &[(&str, String, Option<Style>)],
    styles: Styles,
    width: usize,
) -> Vec<Line<'static>> {
    let widest = rows
        .iter()
        .map(|(label, _, _)| wrap::width(label))
        .max()
        .unwrap_or(0);
    let col = (widest + 2).clamp(10, 22);
    let mut out = Vec::with_capacity(rows.len());
    for (label, value, value_style) in rows {
        let style = value_style.unwrap_or_else(|| styles.text());
        let clean = wrap::sanitize(value);
        if width >= col + 16 {
            let room = width - col;
            let mut wrapped = wrap::wrap(&clean, room).into_iter();
            let first = wrapped.next().unwrap_or_default();
            let pad = " ".repeat(col.saturating_sub(wrap::width(label)));
            out.push(Line::from(vec![
                Span::styled((*label).to_owned(), styles.dim()),
                Span::raw(pad),
                Span::styled(first, style),
            ]));
            for cont in wrapped {
                out.push(Line::from(vec![
                    Span::raw(" ".repeat(col)),
                    Span::styled(cont, style),
                ]));
            }
        } else {
            out.push(Line::from(Span::styled((*label).to_owned(), styles.dim())));
            for row in wrap::wrap(&clean, width.saturating_sub(2).max(1)) {
                out.push(Line::from(Span::styled(format!("  {row}"), style)));
            }
        }
    }
    out
}
