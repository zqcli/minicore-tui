//! The dock under the transcript: queued messages, the Working line, the key
//! hint, the notice, the editor with its completion rows, and the footer. Rows
//! are built for the band right of the 1-column gutter.

use std::time::Duration;

use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::composer::Editor;
use super::theme::Styles;
use super::{composer, sheets};
use crate::app::{App, Notice, NoticeLevel, Overlay, Session, TaskFocus};
use crate::wrap;
use minicore_host_core::InteractionRequestData;
use minicore_host_protocol::{
    CompactionState, InputQueue, MessageSource, QueuedInputRecord, TurnPhase, TurnState,
};
use minicore_host_runtime::tools::ToolInputAnswerKind;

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
    let is_tasks_split = app.overlay.is_split_conversation();
    let is_split_conv = app.is_split_view_visible();
    if app.overlay.is_view() && !is_tasks_split {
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
        .local_inputs
        .iter()
        .filter(|input| input.status != crate::app::unconfirmed::Status::Sending)
        .count();
    if unresolved > 0 {
        above.push(padded(&format!("{unresolved} retained local inputs · F8 review · unconfirmed may already be accepted"),width,styles.failure()));
    }

    let target_session = if is_tasks_split {
        app.inspected_session()
    } else {
        app.resident.current()
    };
    let text_input = target_session.filter(|session| {
        !matches!(app.overlay, crate::app::Overlay::Unconfirmed { .. })
            && session.interaction.as_ref().is_some_and(|pending| {
                matches!(pending.request(), InteractionRequestData::ToolInput { request } if request.answer_kind == ToolInputAnswerKind::Text)
            })
    });
    if let Some(session) = text_input {
        let pending = session.interaction.as_ref().unwrap();
        above.push(padded(
            &format!("{} · input", pending.tool_name()),
            width,
            styles.title(),
        ));
        if let InteractionRequestData::ToolInput { request } = pending.request() {
            above.extend(super::panel::body_lines(
                request.prompt.as_str(),
                usize::from(width),
                styles.text(),
            ));
        }
        above.push(padded(
            if pending.submitted {
                "Answer submitted · waiting for Host confirmation"
            } else {
                "Text answer · enter send · esc cancel turn"
            },
            width,
            styles.faint(),
        ));
    }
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
    if let Some(edit) = &app.inbox_edit {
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
    if !is_tasks_split
        && working_line(app, styles).is_some()
        && let Some(err_notice) = app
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
    let editor_mode = if is_tasks_split {
        if !app.inspected_can_send() {
            Editor::Closed
        } else if app.overlay.split_focus() == Some(TaskFocus::Composer) {
            live_mode_for(app.inspected_session())
        } else {
            Editor::TaskInactive
        }
    } else if let Some(sb) = app
        .sessions_sidebar
        .as_ref()
        .filter(|_| app.sessions_sidebar_visible())
    {
        let selected_closed = app
            .selected_session()
            .is_some_and(|info| info.lifecycle != minicore_host_protocol::SessionLifecycle::Open);
        if selected_closed {
            Editor::Closed
        } else if sb.focus == TaskFocus::Composer {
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

const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// How long each spinner frame shows.
pub const SPINNER_FRAME: Duration = Duration::from_millis(80);

/// The spinner glyph for a point in time. The main loop redraws on every tick
/// while something is in flight, so a frame derived from the clock animates.
pub fn spinner(elapsed: Duration) -> &'static str {
    let frame = elapsed.as_millis() / SPINNER_FRAME.as_millis();
    SPINNER[(frame % SPINNER.len() as u128) as usize]
}

/// Compact 8-frame centered 2x2 Braille clockwise fill-and-drain (rows 2–3 only:
/// `d2/d3/d5/d6`, 80 ms/frame). Smaller and gentler than the tall 4-row editor
/// spinner so it never upstages the editor status bar.
const PULSE: [&str; 8] = ["⠐", "⠰", "⠴", "⠶", "⠦", "⠆", "⠂", "⠒"];

/// How long each in-transcript compact Braille fill-and-drain frame shows (matches `SPINNER_FRAME`).
pub const PULSE_FRAME: Duration = SPINNER_FRAME;

/// Smooth compact clockwise Braille fill-and-drain for the latest live step
/// inside the transcript, lighter than the editor status bar's [`spinner`].
pub fn pulse(elapsed: Duration) -> &'static str {
    let frame = elapsed.as_millis() / PULSE_FRAME.as_millis();
    PULSE[(frame % PULSE.len() as u128) as usize]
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum RightKeyKind {
    Plain,
    InboxBadge,
}

/// The facts and keys that matter now, right of the activity: what Esc or
/// Enter would do, the agent inbox badge, a pause, the way back from a child,
/// and the single-line async task status summary (`ctrl+b`).
fn right_keys(app: &App, styles: Styles) -> Vec<(RightKeyKind, Vec<Span<'static>>)> {
    let mut keys: Vec<(RightKeyKind, Vec<Span<'static>>)> = Vec::new();
    let faint = styles.faint();
    let plain = |text: std::borrow::Cow<'static, str>| {
        (RightKeyKind::Plain, vec![Span::styled(text, faint)])
    };
    let key_pair = |key: &'static str, action: &'static str| {
        (
            RightKeyKind::Plain,
            super::chrome::key_hints(&[(key, action)], styles),
        )
    };
    if app.sessions_sidebar_visible()
        && let Some(sb) = &app.sessions_sidebar
    {
        if sb.renaming.is_some() {
            return vec![key_pair("enter", "save"), key_pair("esc", "cancel")];
        }
        let can_send = app.selected_session().is_some_and(|info| {
            info.status.can_send()
                && app
                    .resident
                    .current()
                    .is_some_and(|s| s.address() == crate::app::overlay::session_target(info))
        });
        match sb.focus {
            TaskFocus::Detail => {
                keys.push(key_pair("ctrl+f", "find"));
                keys.push(key_pair("ctrl+o", "fold"));
                keys.push(key_pair("ctrl+i", "inbox"));
                keys.push(key_pair("ctrl+b", "tasks"));
                keys.push(key_pair("ctrl+e", "full"));
                keys.push(key_pair("↑↓/jk", "scroll"));
                if can_send {
                    keys.push(key_pair("enter", "msg"));
                }
                keys.push(key_pair("←/esc", "list"));
                return keys;
            }
            TaskFocus::List => {
                if !sb.filter.is_empty() {
                    keys.push(key_pair("ctrl+u", "clear"));
                }
                keys.push(key_pair("type", "filter"));
                keys.push(key_pair("ctrl+d", "del"));
                keys.push(key_pair("ctrl+n", "rename"));
                keys.push(key_pair("⇧tab", "scope"));
                keys.push(key_pair("ctrl+b", "tasks"));
                keys.push(key_pair("ctrl+e", "full"));
                if can_send {
                    keys.push(key_pair("enter", "msg"));
                }
                keys.push(key_pair("esc", "close"));
                return keys;
            }
            TaskFocus::Composer => {
                // Fall through to standard Ctrl+E right_keys so /sessions Composer
                // shows identical mode/task/inbox hints, plus `esc list` at the end.
            }
        }
    }
    if let Some(focus) = app.overlay.split_focus() {
        let filtered =
            matches!(&app.overlay, Overlay::Delegations { filter, .. } if !filter.is_empty());
        // Earlier entries are dropped first when the right pane is narrow, so
        // keep secondary hints up front and high-priority actions at the right.
        match focus {
            TaskFocus::Composer => {
                if app.inspected_has_interaction() {
                    return keys;
                }
                keys.push(key_pair("ctrl+o", "fold"));
                keys.push(key_pair("pgup/dn", "scroll"));
                if app.inspected_can_send() {
                    keys.push(key_pair("alt+enter", "follow-up"));
                    keys.push(key_pair("@", "file"));
                    keys.push(key_pair("/", "cmd"));
                    keys.push(key_pair("enter", "send"));
                }
                keys.push(key_pair("esc", "list"));
            }
            TaskFocus::Detail => {
                keys.push(key_pair("ctrl+y", "copy"));
                keys.push(key_pair("ctrl+esc", "stop"));
                keys.push(key_pair("ctrl+o", "fold"));
                keys.push(key_pair("ctrl+i", "inbox"));
                keys.push(key_pair("ctrl+e", "full"));
                keys.push(key_pair("↑↓/jk", "scroll"));
                if app.inspected_can_send() {
                    keys.push(key_pair("enter", "msg"));
                }
                keys.push(key_pair("←/esc", "list"));
            }
            TaskFocus::List => {
                if filtered {
                    keys.push(key_pair("ctrl+u", "clear"));
                }
                keys.push(key_pair("type", "filter"));
                keys.push(key_pair("ctrl+y", "copy"));
                keys.push(key_pair("ctrl+g", "goto"));
                keys.push(key_pair("ctrl+i", "inbox"));
                keys.push(key_pair("→/tab", "scroll"));
                keys.push(key_pair("ctrl+e", "full"));
                if app.inspected_can_send() {
                    keys.push(key_pair("enter", "msg"));
                }
                keys.push(key_pair("esc", "back"));
            }
        }
        return keys;
    }
    if let Some(label) = app.return_hint_label()
        && app.composer.is_empty()
    {
        keys.push(plain(label.into()));
    }
    let Some(session) = app.resident.current() else {
        return keys;
    };
    if app.has_interaction() {
        return keys;
    }
    let drafting = !app.composer.is_empty();
    let waiting_on_tasks = session.waiting_on_tasks().is_some();
    if session.paused() {
        keys.push(plain(
            if drafting {
                "paused · enter sends"
            } else {
                "paused · /continue resumes"
            }
            .into(),
        ));
    } else if drafting && waiting_on_tasks {
        keys.push(plain("enter wakes main · alt+enter follow-up".into()));
    } else if drafting && (session.is_busy() || session.compacting()) {
        keys.push(plain("enter steer · alt+enter follow-up".into()));
    } else if session.is_busy() || session.compacting() {
        keys.push(plain("ctrl+esc interrupt".into()));
    }
    let tasks = crate::app::overlay::task_items(app);
    let (agent_steer, agent_follow) = crate::app::inbox::agent_inbox_counts(app, &tasks);
    if agent_steer > 0 || agent_follow > 0 {
        let mut badge = Vec::new();
        if agent_steer > 0 {
            badge.push(Span::styled(format!("{agent_steer}⇥"), styles.warning()));
        }
        if agent_follow > 0 {
            if !badge.is_empty() {
                badge.push(Span::raw(" "));
            }
            badge.push(Span::styled(format!("{agent_follow}↳"), styles.meta()));
        }
        badge.push(Span::styled(" · /inbox", faint));
        keys.push((RightKeyKind::InboxBadge, badge));
    }
    if !tasks.is_empty() {
        let crate::app::overlay::TaskCounts {
            needs_input,
            running,
            paused,
            idle,
            failed,
            closed,
        } = crate::app::overlay::task_counts(app, &tasks);
        let idle = idle.saturating_sub(failed);
        let main_actively_working = session.is_busy() && !waiting_on_tasks;
        let mut group = vec![Span::styled("Tasks: ", styles.meta())];
        let mut first_part = true;
        let mut push_part =
            |group: &mut Vec<Span<'static>>, text: std::borrow::Cow<'static, str>, style: Style| {
                if !first_part {
                    group.push(Span::styled(" · ", styles.meta()));
                }
                first_part = false;
                group.push(Span::styled(text, style));
            };
        if needs_input > 0 {
            push_part(
                &mut group,
                format!("⚠ {needs_input} needs input").into(),
                styles.warning(),
            );
        }
        if running > 0 {
            let label = if !main_actively_working {
                format!("{} {running} running", spinner(app.started.elapsed()))
            } else {
                format!("{running} running")
            };
            push_part(&mut group, label.into(), styles.accent());
        }
        if paused > 0 {
            push_part(
                &mut group,
                format!("{paused} paused").into(),
                styles.warning(),
            );
        }
        if failed > 0 {
            push_part(
                &mut group,
                format!("{failed} failed").into(),
                styles.failure(),
            );
        }
        if idle > 0 {
            push_part(&mut group, format!("{idle} idle").into(), styles.dim());
        }
        if closed > 0 {
            push_part(
                &mut group,
                format!("{closed} closed").into(),
                styles.faint(),
            );
        }
        push_part(&mut group, "ctrl+b".into(), faint);
        keys.push((RightKeyKind::Plain, group));
    }
    if app.sessions_sidebar_visible()
        && app
            .sessions_sidebar
            .as_ref()
            .is_some_and(|sb| sb.focus == TaskFocus::Composer)
    {
        keys.push(key_pair("esc", "list"));
    }
    keys
}

/// Columns the activity text keeps before key hints are dropped.
const LEFT_ROOM: usize = 28;

/// The one row above the editor: what is running, else the latest notice, with
/// [`right_keys`] at the right edge. Transient flashes (`app.flash`) are
/// rendered uniformly on the global footer right edge via [`super::chrome::flash_badge`].
/// Returns the rendered line plus the column span of the clickable Agent inbox
/// badge if visible.
fn activity_line(app: &App, styles: Styles, width: u16) -> (Line<'static>, Option<(usize, usize)>) {
    let mut left_error_notice: Option<&Notice> = None;
    let left = if app.overlay.is_split_conversation() {
        let error_notice = app
            .notices
            .back()
            .filter(|notice| notice.level == NoticeLevel::Error);
        if let Some(notice) = error_notice {
            left_error_notice = Some(notice);
            Some(notice_spans(notice, styles))
        } else {
            working_line_for(app.inspected_session(), app.started.elapsed(), styles).or_else(|| {
                app.notices
                    .back()
                    .map(|notice| notice_spans(notice, styles))
            })
        }
    } else if let Some(working) = working_line(app, styles) {
        Some(working)
    } else if let Some(notice) = app
        .notices
        .back()
        .filter(|notice| notice.level == NoticeLevel::Error)
    {
        left_error_notice = Some(notice);
        Some(notice_spans(notice, styles))
    } else {
        app.notices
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

fn compaction_label(session: &Session) -> Option<&'static str> {
    let activity = session.state.data.compaction.as_ref()?;
    Some(match activity.state {
        CompactionState::Preparing {} => "Preparing compaction",
        CompactionState::Summarizing {} => "Summarizing context",
        CompactionState::Merging {} => "Merging summary",
        CompactionState::Committing { .. } => "Saving compaction",
        CompactionState::Finished { .. } => return None,
    })
}

/// `⠋ Working · running bash … · request 3` while
/// something is in flight.
fn working_line(app: &App, styles: Styles) -> Option<Vec<Span<'static>>> {
    if app.sessions_sidebar_visible()
        && let Some(selected) = app.selected_session()
        && app
            .resident
            .current()
            .is_none_or(|cur| cur.address() != crate::app::overlay::session_target(selected))
    {
        return None;
    }
    working_line_for(app.resident.current(), app.started.elapsed(), styles)
}

fn working_line_for(
    session: Option<&Session>,
    started_elapsed: Duration,
    styles: Styles,
) -> Option<Vec<Span<'static>>> {
    let live = session.and_then(|session| session.live.as_ref());
    let has_interaction = session.is_some_and(|s| s.interaction.is_some());
    let compacting = session.is_some_and(Session::compacting);
    let interrupting =
        live.is_some_and(|live| live.interrupting || live.state.state == TurnState::Cancelling);
    let compaction = session.and_then(compaction_label);
    let text = if let Some(label) = &compaction {
        *label
    } else if has_interaction {
        if session
            .and_then(|session| session.interaction.as_ref())
            .is_some_and(|pending| {
                matches!(pending.request(), InteractionRequestData::ToolInput { .. })
            })
        {
            "Waiting for input"
        } else {
            "Waiting for approval"
        }
    } else if interrupting {
        "Interrupting…"
    } else if session.is_some_and(Session::is_paused_at_boundary) {
        return Some(vec![
            Span::styled("⏸", styles.warning()),
            Span::raw(" "),
            Span::styled("Paused · /continue to resume", styles.dim()),
        ]);
    } else if session.is_some_and(|s| s.paused() && s.is_busy()) {
        "Pausing after current step"
    } else if let Some(wait) = session.and_then(Session::waiting_on_tasks) {
        let elapsed = wait
            .started_at
            .map(|started| minutes(started.elapsed()))
            .or_else(|| live.map(|l| minutes(l.started.elapsed())));
        let mut spans = vec![
            Span::styled("◌", styles.meta()),
            Span::raw(" "),
            Span::styled("Waiting on tasks", styles.dim()),
        ];
        let target_label = match wait.members.len() {
            0 => None,
            1 => Some(wait.members[0].clone()),
            2 => Some(format!("{}, {}", wait.members[0], wait.members[1])),
            n => Some(format!("{n} tasks")),
        };
        match (target_label, elapsed) {
            (Some(target), Some(dur)) => {
                spans.push(Span::styled(
                    format!(" ({} · {dur})", wrap::sanitize(&target)),
                    styles.meta(),
                ));
            }
            (Some(target), None) => {
                spans.push(Span::styled(
                    format!(" ({})", wrap::sanitize(&target)),
                    styles.meta(),
                ));
            }
            (None, Some(dur)) => {
                spans.push(Span::styled(format!(" · {dur}"), styles.meta()));
            }
            (None, None) => {}
        }
        return Some(spans);
    } else if session.is_some_and(Session::is_busy) {
        "Working"
    } else {
        return None;
    };
    let mut extras = Vec::new();
    if let Some(live) = live {
        let quiet = interrupting || has_interaction || compacting;
        match live.running_tool.as_ref().filter(|_| !quiet) {
            Some(tool) => extras.push(format!("running {tool}")),
            None if !quiet => {
                if let Some(search) = &live.running_search {
                    extras.push(search.clone());
                } else if let Some(phase) = live.state.phase {
                    extras.push(
                        match phase {
                            TurnPhase::Model => "Model request",
                            TurnPhase::Tools => "Running tools",
                            TurnPhase::WaitingForInput => "Waiting for input",
                            TurnPhase::Finalizing => "Finalizing",
                        }
                        .to_owned(),
                    );
                }
            }
            None => {}
        }
        if let Some(retry) = &live.state.model_retry {
            extras.push(crate::fault::retry_label(retry));
        }
        if live.state.requests > 1 {
            extras.push(format!("request {}", live.state.requests));
        }
    }
    // The spinner in the glyph column, its text in the content column.
    let mut spans = vec![
        Span::styled(spinner(started_elapsed), styles.accent()),
        Span::raw(" "),
        Span::styled(text.to_owned(), styles.dim()),
    ];
    // Whole minutes: the line redraws with the spinner, not per second.
    if let Some(live) = live.filter(|_| compaction.is_none()) {
        spans.push(Span::styled(
            format!(" {}", minutes(live.started.elapsed())),
            styles.meta(),
        ));
    }
    for extra in extras {
        spans.push(Span::styled(" · ", styles.meta()));
        spans.push(Span::styled(
            wrap::sanitize(&extra).into_owned(),
            styles.meta(),
        ));
    }
    Some(spans)
}

/// The latest notice: dim for information, warning colour for usage, failure
/// colour for an error, which also says where its full text is.
fn notice_spans(notice: &Notice, styles: Styles) -> Vec<Span<'static>> {
    let style = match notice.level {
        NoticeLevel::Error => styles.failure(),
        NoticeLevel::Usage => styles.warning(),
        NoticeLevel::Info => styles.dim(),
    };
    let raw = if notice.level == NoticeLevel::Error {
        crate::fault::strip_target_header(&notice.text)
    } else {
        notice.text.as_str()
    };
    let text = wrap::sanitize(&raw.replace('\n', " ")).into_owned();
    let mut spans = vec![Span::raw("  "), Span::styled(text, style)];
    if notice.level == NoticeLevel::Error {
        spans.push(Span::styled(" · /error", styles.faint()));
    }
    spans
}

/// Fits a notice into `room` cells while reserving the trailing `" · /error"`
/// hint so long error messages truncate their body rather than hiding `/error`.
fn notice_spans_fit(notice: &Notice, styles: Styles, room: usize) -> Vec<Span<'static>> {
    if notice.level != NoticeLevel::Error {
        return fit(notice_spans(notice, styles), room);
    }
    let suffix = " · /error";
    let prefix = "  ";
    let raw = crate::fault::strip_target_header(&notice.text);
    let text = wrap::sanitize(&raw.replace('\n', " ")).into_owned();
    let prefix_w = wrap::width(prefix);
    let suffix_w = wrap::width(suffix);
    if room <= prefix_w + suffix_w + 4 {
        return fit(notice_spans(notice, styles), room);
    }
    let body_room = room - prefix_w - suffix_w;
    let body = if wrap::width(&text) > body_room {
        wrap::truncate(&text, body_room)
    } else {
        text
    };
    vec![
        Span::raw(prefix),
        Span::styled(body, styles.failure()),
        Span::styled(suffix, styles.faint()),
    ]
}

/// Left-to-right footer: `◆ dir@branch · model/reasoning · web · auto/ask ·
/// title · 1 running`, with current-request usage & context window occupancy
/// (`used/limit (pct%) ↓out Rcache`, matching `/usage`) pinned on the right.
/// Short of room: cache/output fold first, then title, then `dir@branch`, then
/// secondary single-word badges fold into `+N`; model and context % stay visible.
fn footer(app: &App, styles: Styles, width: u16) -> (Line<'static>, Option<(usize, usize)>) {
    let width = usize::from(width);
    let session = app.resident.current();

    let workspace_path = match session {
        Some(session) => session
            .info
            .config
            .workspace
            .as_ref()
            .map(|workspace| std::path::Path::new(&workspace.path)),
        None => app.launch_workspace.as_deref(),
    };
    let workspace = workspace_path.map_or_else(
        || "no workspace".to_owned(),
        |path| {
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string())
        },
    );
    let branch = session
        .filter(|session| session.info.config.workspace.is_some())
        .and_then(|session| session.branch.as_deref());

    // P0: `model/reasoning` (preserves hyphens verbatim).
    let model_group = app.model_id().map_or_else(Vec::new, |id| {
        let label = wrap::truncate(&footer_model_label(app, id), 28);
        let mut spans = vec![Span::styled(label, styles.text())];
        if let Some(level) = app.reasoning() {
            spans.push(Span::styled(
                format!("/{}", sheets::reasoning_label(level)),
                styles.meta(),
            ));
        }
        spans
    });

    // Single-word lowercase feature/state badges with priority (`true` = foldable into `+N`).
    let mut badges: Vec<(bool, Vec<Span<'static>>)> = Vec::new();
    if matches!(
        app.web_search(),
        Some(
            minicore_host_protocol::WebSearchMode::Live
                | minicore_host_protocol::WebSearchMode::Cached
        )
    ) {
        badges.push((true, vec![Span::styled("web", styles.meta())]));
    }
    if let Some(session) = session {
        let approval = session.info.config.execution.approval;
        let is_auto = approval == minicore_host_protocol::ApprovalMode::Auto;
        badges.push((
            !is_auto,
            vec![Span::styled(
                crate::app::overlay::approval_label(approval),
                if is_auto {
                    styles.warning()
                } else {
                    styles.meta()
                },
            )],
        ));
        if session.paused() {
            badges.push((false, vec![Span::styled("paused", styles.warning())]));
        }
    }
    if app.remote.is_some() {
        badges.push((true, vec![Span::styled("remote", styles.accent())]));
    }

    let mut title = session
        .map(|session| {
            let label = session
                .info
                .title
                .clone()
                .unwrap_or_else(|| session.info.id.as_str().chars().take(6).collect());
            vec![Span::styled(
                wrap::sanitize(&label).into_owned(),
                styles.meta(),
            )]
        })
        .unwrap_or_default();
    let background = others(app, styles);

    let assemble = |ident: &[Span<'static>],
                    model: &[Span<'static>],
                    badges: &[(bool, Vec<Span<'static>>)],
                    folded: usize,
                    title: &[Span<'static>],
                    bg: &[Span<'static>]|
     -> Vec<Span<'static>> {
        let mut groups: Vec<Vec<Span<'static>>> = Vec::with_capacity(badges.len() + 5);
        if !ident.is_empty() {
            groups.push(ident.to_vec());
        }
        if !model.is_empty() {
            groups.push(model.to_vec());
        }
        for (_, b) in badges {
            groups.push(b.clone());
        }
        if folded > 0 {
            groups.push(vec![Span::styled(format!("+{folded}"), styles.faint())]);
        }
        if !title.is_empty() {
            groups.push(title.to_vec());
        }
        if !bg.is_empty() {
            groups.push(bg.to_vec());
        }
        join(&groups, styles)
    };

    // Right side: latest-request usage, decode speed & context window percentage
    // (reusing `/usage`). Progressively drop `Rcache`, `t/s`, then `↓out` on narrow
    // terminals so `model/reasoning` and `used/limit (pct%)` both remain readable.
    let mandatory_badges: Vec<_> = badges
        .iter()
        .filter(|(foldable, _)| !*foldable)
        .cloned()
        .collect();
    let foldable_count = badges.len() - mandatory_badges.len();
    let min_left_width = spans_width(&assemble(
        &[],
        &model_group,
        &mandatory_badges,
        foldable_count,
        &[],
        &[],
    ));
    // Transient confirmation flashes (e.g. `✓ Copied!`) take the right edge
    // of the global footer uniformly across every screen (conversation, bottom
    // sheets, Tasks, and read-only full-screen panels).
    let right = if let Some((text, _)) = &app.flash {
        super::chrome::flash_badge(text, width, styles)
    } else {
        session.map_or_else(Vec::new, |session| {
            let full = session_usage_spans(app, session, styles, true, true, true);
            if full.is_empty() || min_left_width + spans_width(&full) + 2 <= width {
                return full;
            }
            let no_cache = session_usage_spans(app, session, styles, true, true, false);
            if min_left_width + spans_width(&no_cache) + 2 <= width {
                return no_cache;
            }
            let no_speed = session_usage_spans(app, session, styles, true, false, false);
            if min_left_width + spans_width(&no_speed) + 2 <= width {
                return no_speed;
            }
            session_usage_spans(app, session, styles, false, false, false)
        })
    };
    let right_width = spans_width(&right);
    if right_width > 0 && right_width + 2 >= width {
        return (Line::from(fit(right, width)), None);
    }
    let room = if right_width == 0 {
        width
    } else {
        width.saturating_sub(right_width + 2)
    };

    let mut folded = 0usize;
    let fixed_without_ident = spans_width(&assemble(
        &[],
        &model_group,
        &badges,
        folded,
        &title,
        &background,
    ));
    let mut ident = identity(
        &workspace,
        branch,
        room.saturating_sub(fixed_without_ident + 3).max(8),
        styles,
    );

    // 1. Cut or drop the session title first.
    let over = spans_width(&assemble(
        &ident,
        &model_group,
        &badges,
        folded,
        &title,
        &background,
    ))
    .saturating_sub(room);
    if over > 0 && !title.is_empty() {
        let own = spans_width(&title);
        title = if own < over + 2 {
            Vec::new()
        } else {
            fit(title, own - over)
        };
    }

    // 2. Shrink or drop `dir@branch` next.
    let over = spans_width(&assemble(
        &ident,
        &model_group,
        &badges,
        folded,
        &title,
        &background,
    ))
    .saturating_sub(room);
    if over > 0 && !ident.is_empty() {
        let own = spans_width(&ident);
        ident = if own <= over + 4 {
            Vec::new()
        } else {
            identity(&workspace, branch, own - over, styles)
        };
    }

    // 3. Fold secondary single-word badges from the back into a single `+N` chip.
    while spans_width(&assemble(
        &ident,
        &model_group,
        &badges,
        folded,
        &title,
        &background,
    )) > room
    {
        if let Some(pos) = badges.iter().rposition(|(foldable, _)| *foldable) {
            badges.remove(pos);
            folded += 1;
        } else {
            break;
        }
    }

    let ident_width = spans_width(&ident);
    let workspace_cols = (ident_width > 0).then(|| (0, ident_width.min(room)));
    let mut spans = fit(
        assemble(&ident, &model_group, &badges, folded, &title, &background),
        room,
    );
    if right_width > 0 {
        let gap = width.saturating_sub(right_width + spans_width(&spans));
        if gap > 0 {
            spans.push(Span::raw(" ".repeat(gap)));
        }
        spans.extend(right);
    }
    (Line::from(spans), workspace_cols)
}

/// Latest-request usage, decode speed and context window occupancy
/// (`used/limit (pct%) ↓out Rcache 68.4t/s`) for the footer right edge,
/// reusing `usage::CurrentRequestUsage`, `usage::latest_response_speed_tok_s`
/// and `styles.ctx_bar` so footer numbers stay identical to `/usage`.
fn session_usage_spans(
    app: &App,
    session: &Session,
    styles: Styles,
    include_output: bool,
    include_speed: bool,
    include_cache: bool,
) -> Vec<Span<'static>> {
    use crate::usage::{
        CurrentRequestUsage, format_compact_speed, format_compact_tokens,
        latest_response_speed_tok_s,
    };

    let declared_window = app.declared_context_window(session);
    let current = CurrentRequestUsage::from_context(session.context.as_ref(), declared_window)
        .with_live(session.live.as_ref(), declared_window);
    let context = session.context.as_ref();
    let active_model = context
        .map(|ctx| {
            ctx.data
                .active_turn
                .as_ref()
                .map(|turn| turn.model.model.as_str())
                .unwrap_or(ctx.data.model.as_str())
        })
        .or_else(|| app.model_id());
    let speed = if current.covered_by_compaction {
        None
    } else {
        session.transcript.latest_response().and_then(|metrics| {
            let history = context
                .and_then(|ctx| ctx.data.history.as_ref())
                .filter(|history| history.position > metrics.position);
            if context.is_some_and(|ctx| ctx.data.occupancy.is_some())
                && history
                    .and_then(|history| history.latest_response.as_ref())
                    .is_some_and(|response| !response.valid_for_current_context)
            {
                return None;
            }
            latest_response_speed_tok_s(metrics, active_model)
        })
    };
    if !current.has_displayable_data() && speed.is_none() {
        return Vec::new();
    }

    let mut spans = Vec::with_capacity(4);
    if let Some(ratio) = current.context.format_ratio(false) {
        let style = current
            .context
            .pct
            .map_or_else(|| styles.meta(), |pct| styles.ctx_bar(pct));
        spans.push(Span::styled(ratio, style));
    } else if let Some(used) = current.context.used {
        spans.push(Span::styled(
            format!("ctx {}", format_compact_tokens(Some(used))),
            styles.meta(),
        ));
    }
    if include_output && let Some(out) = current.output {
        let prefix = if spans.is_empty() { "↓" } else { " ↓" };
        spans.push(Span::styled(
            format!("{prefix}{}", format_compact_tokens(Some(out))),
            styles.meta(),
        ));
    }
    if include_cache && let Some(cached) = current.cache_read.filter(|&v| v > 0) {
        let prefix = if spans.is_empty() { "R" } else { " R" };
        spans.push(Span::styled(
            format!("{prefix}{}", format_compact_tokens(Some(cached))),
            styles.dim(),
        ));
    }
    if include_speed && let Some(tok_s) = speed {
        let prefix = if spans.is_empty() { "" } else { " " };
        spans.push(Span::styled(
            format!("{prefix}{}", format_compact_speed(tok_s)),
            styles.meta(),
        ));
    }
    spans
}

/// Preserves hyphens and suffixes in the configured model ID verbatim (`gpt-6-luna`
/// stays `gpt-6-luna`). Strips `provider/` only when the leaf name is unique across
/// configured models.
fn footer_model_label(app: &App, id: &str) -> String {
    let leaf = id.rsplit('/').next().unwrap_or(id);
    let duplicate_leaf = app
        .models
        .iter()
        .filter(|m| m.model.as_str().rsplit('/').next() == Some(leaf))
        .count()
        > 1;
    if duplicate_leaf {
        wrap::sanitize(id).into_owned()
    } else {
        model_label(id)
    }
}

/// `2 running · 1 needs input` over the background sessions, only the
/// parts that are not zero; empty when none needs attention.
pub fn others(app: &App, styles: Styles) -> Vec<Span<'static>> {
    let (working, input) = app.background_counts();
    let mut spans = Vec::new();
    if working > 0 {
        if !spans.is_empty() {
            spans.push(Span::styled(" · ", styles.meta()));
        }
        spans.push(Span::styled(format!("{working} running"), styles.text()));
    }
    if input > 0 {
        if !spans.is_empty() {
            spans.push(Span::styled(" · ", styles.meta()));
        }
        spans.push(Span::styled(
            format!("{input} needs input"),
            styles.warning(),
        ));
    }
    spans
}

/// `◆ dir@branch` in at most `room` cells: the directory is cut first (to 6
/// cells at the least), then the branch goes, then the whole thing.
fn identity(
    workspace: &str,
    branch: Option<&str>,
    room: usize,
    styles: Styles,
) -> Vec<Span<'static>> {
    let branch = branch.map(|branch| format!("@{}", wrap::truncate(branch, 16)));
    let branch_width = branch.as_deref().map_or(0, wrap::width);
    let workspace = wrap::truncate(workspace, 20);
    let (name, branch) = if 2 + wrap::width(&workspace) + branch_width <= room {
        (workspace, branch)
    } else if room >= 2 + 6 + branch_width {
        (wrap::truncate(&workspace, room - 2 - branch_width), branch)
    } else if room >= 2 + 4 {
        (wrap::truncate(&workspace, room - 2), None)
    } else {
        return Vec::new();
    };
    let mut spans = vec![
        Span::styled("◆ ", styles.accent()),
        Span::styled(name, styles.text()),
    ];
    spans.extend(branch.map(|branch| Span::styled(branch, styles.mint())));
    spans
}

/// Whole minutes: `0m`, `42m`, `1h5m`.
pub(super) fn minutes(elapsed: Duration) -> String {
    let minutes = elapsed.as_secs() / 60;
    if minutes >= 60 {
        format!("{}h{}m", minutes / 60, minutes % 60)
    } else {
        format!("{minutes}m")
    }
}

/// Keeps a configured model ID intact without rewriting hyphens to spaces or
/// stripping suffixes.
fn model_label(id: &str) -> String {
    wrap::sanitize(id.rsplit('/').next().unwrap_or(id)).into_owned()
}

/// The non-empty groups joined by a meta separator.
fn join(groups: &[Vec<Span<'static>>], styles: Styles) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    for group in groups.iter().filter(|group| !group.is_empty()) {
        if !spans.is_empty() {
            spans.push(Span::styled(" · ", styles.meta()));
        }
        spans.extend(group.iter().cloned());
    }
    spans
}

pub(super) fn spans_width(spans: &[Span<'_>]) -> usize {
    spans.iter().map(|span| wrap::width(&span.content)).sum()
}

/// Cuts `spans` to `width` cells, ending in `…` when anything was cut.
fn fit(spans: Vec<Span<'static>>, width: usize) -> Vec<Span<'static>> {
    if spans_width(&spans) <= width {
        return spans;
    }
    let mut out = Vec::new();
    let mut left = width;
    for span in spans {
        let own = wrap::width(&span.content);
        if own < left {
            left -= own;
            out.push(span);
            continue;
        }
        // A span that exactly fills the room still needs the ellipsis.
        let text = format!("{}…", span.content);
        out.push(Span::styled(wrap::truncate(&text, left), span.style));
        break;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_ids_preserve_hyphens_and_suffixes() {
        assert_eq!(model_label("gpt-6-luna"), "gpt-6-luna");
        assert_eq!(model_label("cus-resp/gpt-6-luna"), "gpt-6-luna");
        assert_eq!(
            model_label("claude-sonnet-4-20250514"),
            "claude-sonnet-4-20250514"
        );
        assert_eq!(
            model_label("gemini-2.5-pro-preview"),
            "gemini-2.5-pro-preview"
        );
        assert_eq!(
            model_label("deepseek-v4-pro-latest"),
            "deepseek-v4-pro-latest"
        );
    }

    #[test]
    fn elapsed_time_is_whole_minutes() {
        assert_eq!(minutes(Duration::from_secs(59)), "0m");
        assert_eq!(minutes(Duration::from_secs(185)), "3m");
        assert_eq!(minutes(Duration::from_secs(3900)), "1h5m");
    }

    #[test]
    fn fitting_spans_ends_in_an_ellipsis() {
        let spans = vec![Span::raw("abc"), Span::raw("def")];
        let text = |spans: Vec<Span<'static>>| -> String {
            spans.iter().map(|span| span.content.as_ref()).collect()
        };
        assert_eq!(text(fit(spans.clone(), 6)), "abcdef");
        assert_eq!(text(fit(spans.clone(), 5)), "abcd…");
        assert_eq!(text(fit(spans, 3)), "ab…");
    }

    #[test]
    fn error_notice_fit_keeps_error_command_hint_and_strips_target_header() {
        let notice = Notice {
            level: NoticeLevel::Error,
            text: "Agent: k68znvv4tg1mfq6b0zhz\nSession: jqvw722rfskcnpvhe1pf\n\n[4211] model stream timed out after 120s (provider request_timeout_ms)".into(),
            at: tokio::time::Instant::now(),
        };
        let styles = Styles::of(crate::ui::theme::Palette::dark());
        let rendered: String = notice_spans_fit(&notice, styles, 42)
            .into_iter()
            .map(|span| span.content.into_owned())
            .collect();
        assert!(rendered.ends_with(" · /error"), "{rendered}");
        assert!(rendered.contains("[4211]"), "{rendered}");
        assert!(!rendered.contains("Agent:"), "{rendered}");
        assert!(wrap::width(&rendered) <= 42, "{rendered}");
    }
}
