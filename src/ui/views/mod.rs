//! Full-screen views: diff, help, error details, context and session facts. Each
//! replaces the transcript area right of its gutter and keeps the footer; the
//! app owns scrolling and selection.

pub mod context;
pub mod diff;
mod error;
pub mod help;
mod mermaid;
pub mod page;
pub mod remote;
pub mod sessions;
pub mod split;
pub mod tasks;
pub mod tree;
pub mod usage;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::app::commands::COMMANDS;
use crate::app::{App, NoticeLevel, Overlay};
use crate::usage::{ContextUsage, format_compact_tokens};

use super::chrome as ui_chrome;
use super::theme::Styles;

pub use ui_chrome::{key_hints, styled};

/// Right-aligned latest notice shown on a full-screen view's bottom bar when
/// the conversation activity line is hidden. Transient `app.flash` badges
/// (such as `✓ Copied!`) live uniformly on the global footer right edge via
/// [`super::chrome::flash_badge`].
#[derive(Clone, Debug)]
pub struct ViewFeedback {
    pub text: String,
    pub style: Style,
    pub prefix: &'static str,
}

/// Extracts the latest non-flash notice for a full-screen view bottom bar.
pub fn feedback(app: &App, styles: Styles) -> Option<ViewFeedback> {
    let notice = app.feedback.notices.back()?;
    let (style, prefix) = match notice.level {
        NoticeLevel::Error => (styles.failure().add_modifier(Modifier::BOLD), "✗ "),
        NoticeLevel::Usage => (styles.warning(), "⚠ "),
        NoticeLevel::Info => (styles.dim(), ""),
    };
    Some(ViewFeedback {
        text: notice.text.clone(),
        style,
        prefix,
    })
}

/// Paints a view's bottom row with whole-item-fitted `hints` on the left and an
/// optional right-aligned [`ViewFeedback`] badge that stays visible even when
/// hints would otherwise fill the row.
pub(super) fn draw_bottom_bar(
    frame: &mut Frame,
    area: Rect,
    hints: &[(&str, &str)],
    feedback: Option<&ViewFeedback>,
    styles: Styles,
) {
    if area.height <= 1 {
        return;
    }
    let width = usize::from(area.width);
    let badge = feedback.map(|fb| {
        let clean = crate::wrap::sanitize(&fb.text.replace('\n', " ")).into_owned();
        let full = format!("{}{clean}", fb.prefix);
        let text = if crate::wrap::width(&full) > width {
            crate::wrap::truncate(&full, width)
        } else {
            full
        };
        (text, fb.style)
    });
    let badge_w = badge
        .as_ref()
        .map_or(0, |(text, _)| crate::wrap::width(text));
    let max_left = if badge_w > 0 {
        width.saturating_sub(badge_w + 2)
    } else {
        width
    };
    let mut visible_hints: Vec<(&str, &str)> = Vec::with_capacity(hints.len());
    for &item in hints {
        visible_hints.push(item);
        let probe = key_hints(&visible_hints, styles);
        let w: usize = probe
            .iter()
            .map(|span| crate::wrap::width(&span.content))
            .sum();
        if w > max_left {
            visible_hints.pop();
            break;
        }
    }
    let mut spans = key_hints(&visible_hints, styles);
    if let Some((text, style)) = badge {
        let left_w: usize = spans
            .iter()
            .map(|span| crate::wrap::width(&span.content))
            .sum();
        if width > left_w + badge_w {
            spans.push(Span::raw(" ".repeat(width - left_w - badge_w)));
        }
        spans.push(Span::styled(text, style));
    }
    frame
        .buffer_mut()
        .set_line(area.x, area.bottom() - 1, &Line::from(spans), area.width);
}

/// Paints only the top title row and subtle divider rule (used by split
/// conversation views whose unified status + key hints live in the dock).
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
/// it when room allows, and the bottom key hints + transient feedback badge.
pub(super) fn chrome(
    frame: &mut Frame,
    area: Rect,
    styles: Styles,
    title: &str,
    hints: &[(&str, &str)],
    feedback: Option<&ViewFeedback>,
) {
    top_chrome(frame, area, styles, title);
    draw_bottom_bar(frame, area, hints, feedback, styles);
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
    let fb = feedback(app, styles);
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
                feedback: fb.as_ref(),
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
            fb.as_ref(),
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
            fb.as_ref(),
        );
        if let Overlay::Context { scroll: dst } = &mut app.overlay {
            *dst = scroll;
        }
        app.view.view_surface = Some(surface);
        return true;
    }
    match &mut app.overlay {
        Overlay::Mermaid(view) => {
            mermaid::render(frame, area, styles, view, fb.as_ref());
            app.view.view_surface = None;
        }
        Overlay::Diff(diff) => {
            app.view.view_surface =
                diff::render_selected(frame, area, styles, diff, selection, fb.as_ref());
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
                fb.as_ref(),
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
                fb.as_ref(),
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
