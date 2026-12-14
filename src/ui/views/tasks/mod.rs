//! The `Ctrl+B` / `/tasks` async tasks workspace: a searchable task list beside
//! the real, interactive child conversation (`Working`/`Worked`, folding,
//! scrolling, and direct child messaging from the bottom composer), built on
//! the shared [`super::split`] two-pane engine.

mod header;

use ratatui::Frame;
use ratatui::layout::Rect;

use crate::app::overlay::{AsyncTaskItem, SessionScope, TaskFocus};
use crate::app::{App, Sidebar};
use crate::transcript::{TokenTotals, layout::Fold};
use crate::ui::chrome;
use crate::ui::theme::Styles;

use super::{sidebar_list as list, split};

pub use super::split::MIN_SPLIT_WIDTH;
pub(super) use header::inline_inbox_spans;

/// Width in cells of the left list column in wide split views (`/sessions`, `/tasks`).
pub(crate) fn list_column_width(viewport_width: u16) -> u16 {
    ((u32::from(viewport_width) * 24) / 100).clamp(28, 36) as u16
}

/// Renders the `Ctrl+B` Async Tasks workspace directly from `&mut App` so its
/// right pane updates the incremental child transcript cache and hit geometry.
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
    let top = super::top_chrome_rows(area.height);
    let body = Rect {
        y: area.y + top,
        height: area.height.saturating_sub(top),
        ..area
    };
    if let Some(tb) = app.tasks_sidebar_mut() {
        tb.hit
            .reset_with_header(list::ITEM_HEIGHT, list::LIST_HEADER_ROWS);
        tb.inbox_hit = None;
        tb.tasks_hit = None;
        tb.tab_hits.clear();
        tb.fallback.fallback_scrollbar = None;
    } else {
        return;
    }

    let tb = app.tasks_sidebar().unwrap();
    let root = tb.root.clone();
    let focus = tb.focus;
    let filter = tb.list.filter.as_str();
    let unavailable_target = tb.fallback.unavailable_target.clone();

    let list_col = list_column_width(area.width);
    let detail_focused = focus != TaskFocus::List;
    let panes = split::layout_panes_with_detail_bottom(
        frame,
        body,
        list_col,
        tb.detail_open || detail_focused,
        detail_focused,
        detail_bottom_reserve,
        styles,
    );
    let detail_area = panes.detail.filter(|area| !area.is_empty());

    let (
        list,
        empty,
        header_line,
        dispatched_by,
        target_ref,
        preview_usage,
        preview_mode,
        selected_agent,
        selected_agent_short,
        selected_role,
        selected_inbox,
        fallback_lines,
    ) = {
        let now_ms = minicore_host_protocol::Timestamp::now().unix_milliseconds();
        let all = app.task_sidebar_rows();
        let matched = app.filter_picker_tasks(&all, tb.scope, filter, now_ms);
        let crate::app::overlay::TaskCounts {
            needs_input,
            running,
            blocked,
            paused,
            failed,
            idle,
            closed,
        } = crate::app::overlay::task_counts(app, &all);

        let mut summary = Vec::new();
        if needs_input > 0 {
            summary.push(format!("{needs_input} needs input"));
        }
        if running > 0 {
            summary.push(format!("{running} running"));
        }
        if blocked > 0 {
            summary.push(format!("{blocked} blocked"));
        }
        if paused > 0 {
            summary.push(format!("{paused} paused"));
        }
        if failed > 0 {
            summary.push(format!("{failed} failed"));
        }
        if idle > 0 {
            summary.push(format!("{idle} idle"));
        }
        if closed > 0 {
            summary.push(format!("{closed} closed"));
        }
        if summary.is_empty() {
            summary.push("0 tasks".to_owned());
        }
        if !filter.trim().is_empty() {
            summary.push(format!("showing {}/{}", matched.len(), all.len()));
        }
        let title = format!("Async Tasks · {}", summary.join(" · "));

        let selected =
            app.tasks_sidebar_index(&matched, tb.list.selected, tb.selected_target.as_ref());
        let item = selected.map(|index| matched[index]);
        let target = item.and_then(|item| item.live_target(unavailable_target.as_ref()));
        let hints = crate::ui::status::sidebar_hints(app, item.is_some(), target);
        split::sidebar_chrome(frame, area, styles, &title, &hints);
        let current = detail_area.and(item);

        let empty = if !matched.is_empty() {
            "Selected child is unavailable; draft kept. Select another task to continue."
        } else if !filter.trim().is_empty() {
            "No matching tasks · ctrl+u clears filter"
        } else if tb.scope == SessionScope::Active {
            "No active tasks"
        } else if tb.scope == SessionScope::Recently {
            "No tasks in the last 24h"
        } else if app
            .resident
            .find(&root)
            .and_then(|session| session.history.as_ref())
            .is_some_and(crate::history::HistoryWindow::has_more)
        {
            "No async tasks loaded · Home loads earlier history"
        } else {
            "No async tasks in this conversation"
        };
        let list = panes.list.map(|area| {
            let view = list::ListView {
                shown: list::Rows::Tasks(&matched),
                selected,
                counts: app.count_picker_tasks(&all, now_ms),
                now: now_ms.div_euclid(1000),
                empty,
            };
            let (first, tabs) = list::render_list(frame, area, styles, app, &view);
            (area, first, matched.len(), tabs)
        });

        let header_line = current.map(|item| header::detail_header(app, item, focus, styles));
        let dispatched_by = current.and_then(|item| item.dispatched_by(&root, &all));
        let target_ref = current.and_then(|item| item.open_target());
        let (preview_usage, preview_mode) = match current {
            Some(AsyncTaskItem::Agent(card)) => (
                card.transcript.token_totals(),
                card.state.as_ref().map(|state| state.data.mode),
            ),
            _ => (TokenTotals::default(), None),
        };
        let selected_agent = current.and_then(|item| item.agent_name(app));
        let selected_agent_short = current
            .and_then(|item| item.agent_short_id())
            .map(str::to_owned);
        let selected_role = current.and_then(|item| item.role_name(app));
        let selected_inbox = current.map_or((0, 0), |item| item.pending_inbox(app));
        let fallback_lines = current.and_then(|item| match item {
            // A standalone preview has at least the title and divider above its body.
            AsyncTaskItem::StandaloneDelegated { summary, .. }
                if detail_area.is_some_and(|area| area.height > 2) =>
            {
                Some(crate::ui::delegated::detail_lines(
                    summary,
                    styles,
                    usize::from(area.width)
                        .saturating_sub(usize::from(list_col) + 4)
                        .max(20),
                ))
            }
            _ => None,
        });

        (
            list,
            empty,
            header_line,
            dispatched_by,
            target_ref,
            preview_usage,
            preview_mode,
            selected_agent,
            selected_agent_short,
            selected_role,
            selected_inbox,
            fallback_lines,
        )
    };

    if let Some((area, first, len, tabs)) = list
        && let Some(tb) = app.tasks_sidebar_mut()
    {
        tb.list.scroll = first;
        tb.hit.list_area = area;
        tb.hit.list_len = len;
        tb.hit.list_first = first;
        tb.tab_hits = tabs;
    }

    let Some(detail_area) = panes.detail else {
        return;
    };
    if let Some(tb) = app.tasks_sidebar_mut() {
        tb.hit.detail_area = detail_area;
    }
    if detail_area.is_empty() {
        return;
    }

    let Some(header) = header_line else {
        frame.buffer_mut().set_line(
            detail_area.x,
            detail_area.y,
            &chrome::styled(empty, styles.dim()),
            detail_area.width,
        );
        return;
    };

    let target = target_ref.as_ref().and_then(|(target, unavailable)| {
        (!unavailable && unavailable_target.as_ref() != Some(target)).then_some(target)
    });
    let (mut transcript_area, inbox_hit) = header::render_detail_header(
        frame,
        detail_area,
        styles,
        app,
        &header::DetailHeader {
            header: &header,
            target,
            dispatched_by: dispatched_by.as_deref(),
            preview_usage,
            preview_mode,
            selected_agent: selected_agent.as_deref(),
            selected_agent_short: selected_agent_short.as_deref(),
            selected_role: selected_role.as_deref(),
            selected_inbox,
            detail_focused,
        },
    );
    if let Some(hit) = inbox_hit
        && let Some(tb) = app.tasks_sidebar_mut()
    {
        tb.inbox_hit = Some(hit);
    }
    if transcript_area.is_empty() {
        return;
    }

    if let Some(target) = target
        && app
            .resident
            .current()
            .is_some_and(|session| session.address() == *target)
    {
        crate::ui::transcript::draw_in_pane(
            frame,
            transcript_area,
            app,
            styles,
            "Waiting for child output…",
        );
        return;
    }

    // Fallback while background open settles (~5ms) or for released/evicted tasks.
    if let Some((target, _)) = &target_ref {
        let grabbing = app
            .tasks_sidebar()
            .is_some_and(|tb| tb.fallback.scrollbar_grab.is_some());
        let scrollbar = app.scrollbar_glyph(grabbing);
        let show_scrollbar = app.scrollbar_shown();
        let fold = Fold {
            expanded: app.view.tools_expanded,
            groups_expanded: app.view.groups_expanded,
            show_reasoning: app.view.show_reasoning,
        };
        let elapsed = app.feedback.started.elapsed();
        if let Some(card) =
            crate::app::overlay::task_card_for(&app.resident, &app.agent_cards, &root, target)
        {
            if !card.transcript.blocks().is_empty() {
                if card.truncated && transcript_area.height > 1 {
                    frame.buffer_mut().set_line(
                        transcript_area.x,
                        transcript_area.y,
                        &chrome::styled(
                            "↑ Earlier steps omitted (temporary task history unavailable)",
                            styles.meta(),
                        ),
                        transcript_area.width,
                    );
                    transcript_area = Rect {
                        y: transcript_area.y + 1,
                        height: transcript_area.height.saturating_sub(1),
                        ..transcript_area
                    };
                }
                if let Some(Sidebar::Tasks(tb)) = &mut app.sidebar {
                    crate::ui::transcript::Pane {
                        transcript: &card.transcript,
                        layout: &mut tb.fallback.layout,
                        scroll: &mut tb.fallback.scroll,
                        selection: &mut app.view.selection,
                        held: tb.fallback.held,
                        fold,
                        elapsed,
                    }
                    .draw_embedded(frame, transcript_area, styles, scrollbar);
                }
                return;
            }
            let lines = crate::ui::agent_cards::detail_lines(
                card,
                styles,
                usize::from(transcript_area.width),
            );
            let fallback_scroll = app
                .tasks_sidebar()
                .map_or(0, |tb| tb.fallback.fallback_scroll);
            let (clamped, surface) = chrome::render_scrollable_lines_selected(
                frame,
                transcript_area,
                lines.as_slice().into(),
                fallback_scroll,
                show_scrollbar,
                app.view.selection,
                styles,
            );
            if let Some(tb) = app.tasks_sidebar_mut() {
                tb.fallback.fallback_scrollbar = Some((transcript_area, lines.len()));
                tb.fallback.fallback_scroll = clamped;
            }
            app.view.view_surface = Some(surface);
            return;
        }
    }

    if let Some(lines) = fallback_lines {
        let show_scrollbar = app.scrollbar_shown();
        let fallback_scroll = app
            .tasks_sidebar()
            .map_or(0, |tb| tb.fallback.fallback_scroll);
        let (clamped, surface) = chrome::render_scrollable_lines_selected(
            frame,
            transcript_area,
            lines.as_slice().into(),
            fallback_scroll,
            show_scrollbar,
            app.view.selection,
            styles,
        );
        if let Some(tb) = app.tasks_sidebar_mut() {
            tb.fallback.fallback_scrollbar = Some((transcript_area, lines.len()));
            tb.fallback.fallback_scroll = clamped;
        }
        app.view.view_surface = Some(surface);
    }
}
