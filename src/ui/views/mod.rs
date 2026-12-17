//! Full-screen views: diff, help, error details, context and session facts. Each
//! replaces the transcript area right of its gutter and keeps the footer; the
//! app owns scrolling and selection.

pub mod context;
pub mod diff;
mod error;
pub(crate) mod extension_view;
pub mod help;
mod mermaid;
pub mod page;
pub(super) mod pty_panel;
pub mod remote;
pub mod sessions;
mod sidebar_list;
pub mod split;
pub mod tasks;
pub mod tree;
pub mod usage;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};

use crate::app::commands::COMMANDS;
use crate::app::{App, Overlay};
use crate::usage::{ContextUsage, format_compact_tokens};

use super::chrome as ui_chrome;
use super::theme::Styles;

pub use ui_chrome::{key_hints, styled};

/// Fit whole actions in priority order, reserving the exit on either bar.
fn fitted_hints(hints: &[(&str, &str)], mut room: usize, styles: Styles) -> Line<'static> {
    let hint_width = |&(key, action): &(&str, &str)| {
        crate::wrap::width(key) + usize::from(!action.is_empty()) + crate::wrap::width(action)
    };
    let mut visible_hints = Vec::with_capacity(hints.len());
    let exit = hints
        .iter()
        .find(|item| item.0 == "esc" && hint_width(item) <= room);
    if let Some(exit) = exit {
        room = room.saturating_sub(hint_width(exit) + 2);
    }
    for item in hints.iter().filter(|item| item.0 != "esc") {
        let width = hint_width(item);
        if width <= room {
            visible_hints.push(*item);
            room = room.saturating_sub(width + 2);
        }
    }
    visible_hints.extend(exit.copied());
    Line::from(key_hints(&visible_hints, styles))
}

pub(super) fn draw_bottom_bar(
    frame: &mut Frame,
    area: Rect,
    hints: &[(&str, &str)],
    styles: Styles,
) {
    if area.height <= 1 {
        return;
    }
    let line = fitted_hints(hints, usize::from(area.width), styles);
    frame
        .buffer_mut()
        .set_line(area.x, area.bottom() - 1, &line, area.width);
}

/// Paint the top title row and full-width divider.
pub(super) fn top_chrome(frame: &mut Frame, area: Rect, styles: Styles, title: &str) {
    let (name, context) = title.split_once(" · ").unwrap_or((title, ""));
    let mut spans = vec![
        Span::styled("← ", styles.meta()),
        Span::styled(name.to_owned(), styles.bold()),
    ];
    if !context.is_empty() {
        spans.push(Span::styled(format!(" · {context}"), styles.meta()));
    }
    let buffer = frame.buffer_mut();
    buffer.set_line(area.x, area.y, &Line::from(spans), area.width);
    if area.height >= 4 {
        ui_chrome::draw_rule(buffer, area.x, area.y + 1, area.width, false, styles);
    }
}

/// The title row with its context in meta colour, a subtle divider rule below
/// it when room allows, and the bottom key hints.
pub(super) fn chrome(
    frame: &mut Frame,
    area: Rect,
    styles: Styles,
    title: &str,
    hints: &[(&str, &str)],
) {
    top_chrome(frame, area, styles, title);
    draw_bottom_bar(frame, area, hints, styles);
}

/// Number of header chrome rows painted at the top of a full-screen view.
pub(crate) fn top_chrome_rows(height: u16) -> u16 {
    if height >= 4 { 2 } else { 1 }
}

/// Draws whichever view owns the transcript area; false when none is open.
pub fn draw(frame: &mut Frame, area: Rect, app: &mut App, styles: Styles) -> bool {
    draw_with_reserve(frame, area, app, styles, 0)
}

/// Like [`draw`], reserving `detail_bottom_reserve` rows at the bottom of the
/// right detail column in wide split conversation views (`/sessions`, `/tasks`)
/// so the left sidebar extends full height while the dock lives in the right pane.
pub fn draw_with_reserve(
    frame: &mut Frame,
    area: Rect,
    app: &mut App,
    styles: Styles,
    detail_bottom_reserve: u16,
) -> bool {
    let area = super::gutter(area);
    if let Overlay::SessionInfo { scroll } = app.overlay {
        let lines = session_info_lines(
            app,
            styles,
            usize::from(area.width.saturating_sub(2)).max(1),
        );
        let (clamped, _, surface) = page::render(
            frame,
            area,
            styles,
            page::Page {
                title: "Session",
                hints: &[
                    ("c", "copy id"),
                    ("r", "refresh view"),
                    ("l/u", "load/unload"),
                    ("x", "close"),
                    ("esc", "back"),
                ],
                filter: None,
                lines: &lines,
                scroll,
                selection: app.view.selection,
            },
        );
        if let Overlay::SessionInfo { scroll } = &mut app.overlay {
            *scroll = clamped;
        }
        app.view.view_surface = Some(surface);
        return true;
    }
    if let Overlay::Remote { show_key, scroll } = app.overlay {
        let (clamped, surface) = remote::render(
            frame,
            area,
            styles,
            app,
            show_key,
            scroll,
            app.view.selection,
        );
        if let Overlay::Remote { scroll, .. } = &mut app.overlay {
            *scroll = clamped;
        }
        app.view.view_surface = Some(surface);
        return true;
    }
    let selection = app.view.selection;
    let target_session = app.resident.current();
    let declared_window = target_session.and_then(|s| app.declared_context_window(s));
    if matches!(app.overlay, Overlay::Context { .. }) {
        let mut scroll = match app.overlay {
            Overlay::Context { scroll } => scroll,
            _ => 0,
        };
        let surface = context::render(
            frame,
            area,
            styles,
            target_session,
            declared_window,
            &mut scroll,
            selection,
        );
        if let Overlay::Context { scroll: dst } = &mut app.overlay {
            *dst = scroll;
        }
        app.view.view_surface = Some(surface);
        return true;
    }
    match &mut app.overlay {
        Overlay::ExtensionView(panel) => {
            app.view.view_surface = Some(extension_view::render(
                frame, area, styles, panel, selection,
            ));
        }
        Overlay::Mermaid(view) => {
            mermaid::render(frame, area, styles, view);
            app.view.view_surface = None;
        }
        Overlay::Diff(diff) => {
            app.view.view_surface = diff::render_selected(frame, area, styles, diff, selection);
        }
        Overlay::Help(list) => {
            app.view.view_surface = Some(help::render(
                frame,
                area,
                styles,
                COMMANDS,
                &mut list.scroll,
                &list.filter,
                selection,
            ));
        }
        Overlay::Error {
            text,
            scroll,
            visible_rows,
        } => {
            app.view.view_surface = Some(error::render(
                frame,
                area,
                styles,
                text,
                scroll,
                visible_rows,
                selection,
            ));
        }
        Overlay::Usage(_) => {
            app.draw_usage_view(frame, area, styles);
        }
        _ => match app.sidebar {
            Some(crate::app::Sidebar::Sessions(_)) => {
                sessions::render_with_reserve(frame, area, styles, app, detail_bottom_reserve);
                return true;
            }
            Some(crate::app::Sidebar::Tasks(_)) => {
                tasks::render_with_reserve(frame, area, styles, app, detail_bottom_reserve);
                return true;
            }
            None => return false,
        },
    }
    true
}

fn session_info_lines(app: &App, styles: Styles, width: usize) -> Vec<Line<'static>> {
    let Some(session) = app.resident.current() else {
        return vec![styled("No session is open", styles.dim())];
    };
    let info = &session.info;
    let declared_window = app.declared_context_window(session);
    let context = ContextUsage::from_context(session.context.as_ref(), declared_window)
        .with_live(session.live.as_ref(), declared_window);
    let tokens = session
        .context
        .as_ref()
        .and_then(|context| context.data.history.as_ref())
        .and_then(|history| history.latest_response.as_ref())
        .map_or_else(|| "not reported".to_owned(), context::response_usage_text);
    let mut identity = vec![
        ("id", info.id.to_string(), None),
        (
            "agent",
            format!(
                "{} · {}",
                super::sheets::agent_label(app, &info.agent_id),
                info.agent_id
            ),
            None,
        ),
        (
            "title",
            info.title
                .clone()
                .unwrap_or_else(|| "Untitled session".into()),
            None,
        ),
        (
            "workspace",
            info.config
                .workspace
                .as_ref()
                .map_or_else(|| "none".into(), |workspace| workspace.path.clone()),
            None,
        ),
    ];
    if let Some(parent) = &info.tree_parent {
        identity.push((
            "tree parent",
            format!("{} / {}", parent.agent_id, parent.session_id),
            None,
        ));
    }
    if let Some(source) = &info.forked_from {
        identity.push((
            "copied from",
            format!(
                "{} / {} @ {}",
                source.session.agent_id,
                source.session.session_id,
                source.turn_id.as_ref().map_or("root", |id| id.as_str())
            ),
            None,
        ));
    }
    let status = session.status();
    let status_text = match session.last_outcome() {
        Some(outcome) => {
            let outcome_str = match outcome {
                minicore_host_protocol::TurnOutcome::Completed => "completed",
                minicore_host_protocol::TurnOutcome::Failed => "failed",
                minicore_host_protocol::TurnOutcome::Cancelled => "cancelled",
            };
            format!("{} (last turn: {outcome_str})", status.as_str())
        }
        None => status.as_str().to_owned(),
    };
    let status_style =
        crate::ui::agent_cards::status_style_for(Some(status), session.last_outcome(), styles);
    let state = vec![
        ("status", status_text, Some(status_style)),
        (
            "storage",
            super::sheets::storage_label(info.mode).to_owned(),
            None,
        ),
        (
            "lifecycle",
            format!("{:?}", session.state.data.lifecycle).to_lowercase(),
            None,
        ),
        (
            "residency",
            format!("{:?}", session.state.data.residency).to_lowercase(),
            None,
        ),
        (
            "scheduling",
            format!("{:?}", session.state.data.scheduling).to_lowercase(),
            None,
        ),
        (
            "approval",
            match info.config.execution.approval {
                minicore_host_protocol::ApprovalMode::Ask => "ask",
                minicore_host_protocol::ApprovalMode::Auto => "auto",
            }
            .to_owned(),
            match info.config.execution.approval {
                minicore_host_protocol::ApprovalMode::Auto => Some(styles.warning()),
                minicore_host_protocol::ApprovalMode::Ask => None,
            },
        ),
    ];
    let mut model = vec![(
        "model",
        format!(
            "{} · {}",
            info.config.model,
            super::sheets::reasoning_label(info.config.reasoning)
        ),
        None,
    )];
    let effective_net = app.effective_network();
    let has_override = app.has_network_override();
    if has_override || effective_net != minicore_host_core::DIRECT_NETWORK {
        let label = if has_override {
            format!("{effective_net} (override)")
        } else {
            effective_net.to_owned()
        };
        model.push(("network", label, Some(styles.accent())));
    }
    model.extend([
        (
            "items",
            session
                .context
                .as_ref()
                .and_then(|context| context.data.history.as_ref())
                .map(|history| history.raw_items.to_string())
                .unwrap_or_else(|| "unknown".to_owned()),
            None,
        ),
        (
            "context",
            context
                .format_ratio(true)
                .unwrap_or_else(|| format_compact_tokens(context.used)),
            None,
        ),
        ("last usage", tokens, None),
    ]);
    let mut lines = vec![ui_chrome::section_header("Identity", styles)];
    lines.extend(ui_chrome::kv_lines(&identity, styles, width));
    lines.push(Line::default());
    lines.push(ui_chrome::section_header("Runtime State", styles));
    lines.extend(ui_chrome::kv_lines(&state, styles, width));
    lines.push(Line::default());
    lines.push(ui_chrome::section_header("Model & Usage", styles));
    lines.extend(ui_chrome::kv_lines(&model, styles, width));
    lines
}

#[test]
fn bottom_bar_reserves_escape_and_fits_only_whole_hints() {
    let styles = Styles::of(super::theme::Palette::dark());
    let hints = [("r", "refresh"), ("c", "copy"), ("esc", "back")];
    for (width, expected) in [
        (15, "esc back"),
        (16, "c copy  esc back"),
        (19, "r refresh  esc back"),
    ] {
        let rows = capture(
            |frame| draw_bottom_bar(frame, frame.area(), &hints, styles),
            width,
            2,
        );
        assert_eq!(rows[1], expected);
    }
}

#[cfg(test)]
fn capture(draw: impl FnOnce(&mut Frame), width: u16, height: u16) -> Vec<String> {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal.draw(|frame| draw(frame)).unwrap();
    let buffer = terminal.backend().buffer().clone();
    buffer
        .content()
        .chunks(width as usize)
        .map(|row| {
            row.iter()
                .map(|cell| cell.symbol())
                .collect::<String>()
                .trim_end()
                .to_owned()
        })
        .collect()
}
