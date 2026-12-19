//! The `/sessions` catalog beside the selected session's live conversation.

pub(super) mod header;
#[cfg(test)]
mod tests;

use minicore_host_core::SessionSummary;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;

use crate::app::overlay::SessionScope;
use crate::app::{App, Sidebar, TaskFocus};
use crate::ui::chrome;
use crate::ui::panel::Tone;
use crate::ui::theme::Styles;

use super::{sidebar_list as list, split, tasks};

pub fn render(frame: &mut Frame, area: Rect, styles: Styles, app: &mut App) {
    render_with_reserve(frame, area, styles, app, 0);
}

pub fn render_with_reserve(
    frame: &mut Frame,
    area: Rect,
    styles: Styles,
    app: &mut App,
    detail_bottom_reserve: u16,
) {
    let Some(sidebar @ Sidebar::Sessions(_)) = &mut app.sidebar else {
        return;
    };
    let panes = sidebar_panes(frame, area, styles, sidebar, detail_bottom_reserve);
    let sb = app.sessions_sidebar().unwrap();
    let filter = sb.list.filter.as_str();
    let scope = sb.scope;
    let focus = sb.focus;

    let catalog = app.picker_session_rows(&sb.rows);
    let now_ms = minicore_host_protocol::Timestamp::now().unix_milliseconds();
    let counts = app.count_picker_sessions(&catalog, now_ms);
    let shown = app.filter_picker_sessions(&catalog, scope, filter, now_ms);
    let selected = app.session_sidebar_index(&shown, sb.list.selected, sb.selected_target.as_ref());
    let list_len = shown.len();
    let empty = if !filter.trim().is_empty() {
        "No matching sessions · ctrl+u clears filter"
    } else if scope == SessionScope::Active {
        "No active sessions"
    } else if scope == SessionScope::Recently {
        "No sessions in the last 24h"
    } else {
        "No sessions found"
    };
    let mut title = format!(
        "Sessions · {}",
        crate::ui::blocks::plural(counts.total as u64, "session")
    );
    if counts.active > 0 {
        title.push_str(&format!(" · {} active", counts.active));
    }
    if !filter.trim().is_empty() {
        title.push_str(&format!(" · showing {}/{}", shown.len(), counts.total));
    }
    let target = selected.map(|idx| crate::app::overlay::session_target(shown[idx]));
    let hints = crate::ui::status::sidebar_hints(app, selected.is_some(), target.as_ref());
    split::sidebar_chrome(frame, area, styles, &title, &hints);

    let list = panes.list.map(|list_area| {
        let view = list::ListView {
            shown: list::Rows::Sessions(&shown),
            selected,
            counts,
            now: now_ms.div_euclid(1000),
            empty,
        };
        let (first, tabs) = list::render_list(frame, list_area, styles, app, &view);
        (list_area, first, list_len, tabs)
    });
    let detail = panes
        .detail
        .and(selected)
        .map(|idx| SessionSummary::clone(shown[idx]));
    record_list(app, list);
    if let Some(detail_area) = panes.detail {
        if let Some(info) = detail {
            header::render_detail(frame, detail_area, styles, app, &info, focus);
        } else {
            frame.buffer_mut().set_line(
                detail_area.x,
                detail_area.y,
                &chrome::styled(
                    if list_len == 0 {
                        empty
                    } else {
                        "Select a session"
                    },
                    styles.dim(),
                ),
                detail_area.width,
            );
        }
    }
}

pub(super) fn tone_style(tone: Tone, styles: Styles) -> Style {
    match tone {
        Tone::Plain => styles.text(),
        Tone::Dim => styles.dim(),
        Tone::Faint => styles.faint(),
        Tone::Accent => styles.accent(),
        Tone::Success => styles.success(),
        Tone::Failure => styles.failure(),
        Tone::Warning => styles.warning(),
    }
}

/// Reset the previous frame's targets even when a narrow pane disappears.
pub(super) fn sidebar_panes(
    frame: &mut Frame,
    area: Rect,
    styles: Styles,
    sidebar: &mut Sidebar,
    reserve: u16,
) -> split::SplitRegions {
    sidebar
        .hit
        .reset_with_header(list::ITEM_HEIGHT, list::LIST_HEADER_ROWS);
    sidebar.inbox_hit = None;
    sidebar.tasks_hit = None;
    sidebar.tab_hits.clear();
    let top = super::top_chrome_rows(area.height);
    let detail_focused = sidebar.focus != TaskFocus::List;
    let renaming = matches!(sidebar, Sidebar::Sessions(sb) if sb.renaming.is_some());
    let panes = split::layout_panes_with_detail_bottom(
        frame,
        Rect {
            y: area.y + top,
            height: area.height.saturating_sub(top),
            ..area
        },
        tasks::list_column_width(area.width),
        !renaming && (sidebar.detail_open || detail_focused),
        detail_focused,
        reserve,
        styles,
    );
    sidebar.hit.detail_area = panes.detail.unwrap_or_default();
    panes
}

type ListHits = (Rect, usize, usize, Vec<(Rect, SessionScope)>);

pub(super) fn record_list(app: &mut App, list: Option<ListHits>) {
    if let Some((area, first, len, tabs)) = list
        && let Some(sb) = &mut app.sidebar
    {
        sb.list.scroll = first;
        sb.hit.list_area = area;
        sb.hit.list_len = len;
        sb.hit.list_first = first;
        sb.tab_hits = tabs;
    }
}
