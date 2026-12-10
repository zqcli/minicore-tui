//! The `/sessions` catalog beside the selected session's live conversation.

use std::path::Path;

use minicore_host_core::SessionSummary;
use minicore_host_protocol::{Residency, SessionStatus, StorageMode};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use crate::app::overlay::{SessionScope, SessionScopeCounts, session_target, workspace_name};
use crate::app::{App, TaskFocus};
use crate::ui::chrome;
use crate::ui::panel::{Tone, elide_path_left};
use crate::ui::sheets::{self, agent_label, session_label, short_session_id};
use crate::ui::theme::Styles;
use crate::ui::transcript;
use crate::usage::{ContextUsage, format_compact_tokens};
use crate::wrap;

use super::{split, tasks};

pub const ITEM_HEIGHT: usize = 2;
const LIST_HEADER_ROWS: u16 = 3;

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
    if let Some(sb) = &mut app.sessions_sidebar {
        sb.hit.reset_with_header(ITEM_HEIGHT, LIST_HEADER_ROWS);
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
        let sb = app.sessions_sidebar.as_ref().unwrap();
        (
            sb.filter.clone(),
            sb.selected,
            sb.selected_target.clone(),
            sb.rows.clone(),
            sb.scope,
            sb.focus,
            sb.detail_open,
            sb.renaming.as_ref().map(|(_, draft)| draft.clone()),
            sb.list_scroll,
            sb.list_free_scroll,
        )
    };
    let detail_focused = focus != TaskFocus::List;

    let catalog = app.picker_session_rows(&rows);
    let counts = app.count_picker_sessions(&catalog);
    let shown = app.filter_picker_sessions(&catalog, scope, &filter);
    let selected = app.session_sidebar_index(&shown, selected_raw, selected_target.as_ref());
    let empty = if !filter.trim().is_empty() {
        "No matching sessions · ctrl+u clears filter"
    } else if scope == SessionScope::Running {
        "No running sessions"
    } else {
        "No sessions found"
    };
    let mut title = format!(
        "Sessions · {}",
        crate::ui::blocks::plural(counts.total as u64, "session")
    );
    if counts.running > 0 {
        title.push_str(&format!(" · {} running", counts.running));
    }
    if !filter.trim().is_empty() {
        title.push_str(&format!(" · showing {}/{}", shown.len(), counts.total));
    }
    super::top_chrome(frame, area, styles, &title);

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
        let view = ListView {
            shown: &shown,
            selected,
            current_scroll,
            free_scroll,
            filter: &filter,
            rename_draft: rename_draft.as_deref(),
            counts,
            scope,
            empty,
            focused: focus == TaskFocus::List,
        };
        let (first, tabs) = render_list(frame, list_area, styles, app, &view);
        (list_area, first, tabs)
    });
    let detail = panes
        .detail
        .and(selected)
        .map(|idx| SessionSummary::clone(shown[idx]));
    if let Some((list_area, first, tabs)) = list
        && let Some(sb) = &mut app.sessions_sidebar
    {
        sb.list_scroll = first;
        sb.hit.list_area = list_area;
        sb.hit.list_first = first;
        sb.tab_hits = tabs;
    }
    if let Some(detail_area) = panes.detail {
        if let Some(sb) = &mut app.sessions_sidebar {
            sb.hit.detail_area = detail_area;
        }
        if let Some(info) = detail {
            render_detail(frame, detail_area, styles, app, &info, focus);
        } else {
            frame.buffer_mut().set_line(
                detail_area.x,
                detail_area.y,
                &chrome::styled(empty, styles.dim()),
                detail_area.width,
            );
        }
    }
}

struct ListView<'a> {
    shown: &'a [&'a SessionSummary],
    selected: Option<usize>,
    current_scroll: usize,
    free_scroll: bool,
    filter: &'a str,
    rename_draft: Option<&'a str>,
    counts: SessionScopeCounts,
    scope: SessionScope,
    empty: &'static str,
    focused: bool,
}

fn render_list(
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
    let tabs = draw_tabs(frame, area, styles, app, view);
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

    let (first, slots) = if view.free_scroll {
        let slots = (usize::from(list.height) / ITEM_HEIGHT.max(1)).max(1);
        let max_first = view.shown.len().saturating_sub(slots);
        (view.current_scroll.min(max_first), slots)
    } else {
        split::list_window_scrolled(
            view.selected.unwrap_or(0),
            view.shown.len(),
            usize::from(list.height),
            ITEM_HEIGHT,
            view.current_scroll,
        )
    };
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
    let prefixes = sheets::session_tree_prefixes(view.shown);
    let now = jiff::Timestamp::now().as_second();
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
        if selected {
            chrome::paint_highlight_band(frame.buffer_mut(), row, styles);
        }
        let lines = list_item(
            app,
            info,
            &prefixes[index],
            usize::from(content_w),
            now,
            selected,
            styles,
        );
        for (y, line) in (row.y..row.bottom()).zip(lines) {
            frame.buffer_mut().set_line(row.x, y, &line, row.width);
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
    app: &App,
    view: &ListView<'_>,
) -> Vec<(Rect, SessionScope)> {
    let counts = view.counts;
    let all_label = format!("All ({})", counts.total);
    let run_full = format!("Running ({})", counts.running);
    let run_short = format!("Run ({})", counts.running);
    let width = usize::from(area.width);
    let ws_name = app
        .workspace
        .file_name()
        .map(|n| wrap::sanitize(&n.to_string_lossy()).into_owned())
        .unwrap_or_else(|| "ws".to_owned());

    let mut owned: Vec<(SessionScope, String)> = Vec::with_capacity(3);
    if counts.has_multi_workspace {
        let run_label = if width >= 40 { run_full } else { run_short };
        let used = (wrap::width(&all_label) + 2) + (wrap::width(&run_label) + 2);
        let ws_suffix = format!(" ({})", counts.same_workspace);
        let ws_room = width.saturating_sub(used + 2 + ws_suffix.len());
        owned.push((SessionScope::All, all_label));
        owned.push((SessionScope::Running, run_label));
        if ws_room >= 2 {
            let ws_label = format!("{}{ws_suffix}", wrap::truncate(&ws_name, ws_room));
            owned.push((SessionScope::Workspace, ws_label));
        }
    } else {
        let run_label = if width >= wrap::width(&all_label) + wrap::width(&run_full) + 4 {
            run_full
        } else {
            run_short
        };
        owned.push((SessionScope::All, all_label));
        owned.push((SessionScope::Running, run_label));
    }
    let refs: Vec<(SessionScope, &str)> = owned
        .iter()
        .map(|(scope, label)| (*scope, label.as_str()))
        .collect();
    let (_, hits) = chrome::render_tabs(
        frame.buffer_mut(),
        area.x,
        area.y + 1,
        area.right(),
        &refs,
        view.scope,
        styles,
    );
    hits
}

fn list_item(
    app: &App,
    info: &SessionSummary,
    prefix: &str,
    width: usize,
    now: i64,
    selected: bool,
    styles: Styles,
) -> [Line<'static>; 2] {
    let target = session_target(info);
    let live = app.resident.find(&target);
    let current = app
        .resident
        .current()
        .is_some_and(|session| session.address() == target);
    let state = sheets::session_state_badge(live, info);
    let recent =
        app.session_is_running(info) || sheets::is_recent_session(info.last_activity_at, now);
    let age = sheets::relative_age(info.last_activity_at, now);
    let age_width = wrap::width(&age);
    let rail = if selected { "▎" } else { " " };
    let rail_style = if selected {
        styles.accent()
    } else {
        Style::default()
    };
    let mark = if current { "◆ " } else { "" };
    let lead = 1 + wrap::width(prefix) + wrap::width(state.glyph) + wrap::width(mark);
    let title = wrap::truncate(
        &wrap::sanitize(session_label(info)),
        width.saturating_sub(lead + age_width + 1),
    );
    let padding = width.saturating_sub(lead + wrap::width(&title) + age_width);
    let title_line = Line::from(vec![
        Span::styled(rail, rail_style),
        Span::styled(prefix.to_owned(), styles.faint()),
        Span::styled(state.glyph, tone_style(state.glyph_tone, styles)),
        Span::styled(mark, styles.accent()),
        Span::styled(
            title,
            if selected {
                styles.bold()
            } else if current || recent {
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
    let workspace = info
        .workspace
        .as_ref()
        .filter(|ws| ws.path != app.workspace.to_string_lossy())
        .and_then(|_| workspace_name(info));
    let badge = child_badge(app.session_child_counts(&target), styles);
    let status_note = match state.label.as_str() {
        "needs approval" | "needs input" => Some(Span::styled(" · input", styles.warning())),
        "failed" | "blocked" => Some(Span::styled(
            format!(" · {}", state.label),
            styles.failure(),
        )),
        "paused" => Some(Span::styled(" · paused", styles.warning())),
        label if label.starts_with("running") => Some(Span::styled(
            format!(" · {}", label.replacen("running", "run", 1)),
            styles.accent(),
        )),
        "compacting" => Some(Span::styled(" · compact", styles.accent())),
        "closed" => Some(Span::styled(" · closed", styles.faint())),
        _ => None,
    };
    let right_badge = badge.or(status_note);
    let badge_w = right_badge.as_ref().map_or(0, Span::width);
    // `▎  <agent> · <short_id>`
    let reserved = 3 + short_id.len() + 3 + badge_w;
    let agent = agent_label(app, &info.agent_id);
    let agent_room = width.saturating_sub(reserved);
    let agent = wrap::truncate(
        &wrap::sanitize(&agent),
        if workspace.is_some() {
            agent_room.min(10)
        } else {
            agent_room
        },
    );
    let remaining = agent_room.saturating_sub(wrap::width(&agent));
    let mut meta = vec![Span::styled(rail, rail_style), Span::raw("  ")];
    if !agent.is_empty() {
        meta.push(Span::styled(format!("{agent} · "), styles.dim()));
    }
    meta.push(Span::styled(short_id.to_owned(), styles.faint()));
    let ws_room = remaining.saturating_sub(5);
    if let Some(workspace) = workspace
        && ws_room > 0
    {
        meta.push(Span::styled(" · ◆ ", styles.accent()));
        meta.push(Span::styled(
            wrap::truncate(&wrap::sanitize(&workspace), ws_room),
            styles.dim(),
        ));
    }
    meta.extend(right_badge);
    [title_line, Line::from(meta)]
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

fn child_badge(
    (total, running, needs_input): (usize, usize, usize),
    styles: Styles,
) -> Option<Span<'static>> {
    let (text, style) = if needs_input > 0 {
        (format!("⚠ {needs_input} input"), styles.warning())
    } else if running > 0 {
        (format!("{running} running"), styles.accent())
    } else if total > 0 {
        (
            crate::ui::blocks::plural(total as u64, "task"),
            styles.dim(),
        )
    } else {
        return None;
    };
    Some(Span::styled(format!(" · {text}"), style))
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
        Span::styled(format!(" · #{short_id}"), styles.faint()),
        Span::styled(focus_badge.to_owned(), styles.accent()),
    ]);

    let waiting =
        session.map_or(info.status, crate::app::Session::status) == SessionStatus::WaitingInput;
    let inbox = crate::app::inbox::session_pending_counts(app, &target, None);
    let show_inbox = inbox != (0, 0);

    // Compact 4-row detail header:
    // Row 0: Title + state + #short_id + focus badge
    // Row 1: Agent · Model (reasoning) · Workspace [+ non-default storage/residency]
    // Row 2: Ctx + Tokens + inline clickable Tasks badge + inline clickable Inbox badge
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
            && let Some(sb) = &mut app.sessions_sidebar
        {
            let x = row.x.saturating_add(c0 as u16);
            let w = ((c1 - c0) as u16).min(row.right().saturating_sub(x));
            sb.tasks_hit = Some(Rect::new(x, row.y, w, 1));
        }
        if let Some((c0, c1)) = inbox_cols
            && c1 > c0
            && let Some(sb) = &mut app.sessions_sidebar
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
        let label = if app.loading_session {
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
    let tok_part = if let Some(result) = app.session_usage_result(target) {
        Some(format!(
            "In {} Out {} Cache {}",
            format_compact_tokens(result.tokens.input),
            format_compact_tokens(result.tokens.generated_output),
            format_compact_tokens(result.tokens.cache_read)
        ))
    } else if app.usage_reading(target) {
        Some("Loading…".to_owned())
    } else {
        None
    };

    // Clickable Tasks badge (always visible so `ctrl+b` & mouse click stay discoverable).
    let (total, running, needs_input) = app.session_child_counts(target);
    let mut task_parts = vec![crate::ui::blocks::plural(total as u64, "task")];
    if running > 0 {
        task_parts.push(format!("{running} running"));
    }
    if needs_input > 0 {
        task_parts.push(format!("⚠ {needs_input} input"));
    }
    let tasks_label = format!("Tasks {}", task_parts.join(" · "));
    let tasks_style = if needs_input > 0 {
        styles.warning()
    } else if running > 0 {
        styles.accent()
    } else {
        styles.dim()
    };
    let tasks_spans = vec![
        Span::styled(tasks_label, tasks_style),
        Span::styled(" · ctrl+b", styles.accent()),
    ];
    let tasks_w: usize = tasks_spans.iter().map(|s| wrap::width(&s.content)).sum();

    let inbox_spans = show_inbox.then(|| {
        let reason = crate::app::inbox::wait_reason_for(app, target);
        tasks::inline_inbox_spans(inbox, Some(reason), styles)
    });
    let inbox_w: usize = inbox_spans
        .as_ref()
        .map_or(0, |s| s.iter().map(|sp| wrap::width(&sp.content)).sum());

    let actions_w = tasks_w + if inbox_w > 0 { 3 + inbox_w } else { 0 };
    let left_room = width.saturating_sub(actions_w + 3);
    let left_text = match (ctx_part, tok_part) {
        (Some(c), Some(t)) => {
            let combined = format!("{c} · {t}");
            if wrap::width(&combined) <= left_room {
                combined
            } else if wrap::width(&c) <= left_room {
                c
            } else {
                wrap::truncate(&c, left_room)
            }
        }
        (Some(c), None) => wrap::truncate(&c, left_room),
        (None, Some(t)) => wrap::truncate(&t, left_room),
        (None, None) => String::new(),
    };

    let mut spans = Vec::new();
    let mut cursor = 0usize;
    if !left_text.is_empty() && left_room >= 6 {
        cursor += wrap::width(&left_text);
        spans.push(Span::styled(left_text, styles.dim()));
        spans.push(Span::styled(" · ", styles.faint()));
        cursor += 3;
    }

    let tasks_start = cursor;
    spans.extend(tasks_spans);
    cursor += tasks_w;
    let tasks_hit = Some((tasks_start, cursor.min(width)));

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::snapshots::{self, Fixture};
    use ratatui::{Terminal, backend::TestBackend};
    use serde_json::json;

    fn fixture() -> Fixture {
        let mut app = snapshots::app();
        open(&mut app);
        app
    }

    fn open(app: &mut App) {
        let current = app.resident.current().map(crate::app::Session::address);
        app.sessions_sidebar = Some(crate::app::overlay::SessionsSidebar::new(
            app.session_rows(),
            current,
        ));
    }

    fn screen(app: &mut App, width: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, 22)).unwrap();
        let styles = app.styles;
        terminal
            .draw(|frame| {
                let area = frame.area();
                render(frame, area, styles, app);
            })
            .unwrap();
        let buffer = terminal.backend().buffer();
        (0..buffer.area.height)
            .map(|y| {
                let mut row: String = (0..buffer.area.width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect();
                row.push('\n');
                row
            })
            .collect()
    }

    #[test]
    fn wide_view_draws_the_list_and_its_live_transcript() {
        let mut app = fixture();
        app.resident
            .current_mut()
            .unwrap()
            .transcript
            .push(crate::transcript::Block::User {
                text: "Message shown in the live pane".into(),
                kind: crate::transcript::UserKind::Prompt,
                at: None,
                expanded: None,
            });
        let frame = screen(&mut app, 112);
        let hits = app.sessions_sidebar.as_ref().unwrap().hit;
        assert!(hits.list_area.right() < hits.detail_area.x);
        assert!(hits.list_area.width <= 36);
        assert!(frame.contains("Cache the parser"));
        assert!(frame.contains("Message shown in the live pane"));
        assert!(frame.contains("Tasks 0 tasks · ctrl+b"));
        assert!(app.sessions_sidebar.as_ref().unwrap().tasks_hit.is_some());
    }

    #[test]
    fn narrow_view_switches_between_list_and_detail() {
        let mut app = fixture();
        assert!(screen(&mut app, 78).contains("All (1)"));
        assert!(
            app.sessions_sidebar
                .as_ref()
                .unwrap()
                .hit
                .detail_area
                .is_empty()
        );
        if let Some(sb) = &mut app.sessions_sidebar {
            sb.focus = TaskFocus::Detail;
            sb.detail_open = true;
        }
        let frame = screen(&mut app, 78);
        assert!(frame.contains("No messages yet"));
        assert!(
            app.sessions_sidebar
                .as_ref()
                .unwrap()
                .hit
                .list_area
                .is_empty()
        );
        assert!(app.sessions_sidebar.as_ref().unwrap().tab_hits.is_empty());
    }

    #[test]
    fn workspace_scope_appears_only_with_multiple_workspaces_and_records_hits() {
        let mut app = fixture();
        let single = screen(&mut app, 112);
        assert!(single.contains("[All (1)] Running (0)"));
        assert_eq!(app.sessions_sidebar.as_ref().unwrap().tab_hits.len(), 2);

        let mut other = app.agents[0].sessions[0].clone();
        other.id = format!("{:020}", 99).parse().unwrap();
        other.workspace = Some(serde_json::from_value(json!({"path":"/work/other-repo"})).unwrap());
        app.agents[0].sessions.push(other);
        open(&mut app);
        let multi = screen(&mut app, 112);
        assert!(multi.contains("[All (2)]"));
        let tabs = &app.sessions_sidebar.as_ref().unwrap().tab_hits;
        let hit = app.sessions_sidebar.as_ref().unwrap().hit;
        assert_eq!(tabs.len(), 3);
        assert_eq!(tabs[2].1, SessionScope::Workspace);
        assert_eq!(tabs[2].0.y, hit.list_area.y + 1);
        assert!(hit.list_item_at(tabs[2].0.x, tabs[2].0.y, 2).is_none());
        assert!(
            hit.list_item_at(hit.list_area.x, hit.list_area.y + 2, 2)
                .is_none()
        );
        assert_eq!(
            hit.list_item_at(hit.list_area.x, hit.list_area.y + 3, 2),
            Some(0)
        );
    }

    #[test]
    fn rename_replaces_the_filter_in_place() {
        let mut app = fixture();
        let target = app.resident.current().unwrap().address();
        if let Some(sb) = &mut app.sessions_sidebar {
            sb.renaming = Some((target, "New title".into()));
        }
        let frame = screen(&mut app, 112);
        let filter_y = usize::from(app.sessions_sidebar.as_ref().unwrap().hit.list_area.y);
        assert!(
            frame
                .lines()
                .nth(filter_y)
                .unwrap()
                .starts_with("Rename: New title▎")
        );
        assert!(
            frame
                .lines()
                .nth(filter_y + 1)
                .unwrap()
                .starts_with("[All (1)]")
        );
    }

    #[test]
    fn list_badge_and_detail_show_child_count_and_pending_input() {
        let mut app = fixture();
        let mut child = app.agents[0].sessions[0].clone();
        child.id = format!("{:020}", 99).parse().unwrap();
        child.title = Some("Child result".into());
        let parent = app.resident.current().unwrap().address();
        child.delegated_by = Some(parent.clone());
        child.delegation_root = Some(parent.clone());
        child.status = SessionStatus::WaitingInput;
        child.pending_interactions = 1;
        app.agents[0].sessions.push(child);
        open(&mut app);
        let frame = screen(&mut app, 112);
        let hits = app.sessions_sidebar.as_ref().unwrap().hit;
        let lines = frame.lines().collect::<Vec<_>>();
        let parent_row = lines
            .iter()
            .position(|line| line.starts_with("▎○ ◆ Cache the parser"))
            .unwrap();
        assert!(lines[parent_row + 1].contains("⚠ 1 input"));
        let tasks = app.sessions_sidebar.as_ref().unwrap().tasks_hit.unwrap();
        assert!(tasks.x >= hits.detail_area.x && tasks.right() <= hits.detail_area.right());
        assert!(lines[usize::from(tasks.y)].contains("Tasks 1 task"));
    }
}
