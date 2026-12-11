use minicore_host_protocol::{InputQueue, MessageSource, QueuedInputRecord};
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::footer::footer;
use super::keys::{RightKeyKind, right_keys};
use super::working::{notice_spans, notice_spans_fit, working_line};
use super::{fit, spans_width};
use crate::app::{App, Notice, NoticeLevel, Session, Sidebar, TaskFocus};
use crate::ui::composer::{self, Editor};
use crate::ui::theme::Styles;
use crate::wrap;

#[derive(Default)]
pub struct Dock {
    /// Rows above the editor slot; the last is always the blank spacer.
    pub above: Vec<Line<'static>>,
    /// Index inside `above` of the clickable 1-line User queue preview bar.
    pub user_queue_row: Option<usize>,
    /// `(row_in_above, start_col, end_col)` of the clickable Agent inbox badge.
    pub inbox_badge_hit: Option<(usize, usize, usize)>,
    /// `(start_col, end_col)` of the clickable workspace identity in `footer`.
    pub workspace_cols: Option<(usize, usize)>,
    /// The editor body, then the completion rows.
    pub editor: Vec<Line<'static>>,
    pub editor_rows: u16,
    /// The cursor as (row, column) within `editor`.
    pub cursor: (u16, u16),
    pub footer: Line<'static>,
}

/// The dock for a band `width` cells wide on a terminal `height` rows tall.
pub fn dock(app: &App, styles: Styles, width: u16, height: u16, show_editor: bool) -> Dock {
    dock_with_footer(app, styles, width, width, height, show_editor)
}

/// Like [`dock`], sizing the activity/editor rows for `width` (which may be
/// the right detail column in wide split views) while keeping the global
/// bottom footer full-width (`footer_width`).
pub fn dock_with_footer(
    app: &App,
    styles: Styles,
    width: u16,
    footer_width: u16,
    height: u16,
    show_editor: bool,
) -> Dock {
    let (footer, workspace_cols) = footer(app, styles, footer_width);
    let is_split_conv = app.is_sidebar_visible();
    if app.overlay.is_view() {
        return Dock {
            footer,
            workspace_cols,
            ..Dock::default()
        };
    }
    // One blank row parts the foreground transcript from the dock. Split
    // conversation views skip outer blank spacers so the single activity +
    // shortcut bar stays compact above the right-column composer.
    let mut above = if is_split_conv {
        Vec::new()
    } else {
        vec![Line::default()]
    };
    let unresolved = app
        .dock
        .local_inputs
        .iter()
        .filter(|input| input.status != crate::app::unconfirmed::Status::Sending)
        .count();
    if unresolved > 0 {
        above.push(padded(
            &format!(
                "{unresolved} retained local inputs · F8 review · unconfirmed may already be accepted"
            ),
            width,
            styles.failure(),
        ));
    }

    let tasks_fallback = app.tasks_fallback_active();
    let target_session = (!tasks_fallback).then(|| app.resident.current()).flatten();
    if matches!(
        app.overlay,
        crate::app::Overlay::Unconfirmed {
            mode: crate::app::unconfirmed::ReviewMode::Edit(_),
            ..
        }
    ) {
        let label = if app
            .selected_local_input()
            .is_some_and(|input| input.status == crate::app::unconfirmed::Status::Rejected)
        {
            "Editing rejected input · not accepted · enter review send · esc cancel edit"
        } else {
            "Editing unconfirmed input · acceptance is still unknown · enter review resend · esc cancel edit"
        };
        above.push(padded(label, width, styles.failure()));
    }
    if let Some(edit) = &app.dock.inbox_edit {
        let mode = match edit.original_mode {
            minicore_host_protocol::MessageMode::Steer => "steer",
            minicore_host_protocol::MessageMode::FollowUp => "follow-up",
        };
        above.push(padded(
            &format!(
                "Editing queued {mode} ({}) · enter send steer · alt+enter follow-up · esc cancel",
                edit.target_label
            ),
            width,
            styles.accent(),
        ));
    }
    if let Some(session) = target_session {
        if let Some(reason) = &session.state.data.block_reason {
            above.push(padded(
                &format!("{} · {}", reason.message, reason.resolution),
                width,
                styles.failure(),
            ));
        }
        if let Some(error) = &session.observation_error {
            above.push(padded(error, width, styles.failure()));
        }
    }
    if working_line(app, styles).is_some()
        && let Some(err_notice) = app
            .feedback
            .notices
            .back()
            .filter(|notice| notice.level == NoticeLevel::Error)
    {
        above.push(Line::from(notice_spans_fit(
            err_notice,
            styles,
            usize::from(width),
        )));
    }
    // The activity row appears only with something to say, so an idle screen
    // has one blank row above the editor like every other gap. The editor is
    // pinned to the bottom; only the transcript gives up the row.
    let (activity, badge_cols) = activity_line(app, styles, width);
    let mut user_queue_row = None;
    let mut inbox_badge_hit = None;
    let user_bar = target_session.and_then(|s| queued_user_bar(s, styles, width));
    let has_activity = spans_width(&activity.spans) > 0;
    if has_activity || user_bar.is_some() {
        if has_activity {
            let row_idx = above.len();
            above.push(activity);
            if let Some((c0, c1)) = badge_cols {
                inbox_badge_hit = Some((row_idx, c0, c1));
            }
        }
        if let Some(bar) = user_bar {
            user_queue_row = Some(above.len());
            above.push(bar);
        }
        // Status is not part of the draft: a blank row keeps it off the
        // foreground editor. Split views omit the blank spacer to save rows.
        if !is_split_conv {
            above.push(Line::default());
        }
    }
    if !show_editor {
        return Dock {
            above,
            user_queue_row,
            inbox_badge_hit,
            workspace_cols,
            footer,
            ..Dock::default()
        };
    }
    let live_mode_for = |session: Option<&Session>| {
        if session.is_some_and(|session| {
            session.state.data.lifecycle != minicore_host_protocol::SessionLifecycle::Open
        }) {
            Editor::Closed
        } else if session.is_some_and(Session::paused) {
            Editor::LivePaused
        } else if session.is_some_and(|session| session.waiting_on_tasks().is_some()) {
            Editor::LiveWaiting
        } else if session.is_some_and(|session| session.is_busy() || session.compacting()) {
            Editor::LiveBusy
        } else {
            Editor::Live
        }
    };
    let editor_mode = if let Some(sidebar) = app.sidebar.as_ref().filter(|_| is_split_conv) {
        let selected_closed = match sidebar {
            Sidebar::Sessions(_) => app.selected_session().is_some_and(|info| {
                info.lifecycle != minicore_host_protocol::SessionLifecycle::Open
            }),
            Sidebar::Tasks(_) => !app.active_session_can_send(),
        };
        if selected_closed {
            Editor::Closed
        } else if sidebar.focus() == TaskFocus::Composer {
            live_mode_for(app.resident.current())
        } else {
            Editor::TaskInactive
        }
    } else {
        live_mode_for(app.resident.current())
    };
    let (editor, cursor) = composer::render(
        app.active_editor(),
        styles,
        width,
        composer::max_rows(height),
        editor_mode,
    );
    let editor_rows = editor.len() as u16;
    Dock {
        above,
        user_queue_row,
        inbox_badge_hit,
        workspace_cols,
        editor,
        editor_rows,
        cursor,
        footer,
    }
}

/// A dim row with one cell of padding on each side, cut to one line.
fn padded(text: &str, width: u16, style: Style) -> Line<'static> {
    let text = wrap::sanitize(&text.replace('\n', " ")).into_owned();
    // Text in the content column, like the activity line's.
    Line::from(vec![
        Span::raw("  "),
        Span::styled(
            wrap::truncate(&text, usize::from(width).saturating_sub(3)),
            style,
        ),
    ])
}

/// Compact 1-line preview of the latest pending User message above the editor.
/// Agent messages stay completely out of this lane (they live in `/inbox`).
/// Clicking this line opens the unified `/inbox` sheet pre-filtered to `User`.
fn queued_user_bar(session: &Session, styles: Styles, width: u16) -> Option<Line<'static>> {
    let queue = session.queue.as_ref()?;
    let user_items: Vec<&QueuedInputRecord> = queue
        .next_step
        .iter()
        .chain(&queue.next_turn)
        .filter(|queued| matches!(queued.source, MessageSource::User))
        .collect();
    if user_items.is_empty() {
        return None;
    }
    let latest = user_items
        .iter()
        .copied()
        .max_by_key(|item| (item.received_at, item.order))
        .unwrap_or_else(|| *user_items.last().expect("non-empty"));
    let glyph = match latest.queue {
        InputQueue::NextStep => "↗ ",
        InputQueue::NextTurn => "↳ ",
    };
    let suffix = if user_items.len() > 1 {
        let full = format!(" (+{} more · click)", user_items.len() - 1);
        if usize::from(width) >= 12 + wrap::width(&full) {
            full
        } else {
            format!(" (+{})", user_items.len() - 1)
        }
    } else if usize::from(width) >= 40 {
        " · click / alt+↑ edit".to_owned()
    } else {
        " · click".to_owned()
    };
    let room = usize::from(width).saturating_sub(4 + wrap::width(&suffix));
    let text = wrap::sanitize(&latest.input.text.replace('\n', " "))
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    Some(Line::from(vec![
        Span::raw("  "),
        Span::styled(glyph, styles.accent()),
        Span::styled(wrap::truncate(&text, room), styles.dim()),
        Span::styled(suffix, styles.faint()),
    ]))
}

/// Columns the activity text keeps before key hints are dropped.
const LEFT_ROOM: usize = 28;

/// The one row above the editor: what is running, else the latest notice, with
/// [`right_keys`] at the right edge. Transient flashes (`app.flash`) are
/// rendered uniformly on the global footer right edge via [`crate::ui::chrome::flash_badge`].
/// Returns the rendered line plus the column span of the clickable Agent inbox
/// badge if visible.
fn activity_line(app: &App, styles: Styles, width: u16) -> (Line<'static>, Option<(usize, usize)>) {
    let mut left_error_notice: Option<&Notice> = None;
    let left = if let Some(working) = working_line(app, styles) {
        Some(working)
    } else if let Some(notice) = app
        .feedback
        .notices
        .back()
        .filter(|notice| notice.level == NoticeLevel::Error)
    {
        left_error_notice = Some(notice);
        Some(notice_spans(notice, styles))
    } else {
        app.feedback
            .notices
            .back()
            .map(|notice| notice_spans(notice, styles))
    }
    .unwrap_or_default();
    let width = usize::from(width);
    // The status on the left keeps room to be read; key hints give way first,
    // the earliest (the mode hint) before the counts.
    let wanted = spans_width(&left).min(LEFT_ROOM);
    let mut keys = right_keys(app, styles);
    let keys_width = |keys: &[(RightKeyKind, Vec<Span<'static>>)]| {
        keys.iter()
            .map(|(_, group)| spans_width(group) + 2)
            .sum::<usize>()
    };
    while !keys.is_empty() && keys_width(&keys) + wanted > width {
        keys.remove(0);
    }
    let mut right: Vec<Span<'static>> = Vec::new();
    let mut badge_offset: Option<(usize, usize)> = None;
    let mut cursor = 0usize;
    for (index, (kind, group)) in keys.into_iter().enumerate() {
        if index > 0 {
            right.push(Span::styled("  ", styles.faint()));
            cursor += 2;
        }
        let group_w = spans_width(&group);
        if kind == RightKeyKind::InboxBadge {
            badge_offset = Some((cursor, cursor + group_w));
        }
        cursor += group_w;
        right.extend(group);
    }
    let right_width = spans_width(&right);
    let left_room = width.saturating_sub(if right_width > 0 { right_width + 2 } else { 0 });
    let left = match left_error_notice {
        Some(notice) => notice_spans_fit(notice, styles, left_room),
        None => fit(left, left_room),
    };
    let used = spans_width(&left);
    let mut spans = left;
    let mut badge_cols = None;
    if right_width > 0 && used + right_width <= width {
        let right_start = width - right_width;
        spans.push(Span::raw(" ".repeat(right_start - used)));
        spans.extend(right);
        if let Some((start, end)) = badge_offset {
            badge_cols = Some((right_start + start, right_start + end));
        }
    }
    (Line::from(spans), badge_cols)
}
