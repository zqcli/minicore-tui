//! The `Ctrl+B` / `/tasks` async tasks workspace: a searchable task list beside
//! the real, interactive child conversation (`Working`/`Worked`, folding,
//! scrolling, and direct child messaging from the bottom composer), built on
//! the shared [`super::split`] two-pane engine.

mod header;
mod list;

use ratatui::Frame;
use ratatui::layout::Rect;

use crate::app::overlay::{AsyncTaskItem, TaskFocus, async_tasks_for, matching_async_tasks};
use crate::app::{App, Sidebar};
use crate::transcript::{TokenTotals, layout::Fold};
use crate::ui::chrome;
use crate::ui::theme::Styles;

use super::split;

pub use super::split::MIN_SPLIT_WIDTH;
pub(super) use header::{draw_waiting_banner, inline_inbox_spans};

/// Compact 2-row items in the left task list.
pub const ITEM_HEIGHT: usize = 2;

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
    if let Some(tb) = app.tasks_sidebar_mut() {
        tb.hit.reset_with_header(ITEM_HEIGHT, 2);
        tb.inbox_hit = None;
        tb.tasks_hit = None;
        tb.tab_hits.clear();
        tb.fallback.fallback_scrollbar = None;
    } else {
        return;
    }

    let (
        root,
        filter,
        selected_raw,
        selected_target,
        focus,
        detail_open,
        current_scroll,
        list_free_scroll,
        unavailable_target,
    ) = {
        let tb = app.tasks_sidebar().unwrap();
        (
            tb.root.clone(),
            tb.list.filter.clone(),
            tb.list.selected,
            tb.selected_target.clone(),
            tb.focus,
            tb.detail_open,
            tb.list.scroll,
            tb.list.free_scroll,
            tb.fallback.unavailable_target.clone(),
        )
    };

    let top = super::top_chrome_rows(area.height);
    let body = Rect {
        y: area.y + top,
        height: area.height.saturating_sub(top),
        ..area
    };
    let list_visible = !body.is_empty()
        && (split::is_split(body.width, body.height) || (!detail_open && focus == TaskFocus::List));

    let (
        title,
        list_rows,
        list_first,
        matched_len,
        selected,
        total,
        needs_more,
        header_line,
        dispatched_by,
        target_ref,
        preview_usage,
        preview_mode,
        needs_input_banner,
        selected_agent,
        selected_agent_short,
        selected_role,
        selected_inbox,
        fallback_lines,
    ) = {
        let all = async_tasks_for(app, &root);
        let matched = matching_async_tasks(app, &all, &filter);
        let crate::app::overlay::TaskCounts {
            needs_input,
            running,
            blocked,
            paused,
            idle,
            closed,
            ..
        } = crate::app::overlay::task_counts(app, &all);

        let mut summary = Vec::new();
        if !filter.trim().is_empty() {
            summary.push(format!("showing {}/{}", matched.len(), all.len()));
        }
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
        if idle > 0 {
            summary.push(format!("{idle} idle"));
        }
        if closed > 0 {
            summary.push(format!("{closed} closed"));
        }
        if summary.is_empty() {
            summary.push("0 tasks".to_owned());
        }
        let title = format!("Async Tasks · {}", summary.join(" · "));

        let task_names: std::collections::HashMap<String, String> = all
            .iter()
            .filter_map(|item| {
                item.task_name()
                    .map(|name| (item.session_id().to_owned(), name.to_owned()))
            })
            .collect();

        let selected = app.tasks_sidebar_index(&matched, selected_raw, selected_target.as_ref());
        let current = selected.map(|index| matched[index]);

        let list_col = list_column_width(area.width);
        let list_body_h = usize::from(body.height.saturating_sub(2));
        let (list_first, visible_slots) = if list_visible {
            let (first, slots) = if list_free_scroll {
                let slots = (list_body_h / ITEM_HEIGHT.max(1)).max(1);
                let max_first = matched.len().saturating_sub(slots);
                (current_scroll.min(max_first), slots)
            } else {
                split::list_window_scrolled(
                    selected.unwrap_or(0),
                    matched.len(),
                    list_body_h,
                    ITEM_HEIGHT,
                    current_scroll,
                )
            };
            (first, slots.max(list_body_h.div_ceil(ITEM_HEIGHT)))
        } else {
            (0, 0)
        };
        let rows = list::build_rows(app, &matched, list_first, visible_slots, styles);

        let has_more = app.resident.find(&root).is_some_and(|session| {
            session
                .history
                .as_ref()
                .is_some_and(crate::history::HistoryWindow::has_more)
        });

        let header_line = current.map(|item| header::detail_header(app, item, focus, styles));
        let dispatched_by = current.and_then(|item| item.dispatched_by(Some(&root), &task_names));
        let target_ref = current.and_then(|item| item.open_target());
        let (preview_usage, preview_mode) = match current {
            Some(AsyncTaskItem::Agent(card)) => (
                card.transcript.token_totals(),
                card.state.as_ref().map(|state| state.data.mode),
            ),
            _ => (TokenTotals::default(), None),
        };
        let needs_input_banner = current.is_some_and(|item| item.needs_input(app));
        let selected_agent = current.and_then(|item| item.agent_name(app));
        let selected_agent_short = current
            .and_then(|item| item.agent_short_id())
            .map(str::to_owned);
        let selected_role = current.and_then(|item| item.role_name(app));
        let selected_inbox = current.map_or((0, 0), |item| item.pending_inbox(app));
        let fallback_lines = current.and_then(|item| match item {
            AsyncTaskItem::StandaloneDelegated { summary, .. } => {
                Some(crate::ui::delegated::detail_lines(
                    summary,
                    styles,
                    usize::from(area.width)
                        .saturating_sub(usize::from(list_col) + 4)
                        .max(20),
                ))
            }
            AsyncTaskItem::Agent(_) => None,
        });

        (
            title,
            rows,
            list_first,
            matched.len(),
            selected,
            all.len(),
            has_more,
            header_line,
            dispatched_by,
            target_ref,
            preview_usage,
            preview_mode,
            needs_input_banner,
            selected_agent,
            selected_agent_short,
            selected_role,
            selected_inbox,
            fallback_lines,
        )
    };

    super::top_chrome(frame, area, styles, &title);

    let detail_focused = focus != TaskFocus::List;
    let panes = split::layout_panes_with_detail_bottom(
        frame,
        body,
        list_column_width(area.width),
        detail_open || detail_focused,
        detail_focused,
        detail_bottom_reserve,
        styles,
    );

    if let Some(list_area) = panes.list {
        let rendered_first = list::render_list(
            frame,
            list_area,
            styles,
            &list::ListView {
                items: &list_rows,
                first: list_first,
                matched_len,
                filter: &filter,
                selected,
                total,
                has_more: needs_more,
                focused: focus == TaskFocus::List,
            },
        );
        if let Some(tb) = app.tasks_sidebar_mut() {
            tb.list.scroll = list_first;
            tb.hit.list_area = list_area;
            tb.hit.list_first = rendered_first;
        }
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
        let message = if selected_target.is_some() {
            "Selected child is unavailable; draft kept. Select another task to continue."
        } else if !filter.trim().is_empty() {
            "No matching task selected."
        } else if needs_more {
            "No async task loaded yet. Press Esc and Home to load earlier history."
        } else {
            "No async task to inspect."
        };
        frame.buffer_mut().set_line(
            detail_area.x,
            detail_area.y,
            &chrome::styled(message, styles.dim()),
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
            needs_input_banner,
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

    if needs_input_banner && focus == TaskFocus::List {
        transcript_area = draw_waiting_banner(frame, transcript_area, styles);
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
