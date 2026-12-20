//! Converting native history records and model responses into transcript blocks.

use std::collections::HashSet;

use minicore_host_core::{HistoryItemData, HistoryRecordData};
use minicore_host_protocol::{MessageMode, MessageSource, ToolCallRef};
use minicore_host_runtime::model::{AssistantPart, WebSearchPhase};

use super::merge::HistoryIndex;
use super::{request_key, source, tool_key};
use crate::transcript::block::CompactionScope;
use crate::transcript::tokens::run_usage;
use crate::transcript::{
    Block, ToolCall, Transcript, UserKind, WebSearchKey, WebSearchStep, agent_card, elapsed,
};

pub(super) fn append_record(
    transcript: &mut Transcript,
    index: &mut HistoryIndex,
    record: &HistoryRecordData,
    preview: bool,
    preserving_tools: Option<&HashSet<ToolCallRef>>,
) {
    match &record.item {
        HistoryItemData::User {
            received_at,
            text,
            mode,
            message_id,
            source: sender,
            ..
        } => {
            let association = sender.as_ref().and_then(|source| {
                crate::delegated::result_association(source, &record.delegations, None)
            });
            let at = if let Some(sender) = sender
                && let Some(association) = association
            {
                let at = transcript.push(Block::User {
                    text: text.clone(),
                    kind: UserKind::Delegated,
                    at: Some(received_at.unwrap_or(record.recorded_at)),
                    expanded: None,
                });
                transcript.metadata[at].delegated = Some(Box::new(crate::delegated::Provenance {
                    sender: sender.clone(),
                    association: association.clone(),
                }));
                at
            } else if let Some(sender @ MessageSource::Agent { .. }) = sender {
                transcript.push(Block::AgentMessage {
                    text: text.clone(),
                    source: sender.clone(),
                    mode: *mode,
                    at: Some(received_at.unwrap_or(record.recorded_at)),
                    expanded: None,
                })
            } else {
                transcript.push(Block::User {
                    text: text.clone(),
                    kind: match mode {
                        Some(MessageMode::Steer) => UserKind::Steering,
                        Some(MessageMode::FollowUp) => UserKind::FollowUp,
                        None => UserKind::Prompt,
                    },
                    at: Some(received_at.unwrap_or(record.recorded_at)),
                    expanded: None,
                })
            };
            transcript.identify_user(at, record.turn_id.clone(), message_id.clone());
            index.source(transcript, at, source(record, 0));
        }
        HistoryItemData::Assistant { response } => {
            append_response(transcript, index, record, &response.content, false, preview);
        }
        HistoryItemData::Partial { partial } => {
            append_response(transcript, index, record, &partial.content, true, preview);
        }
        HistoryItemData::ToolResult {
            tool_call_id,
            name,
            result,
        } => {
            let key = tool_key(record, tool_call_id.clone());
            let known = if record.turn_id.is_none() {
                index.seed_tools.get(tool_call_id)
            } else {
                index.tools.get(&key)
            }
            .copied();
            let at = known.unwrap_or_else(|| {
                let at =
                    transcript.push(Block::Tool(Box::new(ToolCall::with_key(key.clone(), name))));
                index.tool(key, at);
                at
            });
            if let Block::Tool(call) = &mut transcript.blocks[at] {
                call.response_index = record.response_index.or(call.response_index);
                call.recorded_at = call.recorded_at.or(Some(record.recorded_at));
                if preview {
                    let preserve = preserving_tools.is_some_and(|tools| {
                        call.key.call_ref().is_some_and(|key| tools.contains(key))
                    }) && !call.output.is_empty()
                        && !call.is_output_from_result();
                    if preserve {
                        call.apply_preview_result_preserving_output(result);
                    } else {
                        call.apply_preview_result(result);
                    }
                } else {
                    call.apply_result(result);
                }
            }
            index.source(transcript, at, source(record, 0));
            backfill_tool_duration(transcript, at);
        }
        HistoryItemData::Compaction {
            text,
            source_position,
            covered_items,
            context_tokens,
        } => {
            if !preview {
                transcript.record_compaction_position(record.position);
            }
            let at = transcript.push(Block::Compaction {
                turn_id: record.turn_id.clone(),
                scope: CompactionScope::Native {
                    source_position: *source_position,
                    covered_items: *covered_items,
                },
                context_tokens: *context_tokens,
                summary: text.clone(),
                expanded: None,
            });
            index.source(transcript, at, source(record, 0));
        }
        HistoryItemData::ExternalCompaction { compaction } => {
            if !preview {
                transcript.record_compaction_position(record.position);
            }
            let at = transcript.push(Block::Compaction {
                turn_id: record.turn_id.clone(),
                scope: CompactionScope::External {
                    compaction_id: compaction.compaction_id.clone(),
                },
                context_tokens: compaction.context_tokens,
                summary: compaction.summary.clone().unwrap_or_default(),
                expanded: None,
            });
            index.source(transcript, at, source(record, 0));
        }
        HistoryItemData::TurnFinished { terminal, .. } => {
            let Some(turn_id) = &record.turn_id else {
                return;
            };
            let known = index.turns.get(turn_id).copied();
            let (fault_code, duration, changes) = match known.map(|at| &transcript.blocks[at]) {
                Some(Block::TurnEnd {
                    fault_code,
                    duration,
                    changes,
                    ..
                }) => (*fault_code, *duration, *changes),
                _ => (None, None, None),
            };
            let block = Block::TurnEnd {
                turn_id: turn_id.clone(),
                outcome: terminal.outcome,
                finished_at: Some(terminal.finished_at),
                reason: terminal.reason.clone(),
                fault_code,
                duration,
                requests: terminal.requests,
                tool_rounds: terminal.tool_rounds,
                changes,
            };
            let at = match known {
                Some(at) => {
                    transcript.blocks[at] = block;
                    at
                }
                None => {
                    let at = transcript.push(block);
                    index.turns.insert(turn_id.clone(), at);
                    at
                }
            };
            index.source(transcript, at, source(record, 0));
        }
    }
}

pub(super) fn append_response(
    transcript: &mut Transcript,
    index: &mut HistoryIndex,
    record: &HistoryRecordData,
    content: &[AssistantPart],
    partial: bool,
    preview: bool,
) {
    if let HistoryItemData::Assistant { response } = &record.item {
        if !preview {
            transcript.record_usage(record.position, response.usage);
            transcript.record_response_metrics(record.position, response);
        } else if transcript
            .last_preview_usage
            .is_none_or(|position| record.position > position)
        {
            // A released child's preview may miss old events. Keep its
            // observed counters bounded; never label them a full total.
            transcript.last_preview_usage = Some(record.position);
            transcript.tokens.add(response.usage);
        }
    }
    let key = request_key(record);
    let mut text = if preview {
        preview_parts(content, false)
    } else {
        String::new()
    };
    let mut reasoning = if preview {
        preview_parts(content, true)
    } else {
        String::new()
    };
    if !preview {
        for part in content {
            match part {
                AssistantPart::Text(chunk) => text.push_str(chunk),
                AssistantPart::Reasoning(chunk) => {
                    if let Some(chunk) = chunk.text().or(chunk.summary()) {
                        reasoning.push_str(chunk);
                    }
                }
                AssistantPart::ToolCall(_) | AssistantPart::WebSearch(_) => {}
            }
        }
    }
    let search_count = content
        .iter()
        .filter(|part| matches!(part, AssistantPart::WebSearch(_)))
        .count();
    let mut search_ord = 0usize;
    for part in content {
        let AssistantPart::WebSearch(call) = part else {
            continue;
        };
        let search_key = WebSearchKey {
            request: key.clone(),
            id: call.id().to_owned(),
        };
        let synthetic_incomplete = partial && !call.phase().is_terminal();
        let base_phase = if synthetic_incomplete {
            WebSearchPhase::Incomplete
        } else {
            call.phase()
        };
        let ws_at = match index.web_searches.get(&search_key).copied() {
            Some(at) => {
                if let Block::WebSearch(step) = &mut transcript.blocks[at] {
                    let phase = if synthetic_incomplete && !step.is_live() {
                        step.phase
                    } else {
                        base_phase
                    };
                    step.reconcile_history_phase(call, phase, record.recorded_at);
                }
                at
            }
            None => {
                let at = transcript.push(Block::WebSearch(Box::new(
                    WebSearchStep::from_history_phase(
                        search_key.clone(),
                        call,
                        base_phase,
                        record.recorded_at,
                    ),
                )));
                index.web_searches.insert(search_key, at);
                at
            }
        };
        index.source(transcript, ws_at, source(record, search_ord));
        search_ord += 1;
    }
    let at = match index.responses.get(&key).copied() {
        Some(at) => {
            if let Block::Assistant {
                reasoning: known_reasoning,
                text: known_text,
                streaming,
                partial: known_partial,
                ..
            } = &mut transcript.blocks[at]
            {
                *known_reasoning = reasoning;
                *known_text = text;
                *streaming = false;
                *known_partial = partial;
            }
            at
        }
        None => {
            let at = transcript.push(Block::Assistant {
                key: key.clone(),
                reasoning,
                text,
                streaming: false,
                partial,
                expanded: None,
            });
            index.responses.insert(key, at);
            at
        }
    };
    index.source(transcript, at, source(record, search_count));
    transcript.metadata[at].usage = match &record.item {
        HistoryItemData::Assistant { response } => run_usage(
            &response.usage,
            response.prompt_tokens,
            response.generated_tokens,
        ),
        HistoryItemData::Partial { partial } => partial
            .usage
            .as_ref()
            .and_then(|usage| run_usage(usage, None, None)),
        _ => None,
    };
    if partial {
        return;
    }
    let first_tool = if preview {
        content
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, part)| matches!(part, AssistantPart::ToolCall(_)))
            .nth(agent_card::PREVIEW_BLOCKS - 2)
            .map_or(0, |(index, _)| index)
    } else {
        0
    };
    for (part_index, part) in content.iter().enumerate().skip(first_tool) {
        let AssistantPart::ToolCall(call) = part else {
            continue;
        };
        let key = tool_key(record, call.tool_call_id().clone());
        let at = index.tools.get(&key).copied().unwrap_or_else(|| {
            let at = transcript.push(Block::Tool(Box::new(ToolCall::with_key(
                key.clone(),
                call.name().as_str(),
            ))));
            index.tool(key, at);
            at
        });
        if let Block::Tool(card) = &mut transcript.blocks[at] {
            card.response_index = record.response_index.or(card.response_index);
            card.recorded_at = Some(record.recorded_at);
            if preview {
                card.set_preview_arguments(call.arguments());
            } else {
                card.set_arguments(call.arguments());
            }
        }
        index.source(
            transcript,
            at,
            source(record, search_count + 1 + part_index),
        );
        backfill_tool_duration(transcript, at);
    }
}

/// Restores a tool call's wall time on history reload from its saved
/// invocation and result timestamps when no live duration was captured.
fn backfill_tool_duration(transcript: &mut Transcript, at: usize) {
    let Block::Tool(call) = &transcript.blocks[at] else {
        return;
    };
    if call.duration.is_some() || !call.has_result() {
        return;
    }
    let sources = transcript.history_sources(at);
    let (Some(first), Some(last)) = (sources.first(), sources.last()) else {
        return;
    };
    if first.position < last.position
        && let Some(duration) = elapsed(first.recorded_at, last.recorded_at)
        && let Block::Tool(call) = &mut transcript.blocks[at]
    {
        call.duration = Some(duration);
    }
}

pub(super) fn preview_parts(content: &[AssistantPart], reasoning: bool) -> String {
    let mut remaining = agent_card::PREVIEW_BYTES;
    let mut parts = Vec::new();
    for part in content.iter().rev() {
        let text = match part {
            AssistantPart::Text(text) if !reasoning => Some(text.as_ref()),
            AssistantPart::Reasoning(text) if reasoning => text.text().or(text.summary()),
            _ => None,
        };
        if let Some(text) = text.filter(|text| !text.is_empty()) {
            let cut = text.len() > remaining;
            let text = agent_card::tail(text, remaining);
            remaining -= text.len();
            parts.push(text);
            if cut || remaining == 0 {
                break;
            }
        }
    }
    let mut out = String::with_capacity(agent_card::PREVIEW_BYTES - remaining);
    for text in parts.into_iter().rev() {
        out.push_str(text);
    }
    out
}
