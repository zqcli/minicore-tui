//! Shared Sessions and Tasks panes, list rows, detail header and pointer targets.

use minicore_host_core::SessionSummary;
use minicore_host_protocol::{Residency, StorageMode};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use crate::app::overlay::{AsyncTaskItem, SessionScope, SessionScopeCounts, session_target};
use crate::app::usage::SessionUsageSummaryState;
use crate::app::{App, Sidebar, TaskFocus};
use crate::ui::chrome;
use crate::ui::panel::Tone;
use crate::ui::sheets::{self, agent_label, session_display_label, short_session_id};
use crate::ui::theme::Styles;
use crate::usage::format_compact_tokens;
use crate::wrap;

use super::split;

const ITEM_HEIGHT: usize = 2;
const LIST_HEADER_ROWS: u16 = 3;

/// Reset the previous frame's targets even when a narrow pane disappears.
pub(super) fn sidebar_panes(
    frame: &mut Frame,
    area: Rect,
    styles: Styles,
    sidebar: &mut Sidebar,
    reserve: u16,
) -> split::SplitRegions {
    sidebar.hit.reset_with_header(ITEM_HEIGHT, LIST_HEADER_ROWS);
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
        split::list_column_width(area.width),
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

pub(super) enum Rows<'a> {
    Sessions(&'a [&'a SessionSummary]),
    Tasks(&'a [&'a AsyncTaskItem<'a>]),
}

pub(super) struct ListView<'a> {
    pub(super) shown: Rows<'a>,
    pub(super) selected: Option<usize>,
    pub(super) counts: SessionScopeCounts,
    pub(super) now: i64,
    pub(super) empty: &'static str,
}

pub(super) fn render_list(
    frame: &mut Frame,
    area: Rect,
    styles: Styles,
    app: &App,
    view: &ListView<'_>,
) -> (usize, Vec<(Rect, SessionScope)>) {
    let Some(sidebar) = app.sidebar.as_ref() else {
        return (0, Vec::new());
    };
    let focused = sidebar.focus == TaskFocus::List;
    let state = &sidebar.list;
    let width = usize::from(area.width);
    let line = if let Sidebar::Sessions(sb) = sidebar
        && let Some((_, draft)) = &sb.renaming
    {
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
        let placeholder = match (sidebar, focused) {
            (Sidebar::Sessions(_), true) => "filter by title, preview, or id…",
            (Sidebar::Sessions(_), false) => "esc to search sessions…",
            (Sidebar::Tasks(_), true) => "filter by member, agent, role…",
            (Sidebar::Tasks(_), false) => "esc to search tasks…",
        };
        chrome::filter_line(&state.filter, placeholder, focused, width, styles)
    };
    frame
        .buffer_mut()
        .set_line(area.x, area.y, &line, area.width);
    if area.height < 2 {
        return (0, Vec::new());
    }
    let tabs = draw_tabs(frame, area, styles, view.counts, sidebar.scope);
    if area.height < LIST_HEADER_ROWS {
        return (0, tabs);
    }
    chrome::draw_rule(
        frame.buffer_mut(),
        area.x,
        area.y + 2,
        area.width,
        focused,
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
    let len = match &view.shown {
        Rows::Sessions(rows) => rows.len(),
        Rows::Tasks(rows) => rows.len(),
    };
    if len == 0 {
        frame.buffer_mut().set_line(
            list.x,
            list.y,
            &chrome::styled(view.empty, styles.dim()),
            list.width,
        );
        return (0, tabs);
    }

    let (first, slots) = split::list_window(
        view.selected.filter(|_| !state.free_scroll),
        len,
        usize::from(list.height),
        ITEM_HEIGHT,
        state.scroll,
    );
    let thumb = crate::app::scrollbar::thumb(
        usize::from(list.height),
        len.saturating_mul(ITEM_HEIGHT),
        first.saturating_mul(ITEM_HEIGHT),
    );
    let content_w = if thumb.is_some() {
        list.width.saturating_sub(1)
    } else {
        list.width
    };
    // Draw a partially visible final item too, so every hit maps to drawn rows.
    let slots = slots.max(usize::from(list.height).div_ceil(ITEM_HEIGHT));
    for (slot, index) in (first..len).take(slots).enumerate() {
        let y = list.y + (slot * ITEM_HEIGHT) as u16;
        let row = Rect {
            x: list.x,
            y,
            width: content_w,
            height: (list.bottom() - y).min(ITEM_HEIGHT as u16),
        };
        let selected = view.selected == Some(index);
        let lines = list_item(app, view, index, usize::from(content_w), styles);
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
    counts: SessionScopeCounts,
    scope: SessionScope,
) -> Vec<(Rect, SessionScope)> {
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
        scope,
        styles,
    );
    hits
}

fn list_item(
    app: &App,
    view: &ListView<'_>,
    index: usize,
    width: usize,
    styles: Styles,
) -> [Line<'static>; 2] {
    let selected = view.selected == Some(index);
    let (glyph, color, prefix, label, agent, short_id, active, activity) = match &view.shown {
        Rows::Sessions(rows) => {
            let info = rows[index];
            let live = app.resident.find(&session_target(info));
            let state = sheets::session_state_badge(live, info);
            (
                state.glyph.trim_end(),
                tone_style(state.glyph_tone, styles),
                if info.tree_parent.is_some() {
                    "↳ "
                } else {
                    ""
                },
                session_display_label(info).into_owned(),
                agent_label(app, &info.agent_id),
                short_session_id(info.id.as_str()),
                app.session_status(info).is_active(),
                Some(info.last_activity_at),
            )
        }
        Rows::Tasks(rows) => {
            let item = rows[index];
            let (glyph, color) = item.glyph(app, styles);
            (
                glyph,
                color,
                "",
                item.title(),
                item.agent_name(app)
                    .or_else(|| item.role_name(app))
                    .unwrap_or_default(),
                item.short_id(),
                item.is_active(app),
                item.last_activity_at(app),
            )
        }
    };
    let recent = active || activity.is_some_and(|at| sheets::is_recent_session(at, view.now));
    let age = activity
        .map(|at| sheets::relative_age(at, view.now))
        .unwrap_or_default();
    let age_width = wrap::width(&age);
    let rail = if selected { "▎" } else { " " };
    let rail_style = if selected {
        styles.accent()
    } else {
        Style::default()
    };
    let lead = 2 + wrap::width(prefix) + wrap::width(glyph);
    let title = wrap::truncate(
        &wrap::sanitize(&label),
        width.saturating_sub(lead + age_width + usize::from(age_width > 0)),
    );
    let padding = width.saturating_sub(lead + wrap::width(&title) + age_width);
    let title_line = Line::from(vec![
        Span::styled(rail, rail_style),
        Span::styled(prefix, styles.faint()),
        Span::styled(glyph, color),
        Span::raw(" "),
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

    // Reserve the rail, two spaces, separator and short ID before clipping the label.
    let agent = wrap::truncate(
        &wrap::sanitize(&agent),
        width.saturating_sub(3 + 3 + wrap::width(short_id)),
    );
    let mut meta = vec![Span::styled(rail, rail_style), Span::raw("  ")];
    if !agent.is_empty() {
        meta.push(Span::styled(format!("{agent} · "), styles.dim()));
    }
    meta.push(Span::styled(short_id.to_owned(), styles.dim()));
    [title_line, Line::from(meta)]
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

pub(super) type UsageActionsLine = (
    Line<'static>,
    Option<(usize, usize)>,
    Option<(usize, usize)>,
);

/// Reserve the same title, optional metadata pair and focus rule for both sidebars.
pub(super) fn draw_detail_header(
    frame: &mut Frame,
    mut body: Rect,
    styles: Styles,
    title: &Line<'_>,
    focused: bool,
    metadata: impl FnOnce(usize) -> (Line<'static>, UsageActionsLine),
) -> (Rect, Option<Rect>, Option<Rect>) {
    if body.is_empty() {
        return (body, None, None);
    }
    draw_row(frame, &mut body, title);
    let mut tasks_hit = None;
    let mut inbox_hit = None;
    if body.height >= 4 {
        let (identity, (usage, tasks, inbox)) = metadata(usize::from(body.width));
        draw_row(frame, &mut body, &identity);
        let row = draw_row(frame, &mut body, &usage);
        let hit = |(start, end): (usize, usize)| {
            let end = end.min(usize::from(row.width));
            (start < end).then(|| Rect::new(row.x + start as u16, row.y, (end - start) as u16, 1))
        };
        tasks_hit = tasks.and_then(hit);
        inbox_hit = inbox.and_then(hit);
    }
    if body.height > 0 {
        chrome::draw_rule(
            frame.buffer_mut(),
            body.x,
            body.y,
            body.width,
            focused,
            styles,
        );
        body.y += 1;
        body.height -= 1;
    }
    (body, tasks_hit, inbox_hit)
}

fn draw_row(frame: &mut Frame, area: &mut Rect, line: &Line<'_>) -> Rect {
    let row = Rect { height: 1, ..*area };
    frame.buffer_mut().set_line(row.x, row.y, line, row.width);
    area.y += 1;
    area.height = area.height.saturating_sub(1);
    row
}

pub(super) fn focus_badge(focus: TaskFocus) -> &'static str {
    match focus {
        TaskFocus::List => "",
        TaskFocus::Detail => " · scrolling",
        TaskFocus::Composer => " · messaging",
    }
}

pub(super) fn runtime_tags(
    mode: Option<StorageMode>,
    residency: Option<Residency>,
) -> Vec<&'static str> {
    let mut tags = Vec::new();
    if mode == Some(StorageMode::Memory) {
        tags.push("mem");
    }
    match residency {
        Some(Residency::Unloaded) => tags.push("unloaded"),
        Some(Residency::Loading) => tags.push("loading"),
        Some(Residency::Unloading) => tags.push("unloading"),
        Some(Residency::Loaded) | None => {}
    }
    tags
}

pub(super) fn usage_text(summary: SessionUsageSummaryState, sep: &str) -> Option<String> {
    match summary {
        SessionUsageSummaryState::Ready {
            input,
            generated_output,
            cache_read,
        } => Some(format!(
            "In {}{sep}Out {}{sep}Cache {}",
            format_compact_tokens(input),
            format_compact_tokens(generated_output),
            format_compact_tokens(cache_read)
        )),
        SessionUsageSummaryState::Failed => Some("Usage unavailable".to_owned()),
        SessionUsageSummaryState::Loading => Some("Loading…".to_owned()),
        SessionUsageSummaryState::None => None,
    }
}

/// Formats an inline clickable inbox badge (`⚠ 1⇥ 2↳ · ctrl+i`).
pub(super) fn inline_inbox_spans(
    counts: (usize, usize),
    reason: &str,
    styles: Styles,
) -> Vec<Span<'static>> {
    let mut parts = Vec::new();
    if counts.0 > 0 {
        parts.push(format!("{}⇥", counts.0));
    }
    if counts.1 > 0 {
        parts.push(format!("{}↳", counts.1));
    }
    let mut label = format!("⚠ {}", parts.join(" "));
    if !reason.is_empty() && reason != "queued" {
        label.push_str(&format!(" ({reason})"));
    }
    vec![
        Span::styled(label, styles.warning()),
        Span::styled(" · ctrl+i", styles.accent()),
    ]
}
