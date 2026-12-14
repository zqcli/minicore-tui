use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;

use super::sheet::Sheet;
use super::types::SheetHitArea;
use crate::ui::chrome as ui_chrome;
use crate::ui::theme::Styles;

/// Draws `sheet` into `area`.
pub fn render(frame: &mut Frame, area: Rect, styles: Styles, sheet: &Sheet) {
    let _ = render_hit(frame, area, styles, sheet);
}

/// Draws `sheet` into `area` and returns its complete mouse hit geometry
/// (rows, clickable tabs, filter bar, and right-edge scrollbar).
pub fn render_hit(frame: &mut Frame, area: Rect, styles: Styles, sheet: &Sheet) -> SheetHitArea {
    if area.is_empty() {
        return SheetHitArea::default();
    }
    let layout = sheet.build_layout(styles, area.width, area.height);
    let buf = frame.buffer_mut();

    let list_y = area.y.saturating_add(layout.list_offset as u16);
    let list_end = list_y.saturating_add(layout.rendered_rows as u16);

    // 1. Render every row on the terminal's native background so sheets match
    //    the transcript seamlessly; for the selected list row, paint the
    //    highlight band across `row_cells` only (leaving the scrollbar gutter clear).
    for (idx, line) in layout.lines.iter().enumerate() {
        let y = area.y.saturating_add(idx as u16);
        if y >= area.bottom() {
            break;
        }
        let is_list_row = y >= list_y && y < list_end;
        let max_w = if is_list_row {
            layout.row_cells as u16
        } else {
            area.width
        };
        if is_list_row {
            let row_index = layout.first + usize::from(y - list_y);
            if sheet.selected == Some(row_index) {
                let band = Rect::new(area.x, y, max_w, 1);
                if styles.is_plain() {
                    buf.set_style(band, Style::new().add_modifier(Modifier::REVERSED));
                } else {
                    ui_chrome::paint_highlight_band(buf, band, styles);
                }
            }
        }
        // Paint spans without overriding the area/highlight band's background.
        let flat = Line::from(line.spans.clone());
        buf.set_line(area.x, y, &flat, max_w);
    }

    // 3. Re-render clickable toolbar tabs via `chrome::render_tabs` to record exact hit rects.
    let mut tabs_hits = Vec::new();
    let mut filter_hit = None;
    if let Some(tb_off) = layout.toolbar_offset {
        let tb_y = area.y.saturating_add(tb_off as u16);
        if tb_y < area.bottom() {
            let cells = usize::from(area.width);
            let labels: Vec<&str> = sheet.tabs.iter().map(|t| t.label.as_str()).collect();
            let tabs_w = if sheet.tabs.is_empty() {
                0
            } else {
                ui_chrome::tabs_width(&labels)
            };
            let active_id = sheet
                .tabs
                .iter()
                .find(|t| t.active)
                .map(|t| t.id)
                .unwrap_or(0);
            let items: Vec<(usize, &str)> = sheet
                .tabs
                .iter()
                .map(|t| (t.id, t.label.as_str()))
                .collect();

            match (&sheet.filter_bar, sheet.tabs.is_empty()) {
                (Some(_), true) => {
                    filter_hit = Some(Rect::new(area.x, tb_y, area.width, 1));
                }
                (Some(bar), false) => {
                    if cells >= usize::from(tabs_w) + 18 {
                        let filter_w = area.width.saturating_sub(tabs_w + 2);
                        filter_hit = Some(Rect::new(area.x, tb_y, filter_w, 1));
                        let start_x = area.right().saturating_sub(tabs_w);
                        let (_, hits) = ui_chrome::render_tabs(
                            buf,
                            start_x,
                            tb_y,
                            area.right(),
                            &items,
                            active_id,
                            styles,
                        );
                        tabs_hits = hits;
                    } else if bar.active || !bar.query.is_empty() {
                        filter_hit = Some(Rect::new(area.x, tb_y, area.width, 1));
                    } else {
                        let (_, hits) = ui_chrome::render_tabs(
                            buf,
                            area.x.saturating_add(2),
                            tb_y,
                            area.right(),
                            &items,
                            active_id,
                            styles,
                        );
                        tabs_hits = hits;
                    }
                }
                (None, false) => {
                    let (_, hits) = ui_chrome::render_tabs(
                        buf,
                        area.x.saturating_add(2),
                        tb_y,
                        area.right(),
                        &items,
                        active_id,
                        styles,
                    );
                    tabs_hits = hits;
                }
                (None, true) => {}
            }
        }
    }

    // 4. Draw tracked right-edge scrollbar whenever rows overflow the window.
    let scrollbar_hit = if let Some(thumb) = layout.thumb
        && layout.rendered_rows > 0
    {
        let sb_x = area.right().saturating_sub(1);
        ui_chrome::draw_scrollbar(buf, sb_x, list_y, layout.rendered_rows, thumb, styles);
        Some(Rect::new(sb_x, list_y, 1, layout.rendered_rows as u16))
    } else {
        None
    };

    SheetHitArea {
        area,
        list_y,
        list_rows: layout.rendered_rows,
        page_count: sheet.page_count,
        first: layout.first,
        total: sheet.len(),
        tabs: tabs_hits,
        filter: filter_hit,
        scrollbar: scrollbar_hit,
    }
}
