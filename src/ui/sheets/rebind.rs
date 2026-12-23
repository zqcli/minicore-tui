//! Confirmation always describes the Host preview for the captured Session.
use minicore_host_protocol::{
    CapacityStatus, ExternalContinuity, ExternalHistoryCoverage, SessionRebindPreview,
};
use ratatui::style::Style;

use super::{FooterItem, Sheet, Styles, agent_label, short_session_id};
use crate::app::{App, overlay::AgentRebindOverlay};
use crate::ui::blocks::plural;
use crate::ui::panel::body_lines;
use crate::ui::rails::indent;

pub(super) fn sheet(app: &App, state: &AgentRebindOverlay, styles: Styles, width: u16) -> Sheet {
    let session = app
        .resident
        .current()
        .filter(|s| s.info.id == state.session_id);
    let pending = session.is_some_and(|s| s.pending_reconcile.is_some());
    let stale = state.preview.as_ref().is_some_and(|p| {
        session.is_none_or(|s| {
            s.binding_revision() != p.binding_revision || s.info.agent_id != p.source_agent_id
        })
    });
    let mut body = Vec::new();
    let mut footer = Vec::new();
    let mut fact = |text: &str, style: Style| {
        body.extend(
            body_lines(text, usize::from(width.saturating_sub(4).max(1)), style)
                .into_iter()
                .map(|row| indent(row, 2)),
        );
    };
    if state.submitting {
        fact("Applying change…", styles.dim());
    } else if state.loading {
        fact("Loading preview…", styles.dim());
    } else if state.confirm_retire {
        if stale || pending || !state.team_active() {
            fact(
                "Team review unavailable · go back and refresh the preview",
                styles.warning(),
            );
            return Sheet::new("Retire team scope?")
                .body(body)
                .footer(vec![FooterItem::key("n/esc", "back")]);
        }
        fact(
            &format!("Root Session · {}", state.session_id),
            styles.text(),
        );
        fact("Close and reclaim memory members.", styles.warning());
        fact("Detach persistent members from the team.", styles.text());
        fact(
            "Drain pending handoffs before retiring the team scope.",
            styles.text(),
        );
        return Sheet::new("Retire team scope?").body(body).footer(vec![
            FooterItem::key("y", "confirm retire"),
            FooterItem::key("n/esc", "back"),
        ]);
    } else {
        if let Some(error) = &state.error {
            fact(error, styles.failure());
        }
        if stale {
            fact(
                "Session binding changed · refresh the preview",
                styles.warning(),
            );
        } else if let Some(preview) = &state.preview {
            for reason in &preview.blocking_reasons {
                fact(&format!("Blocked · {reason}"), styles.failure());
            }
            if state.team_active() {
                footer.push(FooterItem::key("t", "retire team"));
            }
            if !preview.model_compatible && preview.suggested_model.is_some() {
                footer.push(FooterItem::key("m", "use suggested model"));
            }
            if !pending && preview.blocking_reasons.is_empty() && preview.model_compatible {
                footer.push(FooterItem::key("enter", "confirm"));
            }
            let remote = session.and_then(|s| {
                [
                    &s.state.data.external_continuity,
                    &s.info.external_continuity,
                ]
                .into_iter()
                .find_map(|continuity| match continuity {
                    ExternalContinuity::Confirmed {
                        binding_revision,
                        coverage,
                        ..
                    } if *binding_revision == preview.binding_revision => Some(*coverage),
                    _ => None,
                })
            });
            let external =
                preview.source_changed
                    || remote.is_some()
                    || session.is_some_and(|s| s.info.config.source.is_external())
                    || app.catalog.agents.iter().any(|agent| {
                        agent.id == state.target_agent_id && agent.source.is_external()
                    });
            preview_facts(preview, external, remote, styles, &mut fact);
        } else if state.error.is_none() {
            fact("Preview unavailable", styles.failure());
        }
        if pending
            || state.preview.as_ref().is_some_and(|p| {
                p.blocking_reasons
                    .iter()
                    .any(|reason| reason.to_ascii_lowercase().contains("reconcil"))
            })
        {
            footer.push(FooterItem::key("r", "reconcile"));
        } else if stale
            || state.error.is_some()
            || state
                .preview
                .as_ref()
                .is_none_or(|p| !p.blocking_reasons.is_empty())
        {
            footer.push(FooterItem::key("r", "refresh"));
        }
        footer.push(FooterItem::key("n", "new session"));
    }
    if !state.submitting {
        footer.push(FooterItem::key("esc", "back"));
    }
    Sheet::new(format!(
        "Switch Agent · {} → {}",
        agent_label(app, &state.current_agent_id),
        state.target_agent_name
    ))
    .status(format!(
        "Session {}",
        short_session_id(state.session_id.as_str())
    ))
    .body(body)
    .footer(footer)
}

fn preview_facts(
    p: &SessionRebindPreview,
    external: bool,
    remote: Option<ExternalHistoryCoverage>,
    styles: Styles,
    fact: &mut impl FnMut(&str, Style),
) {
    if external {
        fact("Local history preserved", styles.text());
    }
    let preserved = !p.source_changed
        && p.model_compatible
        && !p.cross_backend_disclosure
        && p.overrides.model.is_none();
    if preserved {
        fact("Model preserved · Same adapter", styles.text());
    }
    if external || !preserved {
        if p.cross_backend_disclosure {
            fact(
                "The next request may send Session history to a different backend.",
                styles.warning(),
            );
        }
        if !p.model_compatible {
            fact("Current model incompatible", styles.warning());
        }
        if let Some(model) = &p.effective_model {
            fact(
                &format!("Effective model · {}", model.as_str()),
                styles.text(),
            );
        }
        if let Some(model) = &p.suggested_model {
            fact(
                &format!("Suggested model · {}", model.as_str()),
                styles.text(),
            );
        }
        fact(
            &format!("Local history · {}", coverage(p.history_coverage)),
            styles.meta(),
        );
        if let Some(remote) = remote {
            fact(
                &format!("Current remote handoff · {}", coverage(remote)),
                styles.meta(),
            );
        }
        fact(&format!("Capacity · {}", capacity(p)), styles.meta());
        fact(
            "Estimates cover the original effective history. Host automatically builds a compact package for the first text handoff.",
            styles.dim(),
        );
        fact(
            "Targets with tool support can use find_history to look up original text.",
            styles.dim(),
        );
    }
    if p.effective_external_cwd_fallback {
        fact(
            "No workspace · external adapter will use its fallback directory",
            styles.warning(),
        );
    } else if let Some(workspace) = &p.effective_workspace {
        fact(&format!("Workspace · {}", workspace.path), styles.meta());
    }
    if let Some(diff) = p.approval_diff {
        fact(
            &format!("Approval · {:?} → {:?}", diff.from, diff.to),
            styles.text(),
        );
    } else {
        fact("Approval unchanged", styles.meta());
    }
    let tools = &p.tools_diff;
    if tools.added.is_empty() && tools.removed.is_empty() {
        fact("Tools unchanged", styles.meta());
    }
    for (label, tools) in [
        ("Tools added", &tools.added),
        ("Tools removed", &tools.removed),
    ] {
        if !tools.is_empty() {
            fact(&format!("{label} · {}", tools.join(", ")), styles.text());
        }
    }
}

fn coverage(value: ExternalHistoryCoverage) -> String {
    use ExternalHistoryCoverage::*;
    match value {
        FullActiveRoute {} => "full active route".into(),
        CompactedEffectiveRoute { compacted_items } => {
            format!("compacted route · {compacted_items} items compacted")
        }
        ExternalCompacted {} => "compacted by external adapter".into(),
        CompactHandoff {
            omitted_turns,
            truncated_items,
        } => format!(
            "compact handoff · {} omitted · {} truncated",
            plural(omitted_turns, "turn"),
            plural(truncated_items, "item")
        ),
        ExplicitTrimmed {
            omitted_turns,
            truncated_tool_outputs,
        } => format!(
            "trimmed · {omitted_turns} turns omitted · {truncated_tool_outputs} tool outputs truncated"
        ),
        Unknown {} => "coverage unknown".into(),
    }
}

fn capacity(p: &SessionRebindPreview) -> String {
    use CapacityStatus::*;
    let status = match p.capacity_status {
        ExactFits => "fits".to_owned(),
        ExactExceeds {
            payload_bytes,
            limit_bytes,
        } => format!("exceeds limit · {payload_bytes}/{limit_bytes} bytes"),
        EstimatedFits { .. } => "estimated to fit".to_owned(),
        EstimatedExceeds { .. } => "estimated to exceed limit".to_owned(),
        Unknown => "unknown".to_owned(),
    };
    let tokens = p
        .estimated_tokens
        .map_or_else(|| "tokens unknown".to_owned(), |n| format!("~{n} tokens"));
    let window = p
        .target_context_window
        .map_or_else(|| "unknown".to_owned(), |n| n.to_string());
    let bytes = p
        .estimated_payload_bytes
        .map_or_else(String::new, |n| format!(" · ~{n} bytes"));
    format!("{status} · {tokens} · window {window}{bytes}")
}
