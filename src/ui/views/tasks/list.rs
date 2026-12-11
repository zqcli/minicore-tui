//! Left task-list projection and rendering for the `/tasks` workspace.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use crate::app::App;
use crate::app::overlay::AsyncTaskItem;
use crate::ui::chrome;
use crate::ui::panel::truncate;
use crate::ui::theme::Styles;
use crate::wrap;

use super::ITEM_HEIGHT;

pub(super) struct ListRow {
    glyph: &'static str,
    glyph_style: Style,
    title: String,
    elapsed: String,
    subtitle: String,
    needs_input: bool,
    is_failed: bool,
    is_paused: bool,
    is_compacting: bool,
    is_idle: bool,
    is_closed: bool,
}

pub(super) struct ListView<'a> {
    pub(super) items: &'a [ListRow],
    pub(super) first: usize,
    pub(super) matched_len: usize,
    pub(super) filter: &'a str,
    pub(super) selected: Option<usize>,
    pub(super) total: usize,
    pub(super) has_more: bool,
    pub(super) focused: bool,
}

pub(super) fn build_rows(
    app: &App,
    matched: &[&AsyncTaskItem<'_>],
    first: usize,
    visible_slots: usize,
    styles: Styles,
) -> Vec<ListRow> {
    matched
        .iter()
        .skip(first)
        .take(visible_slots)
        .map(|item| {
            let (glyph, glyph_style) = item.glyph(app, styles);
            let elapsed = if item.is_running(app)
                && !item.is_paused(app)
                && let Some((target, false)) = item.open_target()
                && let Some(session) = app.resident.find(&target)
                && let Some(live) = &session.live
            {
                crate::ui::status::minutes(live.started.elapsed())
            } else {
                String::new()
            };
            let agent_hint = item
                .agent_name(app)
                .or_else(|| item.role_name(app))
                .unwrap_or_default();
            let status_text = item.status_line(app);
            let subtitle = if agent_hint.is_empty() {
                status_text
            } else if status_text.is_empty() {
                agent_hint
            } else {
                format!("{agent_hint} · {status_text}")
            };
            ListRow {
                glyph,
                glyph_style,
                title: item.title(),
                elapsed,
                subtitle,
                needs_input: item.needs_input(app),
                is_failed: item.is_failed(app),
                is_paused: item.is_paused(app),
                is_compacting: item.is_compacting(app),
                is_idle: item.is_idle(app),
                is_closed: item.is_closed(app),
            }
        })
        .collect()
}

pub(super) fn render_list(
    frame: &mut Frame,
    area: Rect,
    styles: Styles,
    list: &ListView<'_>,
) -> usize {
    let ListView {
        items,
        first,
        matched_len,
        filter,
        selected,
        total,
        has_more,
        focused,
    } = *list;
    let placeholder = if focused {
        "filter by member, agent, role…"
    } else {
        "esc to search tasks…"
    };
    let list_body = chrome::draw_filter_header(frame, area, filter, placeholder, focused, styles);
    if list_body.is_empty() {
        return 0;
    }
    let buf = frame.buffer_mut();
    if items.is_empty() {
        let message = if total == 0 {
            if has_more {
                "No async tasks loaded · Home loads earlier history"
            } else {
                "No async tasks in this conversation"
            }
        } else {
            "No matching tasks · ctrl+u clears filter"
        };
        buf.set_line(
            list_body.x,
            list_body.y,
            &chrome::styled(
                &truncate(message, usize::from(list_body.width)),
                styles.dim(),
            ),
            list_body.width,
        );
        return 0;
    }

    let thumb = crate::app::scrollbar::thumb(
        usize::from(list_body.height),
        matched_len.saturating_mul(ITEM_HEIGHT),
        first.saturating_mul(ITEM_HEIGHT),
    );
    let content_w = if thumb.is_some() {
        list_body.width.saturating_sub(1)
    } else {
        list_body.width
    };
    let width = usize::from(content_w);

    for (slot, item) in items.iter().enumerate() {
        let idx = first + slot;
        let y = list_body.y + (slot * ITEM_HEIGHT) as u16;
        if y >= list_body.bottom() {
            break;
        }
        let is_selected = Some(idx) == selected;
        let row_h = (list_body.bottom() - y).min(ITEM_HEIGHT as u16);
        if is_selected {
            chrome::paint_highlight_band(
                buf,
                Rect {
                    x: list_body.x,
                    y,
                    width: content_w,
                    height: row_h,
                },
                styles,
            );
        }
        let prefix = if is_selected { "▎" } else { " " };
        let prefix_style = if is_selected {
            styles.accent()
        } else {
            Style::default()
        };
        let title_style = if is_selected {
            styles.bold()
        } else {
            styles.text()
        };
        let elapsed_style = if is_selected {
            styles.text()
        } else {
            styles.faint()
        };
        let elapsed_width = wrap::width(&item.elapsed);
        let right_reserve = if elapsed_width > 0 {
            elapsed_width + 1
        } else {
            0
        };
        // Row 1: `▎ ● <task/member title>   <elapsed>`
        let leading = 1 + 1 + wrap::width(item.glyph) + 1;
        let title_room = width.saturating_sub(leading + right_reserve).max(4);
        let title = truncate(&item.title, title_room);
        let used = leading + wrap::width(&title);
        let mut line1_spans = vec![
            Span::styled(prefix, prefix_style),
            Span::raw(" "),
            Span::styled(item.glyph, item.glyph_style),
            Span::raw(" "),
            Span::styled(title, title_style),
        ];
        if elapsed_width > 0 {
            let pad = width.saturating_sub(used + elapsed_width).max(1);
            line1_spans.push(Span::raw(" ".repeat(pad)));
            line1_spans.push(Span::styled(item.elapsed.clone(), elapsed_style));
        }
        buf.set_line(list_body.x, y, &Line::from(line1_spans), content_w);

        // Row 2: `▎   <agent · live status · rounds>`
        if y + 1 < list_body.bottom() {
            let status_style = if item.needs_input || item.is_paused {
                styles.warning()
            } else if item.is_failed {
                styles.failure()
            } else if item.is_compacting {
                styles.accent()
            } else if item.is_closed {
                styles.faint()
            } else if item.is_idle {
                if is_selected {
                    styles.meta()
                } else {
                    styles.dim()
                }
            } else if is_selected {
                styles.text()
            } else {
                styles.accent()
            };
            let subtitle = truncate(&item.subtitle, width.saturating_sub(4));
            let line2 = Line::from(vec![
                Span::styled(prefix, prefix_style),
                Span::raw("   "),
                Span::styled(subtitle, status_style),
            ]);
            buf.set_line(list_body.x, y + 1, &line2, content_w);
        }
    }
    if let Some(thumb) = thumb {
        chrome::draw_scrollbar(
            buf,
            list_body.right().saturating_sub(1),
            list_body.y,
            usize::from(list_body.height),
            thumb,
            styles,
        );
    }
    first
}
