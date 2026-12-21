use minicore_host_core::HistoryRecordData;
use minicore_host_protocol::TurnId;
use minicore_host_runtime::model::{AssistantPart, Usage};
use serde_json::{Value, json};

use super::records::preview_parts;
use super::{request_key, to_markdown};
use crate::transcript::block::CompactionScope;
use crate::transcript::tokens::run_usage;
use crate::transcript::{
    Block, RequestKey, RunUsage, TokenTotals, Transcript, UserKind, WebSearchKey,
};

fn record(position: u64, item: Value) -> HistoryRecordData {
    let mut value = json!({"position":position,"recorded_at":"2026-11-13T10:00:00Z",
        "turn_id":"00000000000000000001","response_index":0});
    value
        .as_object_mut()
        .unwrap()
        .extend(item.as_object().unwrap().clone());
    serde_json::from_value(value).unwrap()
}

fn assistant(position: u64) -> HistoryRecordData {
    record(
        position,
        json!({"kind":"assistant","response":{"content":[
        {"type":"text","data":"working"},
        {"type":"tool_call","data":{"tool_call_id":"call","name":"bash","arguments":{"command":"printf '你好'\necho done"},"call_index":0}}
    ],"finish_reason":"tool_calls","usage":{}}}),
    )
}

fn result(position: u64) -> HistoryRecordData {
    record(
        position,
        json!({"kind":"tool_result","tool_call_id":"call","name":"bash",
            "result":{"outcome":"success","output":{"content":"done"}}}),
    )
}

#[test]
fn task_tokens_count_reasoning_without_inventing_unreported_counts() {
    let mut totals = TokenTotals::default();
    totals.add(Usage::from_optional(None, None, Some(30)).with_cache_write_tokens(Some(100)));
    assert_eq!(
        totals.counts(),
        [(None, true), (Some(30), true), (None, true)]
    );
    totals.add(Usage::new(50, 70, 30).with_cache_read_tokens(Some(10)));
    assert_eq!(
        totals.counts(),
        [(Some(50), true), (Some(130), true), (Some(10), true)]
    );
}

#[test]
fn saved_followup_keeps_its_origin_link_without_the_original_history_page() {
    let followup = record(
        9,
        json!({"kind":"tool_result","tool_call_id":"supplement","name":"agent",
        "result":{"outcome":"success","output":{"content":"accepted"}},
        "delegations":[{
            "parent":{"agent_id":"00000000000000000002","session_id":"00000000000000000003"},
            "origin":{"turn_id":"00000000000000000001","tool_call_id":"original"},
            "child":{"agent_id":"00000000000000000002","session_id":"00000000000000000004"},
            "task_message_id":"00000000000000000005",
            "outcome":null
        }]}),
    );
    for live_first in [false, true] {
        let mut transcript = Transcript::default();
        if live_first {
            let mut live = followup.clone();
            live.delegations.clear();
            transcript.install_history_records(&[live]);
        }
        transcript.install_history_records(std::slice::from_ref(&followup));
        let call = transcript.tool_calls().next().unwrap();
        assert!(call.is_delegation_receipt());
        assert_eq!(call.delegations, followup.delegations);
        assert!(
            transcript
                .find_tool(&followup.delegations[0].origin)
                .is_none()
        );
        let revisions: Vec<_> = transcript.revisions().collect();
        transcript.install_history_records(std::slice::from_ref(&followup));
        assert_eq!(transcript.revisions().collect::<Vec<_>>(), revisions);
        assert_eq!(transcript.tool_calls().next().unwrap().delegations.len(), 1);
    }
}

#[test]
fn preview_text_keeps_utf8_tail_and_native_part_boundaries() {
    use minicore_host_runtime::model::ReasoningContent;
    let large = "界".repeat(super::super::agent_card::PREVIEW_BYTES);
    let parts = [
        AssistantPart::Text(large.clone().into()),
        AssistantPart::Reasoning(
            ReasoningContent::new(Some("first\nsecond".into()), None, None, None).unwrap(),
        ),
        AssistantPart::Text("\nlast real line".into()),
    ];
    let text = preview_parts(&parts, false);
    assert!(text.len() <= super::super::agent_card::PREVIEW_BYTES);
    assert!(format!("{large}\nlast real line").ends_with(&text));
    assert_eq!(preview_parts(&parts, true), "first\nsecond");
}

#[test]
fn repeated_message_ids_and_equal_text_keep_distinct_native_positions() {
    let user =
        json!({"kind":"user","text":"same","message_id":"00000000000000000002","mode":"steer"});
    let records = [record(4, user.clone()), record(5, user)];
    let mut transcript = Transcript::from_history(&records);
    let revisions: Vec<_> = transcript.revisions().collect();
    transcript.install_history_records(&records);
    assert_eq!(transcript.len(), 2);
    assert_eq!(transcript.history_source(0).unwrap().position, 4);
    assert_eq!(transcript.history_source(1).unwrap().position, 5);
    assert_eq!(transcript.revisions().collect::<Vec<_>>(), revisions);
}

#[test]
fn a_result_cut_by_the_tail_page_joins_its_later_loaded_invocation() {
    let result = record(
        2,
        json!({"kind":"tool_result","tool_call_id":"call","name":"bash",
        "result":{"outcome":"success","output":{"content":"你好\ndone"}}}),
    );
    let mut transcript = Transcript::from_history(&[result]);
    assert_eq!(transcript.tool_calls().count(), 1);
    transcript.install_history_records(&[assistant(1)]);
    let call = transcript.tool_calls().next().unwrap();
    assert_eq!(call.state, super::super::ToolState::Succeeded);
    assert_eq!(
        call.arguments.as_ref().unwrap()["command"],
        "printf '你好'\necho done"
    );
    assert_eq!(call.output_content(), ["你好", "done"]);
    assert_eq!(transcript.tool_calls().count(), 1);
    let tool = transcript
        .blocks
        .iter()
        .position(|block| matches!(block, Block::Tool(_)))
        .unwrap();
    assert_eq!(
        transcript
            .history_sources(tool)
            .iter()
            .map(|source| source.position)
            .collect::<Vec<_>>(),
        [1, 2]
    );
}

#[test]
fn a_partial_is_neither_a_complete_response_nor_a_tool_execution() {
    let partial = record(
        3,
        json!({"kind":"partial","partial":{"content":[{"type":"text","data":"unfinished α"}],
        "incomplete_tool_calls":[{"part_index":1,"call_index":0,"tool_call_id":"fragment","tool_name":"bash","arguments_text":"{\"command\":"}],"usage":null}}),
    );
    let transcript = Transcript::from_history(std::slice::from_ref(&partial));
    assert!(
        matches!(&transcript.blocks()[0], Block::Assistant { partial: true, streaming: false, text, .. } if text == "unfinished α")
    );
    assert_eq!(transcript.tool_calls().count(), 0);
    assert!(to_markdown(&[partial]).contains("not executed"));
}

#[test]
fn summaries_and_compactions_keep_all_prior_transcript_content() {
    let records = [
        record(0, json!({"kind":"user","text":"keep me"})),
        record(
            1,
            json!({
                "kind": "external_compaction",
                "compaction": {
                    "compaction_id": "ext-cmp-1",
                    "summary": "external summary"
                }
            }),
        ),
        record(
            2,
            json!({"kind":"compaction","text":"replacement context","source_position":2,"covered_items":2}),
        ),
    ];
    let transcript = Transcript::from_history(&records);
    assert_eq!(transcript.len(), 3);
    assert!(matches!(transcript.blocks()[0], Block::User { .. }));
    assert!(matches!(
        &transcript.blocks()[1],
        Block::Compaction {
            scope: CompactionScope::External { compaction_id },
            summary,
            ..
        } if compaction_id == "ext-cmp-1" && summary == "external summary"
    ));
    assert!(matches!(
        transcript.blocks()[2],
        Block::Compaction {
            scope: CompactionScope::Native {
                source_position: 2,
                covered_items: 2,
            },
            ..
        }
    ));
}

#[test]
fn external_compactions_preserve_backend_id_and_export_without_native_coverage() {
    let detailed = record(
        2,
        json!({
            "kind": "external_compaction",
            "compaction": {
                "compaction_id": "acp-cmp-1",
                "summary": "Backend continuation summary",
                "context_tokens": {
                    "before_tokens": 14300,
                    "after_tokens": 8300
                }
            }
        }),
    );
    let minimal = record(
        3,
        json!({
            "kind": "external_compaction",
            "compaction": {
                "compaction_id": "acp-cmp-2"
            }
        }),
    );
    let records = [
        record(0, json!({"kind":"user","text":"keep me"})),
        detailed.clone(),
        minimal.clone(),
    ];
    let transcript = Transcript::from_history(&records);
    assert_eq!(transcript.len(), 3);
    assert_eq!(transcript.latest_compaction_position, Some(3));
    assert!(matches!(
        &transcript.blocks()[1],
        Block::Compaction {
            scope: CompactionScope::External { compaction_id },
            context_tokens: Some(tokens),
            summary,
            expanded: None,
            ..
        } if compaction_id == "acp-cmp-1"
            && tokens.before_tokens == 14300
            && tokens.after_tokens == 8300
            && summary == "Backend continuation summary"
    ));
    assert!(matches!(
        &transcript.blocks()[2],
        Block::Compaction {
            scope: CompactionScope::External { compaction_id },
            context_tokens: None,
            summary,
            expanded: None,
            ..
        } if compaction_id == "acp-cmp-2" && summary.is_empty()
    ));

    let detailed_md = to_markdown(&[detailed]);
    assert!(
        detailed_md.contains(
            "---\n\n**External context compacted** · `acp-cmp-1` · 14300 → 8300 tokens\n\nBackend continuation summary\n"
        ),
        "{detailed_md}"
    );
    let minimal_md = to_markdown(&[minimal]);
    assert!(
        minimal_md.ends_with("---\n\n**External context compacted** · `acp-cmp-2`\n\n"),
        "{minimal_md}"
    );
    assert!(!minimal_md.contains("tokens"), "{minimal_md}");
    assert!(!minimal_md.contains("source position"), "{minimal_md}");
}

#[test]
fn seed_responses_keep_position_identity_without_inventing_a_turn() {
    let mut record = assistant(8);
    record.turn_id = None;
    record.response_index = None;
    let transcript = Transcript::from_history(&[record]);
    assert!(matches!(
        &transcript.blocks()[0],
        Block::Assistant {
            key: RequestKey::History { position: 8 },
            ..
        }
    ));
    assert!(
        transcript
            .tool_calls()
            .next()
            .unwrap()
            .key
            .call_ref()
            .is_none()
    );
}

#[test]
fn export_uses_complete_native_results_even_when_the_card_has_a_bounded_tail() {
    let output = (0..900)
        .map(|line| format!("line {line}\n"))
        .collect::<String>();
    let records = [
        assistant(1),
        record(
            2,
            json!({"kind":"tool_result","tool_call_id":"call","name":"bash",
        "result":{"outcome":"success","output":{"content":output}}}),
        ),
    ];
    let transcript = Transcript::from_history(&records);
    let call = transcript.tool_calls().next().unwrap();
    assert!(!call.output_content().contains(&"line 0"));
    let markdown = to_markdown(&records);
    assert!(markdown.contains("line 0\n"));
    assert!(markdown.contains("line 899\n"));
    assert!(markdown.contains("printf '你好'\\necho done"));
    assert!(markdown.contains("record 2 · 2026-11-13T10:00:00Z"));
}

#[test]
fn terminal_history_enriches_live_metadata_in_either_order() {
    use minicore_host_core::HistoryItemData;
    use minicore_host_protocol::RemoteDeliveryState;

    let saved = record(
        4,
        json!({
            "kind":"turn_finished","finished_at":"2026-11-13T10:00:05Z",
            "requests":1,"tool_rounds":0,"model_attempts":[1],"outcome":"completed",
            "execution":{"agent_id":"00000000000000000002","source":"agy","usage_scope":"turn_aggregate"},
            "remote_delivery":"uncertain_or_interrupted"
        }),
    );
    let mut live = saved.clone();
    live.execution = None;
    let HistoryItemData::TurnFinished {
        remote_delivery, ..
    } = &mut live.item
    else {
        unreachable!()
    };
    *remote_delivery = None;
    for (first, second) in [(&live, &saved), (&saved, &live)] {
        let mut transcript = Transcript::from_history(std::slice::from_ref(first));
        let initial = transcript.revisions().next().unwrap();
        let mut wrong_turn = saved.clone();
        wrong_turn.turn_id = Some("00000000000000000003".parse().unwrap());
        transcript.install_history_records(&[wrong_turn]);
        assert_eq!(transcript.revisions().next(), Some(initial));
        transcript.install_history_records(std::slice::from_ref(second));
        assert_eq!(transcript.len(), 1);
        let enriched = transcript.revisions().next().unwrap();
        assert_eq!(enriched != initial, first.execution.is_none());
        let source = transcript.history_source(0).unwrap();
        assert_eq!(source.execution, saved.execution);
        assert_eq!(
            source.remote_delivery,
            Some(RemoteDeliveryState::UncertainOrInterrupted)
        );
        transcript.install_history_records(std::slice::from_ref(&saved));
        assert_eq!(transcript.revisions().next(), Some(enriched));
    }
}

#[test]
fn markdown_exports_each_records_frozen_execution_origin() {
    let first = record(
        1,
        json!({"kind":"user","text":"first",
        "execution":{"agent_id":"00000000000000000001","source":"native","usage_scope":"single_request"}}),
    );
    let second = record(
        2,
        json!({"kind":"user","text":"second","turn_id":"00000000000000000002",
        "execution":{"agent_id":"00000000000000000002","source":"agy","usage_scope":"turn_aggregate"}}),
    );
    let md = to_markdown(&[first, second]);
    let (first, second) = md.split_once("<!-- record 2").unwrap();
    assert!(first.contains("Agent 00000000000000000001 · source native"));
    assert!(second.contains("Agent 00000000000000000002 · source agy"));
}

#[test]
fn history_completes_the_response_identity_missing_from_a_tool_finish_event() {
    let mut event = record(
        2,
        json!({"kind":"tool_result","tool_call_id":"call","name":"bash",
        "result":{"outcome":"success","output":{"content":"done"}}}),
    );
    event.response_index = None;
    let mut transcript = Transcript::from_history(&[event.clone()]);
    let anchor = transcript.history_source(0).unwrap().clone();
    let mut canonical = event;
    canonical.response_index = Some(7);
    transcript.install_history_records(&[canonical]);
    assert_eq!(transcript.len(), 1);
    assert_eq!(transcript.find_history_source(&anchor), Some(0));
    assert_eq!(
        transcript.history_source(0).unwrap().response_index,
        Some(7)
    );
    assert_eq!(
        transcript.tool_calls().next().unwrap().response_index,
        Some(7)
    );
}

#[test]
fn overlapping_pages_preserve_anchors_revisions_and_canonical_bodies() {
    let tail = [
        record(4, json!({"kind":"user","text":"same"})),
        record(
            5,
            json!({"turn_id":null,"kind":"compaction","text":"keep me","source_position":5,"covered_items":1}),
        ),
    ];
    let mut transcript = Transcript::from_history(&tail);
    let anchors: Vec<_> = (0..2)
        .map(|at| transcript.history_source(at).unwrap().clone())
        .collect();
    let revisions: Vec<_> = transcript.revisions().collect();
    let response = assistant(2);
    let key = request_key(&response);
    if let Block::Assistant { text, expanded, .. } = transcript.assistant_mut(&key) {
        *text = "streamed draft".into();
        *expanded = Some(true);
    }
    assert!(!transcript.has_canonical_response(&key));
    let page = [
        result(3),
        response,
        record(1, json!({"kind":"user","text":"same"})),
        tail[0].clone(),
    ];
    transcript.install_history_records(&page);
    assert_eq!(transcript.len(), 5);
    assert!(transcript.has_canonical_response(&key));
    assert!(matches!(&transcript.blocks()[1], Block::Assistant {
        text, streaming: false, expanded: Some(true), ..
    } if text == "working"));
    assert_eq!(
        transcript.tool_calls().next().unwrap().output_content(),
        ["done"]
    );
    for (anchor, revision) in anchors.iter().zip(revisions) {
        let at = transcript.find_history_source(anchor).unwrap();
        assert_eq!(transcript.revisions().nth(at), Some(revision));
    }
    let revisions: Vec<_> = transcript.revisions().collect();
    transcript.install_history_records(&page);
    assert_eq!(transcript.revisions().collect::<Vec<_>>(), revisions);
    assert_eq!(transcript.len(), 5);
}

#[test]
fn tool_response_identity_fill_preserves_every_source_and_canonical_body() {
    let mut records = [assistant(1), result(2)];
    records[0].response_index = Some(7);
    records[1].response_index = None;
    let mut transcript = Transcript::from_history(&records);
    let anchor = transcript.history_source(1).unwrap().clone();
    let response_revision = transcript.revisions().next();
    records[1].response_index = Some(7);
    transcript.install_history_records(&records);
    assert_eq!(transcript.len(), 2);
    assert_eq!(transcript.find_history_source(&anchor), Some(1));
    assert!(transcript.has_canonical_response(&request_key(&records[0])));
    assert_eq!(transcript.revisions().next(), response_revision);
    assert!(
        transcript
            .metadata
            .iter()
            .flat_map(|meta| &meta.history)
            .all(|source| source.response_index == Some(7))
    );
    assert_eq!(
        transcript.tool_calls().next().unwrap().response_index,
        Some(7)
    );
    let revisions: Vec<_> = transcript.revisions().collect();
    transcript.install_history_records(&records);
    assert_eq!(transcript.revisions().collect::<Vec<_>>(), revisions);
}

#[test]
fn a_tool_finish_without_response_identity_keeps_its_invocation_identity() {
    let mut finished = result(2);
    finished.response_index = None;
    let transcript = Transcript::from_history(&[assistant(1), finished]);
    assert_eq!(
        transcript.tool_calls().next().unwrap().response_index,
        Some(0)
    );
    assert_eq!(transcript.history_sources(1).len(), 2);
}

#[test]
fn a_streamed_response_and_seed_with_equal_text_keep_distinct_identities() {
    let mut seed = assistant(1);
    seed.turn_id = None;
    seed.response_index = None;
    let response = assistant(2);
    let key = request_key(&response);
    let mut transcript = Transcript::from_history(&[seed]);
    if let Block::Assistant { text, .. } = transcript.assistant_mut(&key) {
        *text = "working".into();
    }
    assert!(!transcript.has_canonical_response(&key));
    assert!(transcript.has_canonical_response(&RequestKey::History { position: 1 }));
    transcript.install_history_records(std::slice::from_ref(&response));
    assert!(transcript.has_canonical_response(&key));
    assert!(transcript.has_canonical_response(&RequestKey::History { position: 1 }));
    assert_eq!(
        transcript
            .blocks
            .iter()
            .filter(|block| matches!(block, Block::Assistant { .. }))
            .count(),
        2
    );
    let revisions: Vec<_> = transcript.revisions().collect();
    transcript.install_history_records(&[response]);
    assert_eq!(transcript.revisions().collect::<Vec<_>>(), revisions);
}

#[test]
#[ignore = "native history installation timing"]
fn native_history_performance() {
    use std::time::Instant;

    for count in [1_000, 5_000, 10_000, 20_000] {
        let records: Vec<_> = (0..count)
            .map(|position| {
                let mut record = match position % 3 {
                    0 => record(position, json!({"kind":"user","text":"repeat"})),
                    1 => assistant(position),
                    _ => result(position),
                };
                record.turn_id = Some(format!("{:020}", position / 3 + 1).parse().unwrap());
                record
            })
            .collect();
        let mut transcript = Transcript::default();
        let start = Instant::now();
        transcript.install_history_records(&records);
        let build = start.elapsed();
        let revisions: Vec<_> = transcript.revisions().collect();
        let start = Instant::now();
        transcript.install_history_records(&records);
        let replay = start.elapsed();
        let start = Instant::now();
        transcript.install_history_records(&records[records.len() - 60..]);
        let tail = start.elapsed();
        assert_eq!(transcript.revisions().collect::<Vec<_>>(), revisions);
        let active = RequestKey::response(format!("{:020}", count + 1).parse().unwrap(), 0);
        transcript.assistant_mut(&active);
        let start = Instant::now();
        for _ in 0..100_000 {
            assert!(!std::hint::black_box(
                transcript.has_canonical_response(std::hint::black_box(&active))
            ));
        }
        let active_checks = start.elapsed();
        eprintln!(
            "native history {count}: build {build:?}, replay {replay:?}, tail 60 {tail:?}, 100k active checks {active_checks:?}"
        );
    }
}

#[test]
fn a_loaded_finished_turn_folds_its_steps() {
    let call = |position, response: u64, id: &str| {
        record(
            position,
            json!({"response_index":response,"kind":"assistant","response":{"content":[
                {"type":"tool_call","data":{"tool_call_id":id,"name":"write","arguments":{"path":id},"call_index":0}}
            ],"finish_reason":"tool_calls","usage":{}}}),
        )
    };
    let done = |position, id: &str| {
        record(
            position,
            json!({"kind":"tool_result","tool_call_id":id,"name":"write",
                "result":{"outcome":"success","output":{"content":"text"}}}),
        )
    };
    let records = [
        record(0, json!({"kind":"user","text":"go"})),
        call(1, 0, "one"),
        done(2, "one"),
        call(3, 1, "two"),
        done(4, "two"),
        record(
            5,
            json!({"response_index":2,"kind":"assistant","response":{"content":[
                {"type":"text","data":"done"}],"finish_reason":"stop","usage":{}}}),
        ),
        record(
            6,
            json!({"kind":"turn_finished","finished_at":"2026-11-13T10:00:05Z",
                "recorded_at":"2026-11-13T10:00:05Z",
                "requests":3,"tool_rounds":2,"model_attempts":[1,1,1],
                "turn_id":"00000000000000000001","outcome":"completed","reason":null}),
        ),
        // A later Turn with one tool must not unfold the first.
        record(
            7,
            json!({"turn_id":"00000000000000000002","kind":"user","text":"again"}),
        ),
        record(
            8,
            json!({"turn_id":"00000000000000000002","kind":"turn_finished",
                "finished_at":"2026-11-13T10:00:09Z","requests":1,"tool_rounds":0,
                "model_attempts":[1],"turn_id":"00000000000000000002",
                "outcome":"completed","reason":null}),
        ),
    ];
    let transcript = Transcript::from_history(&records);
    let turn = records[0].turn_id.as_ref().unwrap();
    let writes = crate::transcript::turn_changes(transcript.blocks(), turn);
    assert!(writes.is_some());
    let mut paged = Transcript::from_history(&records[3..]);
    assert!(paged.blocks().iter().any(|block| matches!(block,
        Block::TurnEnd { turn_id, duration: None, changes: None, .. } if turn_id == turn
    )));
    paged.install_history_records(&records[..3]);
    let elapsed = Some(std::time::Duration::from_secs(5));
    assert!(paged.blocks().iter().any(|block| matches!(block,
        Block::TurnEnd { turn_id, duration, changes, .. } if turn_id == turn && *duration == elapsed && *changes == writes
    )));
    assert!((0..paged.blocks().len()).any(|at| matches!(paged.grouping(at),
        super::super::Grouping::Head { summary, .. } if summary.duration == elapsed && summary.changes == writes
    )));
    let groupings: Vec<_> = (0..transcript.blocks.len())
        .map(|index| match transcript.grouping(index) {
            super::super::Grouping::None => "none",
            super::super::Grouping::Head { .. } => "head",
            super::super::Grouping::Member { .. } => "member",
            super::super::Grouping::Tail { .. } => "tail",
        })
        .collect();
    assert!(groupings.contains(&"head"), "{groupings:?}");
    assert!(groupings.contains(&"member"), "{groupings:?}");
}

#[test]
fn compaction_grouping_reconciles_paged_history_without_crossing_turn_boundaries() {
    use crate::transcript::Grouping;
    let marker = |position, text| {
        let mut row = record(
            position,
            json!({
                "kind":"compaction","text":text,"source_position":position,"covered_items":position,
            }),
        );
        row.turn_id = None;
        row.response_index = None;
        row
    };
    let records = [
        record(
            0,
            json!({"kind":"user","text":"initial request","received_at":"2026-11-13T09:51:00Z"}),
        ),
        assistant(1),
        result(2),
        marker(3, "first automatic summary"),
        marker(4, "second automatic summary"),
        record(
            5,
            json!({"kind":"user","text":"new direction","mode":"steer",
                "recorded_at":"2026-11-13T10:00:03Z"}),
        ),
        record(
            6,
            json!({"response_index":1,"kind":"assistant","response":{"content":[
            {"type":"text","data":"real final answer"}],"finish_reason":"stop","usage":{}}}),
        ),
        record(
            7,
            json!({"kind":"turn_finished","finished_at":"2026-11-13T10:00:05Z",
            "requests":2,"tool_rounds":1,"model_attempts":[1,1],"outcome":"completed"}),
        ),
        marker(8, "manual summary"),
    ];
    let at = |transcript: &Transcript, position| {
        (0..transcript.len())
            .find(|&i| {
                transcript
                    .history_source(i)
                    .is_some_and(|s| s.position == position)
            })
            .unwrap()
    };
    let turn = records[0].turn_id.as_ref().unwrap();
    let grouped = |transcript: &Transcript, position| {
        matches!(transcript.grouping(at(transcript, position)),
            Grouping::Member { turn: owner, segment: 0, .. } if owner == turn)
    };

    // The visible steer starts its own run, but does not date the entire Turn.
    let mut live = Transcript::from_history(&records[5..7]);
    assert_eq!(live.turn_started_at(turn), None);
    assert!(
        matches!(live.grouping(at(&live, 6)), Grouping::Head { summary, .. }
        if summary.live && summary.started_at == Some(records[5].recorded_at))
    );
    live.install_history_records(&records[..5]);
    assert_eq!(live.turn_started_at(turn), Some(records[0].recorded_at));

    // Older pages can reveal the missing left boundary after the live Turn
    // finished. Do not mislabel the still-unproven marker on the first page.
    let mut reopened = Transcript::from_history(&records[3..]);
    assert!(!grouped(&reopened, 3));
    reopened.install_history_records(&records[..3]);
    for transcript in [&reopened, &Transcript::from_history(&records)] {
        assert!(
            matches!(transcript.grouping(at(transcript, 1)), Grouping::Head { summary, .. }
            if !summary.live && summary.started_at == Some(records[0].recorded_at))
        );
        assert!(matches!(transcript.blocks()[at(transcript, 7)],
            Block::TurnEnd { finished_at: Some(at), .. }
            if at.unix_milliseconds() == records[0].recorded_at.unix_milliseconds() + 5_000));
        assert!(grouped(transcript, 3));
        assert!(grouped(transcript, 4));
        for position in [5, 6, 7, 8] {
            assert_eq!(
                transcript.grouping(at(transcript, position)),
                &Grouping::None
            );
        }
        assert_eq!(transcript.last_answer(), Some("real final answer"));
    }

    // A later known position does not make a gap the live tail. Wait for
    // the missing steer record rather than guessing the marker's owner.
    let mut gapped = Transcript::from_history(&records[..3]);
    gapped.install_history_records(&records[6..7]);
    let changed = gapped.install_observed_history(&records[3..5], Some(turn));
    gapped.regroup_turns(changed);
    assert!(!grouped(&gapped, 3));
    let changed = gapped.install_observed_history(&records[5..6], Some(turn));
    gapped.regroup_turns(changed);
    assert!(grouped(&gapped, 3));
}

#[test]
fn reopened_tool_calls_restore_duration_and_backfill_agent_card_metadata() {
    use crate::transcript::agent_card::AgentCard;
    use minicore_host_protocol::{DelegationAssociation, SessionRef, ToolCallRef};

    let result = serde_json::from_value::<HistoryRecordData>(json!({
        "position": 5,
        "recorded_at": "2026-11-13T10:00:12Z",
        "turn_id": "00000000000000000001",
        "response_index": 0,
        "kind": "tool_result",
        "tool_call_id": "call_agent",
        "name": "agent",
        "result": {"outcome": "success", "output": {"content": "accepted"}}
    }))
    .unwrap();
    let mut transcript = Transcript::from_history(&[result]);
    let origin = ToolCallRef {
        turn_id: "00000000000000000001".parse().unwrap(),
        tool_call_id: "call_agent".parse().unwrap(),
    };
    let parent = SessionRef {
        agent_id: "00000000000000000002".parse().unwrap(),
        session_id: "00000000000000000003".parse().unwrap(),
    };
    let child = SessionRef {
        agent_id: "00000000000000000099".parse().unwrap(),
        session_id: "00000000000000000004".parse().unwrap(),
    };
    let task_message_id: minicore_host_protocol::MessageId =
        "00000000000000000005".parse().unwrap();
    let card = AgentCard::new(
        "00000000000000000006".parse().unwrap(),
        DelegationAssociation {
            parent,
            root: None,
            origin: origin.clone(),
            child,
            name: None,
            task_message_id,
            outcome: None,
            terminal_turn_id: None,
        },
    );
    transcript.find_tool_mut(&origin).unwrap().agent_card = Some(Box::new(card));
    let invocation = serde_json::from_value::<HistoryRecordData>(json!({
        "position": 2,
        "recorded_at": "2026-11-13T10:00:05Z",
        "turn_id": "00000000000000000001",
        "response_index": 0,
        "kind": "assistant",
        "response": {
            "content": [{
                "type": "tool_call",
                "data": {
                    "tool_call_id": "call_agent",
                    "name": "agent",
                    "arguments": {
                        "action": "create",
                        "resource": "agent",
                        "name": "tokyo-agent",
                        "text": "Check Tokyo weather"
                    },
                    "call_index": 0
                }
            }],
            "finish_reason": "tool_calls",
            "usage": {}
        }
    }))
    .unwrap();
    transcript.install_history_records(&[invocation]);
    let call = transcript.find_tool(&origin).unwrap();
    assert_eq!(call.duration, Some(std::time::Duration::from_secs(7)));
    let card = call.agent_card.as_deref().unwrap();
    assert_eq!(card.task, "Check Tokyo weather");
    assert_eq!(card.agent_name.as_deref(), Some("tokyo-agent"));
}

#[test]
fn web_search_history_and_export_order_before_final_reply_and_keep_expanded_state() {
    use minicore_host_runtime::model::{WebSearchAction, WebSearchPhase, WebSearchSource};

    let turn: TurnId = "00000000000000000001".parse().unwrap();
    let req = RequestKey::response(turn.clone(), 0);
    let ws_key = WebSearchKey {
        request: req.clone(),
        id: "ws_live".into(),
    };
    let mut transcript = Transcript::default();
    transcript.push(Block::User {
        text: "latest ratatui docs".into(),
        kind: UserKind::Prompt,
        at: None,
        expanded: None,
    });
    assert!(transcript.upsert_web_search(
        ws_key.clone(),
        WebSearchPhase::Searching,
        None,
        serde_json::from_value(json!("2026-11-13T10:00:01Z")).unwrap(),
    ));
    // User expanded the search card while live.
    let ws_idx = transcript
        .blocks()
        .iter()
        .position(|b| matches!(b, Block::WebSearch(_)))
        .unwrap();
    if let Some(Block::WebSearch(step)) = transcript.block_mut(ws_idx) {
        step.expanded = Some(true);
    }

    let assistant_record = record(
        1,
        json!({
            "kind": "assistant",
            "response": {
                "content": [
                    {
                        "type": "web_search",
                        "data": {
                            "id": "ws_live",
                            "phase": "completed",
                            "action": {
                                "type": "search",
                                "queries": ["ratatui layout", "ratatui widget"],
                                "sources": [
                                    {"type": "url", "url": "https://ratatui.rs/concepts/layout/"},
                                    {"type": "url", "url": "https://docs.rs/ratatui"}
                                ]
                            }
                        }
                    },
                    {"type": "text", "data": "Ratatui uses Constraint-based Layout."}
                ],
                "finish_reason": "stop",
                "usage": {}
            }
        }),
    );
    let turn_end = record(
        2,
        json!({
            "kind": "turn_finished",
            "finished_at": "2026-11-13T10:00:05Z",
            "requests": 1,
            "tool_rounds": 0,
            "model_attempts": [1],
            "outcome": "completed",
            "reason": null
        }),
    );
    transcript.install_history_records(&[assistant_record.clone(), turn_end]);

    // Reconciled in place before Assistant, keeping user expand state, and
    // leaving the final assistant answer outside Worked!
    let ws_pos = transcript
        .blocks()
        .iter()
        .position(|b| matches!(b, Block::WebSearch(_)))
        .unwrap();
    let reply_pos = transcript
        .blocks()
        .iter()
        .position(|b| matches!(b, Block::Assistant { .. }))
        .unwrap();
    assert!(ws_pos < reply_pos);
    let Block::WebSearch(step) = &transcript.blocks()[ws_pos] else {
        unreachable!()
    };
    assert_eq!(step.expanded, Some(true));
    assert_eq!(step.phase, WebSearchPhase::Completed);
    assert_eq!(
        step.action,
        Some(WebSearchAction::Search {
            query: None,
            queries: vec!["ratatui layout".into(), "ratatui widget".into()],
            sources: vec![
                WebSearchSource::Url {
                    url: "https://ratatui.rs/concepts/layout/".into(),
                },
                WebSearchSource::Url {
                    url: "https://docs.rs/ratatui".into(),
                },
            ],
        })
    );
    assert_eq!(
        transcript.grouping(reply_pos),
        &crate::transcript::Grouping::None
    );

    let md = to_markdown(&[assistant_record]);
    assert!(md.contains("**Web search** (`ws_live`, completed)"));
    assert!(md.contains("- ratatui layout"));
    assert!(md.contains("- https://ratatui.rs/concepts/layout/"));
}

#[test]
fn working_and_worked_sum_run_usage_and_ignore_zero_placeholders() {
    fn summary(transcript: &Transcript, live: bool) -> &crate::transcript::GroupSummary {
        (0..transcript.len())
            .find_map(|i| match transcript.grouping(i) {
                crate::transcript::Grouping::Head { summary, .. } if summary.live == live => {
                    Some(summary.as_ref())
                }
                _ => None,
            })
            .unwrap()
    }

    let mut transcript = Transcript::default();

    // First request uses gross counts supplied by Host despite missing parts.
    let mut req0 = record(
        0,
        json!({
            "kind": "assistant",
            "response": {
                "content": [
                    {"type": "tool_call", "data": {
                        "tool_call_id": "call_1",
                        "name": "read",
                        "arguments": {"path": "a.rs"},
                        "call_index": 0
                    }}
                ],
                "finish_reason": "tool_calls",
                "prompt_tokens": 10000,
                "generated_tokens": 200,
                "usage": {
                    "input_tokens": 3000,
                    "output_tokens": 120,
                    "cache_read_tokens": 7000
                }
            }
        }),
    );
    req0.response_index = Some(0);
    transcript.install_history_records(&[req0]);
    let first_usage = RunUsage {
        prompt: Some(10_000),
        generated: Some(200),
        cache_read: Some(7_000),
        provider_total: None,
        ..RunUsage::default()
    };
    assert_eq!(summary(&transcript, true).run_usage, Some(first_usage));

    // The placeholder's total of zero must not replace an unknown total.
    let mut req1 = record(
        1,
        json!({
            "kind": "assistant",
            "response": {
                "content": [
                    {"type": "tool_call", "data": {
                        "tool_call_id": "call_2",
                        "name": "bash",
                        "arguments": {"command": "echo ok"},
                        "call_index": 0
                    }}
                ],
                "finish_reason": "tool_calls",
                "usage": {
                    "input_tokens": 0,
                    "output_tokens": 0,
                    "reasoning_tokens": 0,
                    "cache_read_tokens": 0,
                    "cache_write_tokens": 0,
                    "provider_total_tokens": 0
                }
            }
        }),
    );
    req1.response_index = Some(1);
    transcript.install_history_records(&[req1]);
    assert_eq!(summary(&transcript, true).run_usage, Some(first_usage));

    // The final answer contributes even though it renders outside Worked.
    let mut req2 = record(
        2,
        json!({
            "kind": "assistant",
            "response": {
                "content": [{"type": "text", "data": "All set."}],
                "finish_reason": "stop",
                "usage": {
                    "input_tokens": 2000,
                    "output_tokens": 300,
                    "reasoning_tokens": 100,
                    "cache_read_tokens": 18000,
                    "cache_write_tokens": 0,
                    "provider_total_tokens": 20400
                }
            }
        }),
    );
    req2.response_index = Some(2);
    let done = record(
        3,
        json!({
            "kind": "turn_finished",
            "finished_at": "2026-11-13T10:00:05Z",
            "requests": 3,
            "tool_rounds": 2,
            "model_attempts": [1, 1, 1],
            "outcome": "completed",
            "reason": null
        }),
    );
    transcript.install_history_records(&[req2.clone(), done]);
    transcript.install_history_records(&[req2]); // History replay does not count twice.
    let worked = summary(&transcript, false);
    let usage = worked.run_usage.unwrap();
    assert_eq!(
        usage,
        RunUsage {
            prompt: Some(30_000),
            generated: Some(600),
            cache_read: Some(25_000),
            provider_total: Some(20_400),
            ..RunUsage::default()
        }
    );
    assert!((usage.cache_hit_pct().unwrap() - 83.333333).abs() < 1e-6);
    assert!(!worked.waiting_on_tasks);
}

#[test]
fn run_usage_marks_partial_fields_and_withholds_incomplete_cache_ratio() {
    let first = RunUsage {
        prompt: Some(100),
        generated: Some(20),
        cache_read: Some(100),
        ..RunUsage::default()
    };
    let second = RunUsage {
        prompt: Some(100),
        generated: Some(30),
        cache_read: None,
        ..RunUsage::default()
    };
    let combined = first.add(second);
    assert_eq!(combined.prompt, Some(200));
    assert_eq!(combined.generated, Some(50));
    assert!(!combined.prompt_incomplete);
    assert!(!combined.generated_incomplete);
    assert!(combined.cache_read_incomplete);
    assert_eq!(combined.cache_hit_pct(), None);

    let third = RunUsage {
        prompt: None,
        generated: Some(10),
        ..RunUsage::default()
    };
    let partial = combined.add(third);
    assert!(partial.prompt_incomplete);
    assert!(!partial.generated_incomplete);
    assert_eq!(partial.cache_hit_pct(), None);
}

#[test]
fn run_usage_does_not_fill_missing_parts_with_zero() {
    let usage = Usage::from_optional(Some(30), Some(8), None).with_cache_read_tokens(Some(10));
    assert_eq!(
        run_usage(&usage, None, None),
        Some(RunUsage {
            cache_read: Some(10),
            ..RunUsage::default()
        })
    );
}

#[test]
fn partial_non_terminal_web_search_projects_incomplete_while_terminal_phases_stay_intact() {
    use minicore_host_runtime::model::WebSearchPhase;

    let partial_searching = record(
        1,
        json!({
            "kind": "partial",
            "partial": {
                "content": [
                    {"type": "web_search", "data": {"id": "ws_part", "phase": "searching"}}
                ],
                "incomplete_tool_calls": [],
                "usage": null
            }
        }),
    );
    let transcript = Transcript::from_history(std::slice::from_ref(&partial_searching));
    let Block::WebSearch(step) = &transcript.blocks()[0] else {
        panic!("expected web search block");
    };
    assert_eq!(step.phase, WebSearchPhase::Incomplete);
    assert!(!step.is_live());
    assert!(step.duration.is_none());
    assert!(step.phases.is_empty());

    // Live searching step reconciled with a partial searching record settles
    // to Incomplete and closes its phase trail and live duration.
    let mut live = Transcript::default();
    live.upsert_web_search(
        WebSearchKey {
            request: request_key(&partial_searching),
            id: "ws_part".into(),
        },
        WebSearchPhase::Searching,
        None,
        partial_searching.recorded_at,
    );
    live.install_history_records(&[partial_searching]);
    let Block::WebSearch(live_step) = &live.blocks()[0] else {
        panic!("expected live web search block");
    };
    assert_eq!(live_step.phase, WebSearchPhase::Incomplete);
    assert!(!live_step.is_live());
    assert!(live_step.duration.is_some());
    assert_eq!(
        live_step.phases.last().map(|entry| entry.phase),
        Some(WebSearchPhase::Incomplete)
    );

    // Terminal phases on completed assistant records stay verbatim.
    for (pos, wire, expected) in [
        (2, "completed", WebSearchPhase::Completed),
        (3, "failed", WebSearchPhase::Failed),
        (4, "incomplete", WebSearchPhase::Incomplete),
    ] {
        let assistant = record(
            pos,
            json!({
                "response_index": pos,
                "kind": "assistant",
                "response": {
                    "content": [
                        {"type": "web_search", "data": {"id": format!("ws_{wire}"), "phase": wire}}
                    ],
                    "finish_reason": "stop",
                    "usage": {}
                }
            }),
        );
        let loaded = Transcript::from_history(&[assistant]);
        let Block::WebSearch(step) = &loaded.blocks()[0] else {
            panic!("expected web search block for {wire}");
        };
        assert_eq!(step.phase, expected);
        assert!(!step.is_live());
    }
}

#[test]
fn known_history_tail_interrupts_only_inactive_tools_and_keeps_real_results() {
    use crate::transcript::{Grouping, ToolState};

    let first = assistant(0);
    let first_id = first.turn_id.clone().unwrap();
    let mut second = assistant(1);
    let second_id = minicore_host_protocol::TurnId::new().unwrap();
    second.turn_id = Some(second_id.clone());
    let mut transcript = Transcript::default();
    let rows = [first, second];
    let changed = transcript.install_observed_history(&rows, Some(&second_id));
    transcript.regroup_turns(changed);
    let tool = |transcript: &Transcript, turn: &minicore_host_protocol::TurnId| {
        transcript
            .tool_calls()
            .find(|call| call.key.turn_id() == Some(turn))
            .unwrap()
            .state
    };
    assert_eq!(tool(&transcript, &first_id), ToolState::Pending);

    let changed = transcript.history_projection(Some(&second_id), 2, &rows);
    transcript.regroup_turns(changed);
    assert_eq!(tool(&transcript, &first_id), ToolState::Interrupted);
    assert_eq!(tool(&transcript, &second_id), ToolState::Pending);
    assert!((0..transcript.len()).any(|index| {
        matches!(transcript.grouping(index), Grouping::Head { turn, summary, .. }
            if *turn == first_id && summary.interrupted && !summary.live)
    }));

    transcript.install_history_records(&[result(2)]);
    assert_eq!(tool(&transcript, &first_id), ToolState::Succeeded);
    assert_eq!(tool(&transcript, &second_id), ToolState::Pending);
}
