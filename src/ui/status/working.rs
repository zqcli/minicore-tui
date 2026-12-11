use std::time::Duration;

use minicore_host_protocol::{CompactionState, TurnPhase, TurnState};
use ratatui::text::Span;

use super::fit;
use crate::app::{App, Notice, NoticeLevel, Session};
use crate::transcript::WaitingOnTasks;
use crate::ui::theme::Styles;
use crate::wrap;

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

fn compaction_label(session: &Session) -> Option<&'static str> {
    let activity = session.state.data.owned_work.compaction.as_ref()?;
    Some(match activity.state {
        CompactionState::Preparing {} => "Preparing compaction",
        CompactionState::Summarizing {} => "Summarizing context",
        CompactionState::Merging {} => "Merging summary",
        CompactionState::Committing { .. } | CompactionState::CommittingExternal { .. } => {
            "Saving compaction"
        }
        CompactionState::Finished { .. } => return None,
    })
}

/// `⠋ Working · running bash … · request 3` while
/// something is in flight.
pub(super) fn working_line(
    app: &App,
    styles: Styles,
    wait: Option<&WaitingOnTasks>,
) -> Option<Vec<Span<'static>>> {
    if app.tasks_fallback_active() {
        return None;
    }
    if app.sessions_sidebar_visible()
        && let Some(selected) = app.selected_session()
        && app
            .resident
            .current()
            .is_none_or(|cur| cur.address() != crate::app::overlay::session_target(selected))
    {
        return None;
    }
    working_line_for(
        app.resident.current(),
        app.feedback.started.elapsed(),
        styles,
        wait,
    )
}

fn working_line_for(
    session: Option<&Session>,
    started_elapsed: Duration,
    styles: Styles,
    wait: Option<&WaitingOnTasks>,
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
        "Waiting for approval"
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
    } else if let Some(wait) = wait {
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
pub(super) fn notice_spans(notice: &Notice, styles: Styles) -> Vec<Span<'static>> {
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
pub(super) fn notice_spans_fit(notice: &Notice, styles: Styles, room: usize) -> Vec<Span<'static>> {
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

/// Whole minutes: `0m`, `42m`, `1h5m`.
pub(in crate::ui) fn minutes(elapsed: Duration) -> String {
    let minutes = elapsed.as_secs() / 60;
    if minutes >= 60 {
        format!("{}h{}m", minutes / 60, minutes % 60)
    } else {
        format!("{minutes}m")
    }
}
