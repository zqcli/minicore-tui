//! Find in the transcript.

use std::borrow::Cow;
use std::ops::Range;
use std::sync::Arc;

use ratatui::style::Style;
use ratatui::text::{Line, Span};
use unicode_segmentation::UnicodeSegmentation;

use super::{App, Overlay, Scroll};
use crate::transcript::{Block, Transcript, UserKind};
use crate::ui::{blocks, rails};

/// Which of a block's texts a match is in; some of them start folded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Text,
    Thinking,
    Detail,
    Output,
}

/// One occurrence of the query in a block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FindMatch {
    pub block: usize,
    pub field: Field,
    /// Its position among the block's occurrences, in reading order.
    pub ordinal: usize,
    // All hits in a block share its normalized text in reading order.
    source: Arc<String>,
    hit: Range<usize>,
}

impl FindMatch {
    pub(crate) fn needle(&self) -> &str {
        &self.source[self.hit.clone()]
    }
}

/// The texts of a block that find reads, in the order the block shows them.
fn searchable(
    transcript: &Transcript,
    index: usize,
    show_reasoning: bool,
) -> Vec<(Field, Cow<'_, str>)> {
    match &transcript.blocks()[index] {
        Block::User {
            text,
            kind: UserKind::Delegated,
            ..
        } => match transcript.delegated_summary(index) {
            Some(summary) => {
                let short: String = summary.session_id.chars().take(6).collect();
                let mut text = match summary.member {
                    Some(member) => {
                        format!("← From {member} (#{short}) [final] · {}", summary.outcome)
                    }
                    None => format!("← From #{short} [final] · {}", summary.outcome),
                };
                for part in [summary.fault, summary.answer].into_iter().flatten() {
                    text.push('\n');
                    text.push_str(part);
                }
                vec![(Field::Text, text.into())]
            }
            None => vec![(Field::Text, text.as_str().into())],
        },
        Block::User { text, .. } | Block::AgentMessage { text, .. } => {
            vec![(Field::Text, text.as_str().into())]
        }
        Block::Assistant {
            reasoning, text, ..
        } => {
            let thinking = show_reasoning.then_some((Field::Thinking, reasoning.as_str().into()));
            thinking
                .into_iter()
                .chain([(Field::Text, text.as_str().into())])
                .collect()
        }
        Block::Tool(call) if let Some(card) = call.agent_card.as_deref() => {
            // The child preview provides no searchable text in the parent transcript.
            let mut fields = vec![
                (Field::Output, card.task.as_str().into()),
                (Field::Detail, card.key.child.session_id.as_str().into()),
            ];
            if let Some(name) = card.agent_name.as_deref() {
                fields.push((Field::Detail, name.into()));
            }
            if let Some(error) = call.result_error.as_deref() {
                fields.push((Field::Output, error.into()));
            }
            fields
        }
        Block::Tool(call) => {
            let mut fields = vec![
                (Field::Detail, call.detail.as_str().into()),
                (Field::Output, call.output_content().join("\n").into()),
            ];
            if let Some(error) = &call.result_error {
                fields.push((Field::Output, error.as_str().into()));
            }
            fields
        }
        Block::WebSearch(step) => {
            let mut fields = vec![(
                Field::Detail,
                format!("search {}", step.header_subject()).into(),
            )];
            let body = step.searchable_body();
            if !body.is_empty() {
                fields.push((Field::Output, body.into()));
            }
            fields
        }
        Block::Summary { text } => vec![(Field::Text, text.as_str().into())],
        Block::Compaction { scope, summary, .. } => {
            let label = format!("[compaction] {}", blocks::compaction_label(scope));
            vec![
                (Field::Text, label.into()),
                (Field::Text, summary.as_str().into()),
            ]
        }
        Block::TurnEnd { .. } | Block::EarlierHistory { .. } => Vec::new(),
    }
}

/// Every case-insensitive literal occurrence in visible blocks, in transcript
/// order. Thinking is searched only while it is shown.
pub fn find_matches(transcript: &Transcript, query: &str, show_reasoning: bool) -> Vec<FindMatch> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return Vec::new();
    }
    let mut found = Vec::new();
    for block in 0..transcript.len() {
        if transcript.absorbed(block) {
            continue;
        }
        let first = found.len();
        let mut fields = searchable(transcript, block, show_reasoning)
            .into_iter()
            .filter(|(_, text)| !text.is_empty());
        let Some((field, text)) = fields.next() else {
            continue;
        };
        let mut source = text.to_lowercase();
        let mut ranges = vec![(field, 0..source.len())];
        for (field, text) in fields {
            source.push('\n');
            let start = source.len();
            source.push_str(&text.to_lowercase());
            ranges.push((field, start..source.len()));
        }
        let source = Arc::new(source);
        for (field, range) in ranges {
            for (at, _) in source[range.clone()].match_indices(&needle) {
                let start = range.start + at;
                found.push(FindMatch {
                    block,
                    field,
                    ordinal: found.len() - first,
                    source: source.clone(),
                    hit: start..start + needle.len(),
                });
            }
        }
    }
    found
}

/// Block-relative row and byte ranges in the rendered, lowercased lines.
#[derive(Default)]
pub(crate) struct Projection {
    pub row: usize,
    pub parts: Vec<Range<usize>>,
}

/// Consume rows in source order, including Markdown prefixes omitted by the
/// renderer. Keep the visible ordinal as a fallback for transformed content.
pub(crate) fn project<'a>(
    lines: impl Iterator<Item = &'a Line<'static>>,
    found: &FindMatch,
) -> Projection {
    let hit = &found.hit;
    let needle = found.needle();
    let mut cursor = 0;
    let mut seen = 0;
    let mut fallback = Projection::default();
    let mut projected = Projection::default();
    for (row, line) in lines.enumerate() {
        if rails::content_cells(line).is_empty() {
            continue;
        }
        let rendered = line.to_string().to_lowercase();
        let text = rendered.trim_start();
        let body = text.strip_prefix(rails::RAIL).unwrap_or(text).trim();
        if body.is_empty() {
            continue;
        }
        if seen <= found.ordinal {
            let count = body.matches(needle).count();
            if count > 0 {
                fallback.row = row;
                seen += count;
            }
        }
        let Some(skip) = found.source[cursor..].find(body) else {
            continue;
        };
        let from = cursor + skip;
        cursor = from + body.len();
        if from >= hit.end {
            if seen > found.ordinal {
                break;
            }
            continue;
        }
        if cursor <= hit.start {
            continue;
        }
        if projected.parts.is_empty() {
            projected.row = row;
            if cursor >= hit.end {
                return projected;
            }
        }
        let pad = rendered.trim_end().len() - body.len();
        projected.parts.resize(row - projected.row, 0..0);
        let start = pad + hit.start.saturating_sub(from);
        let end = pad + hit.end.min(cursor) - from;
        projected.parts.push(start..end);
        if cursor >= hit.end {
            return projected;
        }
    }
    fallback
}

/// Mark whole occurrences, including those split between styled spans.
pub fn mark(line: &Line<'static>, query: &str, style: Style) -> Option<Line<'static>> {
    mark_row(line, &query.trim().to_lowercase(), None, style)
}

pub(crate) fn mark_row(
    line: &Line<'static>,
    needle: &str,
    wrapped: Option<&Range<usize>>,
    style: Style,
) -> Option<Line<'static>> {
    if needle.is_empty() {
        return None;
    }
    let text = line.to_string().to_lowercase();
    let mut hits = text.match_indices(needle).peekable();
    if wrapped.is_none() && hits.peek().is_none() {
        return None;
    }
    let mut spans = Vec::new();
    let mut offset = 0;
    for span in &line.spans {
        let mut run = String::new();
        let mut marked = false;
        for grapheme in span.content.graphemes(true) {
            let end = offset
                + grapheme
                    .chars()
                    .flat_map(char::to_lowercase)
                    .map(char::len_utf8)
                    .sum::<usize>();
            while hits
                .peek()
                .is_some_and(|(at, _)| *at + needle.len() <= offset)
            {
                hits.next();
            }
            let on = hits.peek().is_some_and(|(at, _)| *at < end)
                || wrapped.is_some_and(|part| part.start < end && offset < part.end);
            if on != marked && !run.is_empty() {
                spans.push(piece(span, std::mem::take(&mut run), marked, style));
            }
            marked = on;
            run.push_str(grapheme);
            offset = end;
        }
        if !run.is_empty() {
            spans.push(piece(span, run, marked, style));
        }
    }
    Some(Line {
        spans,
        style: line.style,
        alignment: line.alignment,
    })
}

fn piece(span: &Span<'static>, text: String, marked: bool, style: Style) -> Span<'static> {
    let own = span.style;
    Span::styled(text, if marked { own.patch(style) } else { own })
}

impl App {
    /// Puts the find bar's current match in view: its block opens if the match
    /// is in folded text, and the view lands on the row that holds it.
    pub(super) fn show_match(&mut self) {
        self.view.layout.state.find_projection = None;
        let Overlay::Find {
            matches, current, ..
        } = &self.overlay
        else {
            return;
        };
        let Some(found) = matches.get(*current) else {
            return;
        };
        let block = found.block;
        self.reveal(block, found.field);
        // Resolve the exact offset after layout has opened and reflowed the block.
        self.view.held = false;
        self.view.scroll = Scroll::Anchor { block, offset: 0 };
    }

    /// Open the containing group and the selected field's own fold only.
    fn reveal(&mut self, block: usize, field: Field) {
        let all = self.view.tools_expanded;
        let Some(session) = self.resident.current_mut() else {
            return;
        };
        let needs_group = match session.transcript.grouping(block) {
            crate::transcript::Grouping::Tail { .. } => field == Field::Thinking,
            _ => true,
        };
        if needs_group {
            session
                .transcript
                .open_group(block, self.view.groups_expanded);
        }
        let folded = match (field, session.transcript.blocks().get(block)) {
            (Field::Thinking, Some(Block::Assistant { expanded, .. })) => !expanded.unwrap_or(all),
            (Field::Output | Field::Detail, Some(Block::Tool(call))) => !call.is_expanded(all),
            (Field::Output | Field::Detail, Some(Block::WebSearch(step))) => !step.is_expanded(all),
            (
                Field::Text,
                Some(Block::User { expanded, .. })
                | Some(Block::AgentMessage { expanded, .. })
                | Some(Block::Compaction { expanded, .. }),
            ) => !expanded.unwrap_or(all),
            _ => false,
        };
        if folded {
            match session.transcript.block_mut(block) {
                Some(Block::Assistant { expanded, .. })
                | Some(Block::User { expanded, .. })
                | Some(Block::AgentMessage { expanded, .. })
                | Some(Block::Compaction { expanded, .. }) => *expanded = Some(true),
                Some(Block::Tool(call)) => call.expanded = Some(true),
                Some(Block::WebSearch(step)) => step.expanded = Some(true),
                _ => unreachable!("a folded match has expandable content"),
            }
        }
    }
}

/// The next or previous match, wrapping at either end.
pub fn step_match(current: usize, total: usize, forward: bool) -> usize {
    if total == 0 {
        0
    } else if forward {
        (current + 1) % total
    } else {
        (current + total - 1) % total
    }
}

#[cfg(test)]
mod tests {
    use ratatui::style::Color;

    use super::*;
    use crate::transcript::UserKind;

    fn user(text: &str) -> Block {
        Block::User {
            text: text.into(),
            kind: UserKind::Prompt,
            at: None,
            expanded: None,
        }
    }

    fn transcript(blocks: impl IntoIterator<Item = Block>) -> Transcript {
        let mut out = Transcript::default();
        for block in blocks {
            out.push(block);
        }
        out
    }

    fn assistant(reasoning: &str, text: &str) -> Block {
        Block::Assistant {
            key: crate::transcript::RequestKey::response(
                "00000000000000000001".parse().unwrap(),
                0,
            ),
            reasoning: reasoning.into(),
            text: text.into(),
            streaming: false,
            partial: false,
            expanded: None,
        }
    }

    fn tool(detail: &str, output: &[&str]) -> Block {
        let mut call = crate::transcript::ToolCall::new(
            minicore_host_protocol::ToolCallRef {
                turn_id: "00000000000000000001".parse().unwrap(),
                tool_call_id: "c".parse().unwrap(),
            },
            "bash",
        );
        call.detail = detail.into();
        call.output = output.iter().map(|line| (*line).to_owned()).collect();
        Block::Tool(Box::new(call))
    }

    #[test]
    fn every_occurrence_counts_not_just_every_block() {
        let transcript = transcript([
            user("Fix the parser"),
            assistant("", "The parser parser now works"),
            user("next"),
        ]);
        let matches = find_matches(&transcript, "PARSER", true);
        let places: Vec<(usize, usize)> = matches.iter().map(|m| (m.block, m.ordinal)).collect();
        assert_eq!(places, [(0, 0), (1, 0), (1, 1)]);
        assert!(find_matches(&transcript, "   ", true).is_empty());
    }

    #[test]
    fn thinking_and_tool_output_are_searched() {
        let transcript = transcript([
            assistant("weighing the cache option", "done"),
            tool("$ cargo test", &["running 3 tests", "test cache ... ok"]),
        ]);
        let found = find_matches(&transcript, "cache", true);
        assert_eq!(
            found.iter().map(|m| (m.block, m.field)).collect::<Vec<_>>(),
            [(0, Field::Thinking), (1, Field::Output)]
        );
        assert_eq!(
            find_matches(&transcript, "cargo", true)[0].field,
            Field::Detail
        );
        assert_eq!(
            find_matches(&transcript, "cache", false).len(),
            1,
            "hidden thinking is not searched"
        );
    }

    #[test]
    fn a_compaction_marker_is_found_by_its_label_and_its_summary() {
        use crate::transcript::block::CompactionScope;

        let marker = |scope: CompactionScope, summary: &str| {
            transcript([Block::Compaction {
                turn_id: None,
                scope,
                context_tokens: None,
                summary: summary.into(),
                expanded: None,
            }])
        };
        let native_empty = marker(
            CompactionScope::Native {
                source_position: 4,
                covered_items: 3,
            },
            "",
        );
        let native_summary = marker(
            CompactionScope::Native {
                source_position: 4,
                covered_items: 3,
            },
            "kept the plan",
        );
        let external = marker(
            CompactionScope::External {
                compaction_id: "acp-cmp-9".into(),
            },
            "retained externally",
        );
        assert_eq!(find_matches(&native_empty, "compaction", true).len(), 1);
        assert_eq!(find_matches(&native_summary, "the plan", true).len(), 1);
        assert_eq!(find_matches(&external, "acp-cmp-9", true).len(), 1);
    }

    #[test]
    fn find_searches_only_the_parent_dispatch_and_inline_result() {
        use crate::transcript::agent_card::AgentCard;
        use minicore_host_protocol::{DelegationAssociation, SessionRef, ToolCallRef};

        let origin = ToolCallRef {
            turn_id: "00000000000000000001".parse().unwrap(),
            tool_call_id: "start".parse().unwrap(),
        };
        let parent = SessionRef {
            agent_id: "00000000000000000002".parse().unwrap(),
            session_id: "00000000000000000003".parse().unwrap(),
        };
        let child = SessionRef {
            agent_id: parent.agent_id.clone(),
            session_id: "00000000000000000004".parse().unwrap(),
        };
        let task_message_id: minicore_host_protocol::MessageId =
            "00000000000000000005".parse().unwrap();
        let association = DelegationAssociation {
            parent,
            root: None,
            origin: origin.clone(),
            child,
            name: Some("worker".into()),
            task_message_id,
            outcome: None,
            terminal_turn_id: None,
        };
        let mut card = AgentCard::new("00000000000000000006".parse().unwrap(), association);
        card.agent_name = Some("tokyo-agent".into());
        card.task = "Inspect weather for tomorrow over the entire coastal region".into();
        card.transcript = transcript([
            tool("HIDDEN_CHILD_STEP", &[]),
            assistant("HIDDEN_CHILD_REASONING", "HIDDEN_CHILD_ANSWER"),
        ]);
        let mut call = crate::transcript::ToolCall::new(origin, "agent");
        call.agent_card = Some(Box::new(card));
        let result = Block::User {
            text: "<delegation-result outcome=\"completed\" session=\"00000000000000000004\">\nSunny 18C in Shibuya\n</delegation-result>".into(),
            kind: UserKind::Delegated,
            at: None,
            expanded: None,
        };
        let mut control = crate::transcript::ToolCall::new(
            ToolCallRef {
                turn_id: "00000000000000000001".parse().unwrap(),
                tool_call_id: "control".parse().unwrap(),
            },
            "agent",
        );
        control.set_arguments(&serde_json::json!({
            "action": "control",
            "command": "cancel",
            "member": "worker"
        }));
        control.set_state(crate::transcript::ToolState::Succeeded);
        control.output = vec!["HIDDEN_CONTROL_PAYLOAD".into()];

        let mut transcript = transcript([
            Block::Tool(Box::new(call)),
            Block::Tool(Box::new(control)),
            result,
        ]);
        transcript.link_delegations();
        assert!(
            transcript.absorbed(1),
            "control call is absorbed into its task card"
        );
        assert!(
            !transcript.absorbed(2),
            "delivered final result stays visible inline as a tool-style step"
        );
        let task_hits = find_matches(&transcript, "tomorrow over the entire coastal", true);
        assert_eq!(task_hits.len(), 1);
        assert_eq!((task_hits[0].block, task_hits[0].field), (0, Field::Output));
        for hidden in [
            "HIDDEN_CONTROL_PAYLOAD",
            "HIDDEN_CHILD_STEP",
            "HIDDEN_CHILD_REASONING",
            "HIDDEN_CHILD_ANSWER",
            "click or ctrl+b",
        ] {
            assert!(
                find_matches(&transcript, hidden, true).is_empty(),
                "{hidden}"
            );
        }
        let result_hits = find_matches(&transcript, "Shibuya", true);
        assert!(matches!(
            result_hits.as_slice(),
            [FindMatch {
                block: 2,
                field: Field::Text,
                ordinal: 0,
                ..
            }]
        ));
    }

    #[test]
    fn the_row_is_the_one_holding_the_nth_occurrence() {
        let transcript = transcript([assistant("", "# foo\n\nfoo\n\nfoo and foo\n\nlast foo")]);
        let matches = find_matches(&transcript, "foo", true);
        let lines = ["foo", "", "foo", "", "foo and foo", "", "last foo"].map(Line::from);
        let rows: Vec<_> = matches
            .iter()
            .map(|m| project(lines.iter(), m).row)
            .collect();
        assert_eq!(rows, [0, 2, 4, 4, 6]);
        assert_eq!(project(lines[..3].iter(), &matches[4]).row, 2);
        assert_eq!(project(lines[..0].iter(), &matches[0]).row, 0);
    }

    #[test]
    fn a_split_hit_precedes_a_whole_hit_on_its_continuation_row() {
        let transcript = transcript([assistant("foo", "foo foo")]);
        let matches = find_matches(&transcript, "foo", true);
        let lines = ["foo", "fo", "o foo"].map(Line::from);
        assert_eq!(matches[1].field, Field::Text);
        assert_eq!(matches[1].ordinal, 1);
        let second = project(lines.iter(), &matches[1]);
        assert_eq!(second.row, 1);
        assert_eq!(second.parts, [0..2, 0..1]);
        assert_eq!(project(lines.iter(), &matches[2]).row, 2);
    }

    #[test]
    fn a_wrapped_occurrence_keeps_its_ordinal_and_unicode_boundaries() {
        let transcript = transcript([user("中文\n中\n文\n前中文后\n中文")]);
        let matches = find_matches(&transcript, "中文", true);
        assert_eq!(matches.len(), 3);
        let lines: Vec<_> = ["中文", "中", "文", "前中", "文后", "中文"]
            .into_iter()
            .map(Line::from)
            .collect();
        for (found, expected) in matches.iter().zip([0, 3, 5]) {
            let Projection { row, parts } = project(lines.iter(), found);
            assert_eq!(row, expected);
            if row == 3 {
                assert_eq!(parts, [3..6, 0..3]);
            } else {
                assert!(parts.is_empty());
            }
        }
    }

    #[test]
    fn marking_styles_each_occurrence_across_spans_and_keeps_the_text() {
        let style = Style::new().bg(Color::Yellow);
        let line = Line::from(vec![
            Span::styled("a Pa", Style::new().fg(Color::Red)),
            Span::raw("rser b parser"),
        ]);
        let marked = mark(&line, "parser", style).expect("a match");
        assert_eq!(marked.to_string(), line.to_string());
        let on: String = marked
            .spans
            .iter()
            .filter(|span| span.style.bg == Some(Color::Yellow))
            .map(|span| span.content.as_ref())
            .collect();
        assert_eq!(on, "Parserparser");
        assert!(
            marked.spans[1].style.fg == Some(Color::Red),
            "a marked piece keeps its own colour: {:?}",
            marked.spans
        );
        assert_eq!(mark(&line, "zzz", style), None);
        assert_eq!(mark(&line, "", style), None);
    }

    #[test]
    fn steps_wrap_in_both_directions() {
        assert_eq!(step_match(0, 3, true), 1);
        assert_eq!(step_match(2, 3, true), 0);
        assert_eq!(step_match(0, 3, false), 2);
        assert_eq!(step_match(0, 0, true), 0);
    }
}
