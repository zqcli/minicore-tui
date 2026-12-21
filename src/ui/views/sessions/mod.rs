//! The `/sessions` catalog beside the selected session's live conversation.

#[cfg(test)]
mod tests;

use std::path::Path;

use minicore_host_core::SessionSummary;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};

use crate::app::overlay::{SessionScope, session_target};
use crate::app::{App, Sidebar, TaskFocus};
use crate::ui::chrome;
use crate::ui::panel::elide_path_left;
use crate::ui::sheets::{self, agent_label, session_display_label, short_session_id};
use crate::ui::theme::Styles;
use crate::ui::transcript;
use crate::usage::ContextUsage;
use crate::wrap;

use super::{sidebar_list as list, split};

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
    let panes = list::sidebar_panes(frame, area, styles, sidebar, detail_bottom_reserve);
    let sb = app.sessions_sidebar().unwrap();
    let filter = sb.list.filter.as_str();
    let scope = sb.scope;
    let focus = sb.focus;

    let catalog = app.picker_session_rows(&sb.rows);
    let now_ms = minicore_host_protocol::Timestamp::now().unix_milliseconds();
    let counts = app.count_picker_sessions(&catalog, now_ms);
    let shown = app.filter_picker_sessions(&catalog, scope, filter, now_ms);
    let selected = sb.selected_index(&shown);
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
    let target = selected.map(|idx| session_target(shown[idx]));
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
    list::record_list(app, list);
    if let Some(detail_area) = panes.detail {
        if let Some(info) = detail {
            render_detail(frame, detail_area, styles, app, &info, focus);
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

fn render_detail(
    frame: &mut Frame,
    area: Rect,
    styles: Styles,
    app: &mut App,
    info: &SessionSummary,
    focus: TaskFocus,
) {
    if area.is_empty() {
        return;
    }
    let detail_focused = focus != TaskFocus::List;
    let target = session_target(info);
    let session = app.resident.find(&target);
    let state = sheets::session_state_badge(session, info);
    let short_id = short_session_id(info.id.as_str());
    let focus_badge = list::focus_badge(focus);
    let suffix = format!(
        " · {}{} · #{short_id}{focus_badge}",
        state.glyph, state.label
    );
    let title_room = usize::from(area.width).saturating_sub(wrap::width(&suffix));
    let header = Line::from(vec![
        Span::styled(
            wrap::truncate(&wrap::sanitize(&session_display_label(info)), title_room),
            styles.bold(),
        ),
        Span::styled(" · ", styles.dim()),
        Span::styled(state.glyph, list::tone_style(state.glyph_tone, styles)),
        Span::styled(state.label, list::tone_style(state.text_tone, styles)),
        Span::styled(format!(" · #{short_id}"), styles.dim()),
        Span::styled(focus_badge.to_owned(), styles.accent()),
    ]);

    let (body, tasks_hit, inbox_hit) =
        list::draw_detail_header(frame, area, styles, &header, detail_focused, |width| {
            let identity = compact_identity_line(app, info, width, styles);
            let inbox = crate::app::inbox::session_pending_counts(app, &target, None);
            let usage = compact_usage_and_actions_line(app, info, &target, inbox, width, styles);
            (identity, usage)
        });
    if let Some(sb) = app.sessions_sidebar_mut() {
        sb.tasks_hit = tasks_hit;
        sb.inbox_hit = inbox_hit;
    }

    let is_current = app
        .resident
        .current()
        .is_some_and(|cur| cur.address() == target);
    if is_current {
        transcript::draw_in_pane(frame, body, app, styles, "No messages yet");
    } else if !body.is_empty() {
        let label = if app.nav.loading_session {
            "Loading conversation…"
        } else {
            "Conversation unavailable"
        };
        frame.buffer_mut().set_line(
            body.x,
            body.y,
            &chrome::styled(label, styles.dim()),
            body.width,
        );
    }
}

fn compact_identity_line(
    app: &App,
    info: &SessionSummary,
    width: usize,
    styles: Styles,
) -> Line<'static> {
    let target = session_target(info);
    let session = app.resident.find(&target);
    let (model, reasoning, workspace, mode, residency) = session.map_or(
        (
            info.model.as_str(),
            info.reasoning,
            info.workspace.as_ref(),
            info.mode,
            info.residency,
        ),
        |s| {
            (
                s.info.config.model.as_str(),
                s.info.config.reasoning,
                s.info.config.workspace.as_ref(),
                s.state.data.mode,
                s.state.data.residency,
            )
        },
    );
    let agent = wrap::sanitize(&agent_label(app, &info.agent_id)).into_owned();
    let model_text = format!(
        "{} ({})",
        wrap::sanitize(model),
        sheets::reasoning_label(reasoning)
    );
    let tags = list::runtime_tags(Some(mode), Some(residency));
    let tag_suffix = if tags.is_empty() {
        String::new()
    } else {
        format!(" · {}", tags.join(" · "))
    };
    let lead = format!("{agent} · {model_text}");
    let mut parts = vec![lead];
    if let Some(ws) = workspace {
        let path = transcript::home_relative(Path::new(&ws.path))
            .display()
            .to_string();
        let used = wrap::width(&parts[0]) + 3 + wrap::width(&tag_suffix);
        let ws_room = width.saturating_sub(used);
        if ws_room >= 6 {
            parts.push(elide_path_left(&wrap::sanitize(&path), ws_room));
        }
    }
    let full = format!("{}{tag_suffix}", parts.join(" · "));
    Line::styled(wrap::truncate(&full, width), styles.dim())
}

fn compact_usage_and_actions_line(
    app: &App,
    info: &SessionSummary,
    target: &minicore_host_protocol::SessionRef,
    inbox: (usize, usize),
    width: usize,
    styles: Styles,
) -> list::UsageActionsLine {
    let session = app.resident.find(target);
    let model = session.map_or(&info.model, |s| &s.info.config.model);
    let declared_window = app.catalog.context_window(model);
    let context =
        ContextUsage::from_context(session.and_then(|s| s.context.as_ref()), declared_window)
            .with_live(session.and_then(|s| s.live.as_ref()), declared_window);
    let ctx_part = context
        .format_ratio(true)
        .map(|ratio| format!("Ctx {ratio}"));
    let tok_part = list::usage_text(app.session_usage_summary(target), " ");

    let (total, running, needs_input) = app.session_child_counts(target);
    let tasks_style = if needs_input > 0 {
        styles.warning()
    } else if running > 0 {
        styles.accent()
    } else {
        styles.dim()
    };
    let tasks = Span::styled(format!("Tasks {total}"), tasks_style);
    let tasks_w = tasks.width();

    let inbox_spans = (inbox != (0, 0)).then(|| {
        let reason = crate::app::inbox::wait_reason_for(app, target);
        list::inline_inbox_spans(inbox, reason, styles)
    });
    let inbox_w: usize = inbox_spans
        .as_ref()
        .map_or(0, |s| s.iter().map(|sp| wrap::width(&sp.content)).sum());

    let actions_w = tasks_w + if inbox_w > 0 { 3 + inbox_w } else { 0 };
    let usage_room = width.saturating_sub(actions_w + 3);
    let usage = match (ctx_part, tok_part) {
        (Some(c), Some(t)) => {
            let combined = format!("{c} · {t}");
            if wrap::width(&combined) <= usage_room {
                combined
            } else {
                wrap::truncate(&c, usage_room)
            }
        }
        (Some(text), None) | (None, Some(text)) => wrap::truncate(&text, usage_room),
        (None, None) => String::new(),
    };

    // Keep the Tasks target stationary as usage loads or Inbox activity changes.
    let mut spans = vec![tasks];
    let mut cursor = tasks_w;
    let tasks_hit = Some((0, cursor.min(width)));
    if !usage.is_empty() && usage_room >= 6 {
        cursor += 3 + wrap::width(&usage);
        spans.push(Span::styled(" · ", styles.faint()));
        spans.push(Span::styled(usage, styles.dim()));
    }

    let inbox_hit = if let Some(inb) = inbox_spans
        && cursor + 3 < width
    {
        spans.push(Span::styled(" · ", styles.faint()));
        cursor += 3;
        let inbox_start = cursor;
        spans.extend(inb);
        cursor += inbox_w;
        Some((inbox_start, cursor.min(width)))
    } else {
        None
    };

    (Line::from(spans), tasks_hit, inbox_hit)
}

#[test]
fn failed_usage_keeps_context_and_tasks_action() {
    use crate::app::usage::{SessionUsage, UsageQueryState};
    use crate::ui::snapshots;

    let mut app = snapshots::app();
    let mut live = snapshots::live(1);
    live.state.context_used_tokens = Some(100);
    live.state.context_window_tokens = Some(500);
    snapshots::set_running(app.resident.current_mut().unwrap(), live);
    let target = app.resident.current().unwrap().address();
    app.usage_cache.sessions.insert(
        target.clone(),
        SessionUsage {
            source: None,
            state: UsageQueryState::Failed,
        },
    );
    let (line, tasks, _) = compact_usage_and_actions_line(
        &app,
        app.session_summary(&target).unwrap(),
        &target,
        (0, 0),
        80,
        app.view.styles,
    );
    assert_eq!(tasks, Some((0, "Tasks 0".len())));
    assert_eq!(
        line.to_string(),
        "Tasks 0 · Ctx 100 / 500 (20.0%) · Usage unavailable"
    );
}
