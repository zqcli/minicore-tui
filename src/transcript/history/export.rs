//! Streaming Markdown export from native history records.

use std::io::{self, Write};

use minicore_host_core::{HistoryItemData, HistoryRecordData};
use minicore_host_protocol::{MessageMode, MessageSource};
use minicore_host_runtime::model::{AssistantPart, WebSearchAction};

pub fn to_markdown(records: &[HistoryRecordData]) -> String {
    let mut out = Vec::new();
    write_markdown(&mut out, records).expect("writing to a vector succeeds");
    String::from_utf8(out).expect("Markdown contains UTF-8")
}

/// Writes native records directly, without bounded tool-card output or screen state.
pub fn write_markdown(writer: &mut impl Write, records: &[HistoryRecordData]) -> io::Result<()> {
    for record in records {
        let stamp = serde_json::to_value(record.recorded_at).expect("Timestamp serializes");
        write!(
            writer,
            "<!-- record {} · {}",
            record.position,
            stamp.as_str().expect("Timestamp is text")
        )?;
        if let Some(turn) = &record.turn_id {
            write!(writer, " · turn {turn}")?;
        }
        if let Some(response) = record.response_index {
            write!(writer, " · response {response}")?;
        }
        if let Some(origin) = &record.execution {
            write!(
                writer,
                " · Agent {} · source {}",
                origin.agent_id, origin.source
            )?;
        }
        writeln!(writer, " -->\n")?;
        match &record.item {
            HistoryItemData::User {
                text, mode, source, ..
            } => {
                let mode_label = match mode {
                    Some(MessageMode::Steer) => "steer",
                    Some(MessageMode::FollowUp) => "follow-up",
                    None => "message",
                };
                let heading = match source {
                    Some(sender @ MessageSource::Agent { .. }) => format!(
                        "Agent {mode_label} ({})",
                        crate::ui::blocks::agent_sender_label(sender)
                    ),
                    Some(MessageSource::Automation { automation_id }) => {
                        format!("Automation ({automation_id}) · {mode_label}")
                    }
                    _ if *mode == Some(MessageMode::Steer) => "Steering".to_owned(),
                    _ => "You".to_owned(),
                };
                writeln!(writer, "**{heading}**\n\n{text}\n")?;
            }
            HistoryItemData::Assistant { response } => {
                write_parts(writer, &response.content, false)?
            }
            HistoryItemData::Partial { partial } => {
                writeln!(writer, "**Incomplete assistant response**\n")?;
                write_parts(writer, &partial.content, true)?;
                for call in &partial.incomplete_tool_calls {
                    writeln!(
                        writer,
                        "*Unfinished tool call `{}` (`{}`); not executed.*\n",
                        call.tool_name, call.tool_call_id
                    )?;
                    write_fenced(writer, &call.arguments_text, "text")?;
                }
            }
            HistoryItemData::ToolResult {
                tool_call_id,
                name,
                result,
            } => {
                writeln!(
                    writer,
                    "**Tool result: {name}** (`{tool_call_id}`, {:?})\n",
                    result.outcome
                )?;
                write_fenced(writer, result.output.content().as_str(), "text")?;
            }
            HistoryItemData::Compaction {
                text,
                source_position,
                covered_items,
                ..
            } => {
                writeln!(
                    writer,
                    "---\n\n**Context compacted** · {covered_items} items · source position {source_position}\n\n{text}\n"
                )?;
            }
            HistoryItemData::ExternalCompaction { compaction } => {
                write!(
                    writer,
                    "---\n\n**External context compacted** · `{}`",
                    compaction.compaction_id
                )?;
                if let Some(tokens) = compaction.context_tokens {
                    write!(
                        writer,
                        " · {} → {} tokens",
                        tokens.before_tokens, tokens.after_tokens
                    )?;
                }
                writeln!(writer, "\n")?;
                if let Some(summary) = compaction
                    .summary
                    .as_deref()
                    .filter(|summary| !summary.trim().is_empty())
                {
                    writeln!(writer, "{summary}\n")?;
                }
            }
            HistoryItemData::TurnFinished {
                terminal,
                remote_delivery,
            } => {
                writeln!(
                    writer,
                    "*Turn {:?} · {} requests · {} tool rounds*\n",
                    terminal.outcome, terminal.requests, terminal.tool_rounds
                )?;
                if let Some(reason) = &terminal.reason {
                    writeln!(writer, "{reason}\n")?;
                }
                if matches!(
                    remote_delivery,
                    Some(minicore_host_protocol::RemoteDeliveryState::UncertainOrInterrupted)
                ) {
                    writeln!(writer, "*Remote delivery uncertain or interrupted.*\n")?;
                }
            }
        }
    }
    Ok(())
}

fn write_parts(writer: &mut impl Write, parts: &[AssistantPart], partial: bool) -> io::Result<()> {
    for part in parts {
        match part {
            AssistantPart::Text(text) => writeln!(writer, "{text}\n")?,
            AssistantPart::Reasoning(reasoning) => {
                if let Some(text) = reasoning.text().or(reasoning.summary()) {
                    writeln!(writer, "> {}\n", text.replace('\n', "\n> "))?;
                }
            }
            AssistantPart::ToolCall(call) => {
                writeln!(
                    writer,
                    "**{}: {}** (`{}`)\n",
                    if partial {
                        "Unexecuted tool call in partial response"
                    } else {
                        "Tool call"
                    },
                    call.name(),
                    call.tool_call_id()
                )?;
                write_fenced(
                    writer,
                    &serde_json::to_string_pretty(call.arguments()).expect("JSON serializes"),
                    "json",
                )?;
            }
            AssistantPart::WebSearch(call) => {
                writeln!(
                    writer,
                    "**Web search** (`{}`, {})\n",
                    call.id(),
                    call.phase().as_str()
                )?;
                match call.action() {
                    Some(WebSearchAction::Search {
                        query,
                        queries,
                        sources,
                    }) => {
                        let mut seen = Vec::new();
                        for q in queries {
                            let q = q.trim();
                            if !q.is_empty() && !seen.contains(&q) {
                                seen.push(q);
                            }
                        }
                        if let Some(q) = query.as_deref().map(str::trim)
                            && !q.is_empty()
                            && !seen.contains(&q)
                        {
                            seen.push(q);
                        }
                        if !seen.is_empty() {
                            writeln!(writer, "Queries:")?;
                            for q in seen {
                                writeln!(writer, "- {q}")?;
                            }
                            writeln!(writer)?;
                        }
                        if !sources.is_empty() {
                            writeln!(writer, "Sources:")?;
                            for src in sources {
                                writeln!(writer, "- {}", src.url())?;
                            }
                            writeln!(writer)?;
                        }
                    }
                    Some(WebSearchAction::OpenPage { url: Some(url) }) => {
                        writeln!(writer, "- Open page: {url}\n")?;
                    }
                    Some(WebSearchAction::OpenPage { url: None }) | None => {}
                    Some(WebSearchAction::FindInPage { pattern, url }) => match url {
                        Some(url) => writeln!(writer, "- Find `{pattern}` in {url}\n")?,
                        None => writeln!(writer, "- Find `{pattern}`\n")?,
                    },
                }
            }
        }
    }
    Ok(())
}

fn write_fenced(writer: &mut impl Write, text: &str, language: &str) -> io::Result<()> {
    let fence = "`".repeat(
        text.lines()
            .map(|line| line.chars().take_while(|ch| *ch == '`').count())
            .max()
            .unwrap_or(0)
            .max(2)
            + 1,
    );
    writeln!(writer, "{fence}{language}\n{text}\n{fence}\n")
}
