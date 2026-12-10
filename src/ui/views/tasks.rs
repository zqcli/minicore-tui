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

use super::split;
pub use super::split::MIN_SPLIT_WIDTH;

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

    app.task_inspector.hit.reset_with_header(ITEM_HEIGHT, 2);
    app.task_inspector.inbox_hit = None;
    app.task_inspector.tasks_hit = None;
    app.task_inspector.tab_hits.clear();
    app.task_inspector.fallback_scrollbar = None;

    let top = super::top_chrome_rows(area.height);
    let body = Rect {
        y: area.y + top,
        height: area.height.saturating_sub(top),
        ..area
    };
    let list_visible = !body.is_empty()
        && (split::is_split(body.width, body.height) || (!detail_open && focus == TaskFocus::List));
    let current_scroll = app.task_inspector.list_scroll;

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
        let list_body_h = usize::from(body.height.saturating_sub(2));
        let (list_first, visible_slots) = if list_visible {
            let (first, slots) = if app.task_inspector.list_free_scroll {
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
                let agent_hint = item
                    .agent_name(app)
                    .or_else(|| item.role_name(app))
                    .unwrap_or_default();
                let status_text = item.status_line(app);
                let subtitle = if agent_hint.is_empty() {
                    status_text
                } else if status_text.is_empty() {
                    agent_hint
                } else {
                    format!("{agent_hint} · {status_text}")
                };
                ListRow {
                    glyph,
                    glyph_style,
                    title: item.title(),
                    elapsed,
                    subtitle,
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

        let header_line = current.map(|item| detail_header(app, item, focus, styles));
        let dispatched_by =
            current.and_then(|item| item.dispatched_by(root_ref.as_ref(), &task_names));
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
        app.task_inspector.list_scroll = list_first;
        app.task_inspector.hit.list_area = list_area;
        app.task_inspector.hit.list_first = render_list(
            frame,
            list_area,
            styles,
            &ListView {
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

    // Compact 4-row header: Title, Identity/Runtime, Usage + Inbox, then Rule.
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
                None,
            )
        } else if app.usage_reading(target) {
            ([(None, false); 3], Some("Loading tokens…"))
        } else {
            ([(None, false); 3], Some("Usage unavailable"))
        }
    } else {
        (preview_usage.counts(), None)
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

    let mut transcript_area = detail_area;
    let buf = frame.buffer_mut();
    buf.set_line(
        transcript_area.x,
        transcript_area.y,
        &header,
        transcript_area.width,
    );
    transcript_area.y += 1;
    transcript_area.height = transcript_area.height.saturating_sub(1);

    let show_meta = transcript_area.height >= 4 + u16::from(needs_input_banner);
    if show_meta {
        let identity_line = compact_identity_line(
            (
                selected_agent.as_deref(),
                selected_agent_short.as_deref(),
                selected_role.as_deref(),
            ),
            config,
            dispatched_by.as_deref(),
            mode,
            usize::from(transcript_area.width),
            styles,
        );
        buf.set_line(
            transcript_area.x,
            transcript_area.y,
            &identity_line,
            transcript_area.width,
        );
        transcript_area.y += 1;
        transcript_area.height = transcript_area.height.saturating_sub(1);

        let (usage_line, inbox_cols) = compact_usage_and_inbox_line(
            (usage, usage_label),
            has_inbox.then_some((selected_inbox, inbox_reason.unwrap_or("queued"))),
            usize::from(transcript_area.width),
            styles,
        );
        buf.set_line(
            transcript_area.x,
            transcript_area.y,
            &usage_line,
            transcript_area.width,
        );
        if let Some((c0, c1)) = inbox_cols
            && c1 > c0
        {
            let x = transcript_area.x.saturating_add(c0 as u16);
            let w = ((c1 - c0) as u16).min(transcript_area.right().saturating_sub(x));
            app.task_inspector.inbox_hit = Some(Rect::new(x, transcript_area.y, w, 1));
        }
        transcript_area.y += 1;
        transcript_area.height = transcript_area.height.saturating_sub(1);
    }

    if transcript_area.height > 0 {
        chrome::draw_rule(
            buf,
            transcript_area.x,
            transcript_area.y,
            transcript_area.width,
            detail_focused,
            styles,
        );
        transcript_area.y += 1;
        transcript_area.height = transcript_area.height.saturating_sub(1);
    }
    if transcript_area.is_empty() {
        return;
    }

    if needs_input_banner && focus == TaskFocus::List {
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
                "⚠ Waiting for approval or input · press enter to answer",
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

/// Single-line compact identity & runtime row for `/tasks` detail header:
/// `worker (Coder) · gpt-6.2-sol (high) · from root · mem`
fn compact_identity_line(
    identity: (Option<&str>, Option<&str>, Option<&str>),
    config: Option<(&str, ReasoningPreference)>,
    dispatched_by: Option<&str>,
    mode: (Option<StorageMode>, Option<Residency>),
    width: usize,
    styles: Styles,
) -> Line<'static> {
    let (agent_name, agent_short, role_name) = identity;
    let mut head = match (agent_name, agent_short) {
        (Some(name), _) => wrap::sanitize(name).into_owned(),
        (None, Some(short)) => format!("#{short}"),
        (None, None) => "—".to_owned(),
    };
    if let Some(role) = role_name
        && !role.is_empty()
        && !role.eq_ignore_ascii_case(&head)
    {
        head.push_str(&format!(" ({})", wrap::sanitize(role)));
    }
    let mut parts = vec![head];
    if let Some((model, level)) = config {
        parts.push(format!(
            "{} ({})",
            wrap::sanitize(model),
            crate::ui::sheets::reasoning_label(level)
        ));
    }
    if let Some(by) = dispatched_by {
        parts.push(wrap::sanitize(by).into_owned());
    }
    if mode.0 == Some(StorageMode::Memory) {
        parts.push("mem".to_owned());
    }
    if let Some(res) = mode.1
        && res != Residency::Loaded
    {
        let label = match res {
            Residency::Unloaded => "unloaded",
            Residency::Loading => "loading",
            Residency::Unloading => "unloading",
            Residency::Loaded => "",
        };
        if !label.is_empty() {
            parts.push(label.to_owned());
        }
    }
    Line::styled(wrap::truncate(&parts.join(" · "), width), styles.dim())
}

/// Formats an inline clickable inbox badge (`⚠ 1⇥ 2↳ · ctrl+i`) for `/tasks`
/// and `/sessions` detail headers.
pub(super) fn inline_inbox_spans(
    counts: (usize, usize),
    reason: Option<&str>,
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
    if let Some(reason) = reason.filter(|r| !r.is_empty() && *r != "queued") {
        label.push_str(&format!(" ({reason})"));
    }
    vec![
        Span::styled(label, styles.warning()),
        Span::styled(" · ctrl+i", styles.accent()),
    ]
}

fn compact_usage_and_inbox_line(
    usage: ([(Option<u64>, bool); 3], Option<&str>),
    inbox: Option<((usize, usize), &str)>,
    width: usize,
    styles: Styles,
) -> (Line<'static>, Option<(usize, usize)>) {
    let (totals, status_label) = usage;
    let usage_text = if let Some(label) = status_label {
        label.to_owned()
    } else {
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
        format!("In {input} · Out {output} · Cache {cache}")
    };
    let Some((counts, reason)) = inbox else {
        return (
            Line::styled(wrap::truncate(&usage_text, width), styles.dim()),
            None,
        );
    };
    let badge = inline_inbox_spans(counts, Some(reason), styles);
    let badge_w: usize = badge.iter().map(|s| wrap::width(&s.content)).sum();
    if badge_w >= width {
        return (Line::from(badge), Some((0, width)));
    }
    let left_room = width.saturating_sub(badge_w + 3);
    let mut spans = Vec::new();
    let mut cursor = 0;
    if left_room >= 8 {
        let left = wrap::truncate(&usage_text, left_room);
        cursor += wrap::width(&left);
        spans.push(Span::styled(left, styles.dim()));
        spans.push(Span::styled(" · ", styles.faint()));
        cursor += 3;
    }
    let start = cursor;
    spans.extend(badge);
    (Line::from(spans), Some((start, start + badge_w)))
}

fn detail_header(
    app: &App,
    item: &AsyncTaskItem<'_>,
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
    ];
    if let Some(name) = item.task_name() {
        spans.push(Span::styled(name.to_owned(), styles.bold()));
        spans.push(Span::styled(
            format!(" #{}", item.short_id()),
            styles.faint(),
        ));
    } else {
        spans.push(Span::styled(item.short_id().to_owned(), styles.bold()));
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
    subtitle: String,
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
    matched_len: usize,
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
        matched_len,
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

    let thumb = crate::app::scrollbar::thumb(
        usize::from(list_body.height),
        matched_len.saturating_mul(ITEM_HEIGHT),
        first.saturating_mul(ITEM_HEIGHT),
    );
    let content_w = if thumb.is_some() {
        list_body.width.saturating_sub(1)
    } else {
        list_body.width
    };
    let width = usize::from(content_w);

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
                    width: content_w,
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
        // Row 1: `▎ ● <task/member title>   <elapsed>`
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
        buf.set_line(list_body.x, y, &Line::from(line1_spans), content_w);

        // Row 2: `▎   <agent · live status · rounds>`
        if y + 1 < list_body.bottom() {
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
                    styles.meta()
                } else {
                    styles.dim()
                }
            } else if is_selected {
                styles.text()
            } else {
                styles.accent()
            };
            let subtitle = truncate(&item.subtitle, width.saturating_sub(4));
            let line2 = Line::from(vec![
                Span::styled(prefix, prefix_style),
                Span::raw("   "),
                Span::styled(subtitle, status_style),
            ]);
            buf.set_line(list_body.x, y + 1, &line2, content_w);
        }
    }
    if let Some(thumb) = thumb {
        chrome::draw_scrollbar(
            buf,
            list_body.right().saturating_sub(1),
            list_body.y,
            usize::from(list_body.height),
            thumb,
            styles,
        );
    }
    first
}
