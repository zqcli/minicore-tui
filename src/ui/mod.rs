//! Rendering from `&App`: the transcript or a full-screen view, then the
//! dock below it, where a bottom sheet takes the
//! editor's place. Only the transcript's layout cache and the rows recorded
//! for copy are written.

pub mod blocks;
pub mod chrome;
pub mod composer;
pub mod delegated;
pub mod markdown;
pub mod panel;
#[cfg(test)]
mod perf_tests;
pub mod rails;
pub mod sheets;
#[cfg(test)]
pub mod snapshots;
pub mod status;
pub mod theme;
pub mod transcript;
pub mod views;

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::Style;
use ratatui::text::Line;
use ratatui::widgets::Widget;
use unicode_width::UnicodeWidthChar;

use crate::app::{App, Overlay};

use self::theme::Styles;

pub(crate) use views::pty_panel::initial_viewport as pty_initial_viewport;

/// Draws one frame and returns the caret to `terminal::draw_frame`.
pub fn draw(frame: &mut Frame, app: &mut App) -> Option<Position> {
    // The terminal owns cursor visibility; this only says where the caret goes.
    let area = frame.area();
    app.hits.reset_frame();
    app.view.last_frame_area = Some(area);
    app.panels.auto_close_guard = false;
    app.view.view_surface = None;
    if let Some(fatal) = &app.feedback.fatal
        && !matches!(app.overlay, crate::app::Overlay::Unconfirmed { .. })
    {
        draw_fatal(frame, area, app.view.styles, fatal);
        return None;
    }
    if let Some(id) = app.focused_panel() {
        if app.panels.instances[&id].spec.slot == crate::config::extensions::PanelSlot::Modal {
            draw_agent(frame, app, area);
        }
        return views::pty_panel::draw(frame, app, id);
    }
    draw_agent(frame, app, area)
}

fn draw_agent(frame: &mut Frame, app: &mut App, area: Rect) -> Option<Position> {
    let styles = app.view.styles;
    // The transcript keeps a row and the footer its own; the rows above the
    // slot give way first. Read-only full-screen views hide the inactive
    // composer so the entire viewport above the footer belongs to the view.
    // Inline completion popups (`/` and `@`) float right above the pinned
    // composer while keeping the Activity Line visible above them.
    let is_split_conv = app.is_sidebar_visible();
    let read_only_view = app.overlay.is_view();
    let tasks_fallback = app.tasks_fallback_active();
    let editing_unconfirmed = matches!(
        app.overlay,
        Overlay::Unconfirmed {
            mode: crate::app::unconfirmed::ReviewMode::Edit(_),
            ..
        }
    );
    let footer = area.height.min(1);
    let full_above_footer = Rect {
        height: area.height.saturating_sub(footer),
        ..area
    };
    let inner = gutter(area);
    let inner_width = inner.width;
    let split_top = views::top_chrome_rows(full_above_footer.height);
    let split_body_h = full_above_footer.height.saturating_sub(split_top);
    let split_dock = is_split_conv && views::split::is_split(inner_width, split_body_h);
    // Resolve a restored or linked single-pane detail before building its key hints.
    if is_split_conv
        && !split_dock
        && let Some(tb) = app.tasks_sidebar_mut()
        && tb.detail_open
        && tb.focus == crate::app::TaskFocus::List
    {
        tb.focus = crate::app::TaskFocus::Detail;
    }
    let (dock_x, dock_width) = if split_dock {
        let list_w =
            views::split::list_column_width(inner_width).min(inner_width.saturating_sub(24));
        (
            inner.x.saturating_add(list_w + 3),
            inner_width.saturating_sub(list_w + 3),
        )
    } else {
        (inner.x, inner_width)
    };
    let room = if split_dock {
        split_body_h.saturating_sub(5)
    } else {
        area.height.saturating_sub(2)
    };
    let mut sheet = sheets::sheet(app, styles, dock_width, room).filter(|_| !read_only_view);
    if let (Overlay::AgentRebind(state), Some(sheet)) = (&mut app.overlay, &mut sheet) {
        sheet.scroll_body(&mut state.scroll, room);
    }
    let completion =
        sheets::completion_sheet(app, styles).filter(|_| !read_only_view && !tasks_fallback);
    let show_editor = sheet.is_none()
        && !matches!(app.overlay, Overlay::Tree(_))
        && (!tasks_fallback || editing_unconfirmed);
    let dock = status::dock_with_footer(
        app,
        styles,
        dock_width,
        inner_width,
        area.height,
        show_editor,
    );
    let slot = if read_only_view {
        0
    } else if let Overlay::Tree(tree) = &app.overlay {
        views::tree::sheet_height(tree, room, area.height)
    } else {
        sheet
            .as_ref()
            .map_or(dock.editor.len() as u16, panel::Sheet::height)
            .min(room)
    };
    let popup = if read_only_view {
        0
    } else {
        completion
            .as_ref()
            .map_or(0, panel::Sheet::height)
            .min(room.saturating_sub(slot))
    };
    let above = if read_only_view {
        0
    } else {
        (dock.above.len() as u16).min(room.saturating_sub(slot + popup))
    };
    let footer_area = Rect {
        y: full_above_footer.bottom(),
        height: footer,
        ..area
    };
    let (above_band, popup_band, slot_band) = if split_dock {
        let reserve = above + popup + slot;
        views::draw_with_reserve(frame, full_above_footer, app, styles, reserve);
        let dock_top = full_above_footer.bottom().saturating_sub(reserve);
        let above_band = Rect {
            x: dock_x,
            y: dock_top,
            width: dock_width,
            height: above,
        };
        let popup_band = Rect {
            x: dock_x,
            y: above_band.bottom(),
            width: dock_width,
            height: popup,
        };
        let slot_band = Rect {
            x: dock_x,
            y: popup_band.bottom(),
            width: dock_width,
            height: slot,
        };
        (above_band, popup_band, slot_band)
    } else {
        let main = Rect {
            height: area.height - above - popup - slot - footer,
            ..area
        };
        let above_area = Rect {
            y: main.bottom(),
            height: above,
            ..area
        };
        let popup_area = Rect {
            y: above_area.bottom(),
            height: popup,
            ..area
        };
        let slot_area = Rect {
            y: popup_area.bottom(),
            height: slot,
            ..area
        };
        if !views::draw_with_reserve(frame, main, app, styles, 0) {
            transcript::draw(frame, main, app, styles);
        }
        (gutter(above_area), gutter(popup_area), gutter(slot_area))
    };
    let skip = dock.above.len() - usize::from(above);
    draw_rows(frame, above_band, &dock.above[skip..]);
    if let Some(row_idx) = dock.user_queue_row
        && row_idx >= skip
    {
        let y = above_band.y + (row_idx - skip) as u16;
        if y < above_band.bottom() {
            app.hits.user_queue_hit = Rect {
                x: above_band.x,
                y,
                width: above_band.width,
                height: 1,
            };
        }
    }
    if let Some((row_idx, c0, c1)) = dock.inbox_badge_hit
        && row_idx >= skip
    {
        let y = above_band.y + (row_idx - skip) as u16;
        if y < above_band.bottom() && c1 > c0 {
            let x = above_band.x.saturating_add(c0 as u16);
            let w = ((c1 - c0) as u16).min(above_band.right().saturating_sub(x));
            app.hits.inbox_badge_hit = Rect {
                x,
                y,
                width: w,
                height: 1,
            };
        }
    }
    if let Some(popup_sheet) = completion {
        app.hits.sheet_hit = panel::render_hit(frame, popup_band, styles, &popup_sheet);
    }
    let footer_band = gutter(footer_area);
    draw_rows(frame, footer_band, std::slice::from_ref(&dock.footer));
    if let Some((c0, c1)) = dock.workspace_cols
        && !footer_band.is_empty()
        && c1 > c0
    {
        let x = footer_band.x.saturating_add(c0 as u16);
        let w = ((c1 - c0) as u16).min(footer_band.right().saturating_sub(x));
        app.hits.workspace_hit = Rect {
            x,
            y: footer_band.y,
            width: w,
            height: 1,
        };
    }
    let slot_area = slot_band;
    if let Some(sheet) = sheet {
        app.hits.sheet_hit = panel::render_hit(frame, slot_area, styles, &sheet);
        return None;
    }
    if let Overlay::Tree(tree) = &mut app.overlay {
        app.hits.sheet_hit = views::tree::render(frame, slot_area, styles, tree, &app.resident);
        return None;
    }
    draw_rows(frame, slot_area, &dock.editor);
    // The command list edits the composer; the file browser has its own filter.
    // Split conversation views focus the shared reply box when Composer is active.
    if (editing_unconfirmed
        || (!tasks_fallback && matches!(app.overlay, Overlay::None | Overlay::Palette { .. })))
        && slot_area.height > 0
    {
        app.hits.composer_max_rows = composer::max_rows(area.height);
        app.hits.composer_area = Rect {
            height: slot_area.height.min(dock.editor_rows),
            ..slot_area
        };
        let show_caret = if editing_unconfirmed {
            true
        } else if is_split_conv {
            app.active_split_focus() == Some(crate::app::TaskFocus::Composer)
                && app.active_session_can_send()
        } else {
            true
        };
        if show_caret {
            return Some(Position {
                x: (slot_area.x + dock.cursor.1).min(area.right().saturating_sub(1)),
                y: slot_area.y + dock.cursor.0.min(slot_area.height - 1),
            });
        }
    }
    None
}

/// `area` inset symmetrically by 1 column on the left and 1 column on the
/// right so dock, sheets, views and footer align with the transcript content
/// band while leaving the rightmost column to the scrollbar.
pub(super) fn gutter(area: Rect) -> Rect {
    if area.width >= 20 {
        Rect {
            x: area.x + 1,
            width: area.width - 2,
            ..area
        }
    } else {
        let inset = area.width.min(1);
        Rect {
            x: area.x + inset,
            width: area.width - inset,
            ..area
        }
    }
}

fn draw_rows(frame: &mut Frame, area: Rect, rows: &[Line<'static>]) {
    for (y, line) in (area.y..area.bottom()).zip(rows) {
        put_line(
            frame.buffer_mut(),
            Rect {
                y,
                height: 1,
                ..area
            },
            line,
        );
    }
}

/// `Line::render` for an unaligned line, minus ratatui's grapheme walk over
/// printable ASCII and lone narrow characters (the rail), which is nearly every
/// span of a frame.
pub fn put_line(buf: &mut Buffer, area: Rect, line: &Line) {
    let area = area.intersection(buf.area);
    if area.is_empty() {
        return;
    }
    if line.style != Style::default() {
        if line.spans.iter().all(|span| span.content.is_empty()) {
            return;
        }
        buf.set_style(area, line.style);
    }
    let mut x = area.x;
    for span in &line.spans {
        if one_cell_per_char(&span.content) {
            let room = usize::from(area.right() - x);
            let start = buf.index_of(x, area.y);
            let mut shown = 0;
            for (cell, ch) in buf.content[start..]
                .iter_mut()
                .zip(span.content.chars().take(room))
            {
                cell.set_char(ch).set_style(span.style);
                shown += 1;
            }
            x += shown;
        } else {
            let rest = Rect {
                x,
                width: area.right() - x,
                ..area
            };
            span.render(rest, buf);
            x = (x + span.width() as u16).min(area.right());
        }
        if x == area.right() {
            break;
        }
    }
}

/// Whether each char of `text` is a cell of its own: printable ASCII, or one
/// narrow character. Longer non-ASCII text can hold clusters wider than their chars.
fn one_cell_per_char(text: &str) -> bool {
    let mut chars = text.chars();
    match (chars.next(), chars.next()) {
        (Some(only), None) => only.width() == Some(1),
        _ => text.bytes().all(|byte| (0x20..0x7f).contains(&byte)),
    }
}

/// A token count for the UI: `950`, `12.3k`, `200k`, `1.8M`. Whole thousands and
/// millions drop the `.0` so a budget reads as `200k`, not `200.0k`.
pub fn format_tokens(value: u64) -> String {
    fn scaled(value: f64, suffix: &str) -> String {
        let text = format!("{value:.1}");
        let text = text.strip_suffix(".0").unwrap_or(&text);
        format!("{text}{suffix}")
    }
    match value {
        value if value < 1_000 => value.to_string(),
        value if value < 1_000_000 => scaled(value as f64 / 1_000.0, "k"),
        value => scaled(value as f64 / 1_000_000.0, "M"),
    }
}

fn draw_fatal(frame: &mut Frame, area: Rect, styles: Styles, fatal: &crate::app::Fatal) {
    let wrap_w = usize::from(area.width.saturating_sub(2)).max(1);
    let mut lines = vec![Line::styled("Fatal error", styles.failure()), Line::raw("")];
    lines.extend(crate::wrap::wrapped(
        &crate::wrap::sanitize(&fatal.reason),
        wrap_w,
        styles.text(),
    ));
    lines.push(Line::raw(""));
    lines.push(Line::styled(
        "Press q to quit · F8 review local input confirmations",
        styles.dim(),
    ));
    frame.render_widget(ratatui::widgets::Paragraph::new(lines), area);
}

#[cfg(test)]
mod tests {
    use ratatui::style::{Color, Modifier};
    use ratatui::text::Span;

    use super::*;

    #[test]
    fn token_counts_drop_a_trailing_zero() {
        assert_eq!(format_tokens(950), "950");
        assert_eq!(format_tokens(12_300), "12.3k");
        assert_eq!(format_tokens(200_000), "200k");
        assert_eq!(format_tokens(1_800_000), "1.8M");
    }

    #[test]
    fn put_line_paints_what_the_line_widget_paints() {
        let red = Style::default().fg(Color::Red);
        let lines = [
            Line::from(vec![Span::styled("▎", red), Span::raw("plain text")]),
            Line::from(vec![Span::raw("日本語 mixed"), Span::styled("tail", red)]),
            Line::styled("whole row", Style::default().bg(Color::Blue)),
            Line::styled("", Style::default().bg(Color::Blue)),
            Line::from(vec![
                Span::raw("ab"),
                Span::raw("xyz "),
                Span::raw("clipped"),
            ]),
            Line::from(vec![Span::raw("a日"), Span::raw("bcdef")]),
            Line::from(vec![
                Span::raw("日"),
                Span::raw("e\u{301}x"),
                Span::raw("▎│"),
            ]),
            Line::from(Span::styled(
                "bold",
                Style::default().add_modifier(Modifier::BOLD),
            )),
        ];
        for width in [4, 7, 20] {
            for line in &lines {
                let area = Rect::new(0, 0, width, 1);
                let (mut fast, mut slow) = (Buffer::empty(area), Buffer::empty(area));
                put_line(&mut fast, area, line);
                line.render(area, &mut slow);
                assert_eq!(fast, slow, "{line:?} at width {width}");
            }
        }
    }
}
pub(crate) mod agent_cards;
