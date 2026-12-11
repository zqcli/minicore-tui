//! Read-only Host context facts, with past response usage kept separate from context size.

use minicore_host_core::{
    ContextOccupancySource, ContextResponseUsage, SessionContextData, UsageScope,
};
use minicore_host_protocol::{CompactionOutcome, CompactionState};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::Line;

use crate::app::Session;
use crate::ui::chrome;
use crate::ui::format_tokens;
use crate::ui::theme::Styles;
use crate::usage::{
    ContextUsage, format_compact_tokens, format_usage_breakdown, usage_scope_label,
};

use super::{ViewFeedback, styled};

pub fn lines(
    session: Option<&Session>,
    declared_window: Option<u64>,
    styles: Styles,
) -> Vec<Line<'static>> {
    report_width(session, declared_window, styles, 100)
}

#[allow(clippy::too_many_arguments)]
pub fn render(
    frame: &mut Frame,
    area: Rect,
    styles: Styles,
    session: Option<&Session>,
    declared_window: Option<u64>,
    scroll: &mut usize,
    selection: Option<crate::app::selection::Drag>,
    feedback: Option<&ViewFeedback>,
) -> crate::app::selection::ViewSurface {
    let width = usize::from(area.width.saturating_sub(2)).max(1);
    let lines = report_width(session, declared_window, styles, width);
    let (clamped, _, surface) = super::page::render(
        frame,
        area,
        styles,
        super::page::Page {
            title: "Context",
            hints: &[("r", "refresh"), ("c", "copy"), ("esc", "back")],
            filter: None,
            lines: &lines,
            scroll: *scroll,
            selection,
            feedback,
        },
    );
    *scroll = clamped;
    surface
}

pub fn text(session: Option<&Session>, declared_window: Option<u64>, styles: Styles) -> String {
    lines(session, declared_window, styles)
        .iter()
        .map(Line::to_string)
        .collect::<Vec<_>>()
        .join("\n")
}

fn report_width(
    session: Option<&Session>,
    declared_window: Option<u64>,
    styles: Styles,
    width: usize,
) -> Vec<Line<'static>> {
    let Some(session) = session else {
        return vec![styled("No session is open.", styles.dim())];
    };
    let Some(context) = session.context.as_ref() else {
        return vec![styled("Context facts are not loaded yet.", styles.dim())];
    };
    let data = &context.data;
    let mut rows: Vec<(&str, String, Option<ratatui::style::Style>)> = vec![(
        "model",
        format!(
            "{} · {}",
            data.model,
            crate::ui::sheets::reasoning_label(data.reasoning)
        ),
        None,
    )];
    if let Some(active) = &data.active_turn {
        rows.push((
            "active model",
            format!(
                "{} · {} · {} declared window",
                active.model.model,
                crate::ui::sheets::reasoning_label(active.reasoning),
                format_tokens(active.model.context_window)
            ),
            None,
        ));
    }
    let occupancy = ContextUsage::from_context(Some(context), declared_window)
        .with_live(session.live.as_ref(), declared_window);
    let origin = match occupancy.source {
        ContextOccupancySource::ExternalReported => "reported",
        ContextOccupancySource::LastRequest => "last single request",
        ContextOccupancySource::Unknown => "unknown",
    };
    let occupancy_text = occupancy
        .format_ratio(true)
        .or_else(|| occupancy.used.map(|used| format_compact_tokens(Some(used))))
        .map_or_else(|| origin.to_owned(), |ratio| format!("{ratio} · {origin}"));
    rows.push(("context occupancy", occupancy_text, None));
    if !data.source.is_native() {
        rows.push(("compaction", format!("external ({})", data.source), None));
    }
    match &data.history {
        Some(history) => {
            rows.push((
                "history",
                format!(
                    "{} raw items · {} effective items · position {}",
                    history.raw_items, history.effective_items, history.position
                ),
                None,
            ));
            if let Some(projection) = &history.projection {
                rows.push((
                    "summary",
                    format!(
                        "{} covered items · source position {}",
                        projection.covered_items, projection.source_position
                    ),
                    Some(styles.dim()),
                ));
            }
            if let Some(response) = &history.latest_response {
                rows.push(("latest response", response_usage_text(response), None));
                let active_model = data
                    .active_turn
                    .as_ref()
                    .map_or(data.model.as_str(), |turn| turn.model.model.as_str());
                let note = match response.scope {
                    UsageScope::TurnAggregate => {
                        "Usage totals cover the entire turn. See context occupancy for the context size."
                    }
                    UsageScope::Unknown => "Usage scope is unknown.",
                    UsageScope::SingleRequest if response.covered_by_compaction => {
                        "Compaction covered this response. Its usage describes the earlier context."
                    }
                    UsageScope::SingleRequest if response.model.as_str() != active_model => {
                        "This response used a different model. Its usage describes the earlier context."
                    }
                    UsageScope::SingleRequest
                        if !response.valid_for_current_context && history.projection.is_some() =>
                    {
                        "This response predates the compaction projection. Its usage describes the earlier context."
                    }
                    UsageScope::SingleRequest if !response.valid_for_current_context => {
                        "This response's usage is outside the current context."
                    }
                    UsageScope::SingleRequest => {
                        "The full prompt count, when available, gives the last-request context estimate."
                    }
                };
                rows.push(("usage note", note.to_owned(), Some(styles.dim())));
            } else {
                rows.push((
                    "latest response",
                    "No complete response usage is available.".to_owned(),
                    Some(styles.dim()),
                ));
            }
        }
        None => rows.push((
            "history",
            "Native history is not loaded; its size is unknown.".to_owned(),
            Some(styles.dim()),
        )),
    }
    rows.push((
        "queued inputs",
        format!(
            "{} next step · {} next turn",
            data.queued_inputs.next_step, data.queued_inputs.next_turn
        ),
        Some(styles.dim()),
    ));
    let mut lines = vec![chrome::section_header("Model & History", styles)];
    lines.extend(chrome::kv_lines(&rows, styles, width));
    let mut status_lines = Vec::new();
    compaction_lines(data, styles, &mut status_lines);
    if let Some(fault) = &data.block_reason {
        status_lines.push(styled(
            &format!("Blocked: {}", crate::fault::summary(fault)),
            styles.failure(),
        ));
    }
    if !status_lines.is_empty() {
        lines.push(Line::default());
        lines.push(chrome::section_header("Compaction & Status", styles));
        lines.extend(status_lines);
    }
    lines
}

pub(super) fn response_usage_text(response: &ContextResponseUsage) -> String {
    let usage = format_usage_breakdown(
        &response.usage,
        response.prompt_tokens,
        response.generated_tokens,
    );
    format!(
        "{} ({}) · {}",
        response.model,
        usage_scope_label(response.scope),
        if usage.is_empty() {
            "not reported"
        } else {
            &usage
        },
    )
}

fn compaction_lines(data: &SessionContextData, styles: Styles, lines: &mut Vec<Line<'static>>) {
    let Some(activity) = &data.compaction else {
        return;
    };
    let mut change = None;
    let mut external = None;
    let label = match &activity.state {
        CompactionState::Preparing {} => "preparing",
        CompactionState::Summarizing {} => "summarizing",
        CompactionState::Merging {} => "merging",
        CompactionState::Committing { change: value } => {
            change = Some(value);
            "committing"
        }
        CompactionState::CommittingExternal { compaction } => {
            external = Some(compaction);
            "saving external compaction"
        }
        CompactionState::Finished { result } => match result {
            CompactionOutcome::Compacted { change: value } => {
                change = Some(value);
                "completed"
            }
            CompactionOutcome::ExternalCompacted { compaction } => {
                external = Some(compaction);
                "external compacted"
            }
            CompactionOutcome::Unchanged => "nothing to compact",
            CompactionOutcome::Cancelled => "cancelled",
            CompactionOutcome::Failed { fault } => {
                lines.push(styled(
                    &format!("Compaction failed: {}", crate::fault::summary(fault)),
                    styles.failure(),
                ));
                "failed"
            }
        },
    };
    lines.push(styled(
        &format!(
            "Compaction: {label}{}",
            if activity.cancellation_requested {
                " · cancellation requested"
            } else {
                ""
            }
        ),
        styles.dim(),
    ));
    if let Some(change) = change {
        lines.push(styled(
            &format!(
                "Compaction estimate: {} → {} request tokens · {} covered items",
                format_tokens(change.before_tokens),
                format_tokens(change.after_tokens),
                change.covered_items
            ),
            styles.dim(),
        ));
    }
    if let Some(compaction) = external {
        let id = compaction.compaction_id.replace('\n', " ");
        let id = crate::wrap::sanitize(id.trim());
        let detail = match compaction.context_tokens {
            Some(tokens) => format!(
                "External compaction: {id} · {} → {} request tokens",
                format_tokens(tokens.before_tokens),
                format_tokens(tokens.after_tokens),
            ),
            None => format!("External compaction: {id}"),
        };
        lines.push(styled(&detail, styles.dim()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme::Palette;
    use minicore_host_core::{CompactionActivity, CompactionSource, ContextQueuedInputs};
    use minicore_host_protocol::{
        AgentSource, CompactionContextTokens, CompactionSettings, ExternalCompaction, OperationId,
        ReasoningPreference, Residency,
    };

    fn context_with_compaction(state: CompactionState) -> SessionContextData {
        SessionContextData {
            controller_revision: 1,
            residency: Residency::Loaded,
            load_id: None,
            history_loaded: true,
            config_revision: 0,
            model: "gpt-6-luna".parse().unwrap(),
            source: AgentSource::Agy,
            occupancy: None,
            reasoning: ReasoningPreference::Auto,
            compaction_settings: CompactionSettings::default(),
            active_turn: None,
            queued_inputs: ContextQueuedInputs {
                next_step: 0,
                next_turn: 0,
                agent_next_step: 0,
                agent_next_turn: 0,
            },
            history: None,
            compaction: Some(CompactionActivity {
                source: CompactionSource::Manual {
                    operation_id: OperationId::new().unwrap(),
                },
                state,
                cancellation_requested: false,
                utility_usage: Vec::new(),
            }),
            block_reason: None,
        }
    }

    #[test]
    fn external_compaction_reports_id_and_tokens_without_covered_items() {
        let styles = Styles::of(Palette::dark());

        let committing = context_with_compaction(CompactionState::CommittingExternal {
            compaction: ExternalCompaction {
                compaction_id: "acp-cmp-1".into(),
                summary: None,
                context_tokens: None,
            },
        });
        let mut lines = Vec::new();
        compaction_lines(&committing, styles, &mut lines);
        let text: Vec<_> = lines.iter().map(Line::to_string).collect();
        assert_eq!(
            text,
            [
                "Compaction: saving external compaction",
                "External compaction: acp-cmp-1",
            ]
        );

        let finished = context_with_compaction(CompactionState::Finished {
            result: CompactionOutcome::ExternalCompacted {
                compaction: ExternalCompaction {
                    compaction_id: "acp-cmp-2".into(),
                    summary: Some("backend summary".into()),
                    context_tokens: Some(CompactionContextTokens {
                        before_tokens: 48_000,
                        after_tokens: 12_000,
                    }),
                },
            },
        });
        let mut lines = Vec::new();
        compaction_lines(&finished, styles, &mut lines);
        let text: Vec<_> = lines.iter().map(Line::to_string).collect();
        assert_eq!(
            text,
            [
                "Compaction: external compacted",
                "External compaction: acp-cmp-2 · 48k → 12k request tokens",
            ]
        );
        assert!(text.iter().all(|row| !row.contains("covered items")));
    }
}
