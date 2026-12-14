//! Left session catalog list, scope tabs, and row rendering for `/sessions`.

use minicore_host_core::SessionSummary;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use crate::app::App;
use crate::app::overlay::{SessionScope, SessionScopeCounts, session_target};
use crate::ui::chrome;
use crate::ui::sheets::{self, agent_label, session_label, short_session_id};
use crate::ui::theme::Styles;
use crate::wrap;

use super::super::split;
use super::{ITEM_HEIGHT, tone_style};

pub(super) const LIST_HEADER_ROWS: u16 = 3;

pub(super) struct ListView<'a> {
    pub(super) shown: &'a [&'a SessionSummary],
    pub(super) selected: Option<usize>,
    pub(super) current_scroll: usize,
    pub(super) free_scroll: bool,
    pub(super) filter: &'a str,
    pub(super) rename_draft: Option<&'a str>,
    pub(super) counts: SessionScopeCounts,
    pub(super) now: i64,
    pub(super) scope: SessionScope,
    pub(super) empty: &'static str,
    pub(super) focused: bool,
}

pub(super) fn render_list(
    frame: &mut Frame,
    area: Rect,
    styles: Styles,
    app: &App,
    view: &ListView<'_>,
) -> (usize, Vec<(Rect, SessionScope)>) {
    let width = usize::from(area.width);
    let line = if let Some(draft) = view.rename_draft {
        const LABEL: &str = "Rename: ";
        Line::styled(
            format!(
                "{LABEL}{}▎",
                wrap::truncate(
                    &wrap::sanitize(draft),
                    width.saturating_sub(LABEL.len() + 1)
                )
            ),
            styles.accent(),
        )
    } else {
        let placeholder = if view.focused {
            "filter by title, preview, or id…"
        } else {
            "esc to search sessions…"
        };
        chrome::filter_line(view.filter, placeholder, view.focused, width, styles)
    };
    frame
        .buffer_mut()
        .set_line(area.x, area.y, &line, area.width);
    if area.height < 2 {
        return (0, Vec::new());
    }
    let tabs = draw_tabs(frame, area, styles, view);
    if area.height < LIST_HEADER_ROWS {
        return (0, tabs);
    }
    chrome::draw_rule(
        frame.buffer_mut(),
        area.x,
        area.y + 2,
        area.width,
        view.focused,
        styles,
    );
    let list = Rect {
        y: area.y + LIST_HEADER_ROWS,
        height: area.height.saturating_sub(LIST_HEADER_ROWS),
        ..area
    };
    if list.is_empty() {
        return (0, tabs);
    }
    if view.shown.is_empty() {
        frame.buffer_mut().set_line(
            list.x,
            list.y,
            &chrome::styled(view.empty, styles.dim()),
            list.width,
        );
        return (0, tabs);
    }

    let (first, slots) = split::list_window(
        view.selected.filter(|_| !view.free_scroll),
        view.shown.len(),
        usize::from(list.height),
        ITEM_HEIGHT,
        view.current_scroll,
    );
    let thumb = crate::app::scrollbar::thumb(
        usize::from(list.height),
        view.shown.len().saturating_mul(ITEM_HEIGHT),
        first.saturating_mul(ITEM_HEIGHT),
    );
    let content_w = if thumb.is_some() {
        list.width.saturating_sub(1)
    } else {
        list.width
    };
    // Draw a partially visible final item too, so every hit maps to drawn rows.
    let slots = slots.max(usize::from(list.height).div_ceil(ITEM_HEIGHT));
    for (slot, info) in view.shown.iter().skip(first).take(slots).enumerate() {
        let index = first + slot;
        let y = list.y + (slot * ITEM_HEIGHT) as u16;
        let row = Rect {
            x: list.x,
            y,
            width: content_w,
            height: (list.bottom() - y).min(ITEM_HEIGHT as u16),
        };
        let selected = view.selected == Some(index);
        let lines = list_item(
            app,
            info,
            usize::from(content_w),
            view.now,
            selected,
            styles,
        );
        for (y, line) in (row.y..row.bottom()).zip(lines) {
            frame.buffer_mut().set_line(row.x, y, &line, row.width);
        }
        if selected {
            frame.buffer_mut().set_style(row, styles.selection());
        }
    }
    if let Some(thumb) = thumb {
        chrome::draw_scrollbar(
            frame.buffer_mut(),
            list.right().saturating_sub(1),
            list.y,
            usize::from(list.height),
            thumb,
            styles,
        );
    }
    (first, tabs)
}

fn draw_tabs(
    frame: &mut Frame,
    area: Rect,
    styles: Styles,
    view: &ListView<'_>,
) -> Vec<(Rect, SessionScope)> {
    let counts = view.counts;
    let all = format!("All ({})", counts.total);
    let active = format!("Active ({})", counts.active);
    let recent = format!("Recently ({})", counts.recent);
    let [all, active, recent] = if chrome::tabs_width(&[&all, &active, &recent]) <= area.width {
        [all.as_str(), active.as_str(), recent.as_str()]
    } else {
        ["All", "Active", "Recently"]
    };
    let tabs = [
        (SessionScope::All, all),
        (SessionScope::Active, active),
        (SessionScope::Recently, recent),
    ];
    let (_, hits) = chrome::render_tabs(
        frame.buffer_mut(),
        area.x,
        area.y + 1,
        area.right(),
        &tabs,
        view.scope,
        styles,
    );
    hits
}

fn list_item(
    app: &App,
    info: &SessionSummary,
    width: usize,
    now: i64,
    selected: bool,
    styles: Styles,
) -> [Line<'static>; 2] {
    let target = session_target(info);
    let live = app.resident.find(&target);
    let state = sheets::session_state_badge(live, info);
    let recent = app.session_status(info).is_active()
        || sheets::is_recent_session(info.last_activity_at, now);
    let age = sheets::relative_age(info.last_activity_at, now);
    let age_width = wrap::width(&age);
    let rail = if selected { "▎" } else { " " };
    let rail_style = if selected {
        styles.accent()
    } else {
        Style::default()
    };
    let prefix = if info.tree_parent.is_some() {
        "↳ "
    } else {
        ""
    };
    let lead = 1 + wrap::width(prefix) + wrap::width(state.glyph);
    let title = wrap::truncate(
        &wrap::sanitize(session_label(info)),
        width.saturating_sub(lead + age_width + 1),
    );
    let padding = width.saturating_sub(lead + wrap::width(&title) + age_width);
    let title_line = Line::from(vec![
        Span::styled(rail, rail_style),
        Span::styled(prefix, styles.faint()),
        Span::styled(state.glyph, tone_style(state.glyph_tone, styles)),
        Span::styled(
            title,
            if selected {
                styles.bold()
            } else if recent {
                styles.accent()
            } else {
                styles.text()
            },
        ),
        Span::raw(" ".repeat(padding)),
        Span::styled(
            age,
            if recent {
                styles.accent()
            } else {
                styles.faint()
            },
        ),
    ]);

    let short_id = short_session_id(info.id.as_str());
    // Reserve the rail, two spaces, separator and short ID before clipping the label.
    let agent = wrap::truncate(
        &wrap::sanitize(&agent_label(app, &info.agent_id)),
        width.saturating_sub(3 + 3 + wrap::width(short_id)),
    );
    let mut meta = vec![Span::styled(rail, rail_style), Span::raw("  ")];
    if !agent.is_empty() {
        meta.push(Span::styled(format!("{agent} · "), styles.dim()));
    }
    meta.push(Span::styled(short_id.to_owned(), styles.dim()));
    [title_line, Line::from(meta)]
}
