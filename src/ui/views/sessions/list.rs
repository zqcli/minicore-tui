//! Left session catalog list, scope tabs, and row rendering for `/sessions`.

use minicore_host_core::SessionSummary;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use crate::app::App;
use crate::app::overlay::{SessionScope, SessionScopeCounts, session_target, workspace_name};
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
        .nav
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
        .filter(|ws| ws.path != app.nav.workspace.to_string_lossy())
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
