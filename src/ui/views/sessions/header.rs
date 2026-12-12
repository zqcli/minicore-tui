//! Right detail pane and compact 4-row metadata header for `/sessions`.

use std::path::Path;

use minicore_host_core::SessionSummary;
use minicore_host_protocol::{Residency, SessionStatus, StorageMode};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};

use crate::app::overlay::session_target;
use crate::app::usage::UsageQueryState;
use crate::app::{App, TaskFocus};
use crate::ui::chrome;
use crate::ui::panel::elide_path_left;
use crate::ui::sheets::{self, agent_label, session_label, short_session_id};
use crate::ui::theme::Styles;
use crate::ui::transcript;
use crate::usage::{ContextUsage, format_compact_tokens};
use crate::wrap;

use super::super::tasks;
use super::tone_style;

pub(super) fn render_detail(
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
    let focus_badge = match focus {
        TaskFocus::List => "",
        TaskFocus::Detail => " · scrolling",
        TaskFocus::Composer => " · messaging",
    };
    let suffix = format!(
        " · {}{} · #{short_id}{focus_badge}",
        state.glyph, state.label
    );
    let title_room = usize::from(area.width).saturating_sub(wrap::width(&suffix));
    let header = Line::from(vec![
        Span::styled(
            wrap::truncate(&wrap::sanitize(session_label(info)), title_room),
            styles.bold(),
        ),
        Span::styled(" · ", styles.dim()),
        Span::styled(state.glyph, tone_style(state.glyph_tone, styles)),
        Span::styled(state.label, tone_style(state.text_tone, styles)),
        Span::styled(format!(" · #{short_id}"), styles.dim()),
        Span::styled(focus_badge.to_owned(), styles.accent()),
    ]);

    let waiting =
        session.map_or(info.status, crate::app::Session::status) == SessionStatus::WaitingInput;
    let inbox = crate::app::inbox::session_pending_counts(app, &target, None);
    let show_inbox = inbox != (0, 0);

    // Compact 4-row detail header:
    // Row 0: Title + state + #short_id + focus badge
    // Row 1: Agent · Model (reasoning) · Workspace [+ non-default storage/residency]
    // Row 2: Tasks + Ctx + Tokens + Inbox
    // Row 3: Focus-colored divider rule BELOW metadata
    let mut body = area;
    draw_row(frame, &mut body, &header);

    let show_meta = body.height >= 4 + u16::from(waiting);
    if show_meta {
        let identity = compact_identity_line(app, info, usize::from(body.width), styles);
        draw_row(frame, &mut body, &identity);

        let (usage_line, tasks_cols, inbox_cols) = compact_usage_and_actions_line(
            app,
            info,
            &target,
            inbox,
            show_inbox,
            usize::from(body.width),
            styles,
        );
        let row = draw_row(frame, &mut body, &usage_line);
        if let Some((c0, c1)) = tasks_cols
            && c1 > c0
            && let Some(sb) = app.sessions_sidebar_mut()
        {
            let x = row.x.saturating_add(c0 as u16);
            let w = ((c1 - c0) as u16).min(row.right().saturating_sub(x));
            sb.tasks_hit = Some(Rect::new(x, row.y, w, 1));
        }
        if let Some((c0, c1)) = inbox_cols
            && c1 > c0
            && let Some(sb) = app.sessions_sidebar_mut()
        {
            let x = row.x.saturating_add(c0 as u16);
            let w = ((c1 - c0) as u16).min(row.right().saturating_sub(x));
            sb.inbox_hit = Some(Rect::new(x, row.y, w, 1));
        }
    }

    if body.height > 0 {
        chrome::draw_rule(
            frame.buffer_mut(),
            body.x,
            body.y,
            body.width,
            detail_focused,
            styles,
        );
        body.y += 1;
        body.height = body.height.saturating_sub(1);
    }

    if waiting && focus == TaskFocus::List {
        body = tasks::draw_waiting_banner(frame, body, styles);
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

fn draw_row(frame: &mut Frame, area: &mut Rect, line: &Line<'_>) -> Rect {
    let row = Rect { height: 1, ..*area };
    frame.buffer_mut().set_line(row.x, row.y, line, row.width);
    area.y += 1;
    area.height = area.height.saturating_sub(1);
    row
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
    let mut tags = Vec::new();
    if mode == StorageMode::Memory {
        tags.push("mem");
    }
    match residency {
        Residency::Unloaded => tags.push("unloaded"),
        Residency::Loading => tags.push("loading"),
        Residency::Unloading => tags.push("unloading"),
        Residency::Loaded => {}
    }
    let tag_suffix = if tags.is_empty() {
        String::new()
    } else {
        format!(" · {}", tags.join(" · "))
    };
    let lead = format!("{agent} · {model_text}");
    let mut parts = vec![lead];
    if let Some(ws) = workspace {
        let path = crate::ui::transcript::home_relative(Path::new(&ws.path))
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

type UsageActionsLine = (
    Line<'static>,
    Option<(usize, usize)>,
    Option<(usize, usize)>,
);

fn compact_usage_and_actions_line(
    app: &App,
    info: &SessionSummary,
    target: &minicore_host_protocol::SessionRef,
    inbox: (usize, usize),
    show_inbox: bool,
    width: usize,
    styles: Styles,
) -> UsageActionsLine {
    let session = app.resident.find(target);
    let model = session.map_or(info.model.as_str(), |s| s.info.config.model.as_str());
    let declared_window = app
        .catalog
        .models
        .iter()
        .find(|m| m.model.as_str() == model)
        .map(|m| m.context_window);
    let context =
        ContextUsage::from_context(session.and_then(|s| s.context.as_ref()), declared_window)
            .with_live(session.and_then(|s| s.live.as_ref()), declared_window);
    let ctx_part = context
        .format_ratio(true)
        .map(|ratio| format!("Ctx {ratio}"));
    let tok_part = match app.session_usage_state(target) {
        Some(UsageQueryState::Ready(result)) => Some(format!(
            "In {} Out {} Cache {}",
            format_compact_tokens(result.tokens.input),
            format_compact_tokens(result.tokens.generated_output),
            format_compact_tokens(result.tokens.cache_read)
        )),
        Some(UsageQueryState::Failed) => Some("Usage unavailable".to_owned()),
        _ if app.usage_reading(target) => Some("Loading…".to_owned()),
        _ => None,
    };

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

    let inbox_spans = show_inbox.then(|| {
        let reason = crate::app::inbox::wait_reason_for(app, target);
        tasks::inline_inbox_spans(inbox, Some(reason), styles)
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
    use crate::app::usage::SessionUsage;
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
        false,
        80,
        app.view.styles,
    );
    assert_eq!(tasks, Some((0, "Tasks 0".len())));
    assert_eq!(
        line.to_string(),
        "Tasks 0 · Ctx 100 / 500 (20.0%) · Usage unavailable"
    );
}
