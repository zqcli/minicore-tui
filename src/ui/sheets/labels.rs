use std::collections::HashMap;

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
    let last_outcome = live.and_then(Session::last_outcome).or(info.last_outcome);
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
            if last_outcome == Some(TurnOutcome::Failed) || live.is_some_and(failed_unseen) {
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

/// A background turn ended in failure and the session was not opened since.
fn failed_unseen(session: &Session) -> bool {
    session.unseen
        && matches!(
            session.transcript.blocks().last(),
            Some(Block::TurnEnd {
                outcome: TurnOutcome::Failed,
                ..
            })
        )
}

/// Window within which a session counts as recently active in `/sessions` (8 hours).
const RECENT_SESSION_SECS: i64 = 8 * 3600;

pub(crate) fn is_recent_session(updated_at: Timestamp, now_seconds: i64) -> bool {
    now_seconds.saturating_sub(crate::ui::blocks::timestamp(updated_at).as_second())
        <= RECENT_SESSION_SECS
}

/// Builds `├─ ` / `└─ ` / `│  ` tree prefixes for visible forked child sessions
/// whose `tree_parent` is also present in `shown`. Deep nesting beyond 4 levels
/// collapses leading ancestor stems into `… ` so session titles stay legible.
pub(crate) fn session_tree_prefixes(shown: &[&SessionSummary]) -> Vec<String> {
    const MAX_STEMS: usize = 4;
    let n = shown.len();
    let index_by_ref: HashMap<_, usize> = shown
        .iter()
        .enumerate()
        .map(|(i, s)| ((&s.agent_id, &s.id), i))
        .collect();

    // Only connect a child to a parent that precedes it in `shown` (guarantees
    // DFS consistency and zero dangling lines under fuzzy search filters).
    let mut parent_of: Vec<Option<usize>> = vec![None; n];
    let mut last_child_of: Vec<Option<usize>> = vec![None; n];
    for (i, s) in shown.iter().enumerate() {
        if let Some(parent_ref) = &s.tree_parent
            && let Some(&p) = index_by_ref.get(&(&parent_ref.agent_id, &parent_ref.session_id))
            && p < i
        {
            parent_of[i] = Some(p);
            last_child_of[p] = Some(i);
        }
    }

    let mut prefixes = Vec::with_capacity(n);
    for i in 0..n {
        let Some(parent) = parent_of[i] else {
            prefixes.push(String::new());
            continue;
        };
        // Collect enclosing ancestor continuation bars from parent upward.
        let mut stems = Vec::new();
        let mut anc = parent;
        while stems.len() < MAX_STEMS {
            let Some(gp) = parent_of[anc] else { break };
            let has_more_siblings = last_child_of[gp].is_some_and(|last| last > anc);
            stems.push(has_more_siblings);
            anc = gp;
        }
        stems.reverse();

        let mut out = String::new();
        if parent_of[anc].is_some() {
            out.push_str("… ");
        }
        for &bar in &stems {
            out.push_str(if bar { "│  " } else { "   " });
        }
        let is_last = last_child_of[parent] == Some(i);
        out.push_str(if is_last { "└─ " } else { "├─ " });
        prefixes.push(out);
    }
    prefixes
}

/// `now`, `5m`, `3h`, `2d`, `1w`, `4mo` or `2y` from the Host timestamp.
pub(crate) fn relative_age(updated_at: Timestamp, now: i64) -> String {
    let seconds = now.saturating_sub(crate::ui::blocks::timestamp(updated_at).as_second());
    match seconds {
        ..=59 => "now".into(),
        60..=3599 => format!("{}m", seconds / 60),
        3600..=86_399 => format!("{}h", seconds / 3600),
        86_400..=604_799 => format!("{}d", seconds / 86_400),
        604_800..=2_591_999 => format!("{}w", seconds / 604_800),
        2_592_000..=31_535_999 => format!("{}mo", seconds / 2_592_000),
        _ => format!("{}y", seconds / 31_536_000),
    }
}
