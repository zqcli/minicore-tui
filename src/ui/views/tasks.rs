//! The `Ctrl+B` / `/tasks` async tasks workspace: a searchable task list beside
//! the real, interactive child conversation (`Working`/`Worked`, folding,
//! scrolling, and direct child messaging from the bottom composer), built on
//! the shared [`super::split`] two-pane engine.

use minicore_host_protocol::{ReasoningPreference, Residency, SessionRef, StorageMode};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use crate::app::overlay::{AsyncTaskItem, TaskFocus, async_tasks, matching_async_tasks};
use crate::app::{App, Overlay};
use crate::transcript::{TokenTotals, layout::Fold};
use crate::ui::chrome;
use crate::ui::panel::truncate;
use crate::ui::theme::Styles;
use crate::usage::format_compact_tokens;
use crate::wrap;

use super::chrome as draw_chrome;
use super::split;
pub use super::split::MIN_SPLIT_WIDTH;

/// Base width in cells of the searchable task list beside the child conversation.
const LIST_COLUMN: u16 = 38;
pub const ITEM_HEIGHT: usize = 3;

pub(super) fn list_column_width(viewport_width: u16) -> u16 {
    if viewport_width >= 120 {
        ((u32::from(viewport_width) * 30) / 100).clamp(38, 46) as u16
    } else {
        LIST_COLUMN
    }
}

/// Renders the `Ctrl+B` Async Tasks workspace directly from `&mut App` so its
/// right pane updates the incremental child transcript cache and hit geometry.
pub fn render(frame: &mut Frame, area: Rect, styles: Styles, app: &mut App) {
    let Overlay::Delegations {
        filter,
        selected,
        focus,
        detail_open,
        ..
    } = &app.overlay
    else {
        return;
    };
    let filter = filter.clone();
    let selected = *selected;
    let focus = *focus;
    let detail_open = *detail_open;

    app.task_inspector.hit.reset(ITEM_HEIGHT);
    app.task_inspector.inbox_hit = None;
    app.task_inspector.tasks_hit = None;
    app.task_inspector.tab_hits.clear();
    app.task_inspector.fallback_scrollbar = None;

    let top = super::top_chrome_rows(area.height);
    let body = Rect {
        y: area.y + top,
        height: area.height.saturating_sub(top + 1),
        ..area
    };
    let list_visible = !body.is_empty()
        && (split::is_split(body.width, body.height) || (!detail_open && focus == TaskFocus::List));

    let (
        title,
        list_rows,
        list_first,
        selected,
        total,
        needs_more,
        header_line,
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
        let all = async_tasks(app);
        let matched = matching_async_tasks(app, &all, &filter);
        let crate::app::overlay::TaskCounts {
            needs_input,
            running,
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

        let root_ref = app.resident.current().map(|session| session.address());
        let task_names: std::collections::HashMap<String, String> = all
            .iter()
            .filter_map(|item| {
                item.task_name()
                    .map(|name| (item.session_id().to_owned(), name.to_owned()))
            })
            .collect();

        let selected = app.inspector_index(&matched, selected);
        let current = selected.map(|index| matched[index]);

        let list_col = list_column_width(area.width);
        let (list_first, visible_slots) = if list_visible {
            split::list_window(
                selected.unwrap_or(0),
                matched.len(),
                usize::from(body.height.saturating_sub(2)),
                ITEM_HEIGHT,
            )
        } else {
            (0, 0)
        };
        let rows: Vec<ListRow> = matched
            .iter()
            .skip(list_first)
            .take(visible_slots)
            .map(|item| {
                let (glyph, glyph_style) = item.glyph(app, styles);
                let elapsed = if item.is_running(app)
                    && !item.is_paused(app)
                    && let Some((target, false)) = item.open_target()
                    && let Some(session) = app.resident.find(&target)
                    && let Some(live) = &session.live
                {
                    crate::ui::status::minutes(live.started.elapsed())
                } else {
                    String::new()
                };
                ListRow {
                    glyph,
                    glyph_style,
                    title: item.title(),
                    elapsed,
                    meta_line: item.meta_line(app, root_ref.as_ref(), &task_names),
                    status_line: item.status_line(app),
                    needs_input: item.needs_input(app),
                    is_failed: item.is_failed(app),
                    is_paused: item.is_paused(app),
                    is_compacting: item.is_compacting(app),
                    is_idle: item.is_idle(app),
                    is_closed: item.is_closed(app),
                }
            })
            .collect();

        let has_more = app.resident.current().is_some_and(|session| {
            session
                .history
                .as_ref()
                .is_some_and(crate::history::HistoryWindow::has_more)
        });

        let header_line = current
            .map(|item| detail_header(app, item, root_ref.as_ref(), &task_names, focus, styles));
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
            selected,
            all.len(),
            has_more,
            header_line,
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

    let hints: Vec<(&str, &str)> = match focus {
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
            ("ctrl+i", "inbox"),
            ("ctrl+e", "full view"),
            ("ctrl+esc", "interrupt"),
            ("ctrl+y", "copy"),
            ("←/esc", "list"),
        ],
        TaskFocus::List => {
            let mut h = vec![
                ("type", "filter"),
                ("↑↓", "select"),
                ("→/tab", "scroll"),
                ("enter", "message"),
                ("ctrl+i", "inbox"),
                ("ctrl+e", "full view"),
                ("ctrl+g", "goto"),
                ("ctrl+y", "copy"),
            ];
            if !filter.is_empty() {
                h.push(("ctrl+u", "clear"));
            }
            h.push(("esc", "back"));
            h
        }
    };
    let fb = super::feedback(app, styles);
    draw_chrome(frame, area, styles, &title, &hints, fb.as_ref());

    let panes = split::layout_panes(
        frame,
        body,
        list_column_width(area.width),
        detail_open || focus != TaskFocus::List,
        focus == TaskFocus::Detail,
        styles,
    );

    if let Some(list_area) = panes.list {
        app.task_inspector.hit.list_area = list_area;
        app.task_inspector.hit.list_first = render_list(
            frame,
            list_area,
            styles,
            &ListView {
                items: &list_rows,
                first: list_first,
                filter: &filter,
                selected,
                total,
                has_more: needs_more,
                focused: focus == TaskFocus::List,
            },
        );
    }

    let Some(detail_area) = panes.detail else {
        return;
    };
    app.task_inspector.hit.detail_area = detail_area;
    if detail_area.is_empty() {
        return;
    }

    let Some(header) = header_line else {
        let message = if app.task_inspector.target.is_some() {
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

    let mut transcript_area = split::draw_detail_header(
        frame,
        detail_area,
        &header,
        focus == TaskFocus::Detail,
        styles,
    );
    if transcript_area.is_empty() {
        return;
    }

    let target = target_ref
        .as_ref()
        .and_then(|(target, unavailable)| (!unavailable).then_some(target));
    let child = target.and_then(|target| app.resident.find(target));
    let catalog = target.and_then(|target| app.session_summary(target));
    let config = child
        .map(|session| {
            (
                session.info.config.model.as_str(),
                session.info.config.reasoning,
            )
        })
        .or_else(|| catalog.map(|session| (session.model.as_str(), session.reasoning)));
    let (usage, usage_label) = if let Some(target) = target {
        if let Some(result) = app.session_usage_result(target) {
            (
                [
                    (result.tokens.input, false),
                    (result.tokens.generated_output, false),
                    (result.tokens.cache_read, false),
                ],
                "Tokens",
            )
        } else {
            (
                [(None, false); 3],
                if app.usage_reading(target) {
                    "Loading tokens"
                } else {
                    "Usage unavailable"
                },
            )
        }
    } else {
        (preview_usage.counts(), "Observed tokens")
    };
    let state = child
        .map(|session| (session.state.data.mode, session.state.data.residency))
        .or_else(|| catalog.map(|session| (session.mode, session.residency)));
    let mode = (
        state.map(|(mode, _)| mode).or(preview_mode),
        state.map(|(_, residency)| residency),
    );
    let has_inbox = selected_inbox.0 > 0 || selected_inbox.1 > 0;
    let inbox_reason = target.map(|t| crate::app::inbox::wait_reason_for(app, t));
    if transcript_area.height >= 5 + u16::from(needs_input_banner) + u16::from(has_inbox) {
        let buffer = frame.buffer_mut();
        for line in detail_facts(
            (
                selected_agent.as_deref(),
                selected_agent_short.as_deref(),
                selected_role.as_deref(),
            ),
            config,
            (usage, usage_label),
            mode,
            transcript_area.width,
            styles,
        ) {
            buffer.set_line(
                transcript_area.x,
                transcript_area.y,
                &line,
                transcript_area.width,
            );
            transcript_area.y += 1;
            transcript_area.height -= 1;
        }
        if has_inbox && transcript_area.height > 1 {
            let line = inbox_fact_line(
                selected_inbox,
                inbox_reason.unwrap_or("queued"),
                transcript_area.width,
                styles,
            );
            let row_rect = Rect {
                x: transcript_area.x,
                y: transcript_area.y,
                width: transcript_area.width,
                height: 1,
            };
            buffer.set_line(row_rect.x, row_rect.y, &line, row_rect.width);
            app.task_inspector.inbox_hit = Some(row_rect);
            transcript_area.y += 1;
            transcript_area.height -= 1;
        }
    }

    if needs_input_banner {
        transcript_area = draw_waiting_banner(frame, transcript_area, styles);
    }

    if let Some(target) = target
        && app.resident.find(target).is_some()
    {
        render_live_transcript(
            frame,
            transcript_area,
            styles,
            app,
            target,
            "Waiting for child output…",
        );
        return;
    }

    // Fallback while background open settles (~5ms) or for released/unloaded tasks.
    if let Some((target, _)) = &target_ref
        && let Some(card) = crate::app::overlay::task_card(&app.resident, &app.agent_cards, target)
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
            let scrollbar = app.scrollbar_glyph(app.task_inspector.scrollbar_grab.is_some());
            crate::ui::transcript::Pane {
                transcript: &card.transcript,
                layout: &mut app.task_inspector.layout,
                scroll: &mut app.task_inspector.scroll,
                selection: &mut app.selection,
                held: app.task_inspector.held,
                fold: inspector_fold(app.tools_expanded, app.groups_expanded, app.show_reasoning),
                elapsed: app.started.elapsed(),
            }
            .draw_embedded(frame, transcript_area, styles, scrollbar);
            return;
        }
        let lines =
            crate::ui::agent_cards::detail_lines(card, styles, usize::from(transcript_area.width));
        let show_scrollbar = app.scrollbar_shown();
        app.task_inspector.fallback_scrollbar = Some((transcript_area, lines.len()));
        let (clamped, surface) = chrome::render_scrollable_lines_selected(
            frame,
            transcript_area,
            lines.as_slice().into(),
            app.task_inspector.fallback_scroll,
            show_scrollbar,
            app.selection,
            styles,
        );
        app.task_inspector.fallback_scroll = clamped;
        app.view_surface = Some(surface);
        return;
    }

    if let Some(lines) = fallback_lines {
        let show_scrollbar = app.scrollbar_shown();
        app.task_inspector.fallback_scrollbar = Some((transcript_area, lines.len()));
        let (clamped, surface) = chrome::render_scrollable_lines_selected(
            frame,
            transcript_area,
            lines.as_slice().into(),
            app.task_inspector.fallback_scroll,
            show_scrollbar,
            app.selection,
            styles,
        );
        app.task_inspector.fallback_scroll = clamped;
        app.view_surface = Some(surface);
    }
}

pub(super) fn draw_waiting_banner(frame: &mut Frame, area: Rect, styles: Styles) -> Rect {
    if area.height > 1 {
        frame.buffer_mut().set_line(
            area.x,
            area.y,
            &Line::styled(
                "⚠ Waiting for approval or input · press ctrl+e to open and answer",
                styles.warning(),
            ),
            area.width,
        );
        Rect {
            y: area.y + 1,
            height: area.height - 1,
            ..area
        }
    } else {
        area
    }
}

/// Renders the resident conversation through the same layout as the foreground
/// transcript, keeping its layout, selection and scrolling in the inspector.
pub(super) fn render_live_transcript(
    frame: &mut Frame,
    mut area: Rect,
    styles: Styles,
    app: &mut App,
    target: &SessionRef,
    empty_label: &str,
) {
    if area.is_empty() {
        return;
    }
    let Some(session) = app.resident.find(target) else {
        let label = if app.task_inspector.loading.as_ref() == Some(target) {
            "Loading conversation…"
        } else {
            "Conversation unavailable"
        };
        frame.buffer_mut().set_line(
            area.x,
            area.y,
            &chrome::styled(label, styles.dim()),
            area.width,
        );
        return;
    };
    let earlier = if session.loading_older {
        Some("↑ Loading earlier history…".to_owned())
    } else {
        let hidden = session.hidden_items();
        (hidden > 0).then(|| format!("↑ {hidden} earlier items · scroll up or press Home to load"))
    };
    if let Some(note) = earlier
        && area.height > 1
    {
        frame.buffer_mut().set_line(
            area.x,
            area.y,
            &chrome::styled(&note, styles.meta()),
            area.width,
        );
        area.y += 1;
        area.height -= 1;
    }
    let transcript = &session.transcript;
    if transcript.blocks().is_empty() {
        frame.buffer_mut().set_line(
            area.x,
            area.y,
            &chrome::styled(empty_label, styles.dim()),
            area.width,
        );
        return;
    }
    let scrollbar = app.scrollbar_glyph(app.task_inspector.scrollbar_grab.is_some());
    crate::ui::transcript::Pane {
        transcript,
        layout: &mut app.task_inspector.layout,
        scroll: &mut app.task_inspector.scroll,
        selection: &mut app.selection,
        held: app.task_inspector.held,
        fold: inspector_fold(app.tools_expanded, app.groups_expanded, app.show_reasoning),
        elapsed: app.started.elapsed(),
    }
    .draw_embedded(frame, area, styles, scrollbar);
}

fn inspector_fold(expanded: bool, groups_expanded: bool, show_reasoning: bool) -> Fold {
    Fold {
        expanded,
        groups_expanded,
        show_reasoning,
    }
}

fn detail_facts(
    identity: (Option<&str>, Option<&str>, Option<&str>),
    config: Option<(&str, ReasoningPreference)>,
    usage: ([(Option<u64>, bool); 3], &str),
    mode: (Option<StorageMode>, Option<Residency>),
    width: u16,
    styles: Styles,
) -> [Line<'static>; 4] {
    let (agent_name, agent_short, role_name) = identity;
    let agent_display = match (agent_name, agent_short) {
        (Some(name), Some(short)) => format!("Agent {} ({short})", wrap::sanitize(name)),
        (Some(name), None) => format!("Agent {}", wrap::sanitize(name)),
        (None, Some(short)) => format!("Agent #{short}"),
        (None, None) => "Agent —".to_owned(),
    };
    let role_display = role_name
        .map(|role| format!(" · Role {}", wrap::sanitize(role)))
        .unwrap_or_else(|| " · Role —".to_owned());
    let agent_room = usize::from(width).saturating_sub(wrap::width(&role_display));
    let agent_line = Line::from(vec![
        Span::styled(wrap::truncate(&agent_display, agent_room), styles.text()),
        Span::styled(role_display, styles.dim()),
    ]);

    let (model, reasoning) = config
        .map(|(model, level)| (model, crate::ui::sheets::reasoning_label(level)))
        .unwrap_or(("—", "—"));
    let suffix = format!(" · Reasoning {reasoning}");
    let model_width = usize::from(width).saturating_sub(wrap::width(&suffix));
    let model = wrap::sanitize(model);
    let model = wrap::truncate(&format!("Model {model}"), model_width);
    let (totals, usage_label) = usage;
    let [input, output, cache] = totals.map(|(count, missing)| {
        count.map_or_else(
            || "—".to_owned(),
            |n| {
                let mut formatted = format_compact_tokens(Some(n));
                if missing {
                    formatted.push('+');
                }
                formatted
            },
        )
    });
    let storage = mode.0.map_or("—", crate::ui::sheets::storage_label);
    let residency = match mode.1 {
        Some(Residency::Unloaded) => "unloaded",
        Some(Residency::Loading) => "loading",
        Some(Residency::Loaded) => "loaded",
        Some(Residency::Unloading) => "unloading",
        None => "—",
    };
    [
        agent_line,
        Line::from(vec![
            Span::styled(model, styles.text()),
            Span::styled(suffix, styles.dim()),
        ]),
        Line::styled(format!("Storage {storage} · {residency}"), styles.dim()),
        Line::styled(
            wrap::truncate(
                &format!("{usage_label} · In {input} · Out {output} · Cache {cache}"),
                usize::from(width),
            ),
            styles.dim(),
        ),
    ]
}

pub(super) fn inbox_fact_line(
    counts: (usize, usize),
    reason: &str,
    width: u16,
    styles: Styles,
) -> Line<'static> {
    let mut parts = Vec::new();
    if counts.0 > 0 {
        parts.push(format!("{} steer", counts.0));
    }
    if counts.1 > 0 {
        parts.push(format!("{} follow-up", counts.1));
    }
    let summary = format!("Inbox · {} ({reason}) · ", parts.join(" · "));
    let hint = "ctrl+i";
    let room = usize::from(width).saturating_sub(wrap::width(hint));
    Line::from(vec![
        Span::styled(wrap::truncate(&summary, room), styles.warning()),
        Span::styled(hint, styles.accent()),
    ])
}

fn detail_header(
    app: &App,
    item: &AsyncTaskItem<'_>,
    root: Option<&minicore_host_protocol::SessionRef>,
    names: &std::collections::HashMap<String, String>,
    focus: TaskFocus,
    styles: Styles,
) -> Line<'static> {
    let (glyph, glyph_style) = item.glyph(app, styles);
    let focus_badge = match focus {
        TaskFocus::List => "",
        TaskFocus::Detail => " · scrolling",
        TaskFocus::Composer => " · messaging",
    };
    let status_style = crate::ui::agent_cards::status_style_for(
        item.effective_status(app),
        item.effective_last_outcome(app),
        styles,
    );
    let mut spans = vec![
        Span::styled(format!("{glyph} "), glyph_style),
        Span::styled(format!("[{}] ", item.kind_label()), styles.meta()),
        Span::styled(item.short_id().to_owned(), styles.bold()),
    ];
    if let Some(name) = item.task_name() {
        spans.push(Span::styled(" · ", styles.meta()));
        spans.push(Span::styled(name.to_owned(), styles.bold()));
    }
    if let Some(by) = item.dispatched_by(root, names) {
        spans.push(Span::styled(" · ", styles.meta()));
        spans.push(Span::styled(by, styles.dim()));
    }
    spans.push(Span::styled(" · ", styles.meta()));
    spans.push(Span::styled(item.status_label(app), status_style));
    spans.push(Span::styled(focus_badge.to_owned(), styles.accent()));
    Line::from(spans)
}

struct ListRow {
    glyph: &'static str,
    glyph_style: Style,
    title: String,
    elapsed: String,
    meta_line: String,
    status_line: String,
    needs_input: bool,
    is_failed: bool,
    is_paused: bool,
    is_compacting: bool,
    is_idle: bool,
    is_closed: bool,
}

struct ListView<'a> {
    items: &'a [ListRow],
    first: usize,
    filter: &'a str,
    selected: Option<usize>,
    total: usize,
    has_more: bool,
    focused: bool,
}

fn render_list(frame: &mut Frame, area: Rect, styles: Styles, list: &ListView<'_>) -> usize {
    let ListView {
        items,
        first,
        filter,
        selected,
        total,
        has_more,
        focused,
    } = *list;
    let placeholder = if focused {
        "filter by member, agent, role…"
    } else {
        "esc to search tasks…"
    };
    let list_body = chrome::draw_filter_header(frame, area, filter, placeholder, focused, styles);
    if list_body.is_empty() {
        return 0;
    }
    let buf = frame.buffer_mut();
    if items.is_empty() {
        let message = if total == 0 {
            if has_more {
                "No async tasks loaded · Home loads earlier history"
            } else {
                "No async tasks in this conversation"
            }
        } else {
            "No matching tasks · ctrl+u clears filter"
        };
        buf.set_line(
            list_body.x,
            list_body.y,
            &chrome::styled(
                &truncate(message, usize::from(list_body.width)),
                styles.dim(),
            ),
            list_body.width,
        );
        return 0;
    }

    let width = usize::from(list_body.width);

    for (slot, item) in items.iter().enumerate() {
        let idx = first + slot;
        let y = list_body.y + (slot * ITEM_HEIGHT) as u16;
        if y >= list_body.bottom() {
            break;
        }
        let is_selected = Some(idx) == selected;
        let row_h = (list_body.bottom() - y).min(ITEM_HEIGHT as u16);
        if is_selected {
            chrome::paint_highlight_band(
                buf,
                Rect {
                    x: list_body.x,
                    y,
                    width: list_body.width,
                    height: row_h,
                },
                styles,
            );
        }
        let prefix = if is_selected { "▎" } else { " " };
        let prefix_style = if is_selected {
            styles.accent()
        } else {
            Style::default()
        };
        let title_style = if is_selected {
            styles.bold()
        } else {
            styles.text()
        };
        let meta_style = if is_selected {
            styles.meta()
        } else {
            styles.dim()
        };
        let elapsed_style = if is_selected {
            styles.text()
        } else {
            styles.faint()
        };
        let elapsed_width = wrap::width(&item.elapsed);
        let right_reserve = if elapsed_width > 0 {
            elapsed_width + 1
        } else {
            0
        };
        // Row 1: `▎ ● <full task/member title>   <elapsed>`
        let leading = 1 + 1 + wrap::width(item.glyph) + 1;
        let title_room = width.saturating_sub(leading + right_reserve).max(4);
        let title = truncate(&item.title, title_room);
        let used = leading + wrap::width(&title);
        let mut line1_spans = vec![
            Span::styled(prefix, prefix_style),
            Span::raw(" "),
            Span::styled(item.glyph, item.glyph_style),
            Span::raw(" "),
            Span::styled(title, title_style),
        ];
        if elapsed_width > 0 {
            let pad = width.saturating_sub(used + elapsed_width).max(1);
            line1_spans.push(Span::raw(" ".repeat(pad)));
            line1_spans.push(Span::styled(item.elapsed.clone(), elapsed_style));
        }
        buf.set_line(list_body.x, y, &Line::from(line1_spans), list_body.width);

        // Row 2: `▎   <Agent/Role · #short_id · from parent>`
        if y + 1 < list_body.bottom() {
            let meta = truncate(&item.meta_line, width.saturating_sub(4));
            let line2 = Line::from(vec![
                Span::styled(prefix, prefix_style),
                Span::raw("   "),
                Span::styled(meta, meta_style),
            ]);
            buf.set_line(list_body.x, y + 1, &line2, list_body.width);
        }

        // Row 3: `▎   <live status · tool rounds · inbox badge>`
        if y + 2 < list_body.bottom() {
            let status_style = if item.needs_input || item.is_paused {
                styles.warning()
            } else if item.is_failed {
                styles.failure()
            } else if item.is_compacting {
                styles.accent()
            } else if item.is_closed {
                styles.faint()
            } else if item.is_idle {
                if is_selected {
                    styles.text()
                } else {
                    styles.dim()
                }
            } else if is_selected {
                styles.text()
            } else {
                styles.accent()
            };
            let status = truncate(&item.status_line, width.saturating_sub(4));
            let line3 = Line::from(vec![
                Span::styled(prefix, prefix_style),
                Span::raw("   "),
                Span::styled(status, status_style),
            ]);
            buf.set_line(list_body.x, y + 2, &line3, list_body.width);
        }
    }
    first
}
