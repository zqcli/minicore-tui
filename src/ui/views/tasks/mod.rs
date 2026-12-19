//! The `Ctrl+B` / `/tasks` async tasks workspace: a searchable task list beside
//! the real, interactive child conversation (`Working`/`Worked`, folding,
//! scrolling, and direct child messaging from the bottom composer), built on
//! the shared [`super::split`] two-pane engine.

use minicore_host_protocol::{ReasoningPreference, Residency, SessionRef, StorageMode};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};

use crate::app::overlay::{AsyncTaskItem, SessionScope, TaskFocus};
use crate::app::{App, Sidebar};
use crate::transcript::layout::Fold;
use crate::ui::chrome;
use crate::ui::theme::Styles;
use crate::usage::format_compact_tokens;
use crate::wrap;

use super::{sidebar_list as list, split};

pub use super::split::MIN_SPLIT_WIDTH;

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
    let Some(sidebar @ Sidebar::Tasks(_)) = &mut app.sidebar else {
        return;
    };
    let panes = list::sidebar_panes(frame, area, styles, sidebar, detail_bottom_reserve);
    app.tasks_sidebar_mut().unwrap().fallback.fallback_scrollbar = None;
    let tb = app.tasks_sidebar().unwrap();
    let root = tb.root.clone();
    let focus = tb.focus;
    let filter = tb.list.filter.as_str();
    let detail_area = panes.detail.filter(|area| !area.is_empty());

    let (list, detail) = {
        let now_ms = minicore_host_protocol::Timestamp::now().unix_milliseconds();
        let all = app.task_sidebar_rows();
        let matched = app.filter_picker_tasks(&all, tb.scope, filter, now_ms);
        let counts = crate::app::overlay::task_counts(app, &all);
        let mut summary = Vec::new();
        for (count, label) in [
            (counts.needs_input, "needs input"),
            (counts.running, "running"),
            (counts.blocked, "blocked"),
            (counts.paused, "paused"),
            (counts.failed, "failed"),
            (counts.idle, "idle"),
            (counts.closed, "closed"),
        ] {
            if count > 0 {
                summary.push(format!("{count} {label}"));
            }
        }
        if summary.is_empty() {
            summary.push("0 tasks".to_owned());
        }
        if !filter.trim().is_empty() {
            summary.push(format!("showing {}/{}", matched.len(), all.len()));
        }
        let title = format!("Async Tasks · {}", summary.join(" · "));

        let selected = tb.selected_index(&matched);
        let item = selected.map(|index| matched[index]);
        let target =
            item.and_then(|item| item.live_target(tb.fallback.unavailable_target.as_ref()));
        let hints = crate::ui::status::sidebar_hints(app, item.is_some(), target);
        split::sidebar_chrome(frame, area, styles, &title, &hints);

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

        // Paint while the rows are borrowed; only the transcript needs mutable App access.
        let detail = detail_area.and_then(|area| {
            let Some(item) = item else {
                frame.buffer_mut().set_line(
                    area.x,
                    area.y,
                    &chrome::styled(empty, styles.dim()),
                    area.width,
                );
                return None;
            };
            let header = detail_header(app, item, focus, styles);
            let (body, _, inbox_hit) = list::draw_detail_header(
                frame,
                area,
                styles,
                &header,
                focus != TaskFocus::List,
                |width| detail_metadata(app, item, &all, &root, target, width, styles),
            );
            let live = target.is_some_and(|target| {
                app.resident
                    .current()
                    .is_some_and(|session| session.address() == *target)
            });
            Some((body, inbox_hit, live, item.open_target()))
        });
        (list, detail)
    };

    list::record_list(app, list);
    let Some((mut transcript_area, inbox_hit, live, target_ref)) = detail else {
        return;
    };
    if let Some(hit) = inbox_hit
        && let Some(tb) = app.tasks_sidebar_mut()
    {
        tb.inbox_hit = Some(hit);
    }
    if transcript_area.is_empty() {
        return;
    }

    if live {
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
    let mut fallback_lines = None;
    if let Some((target, _)) = &target_ref {
        let grabbing = app
            .tasks_sidebar()
            .is_some_and(|tb| tb.fallback.scrollbar_grab.is_some());
        let scrollbar = app.scrollbar_glyph(grabbing);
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
            fallback_lines = Some(crate::ui::agent_cards::detail_lines(
                card,
                styles,
                usize::from(transcript_area.width),
            ));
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

fn detail_header(
    app: &App,
    item: &AsyncTaskItem<'_>,
    focus: TaskFocus,
    styles: Styles,
) -> Line<'static> {
    let (glyph, glyph_style) = item.glyph(app, styles);
    let focus_badge = list::focus_badge(focus);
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
        spans.push(Span::styled(format!(" #{}", item.short_id()), styles.dim()));
    } else {
        spans.push(Span::styled(item.short_id().to_owned(), styles.bold()));
    }
    spans.push(Span::styled(" · ", styles.meta()));
    spans.push(Span::styled(item.status_label(app), status_style));
    spans.push(Span::styled(focus_badge.to_owned(), styles.accent()));
    Line::from(spans)
}

fn detail_metadata(
    app: &App,
    item: &AsyncTaskItem<'_>,
    all: &[AsyncTaskItem<'_>],
    root: &SessionRef,
    target: Option<&SessionRef>,
    width: usize,
    styles: Styles,
) -> (Line<'static>, list::UsageActionsLine) {
    let AsyncTaskItem::Agent(card) = item;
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
    let usage = if let Some(target) = target {
        list::usage_text(app.session_usage_summary(target), " · ")
            .unwrap_or_else(|| "In — · Out — · Cache —".to_owned())
    } else {
        let totals = card.transcript.token_totals();
        let [input, output, cache] = totals.counts().map(|(count, missing)| {
            let mut formatted = format_compact_tokens(count);
            if missing && count.is_some() {
                formatted.push('+');
            }
            formatted
        });
        format!("In {input} · Out {output} · Cache {cache}")
    };
    let state = child
        .map(|session| (session.state.data.mode, session.state.data.residency))
        .or_else(|| catalog.map(|session| (session.mode, session.residency)));
    let mode = (
        state
            .map(|(mode, _)| mode)
            .or_else(|| card.state.as_ref().map(|state| state.data.mode)),
        state.map(|(_, residency)| residency),
    );
    let identity_line = compact_identity_line(
        (
            item.agent_name(app).as_deref(),
            item.agent_short_id(),
            item.role_name(app).as_deref(),
        ),
        config,
        item.dispatched_by(root, all).as_deref(),
        mode,
        width,
        styles,
    );
    let inbox = item.pending_inbox(app);
    let badge = (inbox != (0, 0)).then(|| {
        let reason = target.map_or("queued", |t| crate::app::inbox::wait_reason_for(app, t));
        (inbox, reason)
    });
    let (usage_line, inbox_cols) = compact_usage_and_inbox_line(&usage, badge, width, styles);
    (identity_line, (usage_line, None, inbox_cols))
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
    let tags = list::runtime_tags(mode.0, mode.1);
    parts.extend(tags.into_iter().map(str::to_owned));
    Line::styled(wrap::truncate(&parts.join(" · "), width), styles.dim())
}

fn compact_usage_and_inbox_line(
    usage_text: &str,
    inbox: Option<((usize, usize), &str)>,
    width: usize,
    styles: Styles,
) -> (Line<'static>, Option<(usize, usize)>) {
    let Some((counts, reason)) = inbox else {
        return (
            Line::styled(wrap::truncate(usage_text, width), styles.dim()),
            None,
        );
    };
    let badge = list::inline_inbox_spans(counts, reason, styles);
    let badge_w: usize = badge.iter().map(|s| wrap::width(&s.content)).sum();
    if badge_w >= width {
        return (Line::from(badge), Some((0, width)));
    }
    let left_room = width.saturating_sub(badge_w + 3);
    let mut spans = Vec::new();
    let mut cursor = 0;
    if left_room >= 8 {
        let left = wrap::truncate(usage_text, left_room);
        cursor += wrap::width(&left);
        spans.push(Span::styled(left, styles.dim()));
        spans.push(Span::styled(" · ", styles.faint()));
        cursor += 3;
    }
    let start = cursor;
    spans.extend(badge);
    (Line::from(spans), Some((start, start + badge_w)))
}
