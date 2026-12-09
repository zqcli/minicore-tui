//! The `/sessions` catalog beside the selected session's live conversation.

use std::path::Path;

use minicore_host_core::SessionSummary;
use minicore_host_protocol::{Residency, SessionStatus};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use crate::app::overlay::{SessionScope, SessionScopeCounts, session_target, workspace_name};
use crate::app::{App, Overlay, TaskFocus};
use crate::ui::chrome;
use crate::ui::panel::{Tone, elide_path_left};
use crate::ui::sheets::{self, agent_label, session_label, short_session_id};
use crate::ui::theme::Styles;
use crate::usage::{ContextUsage, format_compact_tokens};
use crate::wrap;

use super::{split, tasks};

pub const ITEM_HEIGHT: usize = 3;

pub fn render(frame: &mut Frame, area: Rect, styles: Styles, app: &mut App) {
    let Overlay::Sessions {
        filter,
        selected,
        rows,
        scope,
        focus,
        detail_open,
        renaming,
    } = &app.overlay
    else {
        return;
    };
    let focus = *focus;

    app.task_inspector.hit.reset(ITEM_HEIGHT);
    app.task_inspector.inbox_hit = None;
    app.task_inspector.tasks_hit = None;
    app.task_inspector.tab_hits.clear();
    app.task_inspector.fallback_scrollbar = None;

    let catalog = app.picker_session_rows(rows);
    let counts = app.count_picker_sessions(&catalog);
    let scope = *scope;
    let shown = app.filter_picker_sessions(&catalog, scope, filter);
    let selected = app.session_inspector_index(&shown, *selected);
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
    let feedback = super::feedback(app, styles);
    super::chrome(
        frame,
        area,
        styles,
        &title,
        &key_hints(focus, renaming.is_some(), !filter.is_empty()),
        feedback.as_ref(),
    );

    let top = super::top_chrome_rows(area.height);
    let panes = split::layout_panes(
        frame,
        Rect {
            y: area.y + top,
            height: area.height.saturating_sub(top + 1),
            ..area
        },
        tasks::list_column_width(area.width),
        renaming.is_none() && (*detail_open || focus != TaskFocus::List),
        focus == TaskFocus::Detail,
        styles,
    );

    let list = panes.list.map(|list_area| {
        let view = ListView {
            shown: &shown,
            selected,
            filter,
            rename_draft: renaming.as_ref().map(|(_, draft)| draft.as_str()),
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
    if let Some((list_area, first, tabs)) = list {
        app.task_inspector.hit.list_area = list_area;
        app.task_inspector.hit.list_first = first;
        app.task_inspector.tab_hits = tabs;
    }
    if let Some(detail_area) = panes.detail {
        app.task_inspector.hit.detail_area = detail_area;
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

fn key_hints(
    focus: TaskFocus,
    renaming: bool,
    filtered: bool,
) -> Vec<(&'static str, &'static str)> {
    if renaming {
        return vec![("enter", "save"), ("esc", "cancel")];
    }
    match focus {
        TaskFocus::Composer => vec![
            ("enter", "send"),
            ("/", "commands"),
            ("alt+enter", "follow-up"),
            ("pgup/pgdn", "scroll"),
            ("ctrl+o", "fold"),
            ("esc", "list"),
        ],
        TaskFocus::Detail => vec![
            ("↑↓/jk", "scroll"),
            ("ctrl+o", "fold"),
            ("enter", "message"),
            ("ctrl+e", "full view"),
            ("ctrl+b", "tasks"),
            ("ctrl+i", "inbox"),
            ("ctrl+esc", "interrupt"),
            ("←/esc", "list"),
        ],
        TaskFocus::List => {
            let mut hints = vec![
                ("type", "filter"),
                ("↑↓", "select"),
                ("⇧tab", "scope"),
                ("enter", "message"),
                ("ctrl+e", "full view"),
                ("ctrl+b", "tasks"),
                ("ctrl+n", "rename"),
                ("ctrl+d", "delete"),
            ];
            if filtered {
                hints.push(("ctrl+u", "clear"));
            }
            hints.push(("esc", "back"));
            hints
        }
    }
}

struct ListView<'a> {
    shown: &'a [&'a SessionSummary],
    selected: Option<usize>,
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
    if area.height < 3 {
        return (0, tabs);
    }
    let list = Rect {
        y: area.y + 2,
        height: area.height - 2,
        ..area
    };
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
        view.selected.unwrap_or(0),
        view.shown.len(),
        usize::from(list.height),
        ITEM_HEIGHT,
    );
    // Draw a partially visible final item too, so every hit maps to drawn rows.
    let slots = slots.max(usize::from(list.height).div_ceil(ITEM_HEIGHT));
    let prefixes = sheets::session_tree_prefixes(view.shown);
    let now = jiff::Timestamp::now().as_second();
    for (slot, info) in view.shown.iter().skip(first).take(slots).enumerate() {
        let index = first + slot;
        let y = list.y + (slot * ITEM_HEIGHT) as u16;
        let row = Rect {
            y,
            height: (list.bottom() - y).min(ITEM_HEIGHT as u16),
            ..list
        };
        let selected = view.selected == Some(index);
        if selected {
            chrome::paint_highlight_band(frame.buffer_mut(), row, styles);
        }
        let lines = list_item(app, info, &prefixes[index], width, now, selected, styles);
        for (y, line) in (row.y..row.bottom()).zip(lines) {
            frame.buffer_mut().set_line(row.x, y, &line, row.width);
        }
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
    let workspace = app.workspace.file_name().map(|n| n.to_string_lossy());
    let tabs = [
        (SessionScope::All, "All", counts.total),
        (SessionScope::Running, "Running", counts.running),
        (
            SessionScope::Workspace,
            workspace.as_deref().unwrap_or("workspace"),
            counts.same_workspace,
        ),
    ];
    let y = area.y + 1;
    let mut x = area.x;
    let mut hits = Vec::new();
    for (scope, label, count) in tabs {
        if (scope == SessionScope::Workspace && !counts.has_multi_workspace) || x >= area.right() {
            break;
        }
        let suffix = format!(" ({count})");
        let room = usize::from(area.right() - x);
        let label = wrap::truncate(&wrap::sanitize(label), room.saturating_sub(suffix.len()));
        if label.is_empty() {
            break;
        }
        let text = format!("{label}{suffix}");
        let width = wrap::width(&text) as u16;
        let style = if view.scope == scope {
            styles.accent()
        } else {
            styles.dim()
        };
        frame.buffer_mut().set_string(x, y, &text, style);
        hits.push((Rect::new(x, y, width, 1), scope));
        x = x.saturating_add(width).saturating_add(2);
    }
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
) -> [Line<'static>; 3] {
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
    let mark = if current { "◆ " } else { "" };
    let lead = wrap::width(prefix) + wrap::width(state.glyph) + wrap::width(mark);
    let title = wrap::truncate(
        &wrap::sanitize(session_label(info)),
        width.saturating_sub(lead + age_width + 1),
    );
    let padding = width.saturating_sub(lead + wrap::width(&title) + age_width);
    let title_line = Line::from(vec![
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
    let reserved = short_id.len() + 5 + badge.as_ref().map_or(0, Span::width);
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
    let mut meta = vec![
        Span::styled(format!("  {agent} · "), styles.dim()),
        Span::styled(short_id.to_owned(), styles.faint()),
    ];
    // The workspace marker needs room for at least one cell of its name.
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
    meta.extend(badge);
    let mut preview = vec![Span::styled(
        format!("  {}", state.label),
        tone_style(state.text_tone, styles),
    )];
    if let Some(first) = info
        .first_user_preview
        .as_deref()
        .and_then(|text| text.trim().lines().next())
        && !first.is_empty()
        && first != session_label(info)
    {
        preview.push(Span::styled(
            format!(" · {}", wrap::sanitize(first)),
            styles.dim(),
        ));
    }
    [title_line, Line::from(meta), Line::from(preview)]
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
    let target = session_target(info);
    let session = app.resident.find(&target);
    let state = sheets::session_state_badge(session, info);
    let short_id = short_session_id(info.id.as_str());
    let suffix = format!(" · {}{} · Session {short_id}", state.glyph, state.label);
    let title_room = usize::from(area.width).saturating_sub(wrap::width(&suffix));
    let header = Line::from(vec![
        Span::styled(
            wrap::truncate(&wrap::sanitize(session_label(info)), title_room),
            styles.bold(),
        ),
        Span::styled(" · ", styles.dim()),
        Span::styled(state.glyph, tone_style(state.glyph_tone, styles)),
        Span::styled(state.label, tone_style(state.text_tone, styles)),
        Span::styled(format!(" · Session {short_id}"), styles.dim()),
    ]);
    let mut body =
        split::draw_detail_header(frame, area, &header, focus == TaskFocus::Detail, styles);
    let waiting =
        session.map_or(info.status, crate::app::Session::status) == SessionStatus::WaitingInput;
    let inbox = crate::app::inbox::session_pending_counts(app, &target, None);
    let show_inbox = inbox != (0, 0);
    // Keep space for the live transcript and its earlier-history marker.
    let reserve = 2 + u16::from(waiting);
    let action_rows = 1 + u16::from(show_inbox);
    let facts_room = body.height.saturating_sub(reserve + action_rows);
    if facts_room > 0 {
        for line in detail_facts(app, info, usize::from(body.width), styles)
            .into_iter()
            .take(usize::from(facts_room))
        {
            draw_row(frame, &mut body, &line);
        }
    }
    if body.height > reserve + u16::from(show_inbox) {
        let (total, running, needs_input) = app.session_child_counts(&target);
        let mut summary = vec![crate::ui::blocks::plural(total as u64, "task")];
        if running > 0 {
            summary.push(format!("{running} running"));
        }
        if needs_input > 0 {
            summary.push(format!("⚠ {needs_input} input"));
        }
        let room = usize::from(body.width).saturating_sub(" · ctrl+b".len());
        let text = wrap::truncate(&format!("Tasks · {}", summary.join(" · ")), room);
        let style = if needs_input > 0 {
            styles.warning()
        } else {
            styles.dim()
        };
        app.task_inspector.tasks_hit = Some(draw_row(
            frame,
            &mut body,
            &Line::from(vec![
                Span::styled(text, style),
                Span::styled(" · ctrl+b", styles.accent()),
            ]),
        ));
    }
    if show_inbox && body.height > reserve {
        let reason = crate::app::inbox::wait_reason_for(app, &target);
        let line = tasks::inbox_fact_line(inbox, reason, body.width, styles);
        app.task_inspector.inbox_hit = Some(draw_row(frame, &mut body, &line));
    }
    if waiting {
        body = tasks::draw_waiting_banner(frame, body, styles);
    }
    tasks::render_live_transcript(frame, body, styles, app, &target, "No messages yet");
}

fn draw_row(frame: &mut Frame, area: &mut Rect, line: &Line<'_>) -> Rect {
    let row = Rect { height: 1, ..*area };
    frame.buffer_mut().set_line(row.x, row.y, line, row.width);
    area.y += 1;
    area.height -= 1;
    row
}

fn detail_facts(
    app: &App,
    info: &SessionSummary,
    width: usize,
    styles: Styles,
) -> [Line<'static>; 6] {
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
    let declared_window = app
        .models
        .iter()
        .find(|m| m.model.as_str() == model)
        .map(|m| m.context_window);
    let context =
        ContextUsage::from_context(session.and_then(|s| s.context.as_ref()), declared_window)
            .with_live(session.and_then(|s| s.live.as_ref()), declared_window);
    let ratio = context.format_ratio(true).unwrap_or_else(|| "—".to_owned());
    let tokens = if let Some(result) = app.session_usage_result(&target) {
        format!(
            "Tokens · In {} · Out {} · Cache {}",
            format_compact_tokens(result.tokens.input),
            format_compact_tokens(result.tokens.generated_output),
            format_compact_tokens(result.tokens.cache_read)
        )
    } else if app.usage_reading(&target) {
        "Loading tokens…".to_owned()
    } else {
        "Tokens · Usage unavailable".to_owned()
    };
    let workspace = workspace.map_or_else(
        || "—".to_owned(),
        |ws| {
            let path = crate::ui::transcript::home_relative(Path::new(&ws.path))
                .display()
                .to_string();
            elide_path_left(
                &wrap::sanitize(&path),
                width.saturating_sub("Workspace ".len()),
            )
        },
    );
    let residency = match residency {
        Residency::Unloaded => "unloaded",
        Residency::Loading => "loading",
        Residency::Loaded => "loaded",
        Residency::Unloading => "unloading",
    };
    let reasoning = format!(" · Reasoning {}", sheets::reasoning_label(reasoning));
    let model_width = width.saturating_sub(wrap::width(&reasoning));
    let model = wrap::truncate(&format!("Model {}", wrap::sanitize(model)), model_width);
    [
        Line::styled(
            format!(
                "Agent {}",
                wrap::sanitize(&agent_label(app, &info.agent_id))
            ),
            styles.text(),
        ),
        Line::from(vec![
            Span::styled(model, styles.text()),
            Span::styled(reasoning, styles.dim()),
        ]),
        Line::styled(format!("Workspace {workspace}"), styles.dim()),
        Line::styled(
            format!("Storage {} · {residency}", sheets::storage_label(mode)),
            styles.dim(),
        ),
        Line::styled(format!("Context · {ratio}"), styles.dim()),
        Line::styled(tokens, styles.dim()),
    ]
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
        app.overlay = Overlay::Sessions {
            rows: app.session_rows(),
            filter: String::new(),
            selected: 0,
            scope: SessionScope::All,
            focus: TaskFocus::List,
            detail_open: false,
            renaming: None,
        };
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
        let hits = app.task_inspector.hit;
        assert!(hits.list_area.right() < hits.detail_area.x);
        assert!(frame.contains("Cache the parser"));
        assert!(frame.contains("Message shown in the live pane"));
        assert!(frame.contains("Tasks · 0 tasks · ctrl+b"));
        assert!(app.task_inspector.tasks_hit.is_some());
    }

    #[test]
    fn narrow_view_switches_between_list_and_detail() {
        let mut app = fixture();
        assert!(screen(&mut app, 78).contains("All (1)"));
        assert!(app.task_inspector.hit.detail_area.is_empty());
        if let Overlay::Sessions {
            focus, detail_open, ..
        } = &mut app.overlay
        {
            *focus = TaskFocus::Detail;
            *detail_open = true;
        }
        let frame = screen(&mut app, 78);
        assert!(frame.contains("No messages yet"));
        assert!(app.task_inspector.hit.list_area.is_empty());
        assert!(app.task_inspector.tab_hits.is_empty());
    }

    #[test]
    fn workspace_scope_appears_only_with_multiple_workspaces_and_records_hits() {
        let mut app = fixture();
        let single = screen(&mut app, 112);
        assert!(single.contains("All (1)  Running (0)"));
        assert_eq!(app.task_inspector.tab_hits.len(), 2);

        let mut other = app.agents[0].sessions[0].clone();
        other.id = format!("{:020}", 99).parse().unwrap();
        other.workspace = Some(serde_json::from_value(json!({"path":"/work/other-repo"})).unwrap());
        app.agents[0].sessions.push(other);
        open(&mut app);
        let multi = screen(&mut app, 112);
        assert!(multi.contains("All (2)  Running (0)  minicore-tui (1)"));
        let tabs = &app.task_inspector.tab_hits;
        let hit = app.task_inspector.hit;
        assert_eq!(tabs.len(), 3);
        assert_eq!(tabs[2].1, SessionScope::Workspace);
        assert_eq!(tabs[2].0.y, hit.list_area.y + 1);
        assert_eq!(tabs[2].0.width, wrap::width("minicore-tui (1)") as u16);
        assert!(hit.list_item_at(tabs[2].0.x, tabs[2].0.y, 2).is_none());
        assert_eq!(
            hit.list_item_at(hit.list_area.x, hit.list_area.y + 2, 2),
            Some(0)
        );
    }

    #[test]
    fn rename_replaces_the_filter_in_place() {
        let mut app = fixture();
        let target = app.resident.current().unwrap().address();
        if let Overlay::Sessions { renaming, .. } = &mut app.overlay {
            *renaming = Some((target, "New title".into()));
        }
        let frame = screen(&mut app, 112);
        let filter_y = usize::from(app.task_inspector.hit.list_area.y);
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
                .starts_with("All (1)")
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
        app.task_inspector.target = Some(parent);
        let frame = screen(&mut app, 112);
        let hits = app.task_inspector.hit;
        let lines = frame.lines().collect::<Vec<_>>();
        let parent_row = lines
            .iter()
            .position(|line| line.starts_with("○ ◆ Cache the parser"))
            .unwrap();
        assert!(lines[parent_row + 1].contains("⚠ 1 input"));
        let tasks = app.task_inspector.tasks_hit.unwrap();
        assert_eq!(tasks.x, hits.detail_area.x);
        assert!(lines[usize::from(tasks.y)].contains("Tasks · 1 task"));
    }
}
