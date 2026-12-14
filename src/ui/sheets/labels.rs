use minicore_host_core::{ModelDescription, SessionSummary};
use minicore_host_protocol::{
    AgentId, PauseReason, ReasoningPreference, Residency, SessionStatus, StorageMode, Timestamp,
    TurnOutcome,
};

use super::{StateBadge, short_session_id};
use crate::app::{App, Session};
use crate::transcript::Block;
use crate::ui::panel::Tone;

/// The full reference and the context window, as the model note shows them.
pub fn model_details(model: &ModelDescription) -> String {
    format!(
        "{} · {} context",
        model.model,
        crate::ui::format_tokens(model.context_window)
    )
}

pub fn reasoning_label(level: ReasoningPreference) -> &'static str {
    match level {
        ReasoningPreference::Auto => "auto",
        ReasoningPreference::Disabled => "disabled",
        ReasoningPreference::Low => "low",
        ReasoningPreference::Medium => "medium",
        ReasoningPreference::High => "high",
        ReasoningPreference::XHigh => "xhigh",
        ReasoningPreference::Max => "max",
        ReasoningPreference::Ultra => "ultra",
    }
}

pub fn agent_label(app: &App, id: &AgentId) -> String {
    let Some(agent) = app.catalog.agents.iter().find(|agent| &agent.id == id) else {
        return short_session_id(id.as_str()).to_owned();
    };
    if app
        .catalog
        .agents
        .iter()
        .filter(|other| other.name == agent.name)
        .count()
        > 1
    {
        format!("{} ({})", agent.name, short_session_id(id.as_str()))
    } else {
        agent.name.clone()
    }
}

pub(crate) fn storage_label(mode: StorageMode) -> &'static str {
    match mode {
        StorageMode::Memory => "memory",
        StorageMode::Persistent => "persistent",
    }
}

pub fn reasoning_description(level: ReasoningPreference) -> &'static str {
    match level {
        ReasoningPreference::Auto => "Model default",
        ReasoningPreference::Disabled => "No reasoning",
        ReasoningPreference::Low => "Light reasoning",
        ReasoningPreference::Medium => "Moderate reasoning",
        ReasoningPreference::High => "Deep reasoning",
        ReasoningPreference::XHigh => "Extra-high reasoning",
        ReasoningPreference::Max => "Maximum reasoning",
        ReasoningPreference::Ultra => "Beyond maximum reasoning",
    }
}

/// Unified Session status badge for `/sessions`, driven directly by Host's
/// authoritative `SessionStatus` and orthogonal `last_outcome` (Main & Subagent alike).
pub(crate) fn session_state_badge(live: Option<&Session>, info: &SessionSummary) -> StateBadge {
    let status = live.map_or(info.status, Session::status);
    let last_outcome = live
        .and_then(Session::last_outcome)
        .or(info.last_outcome)
        .or_else(|| match live?.transcript.blocks().last()? {
            Block::TurnEnd { outcome, .. } => Some(*outcome),
            _ => None,
        });
    let pause_reasons = live.map_or(info.pause_reasons.as_slice(), |s| {
        s.state.data.pause_reasons.as_slice()
    });
    let residency = live.map_or(info.residency, |s| s.state.data.residency);
    match status {
        SessionStatus::Closed => StateBadge {
            glyph: "⊘ ",
            glyph_tone: Tone::Faint,
            label: "closed".to_owned(),
            text_tone: Tone::Faint,
        },
        SessionStatus::Closing => StateBadge {
            glyph: "⊘ ",
            glyph_tone: Tone::Faint,
            label: "closing".to_owned(),
            text_tone: Tone::Faint,
        },
        SessionStatus::Blocked => StateBadge {
            glyph: "● ",
            glyph_tone: Tone::Failure,
            label: "blocked".to_owned(),
            text_tone: Tone::Failure,
        },
        SessionStatus::WaitingInput => {
            let label = if live.is_some_and(|s| s.interaction.is_some()) {
                "needs approval"
            } else {
                "needs input"
            };
            StateBadge {
                glyph: "● ",
                glyph_tone: Tone::Warning,
                label: label.to_owned(),
                text_tone: Tone::Warning,
            }
        }
        SessionStatus::Paused => {
            let label = if pause_reasons.contains(&PauseReason::ParentPaused)
                && !pause_reasons.contains(&PauseReason::Explicit)
            {
                "paused (parent)"
            } else {
                "paused"
            };
            StateBadge {
                glyph: "● ",
                glyph_tone: Tone::Warning,
                label: label.to_owned(),
                text_tone: Tone::Warning,
            }
        }
        SessionStatus::Compacting => StateBadge {
            glyph: "● ",
            glyph_tone: Tone::Accent,
            label: "compacting".to_owned(),
            text_tone: Tone::Dim,
        },
        SessionStatus::Running => {
            let label = live
                .and_then(|s| s.live.as_ref())
                .map(|turn| {
                    format!(
                        "running {}",
                        crate::ui::status::minutes(turn.started.elapsed())
                    )
                })
                .unwrap_or_else(|| "running".to_owned());
            StateBadge {
                glyph: "● ",
                glyph_tone: Tone::Success,
                label,
                text_tone: Tone::Dim,
            }
        }
        SessionStatus::Idle => {
            if last_outcome == Some(TurnOutcome::Failed) {
                StateBadge {
                    glyph: "✗ ",
                    glyph_tone: Tone::Failure,
                    label: "idle · failed".to_owned(),
                    text_tone: Tone::Failure,
                }
            } else if live.is_some_and(|s| s.unseen) {
                StateBadge {
                    glyph: "● ",
                    glyph_tone: Tone::Accent,
                    label: "new".to_owned(),
                    text_tone: Tone::Accent,
                }
            } else {
                let label = match residency {
                    Residency::Unloaded => "unloaded",
                    Residency::Loading => "loading",
                    Residency::Unloading => "unloading",
                    Residency::Loaded => "idle",
                };
                StateBadge {
                    glyph: "○ ",
                    glyph_tone: Tone::Faint,
                    label: label.to_owned(),
                    text_tone: Tone::Faint,
                }
            }
        }
    }
}

/// Window within which a session counts as recently active in `/sessions` (8 hours).
const RECENT_SESSION_SECS: i64 = 8 * 3600;

pub(crate) fn is_recent_session(updated_at: Timestamp, now_seconds: i64) -> bool {
    now_seconds.saturating_sub(updated_at.unix_milliseconds().div_euclid(1000))
        <= RECENT_SESSION_SECS
}

/// `now`, `5m`, `3h`, `2d`, `1w`, `4mo` or `2y` from the Host timestamp.
pub(crate) fn relative_age(updated_at: Timestamp, now: i64) -> String {
    match crate::app::overlay::session_age(updated_at, now) {
        (0, _, _) => "now".into(),
        (_, count, suffix) => format!("{count}{suffix}"),
    }
}
