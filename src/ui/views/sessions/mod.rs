//! The `/sessions` catalog beside the selected session's live conversation.

mod header;
mod list;
#[cfg(test)]
mod tests;

use minicore_host_core::SessionSummary;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;

use crate::app::overlay::SessionScope;
use crate::app::{App, TaskFocus};
use crate::ui::chrome;
use crate::ui::panel::Tone;
use crate::ui::theme::Styles;

use super::{split, tasks};

pub const ITEM_HEIGHT: usize = 2;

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
    if let Some(sb) = app.sessions_sidebar_mut() {
        sb.hit
            .reset_with_header(ITEM_HEIGHT, list::LIST_HEADER_ROWS);
        sb.inbox_hit = None;
        sb.tasks_hit = None;
        sb.tab_hits.clear();
    } else {
        return;
    }

    let (
        filter,
        selected_raw,
        selected_target,
        rows,
        scope,
        focus,
        detail_open,
        rename_draft,
        current_scroll,
        free_scroll,
    ) = {
        let sb = app.sessions_sidebar().unwrap();
        (
            sb.list.filter.clone(),
            sb.list.selected,
            sb.selected_target.clone(),
            sb.rows.as_slice(),
            sb.scope,
            sb.focus,
            sb.detail_open,
            sb.renaming.as_ref().map(|(_, draft)| draft.clone()),
            sb.list.scroll,
            sb.list.free_scroll,
        )
    };
    let detail_focused = focus != TaskFocus::List;

    let catalog = app.picker_session_rows(rows);
    let now_ms = minicore_host_protocol::Timestamp::now().unix_milliseconds();
    let counts = app.count_picker_sessions(&catalog, now_ms);
    let shown = app.filter_picker_sessions(&catalog, scope, &filter, now_ms);
    let selected = app.session_sidebar_index(&shown, selected_raw, selected_target.as_ref());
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

    let top = super::top_chrome_rows(area.height);
    let panes = split::layout_panes_with_detail_bottom(
        frame,
        Rect {
            y: area.y + top,
            height: area.height.saturating_sub(top),
            ..area
        },
        tasks::list_column_width(area.width),
        rename_draft.is_none() && (detail_open || detail_focused),
        detail_focused,
        detail_bottom_reserve,
        styles,
    );

    let list = panes.list.map(|list_area| {
        let view = list::ListView {
            shown: &shown,
            selected,
            current_scroll,
            free_scroll,
            filter: &filter,
            rename_draft: rename_draft.as_deref(),
            counts,
            now: now_ms.div_euclid(1000),
            scope,
            empty,
            focused: focus == TaskFocus::List,
        };
        let (first, tabs) = list::render_list(frame, list_area, styles, app, &view);
        (list_area, first, tabs)
    });
    let detail = panes
        .detail
        .and(selected)
        .map(|idx| SessionSummary::clone(shown[idx]));
    if let Some((list_area, first, tabs)) = list
        && let Some(sb) = app.sessions_sidebar_mut()
    {
        sb.list.scroll = first;
        sb.hit.list_area = list_area;
        sb.hit.list_len = list_len;
        sb.hit.list_first = first;
        sb.tab_hits = tabs;
    }
    if let Some(detail_area) = panes.detail {
        if let Some(sb) = app.sessions_sidebar_mut() {
            sb.hit.detail_area = detail_area;
        }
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

fn tone_style(tone: Tone, styles: Styles) -> Style {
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
