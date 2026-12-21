use super::*;

#[test]
fn a_turn_counts_successful_writes_not_distinct_paths_or_input_lines() {
    let turn: TurnId = "00000000000000000001".parse().unwrap();
    let tool = |id: &str, name: &str, arguments: serde_json::Value, state| {
        let mut call = ToolCall::new(
            ToolCallRef {
                turn_id: turn.clone(),
                tool_call_id: id.parse().unwrap(),
            },
            name,
        );
        call.set_arguments(&arguments);
        call.set_state(state);
        Block::Tool(Box::new(call))
    };
    let mut rejected = tool(
        "x",
        "write",
        serde_json::json!({"path":"b.rs"}),
        ToolState::Succeeded,
    );
    if let Block::Tool(call) = &mut rejected {
        call.result_error = Some("permission denied".into());
    }
    let blocks = [
        rejected,
        tool(
            "w",
            "write",
            serde_json::json!({"path":"a.rs","content":"1\n2\n"}),
            ToolState::Succeeded,
        ),
        tool(
            "e",
            "edit",
            serde_json::json!({"path":"a.rs","old_text":"1","new_text":"one"}),
            ToolState::Succeeded,
        ),
        tool(
            "f",
            "edit",
            serde_json::json!({"path":"b.rs","old_text":"x","new_text":"y"}),
            ToolState::Failed,
        ),
        tool(
            "r",
            "read",
            serde_json::json!({"path":"c.rs"}),
            ToolState::Succeeded,
        ),
    ];
    assert_eq!(turn_changes(&blocks, &turn), ChangeSummary::new(2));
    let other: TurnId = "00000000000000000002".parse().unwrap();
    assert_eq!(turn_changes(&blocks, &other), None);
}

#[test]
fn each_run_of_work_folds_with_its_notes_and_failures_and_keeps_its_answer() {
    let turn: TurnId = "00000000000000000001".parse().unwrap();
    let mut transcript = Transcript::default();
    let tool = |id: &str, state| {
        let mut call = ToolCall::new(
            ToolCallRef {
                turn_id: turn.clone(),
                tool_call_id: id.parse().unwrap(),
            },
            "read",
        );
        call.set_state(state);
        Block::Tool(Box::new(call))
    };
    let text = |index: u64, text: &str| Block::Assistant {
        key: RequestKey::response(turn.clone(), index),
        reasoning: String::new(),
        text: text.into(),
        streaming: false,
        partial: false,
        expanded: None,
    };
    let user = |text: &str| Block::User {
        text: text.into(),
        kind: UserKind::Steering,
        at: None,
        expanded: None,
    };
    transcript.push(user("go"));
    transcript.push(tool("a", ToolState::Succeeded)); // 1
    transcript.push(text(1, "read a, now b")); // 2: a note
    transcript.push(tool("b", ToolState::Failed)); // 3
    transcript.push(user("also c")); // 4: a steer
    transcript.push(tool("c", ToolState::Running)); // 5
    transcript.push(tool("d", ToolState::Pending)); // 6
    transcript.push(text(3, "the answer so far")); // 7

    // Live: both runs fold, and the running one folds its text too.
    transcript.regroup(&turn);
    let Grouping::Head {
        summary,
        open: false,
        segment: 0,
        ..
    } = transcript.grouping(1).clone()
    else {
        panic!("{:?}", transcript.grouping(1))
    };
    assert_eq!((summary.tools, summary.live), (2, false));
    assert!(summary.latest.is_none());
    assert!(matches!(&transcript.blocks[3], Block::Tool(call) if call.state == ToolState::Failed));
    assert!(
        matches!(transcript.grouping(2), Grouping::Member { segment: 0, .. }),
        "a note"
    );
    assert!(
        matches!(transcript.grouping(3), Grouping::Member { .. }),
        "a failure"
    );
    let Grouping::Head {
        summary,
        segment: 1,
        ..
    } = transcript.grouping(5).clone()
    else {
        panic!("{:?}", transcript.grouping(5))
    };
    assert!(summary.live, "the run still going is Working");
    assert_eq!(
        summary.latest,
        Some((StepKind::Note, "the answer so far".into()))
    );
    assert!(
        matches!(transcript.grouping(7), Grouping::Member { .. }),
        "live text folds"
    );

    // Opening one run leaves the other closed, and survives a regroup.
    assert!(transcript.toggle_group(3));
    transcript.push(Block::TurnEnd {
        turn_id: turn.clone(),
        outcome: minicore_host_protocol::TurnOutcome::Completed,
        reason: None,
        fault_code: None,
        finished_at: None,
        duration: None,
        requests: 2,
        tool_rounds: 3,
        changes: None,
    });
    transcript.regroup(&turn);
    assert!(transcript.grouping(1).is_open());
    assert!(matches!(
        transcript.grouping(5),
        Grouping::Head {
            open: false,
            summary,
            ..
        } if !summary.live
    ));
    assert_eq!(
        transcript.grouping(7),
        &Grouping::None,
        "done, the answer is out"
    );

    // A run with a single step keeps its row.
    let mut short = Transcript::default();
    short.push(user("one"));
    short.push(tool("e", ToolState::Succeeded));
    short.push(text(0, "done"));
    short.push(transcript.blocks().last().unwrap().clone());
    short.regroup(&turn);
    assert_eq!(short.grouping(1), &Grouping::None);
}

#[test]
fn live_run_folds_from_the_first_thinking_step_and_finishes_into_worked() {
    let turn: TurnId = "00000000000000000001".parse().unwrap();
    let mut transcript = Transcript::default();
    transcript.push(Block::User {
        text: "explain".into(),
        kind: UserKind::Prompt,
        at: None,
        expanded: None,
    });
    transcript.push(Block::Assistant {
        key: RequestKey::response(turn.clone(), 0),
        reasoning: "**Planning answer**\nChecking details".into(),
        text: String::new(),
        streaming: true,
        partial: false,
        expanded: None,
    });

    // Live: even a single thinking block with zero tools starts Working immediately.
    transcript.regroup(&turn);
    let Grouping::Head { summary, open, .. } = transcript.grouping(1).clone() else {
        panic!("expected Working head, got {:?}", transcript.grouping(1));
    };
    assert!(summary.live);
    assert!(!open);
    assert_eq!(summary.tools, 0);
    assert_eq!(
        summary.latest,
        Some((StepKind::Thinking, "Checking details".into()))
    );

    // Once the answer arrives and the Turn finishes, thinking folds into Worked
    // on the Tail block and only the final answer remains outside.
    if let Some(Block::Assistant {
        text, streaming, ..
    }) = transcript.block_mut(1)
    {
        *text = "Here is the answer.".into();
        *streaming = false;
    }
    transcript.push(Block::TurnEnd {
        turn_id: turn.clone(),
        outcome: minicore_host_protocol::TurnOutcome::Completed,
        reason: None,
        fault_code: None,
        finished_at: None,
        duration: Some(std::time::Duration::from_secs(4)),
        requests: 1,
        tool_rounds: 0,
        changes: None,
    });
    transcript.regroup(&turn);
    let Grouping::Tail {
        summary: Some(summary),
        open: false,
        ..
    } = transcript.grouping(1).clone()
    else {
        panic!(
            "expected thinking-only Worked tail, got {:?}",
            transcript.grouping(1)
        );
    };
    assert!(!summary.live);
    assert_eq!(summary.duration, Some(std::time::Duration::from_secs(4)));
    assert!(transcript.toggle_group(1));
    assert!(transcript.grouping(1).is_open());
}

#[test]
fn a_working_fold_survives_an_older_run_and_head_being_prepended() {
    let turn: TurnId = "00000000000000000001".parse().unwrap();
    let tool = |id: &str| {
        Block::Tool(Box::new(ToolCall::new(
            ToolCallRef {
                turn_id: turn.clone(),
                tool_call_id: id.parse().unwrap(),
            },
            "read",
        )))
    };
    let mut transcript = Transcript::default();
    transcript.push(tool("loaded-tail"));
    transcript.regroup(&turn);
    transcript.toggle_group(0);

    // Paging adds both another run and a previously missing head of this run.
    let steer = Block::User {
        text: "steer".into(),
        kind: UserKind::Steering,
        at: None,
        expanded: None,
    };
    for block in [
        tool("missing-head"),
        steer,
        tool("earlier-b"),
        tool("earlier-a"),
    ] {
        transcript.insert(0, block);
    }
    transcript.regroup(&turn);
    assert!(matches!(
        transcript.grouping(0),
        Grouping::Head {
            open: false,
            segment: 0,
            ..
        }
    ));
    assert!(matches!(
        transcript.grouping(3),
        Grouping::Head {
            open: true,
            segment: 1,
            ..
        }
    ));
    assert!(transcript.grouping(4).is_open());
    transcript.toggle_group(4);
    assert!(!transcript.grouping(3).is_open());
    assert!(!transcript.grouping(4).is_open());
    assert!(!transcript.grouping(0).is_open());
}

#[test]
fn inter_agent_messages_fold_inside_work_groups_while_human_steer_and_child_task_split() {
    use minicore_host_protocol::{
        AgentId, AgentMessageKind, AgentMessageRelation, AgentSenderContext, DelegationAssociation,
        MessageMode, MessageSource, SessionId, SessionRef, TurnOutcome,
    };

    let turn: TurnId = "00000000000000000001".parse().unwrap();
    let tool = |id: &str| {
        let mut call = ToolCall::new(
            ToolCallRef {
                turn_id: turn.clone(),
                tool_call_id: id.parse().unwrap(),
            },
            "read",
        );
        call.set_state(ToolState::Succeeded);
        Block::Tool(Box::new(call))
    };
    let mut send = ToolCall::new(
        ToolCallRef {
            turn_id: turn.clone(),
            tool_call_id: "send-1".parse().unwrap(),
        },
        "agent",
    );
    send.set_arguments(&serde_json::json!({
        "action": "send",
        "target": "worker",
        "mode": "steer",
        "text": "check cache"
    }));
    assert_eq!(send.header_detail(), "→ To worker [steer] · check cache");
    send.set_state(ToolState::Succeeded);

    let child_ref = SessionRef {
        agent_id: "00000000000000000002".parse::<AgentId>().unwrap(),
        session_id: "00000000000000000003".parse::<SessionId>().unwrap(),
    };
    let child_msg_source = MessageSource::agent_with(
        child_ref.clone(),
        AgentSenderContext {
            member: Some("worker".into()),
            agent_name: Some("Coder".into()),
            role: None,
            relation: Some(AgentMessageRelation::Child),
            message_kind: Some(AgentMessageKind::Message),
        },
    );

    let mut transcript = Transcript::default();
    transcript.push(Block::User {
        text: "go".into(),
        kind: UserKind::Prompt,
        at: None,
        expanded: None,
    });
    transcript.push(tool("a1"));
    transcript.push(tool("a2"));
    transcript.push(Block::Tool(Box::new(send)));
    let incoming = transcript.push(Block::AgentMessage {
        text: "partial progress".into(),
        source: child_msg_source,
        mode: Some(MessageMode::Steer),
        at: None,
        expanded: None,
    });
    transcript.identify_user(incoming, Some(turn.clone()), None);
    let delegated = transcript.push(Block::User {
        text: "<delegation-result member=\"worker\" outcome=\"completed\" session=\"00000000000000000003\">\ndone\n</delegation-result>"
            .into(),
        kind: UserKind::Delegated,
        at: None,
        expanded: None,
    });
    let parent_ref = SessionRef {
        agent_id: "00000000000000000002".parse::<AgentId>().unwrap(),
        session_id: "00000000000000000001".parse::<SessionId>().unwrap(),
    };
    transcript.set_delegated_provenance(
        delegated,
        MessageSource::agent_with(
            child_ref.clone(),
            AgentSenderContext {
                member: Some("worker".into()),
                agent_name: Some("Coder".into()),
                role: None,
                relation: Some(AgentMessageRelation::Child),
                message_kind: Some(AgentMessageKind::Result),
            },
        ),
        DelegationAssociation {
            parent: parent_ref,
            root: None,
            origin: ToolCallRef {
                turn_id: turn.clone(),
                tool_call_id: "dispatch-1".parse().unwrap(),
            },
            child: child_ref.clone(),
            name: Some("worker".into()),
            task_message_id: "00000000000000000010".parse().unwrap(),
            outcome: Some(TurnOutcome::Completed),
            terminal_turn_id: Some(turn.clone()),
        },
    );
    transcript.identify_user(delegated, Some(turn.clone()), None);
    transcript.push(tool("b"));
    // A human steer still splits a new run.
    let human_steer = transcript.push(Block::User {
        text: "also run tests".into(),
        kind: UserKind::Steering,
        at: None,
        expanded: None,
    });
    transcript.identify_user(human_steer, Some(turn.clone()), None);
    transcript.push(tool("c"));
    transcript.regroup(&turn);

    // Segment 0 folds a1, a2, send, incoming AgentMessage, delegated result, and b together.
    assert!(matches!(
        transcript.grouping(1),
        Grouping::Head {
            segment: 0,
            summary,
            ..
        } if summary.tools == 4 && !summary.live
    ));
    assert!(matches!(
        transcript.grouping(3),
        Grouping::Member { segment: 0, .. }
    ));
    assert!(matches!(
        transcript.grouping(4),
        Grouping::Member { segment: 0, .. }
    ));
    assert!(matches!(
        transcript.grouping(5),
        Grouping::Member { segment: 0, .. }
    ));
    assert!(matches!(
        transcript.grouping(6),
        Grouping::Member { segment: 0, .. }
    ));
    // Human steering stays outside and opens segment 1.
    assert_eq!(transcript.grouping(7), &Grouping::None);
    assert!(matches!(
        transcript.grouping(8),
        Grouping::Head {
            segment: 1,
            summary,
            ..
        } if summary.tools == 1 && summary.live
    ));

    // A child Session's initial delegated Task prompt stays outside Working/Worked.
    let child_task_source = MessageSource::agent_with(
        child_ref,
        AgentSenderContext {
            member: None,
            agent_name: Some("Main".into()),
            role: None,
            relation: Some(AgentMessageRelation::Parent),
            message_kind: Some(AgentMessageKind::Task),
        },
    );
    let mut child_transcript = Transcript::default();
    let task_idx = child_transcript.push(Block::AgentMessage {
        text: "audit cache".into(),
        source: child_task_source,
        mode: None,
        at: None,
        expanded: None,
    });
    child_transcript.identify_user(task_idx, Some(turn.clone()), None);
    child_transcript.push(tool("child-1"));
    child_transcript.regroup(&turn);
    assert_eq!(child_transcript.grouping(0), &Grouping::None);
    assert!(matches!(
        child_transcript.grouping(1),
        Grouping::Head { segment: 0, .. }
    ));
}

#[test]
fn automation_history_preserves_the_sender_and_opens_a_run() {
    use crate::ui::theme::{Palette, Styles};
    use minicore_host_core::{HistoryItemData, HistoryRecordData};
    use minicore_host_protocol::{MessageMode, MessageSource};

    let turn: TurnId = "00000000000000000001".parse().unwrap();
    let records = [HistoryRecordData {
        position: 0,
        recorded_at: Timestamp::from_unix_milliseconds(0).unwrap(),
        turn_id: Some(turn.clone()),
        response_index: None,
        execution: None,
        delegations: Vec::new(),
        item: HistoryItemData::User {
            received_at: None,
            text: "nightly report".into(),
            source: Some(MessageSource::Automation {
                automation_id: "cron".parse().unwrap(),
            }),
            mode: Some(MessageMode::Steer),
            message_id: Some(MessageId::new().unwrap()),
            in_reply_to: None,
        },
    }];
    let mut transcript = Transcript::from_history(&records);
    let response = |index| Block::Assistant {
        key: RequestKey::response(turn.clone(), index),
        reasoning: String::new(),
        text: "preparing report".into(),
        streaming: index == 1,
        partial: false,
        expanded: None,
    };
    transcript.insert(0, response(0));
    transcript.push(response(1));
    transcript.regroup(&turn);
    assert_eq!(transcript.grouping(0), &Grouping::None);
    assert_eq!(transcript.grouping(1), &Grouping::None);
    assert!(matches!(
        transcript.grouping(2),
        Grouping::Head { segment: 1, .. }
    ));
    let block = &transcript.blocks[1];
    assert!(matches!(
        block,
        Block::AgentMessage {
            source: MessageSource::Automation { .. },
            ..
        }
    ));
    for expanded in [false, true] {
        let fold = layout::Fold {
            expanded,
            ..Default::default()
        };
        let lines = crate::ui::blocks::render(block, Styles::of(Palette::dark()), 100, fold);
        let senders = lines
            .iter()
            .filter(|line| line.to_string().contains("← From [auto:cron]"))
            .count();
        assert_eq!(senders, if expanded { 2 } else { 1 });
    }
    assert!(to_markdown(&records).contains("**Automation (cron) · steer**"));
}

#[test]
fn independent_transcripts_never_share_cache_revisions() {
    let user = || Block::User {
        text: "same".into(),
        kind: UserKind::Prompt,
        at: None,
        expanded: None,
    };
    let mut first = Transcript::default();
    let mut second = Transcript::default();
    first.push(user());
    second.push(user());
    assert_ne!(first.revisions().next(), second.revisions().next());
    first.block_mut(0);
    assert_ne!(first.revisions().next(), second.revisions().next());
}

#[test]
fn member_and_children_actions_link_into_their_agent_cards() {
    use minicore_host_core::DelegationAssociation;
    use minicore_host_protocol::{AgentId, HostIncarnation, MessageId, SessionId, SessionRef};
    use serde_json::json;

    let turn: TurnId = "00000000000000000001".parse().unwrap();
    let parent_ref = SessionRef {
        agent_id: "00000000000000000002".parse::<AgentId>().unwrap(),
        session_id: "00000000000000000003".parse::<SessionId>().unwrap(),
    };
    let make_card = |call_id: &str, session_id: &str, member: &str| {
        let origin = ToolCallRef {
            turn_id: turn.clone(),
            tool_call_id: call_id.parse().unwrap(),
        };
        let child = SessionRef {
            agent_id: parent_ref.agent_id.clone(),
            session_id: session_id.parse::<SessionId>().unwrap(),
        };
        let task_message_id: MessageId = "00000000000000000009".parse().unwrap();
        let association = DelegationAssociation {
            root: Some(parent_ref.clone()),
            parent: parent_ref.clone(),
            origin: origin.clone(),
            child,
            name: Some(member.into()),
            task_message_id,
            outcome: None,
            terminal_turn_id: None,
        };
        let mut call = ToolCall::new(origin, "agent");
        call.set_arguments(&json!({"action":"create","member":member,"text":"work"}));
        call.set_state(ToolState::Succeeded);
        call.agent_card = Some(Box::new(agent_card::AgentCard::new(
            "00000000000000000000".parse::<HostIncarnation>().unwrap(),
            association,
        )));
        Block::Tool(Box::new(call))
    };
    let make_call = |call_id: &str, args: serde_json::Value| {
        let mut call = ToolCall::new(
            ToolCallRef {
                turn_id: turn.clone(),
                tool_call_id: call_id.parse().unwrap(),
            },
            "agent",
        );
        call.set_arguments(&args);
        call.set_state(ToolState::Succeeded);
        Block::Tool(Box::new(call))
    };

    let mut transcript = Transcript::default();
    transcript.push(make_card("c1", "00000000000000000011", "auth-api"));
    transcript.push(make_card("c2", "00000000000000000012", "auth-ui"));
    transcript.push(make_call(
        "s1",
        json!({"action":"send","target":"auth-api","text":"clarify"}),
    ));
    let mut broadcast = make_call(
        "sb",
        json!({"action":"send","target":"children","text":"broadcast"}),
    );
    let Block::Tool(call) = &mut broadcast else {
        unreachable!()
    };
    call.apply_result(&minicore_host_core::ToolResultData {
        outcome: minicore_host_runtime::tools::ToolResultOutcome::Success,
        output: minicore_host_runtime::tools::ToolOutput::new(
            json!({
                "kind":"children.send", "deliveries":[
                    {"session_id":"00000000000000000011","status":"accepted"},
                    {"session_id":"00000000000000000012","status":"failed"}
                ]
            })
            .to_string(),
        )
        .unwrap(),
    });
    transcript.push(broadcast);
    transcript.push(make_call(
        "i1",
        json!({"action":"inspect","member":"auth-ui"}),
    ));
    transcript.push(make_call(
        "w1",
        json!({"action":"wait","members":["auth-api"]}),
    ));
    transcript.push(make_call(
        "k1",
        json!({"action":"control","command":"cancel","member":"auth-ui"}),
    ));
    transcript.link_delegations();

    let Block::Tool(api_call) = &transcript.blocks[0] else {
        panic!("expected api tool block");
    };
    let Block::Tool(ui_call) = &transcript.blocks[1] else {
        panic!("expected ui tool block");
    };
    let api_parent = api_call.agent_card.as_deref().unwrap().parent;
    let ui_parent = ui_call.agent_card.as_deref().unwrap().parent;
    assert_eq!(api_parent.sends, 2);
    assert_eq!(api_parent.waits, 1);
    assert_eq!(api_parent.inspections, 0);
    assert_eq!(ui_parent.sends, 0);
    assert_eq!(ui_parent.inspections, 1);
    assert_eq!(ui_parent.changes, 1);
    assert_eq!(ui_parent.waits, 0);
    // `send` and `inspect` remain visible first-class tool rows; `wait` and `control` fold.
    for (offset, meta) in transcript.metadata[2..=4].iter().enumerate() {
        assert!(
            !meta.absorbed,
            "send/inspect row {} should remain visible",
            offset + 2
        );
    }
    for (offset, meta) in transcript.metadata[5..=6].iter().enumerate() {
        assert!(meta.absorbed, "wait/control row {} should fold", offset + 5);
    }
}

#[test]
fn has_committed_response_distinguishes_positioned_proof_from_live_state() {
    let turn: TurnId = "00000000000000000001".parse().unwrap();
    let other_turn: TurnId = "00000000000000000002".parse().unwrap();
    let ts: Timestamp = serde_json::from_value(serde_json::json!("2026-11-13T10:00:00Z")).unwrap();
    let src = |position: u64, turn_id: &TurnId, response_index: Option<u64>| HistorySource {
        execution: None,
        remote_delivery: None,
        position,
        recorded_at: ts,
        turn_id: Some(turn_id.clone()),
        response_index,
        part: 0,
    };

    let key0 = RequestKey::response(turn.clone(), 0);
    let key1 = RequestKey::response(turn.clone(), 1);
    let key2 = RequestKey::response(turn.clone(), 2);
    let mut transcript = Transcript::default();

    // Unpositioned ToolCall with response_index set does not prove commitment.
    let mut live_tool = ToolCall::new(
        ToolCallRef {
            turn_id: turn.clone(),
            tool_call_id: "live".parse().unwrap(),
        },
        "bash",
    );
    live_tool.response_index = Some(0);
    transcript.push(Block::Tool(Box::new(live_tool)));
    assert!(!transcript.has_canonical_response(&key0));
    assert!(!transcript.has_committed_response(&key0));

    // Positioned ToolResult proves its history response_index (and earlier), not
    // a higher call.response_index that is missing from meta.history.
    let mut hist_tool = ToolCall::new(
        ToolCallRef {
            turn_id: turn.clone(),
            tool_call_id: "hist".parse().unwrap(),
        },
        "bash",
    );
    hist_tool.response_index = Some(2);
    let tool_at = transcript.push(Block::Tool(Box::new(hist_tool)));
    transcript.add_history_source(tool_at, src(1, &turn, Some(0)));
    assert!(!transcript.has_canonical_response(&key0));
    assert!(transcript.has_committed_response(&key0));
    assert!(!transcript.has_committed_response(&key1));
    assert!(!transcript.has_committed_response(&key2));

    // Positioned Partial proves only its exact key, never an earlier response.
    let partial_at = transcript.push(Block::Assistant {
        key: key2.clone(),
        reasoning: String::new(),
        text: "cut".into(),
        streaming: false,
        partial: true,
        expanded: None,
    });
    transcript.add_history_source(partial_at, src(2, &turn, Some(2)));
    assert!(transcript.has_canonical_response(&key2));
    assert!(transcript.has_committed_response(&key2));
    assert!(!transcript.has_canonical_response(&key1));
    assert!(!transcript.has_committed_response(&key1));

    // Another turn's positioned non-partial response does not prove `turn`.
    let other_at = transcript.push(Block::Assistant {
        key: RequestKey::response(other_turn.clone(), 5),
        reasoning: String::new(),
        text: "other".into(),
        streaming: false,
        partial: false,
        expanded: None,
    });
    transcript.add_history_source(other_at, src(3, &other_turn, Some(5)));
    assert!(!transcript.has_committed_response(&key1));

    // A positioned non-partial assistant at ri=2 proves ri=1 committed.
    let committed_at = transcript.push(Block::Assistant {
        key: RequestKey::response(turn.clone(), 2),
        reasoning: String::new(),
        text: "done".into(),
        streaming: false,
        partial: false,
        expanded: None,
    });
    transcript.add_history_source(committed_at, src(4, &turn, Some(2)));
    assert!(!transcript.has_canonical_response(&key1));
    assert!(transcript.has_committed_response(&key1));
}

#[test]
fn settle_turns_streams_marks_partial_only_for_cancelled_or_failed_and_settles_search() {
    use minicore_host_protocol::TurnOutcome;
    use minicore_host_runtime::model::WebSearchCall;
    use std::collections::HashMap;

    let ts: Timestamp = serde_json::from_value(serde_json::json!("2026-11-13T10:00:00Z")).unwrap();
    let cancelled: TurnId = "00000000000000000001".parse().unwrap();
    let failed: TurnId = "00000000000000000002".parse().unwrap();
    let completed: TurnId = "00000000000000000003".parse().unwrap();
    let unknown: TurnId = "00000000000000000004".parse().unwrap();
    let active: TurnId = "00000000000000000005".parse().unwrap();
    let stream = |turn: &TurnId| Block::Assistant {
        key: RequestKey::response(turn.clone(), 0),
        reasoning: String::new(),
        text: "draft".into(),
        streaming: true,
        partial: false,
        expanded: None,
    };

    let mut transcript = Transcript::default();
    assert!(transcript.settle_turns_streams(&HashMap::new()).is_empty());

    transcript.push(stream(&cancelled));
    transcript.push(stream(&failed));
    transcript.push(stream(&completed));
    transcript.push(stream(&unknown));
    transcript.push(stream(&active));
    transcript.upsert_web_search(
        WebSearchKey {
            request: RequestKey::response(cancelled.clone(), 0),
            id: "ws_live".into(),
        },
        WebSearchPhase::Searching,
        None,
        ts,
    );
    let hist_call = WebSearchCall::new("ws_hist", WebSearchPhase::Searching, None).unwrap();
    transcript.push(Block::WebSearch(Box::new(WebSearchStep::from_history(
        WebSearchKey {
            request: RequestKey::response(failed.clone(), 0),
            id: "ws_hist".into(),
        },
        &hist_call,
        ts,
    ))));

    let finished = HashMap::from([
        (cancelled.clone(), Some(TurnOutcome::Cancelled)),
        (failed.clone(), Some(TurnOutcome::Failed)),
        (completed.clone(), Some(TurnOutcome::Completed)),
        (unknown.clone(), None),
    ]);
    let changed = transcript.settle_turns_streams(&finished);
    assert_eq!(changed.len(), 4);
    assert!(!changed.contains(&active));

    let assistant = |turn: &TurnId| {
        let expected = RequestKey::response(turn.clone(), 0);
        transcript
            .blocks()
            .iter()
            .find_map(|block| match block {
                Block::Assistant {
                    key,
                    streaming,
                    partial,
                    ..
                } if *key == expected => Some((*streaming, *partial)),
                _ => None,
            })
            .expect("assistant block present")
    };
    assert_eq!(assistant(&cancelled), (false, true));
    assert_eq!(assistant(&failed), (false, true));
    assert_eq!(assistant(&completed), (false, false));
    assert_eq!(assistant(&unknown), (false, false));
    assert_eq!(assistant(&active), (true, false));
    let live_ws = transcript
        .blocks()
        .iter()
        .find_map(|block| match block {
            Block::WebSearch(step) if step.key.id == "ws_live" => Some(step.as_ref()),
            _ => None,
        })
        .expect("expected live web search");
    assert_eq!(live_ws.phase, WebSearchPhase::Incomplete);
    assert!(!live_ws.is_live());
    assert!(live_ws.duration.is_some());
    assert_eq!(
        live_ws.phases.last().map(|entry| entry.phase),
        Some(WebSearchPhase::Incomplete)
    );
    assert!(live_ws.phases[0].elapsed.is_some());

    let Block::WebSearch(hist_ws) = &transcript.blocks()[6] else {
        panic!("expected history web search");
    };
    assert_eq!(hist_ws.phase, WebSearchPhase::Incomplete);
    assert!(hist_ws.duration.is_none());
    assert!(hist_ws.phases.is_empty());

    // Re-settling is a no-op.
    assert!(transcript.settle_turns_streams(&finished).is_empty());
}

#[test]
fn remove_unpositioned_tool_detaches_card_relinks_and_keeps_positioned_tools() {
    use minicore_host_core::DelegationAssociation;
    use minicore_host_protocol::{AgentId, HostIncarnation, MessageId, SessionId, SessionRef};
    use serde_json::json;

    let turn: TurnId = "00000000000000000001".parse().unwrap();
    let ts: Timestamp = serde_json::from_value(json!("2026-11-13T10:00:00Z")).unwrap();
    let parent = SessionRef {
        agent_id: "00000000000000000002".parse::<AgentId>().unwrap(),
        session_id: "00000000000000000003".parse::<SessionId>().unwrap(),
    };
    let child = SessionRef {
        agent_id: parent.agent_id.clone(),
        session_id: "00000000000000000011".parse::<SessionId>().unwrap(),
    };
    let card_key = ToolCallRef {
        turn_id: turn.clone(),
        tool_call_id: "create-1".parse().unwrap(),
    };
    let wait_key = ToolCallRef {
        turn_id: turn.clone(),
        tool_call_id: "wait-1".parse().unwrap(),
    };
    let positioned_key = ToolCallRef {
        turn_id: turn.clone(),
        tool_call_id: "positioned-1".parse().unwrap(),
    };

    let mut create_call = ToolCall::new(card_key.clone(), "agent");
    create_call.set_arguments(&json!({"action":"create","member":"worker","text":"run"}));
    create_call.agent_card = Some(Box::new(agent_card::AgentCard::new(
        "00000000000000000000".parse::<HostIncarnation>().unwrap(),
        DelegationAssociation {
            root: Some(parent.clone()),
            parent,
            origin: card_key.clone(),
            child,
            name: Some("worker".into()),
            task_message_id: "00000000000000000009".parse::<MessageId>().unwrap(),
            outcome: None,
            terminal_turn_id: None,
        },
    )));
    let mut wait_call = ToolCall::new(wait_key, "agent");
    wait_call.set_arguments(&json!({"action":"wait","members":["worker"]}));
    let positioned = ToolCall::new(positioned_key.clone(), "read");

    let mut transcript = Transcript::default();
    transcript.push(Block::Tool(Box::new(create_call)));
    transcript.push(Block::Tool(Box::new(wait_call)));
    let pos_at = transcript.push(Block::Tool(Box::new(positioned)));
    transcript.add_history_source(
        pos_at,
        HistorySource {
            execution: None,
            remote_delivery: None,
            position: 1,
            recorded_at: ts,
            turn_id: Some(turn.clone()),
            response_index: Some(0),
            part: 0,
        },
    );
    transcript.link_delegations();
    transcript.regroup(&turn);
    assert!(transcript.metadata[1].absorbed);

    assert!(
        transcript
            .remove_unpositioned_tool(&positioned_key)
            .is_none()
    );
    assert_eq!(transcript.len(), 3);

    let mut batch = transcript.clone();
    let other = RequestKey::response("00000000000000000002".parse().unwrap(), 0);
    batch.assistant_mut(&other);
    let second = ToolCallRef {
        turn_id: turn.clone(),
        tool_call_id: "create-2".parse().unwrap(),
    };
    let mut call = ToolCall::new(second.clone(), "agent");
    call.agent_card = batch.find_tool_mut(&card_key).unwrap().agent_card.clone();
    batch.push(Block::Tool(Box::new(call)));
    let (removed, cards) = batch.remove_unpositioned_turn(&turn);
    assert!(removed);
    assert_eq!(cards.len(), 2);
    assert_eq!(cards[0].0, second);
    assert_eq!(cards[1].0, card_key);
    assert_eq!(batch.len(), 2);
    assert_eq!(batch.tool_index(&positioned_key), Some(0));
    assert_eq!(batch.history_source(0).unwrap().position, 1);
    assert!(matches!(&batch.blocks[1], Block::Assistant { key, .. } if key == &other));

    let detached = transcript
        .remove_unpositioned_tool(&card_key)
        .expect("unpositioned card tool removed")
        .expect("card detached");
    assert_eq!(detached.association.origin, card_key);
    assert_eq!(transcript.len(), 2);
    assert!(!transcript.metadata[0].absorbed);
    assert!(matches!(transcript.grouping(0), Grouping::Head { .. }));
}

#[test]
fn preview_retires_responses_before_clipping_and_preserves_the_floor() {
    use std::collections::{HashMap, HashSet};

    let turn: TurnId = "00000000000000000001".parse().unwrap();
    let other: TurnId = "00000000000000000002".parse().unwrap();
    let ts: Timestamp = serde_json::from_value(serde_json::json!("2026-11-13T10:00:00Z")).unwrap();
    let mut transcript = Transcript::default();
    let seed = RequestKey::History { position: 0 };
    transcript.assistant_mut(&seed);
    for index in 0..agent_card::PREVIEW_BLOCKS as u64 {
        transcript.assistant_mut(&RequestKey::response(turn.clone(), index));
    }
    let floor = RequestKey::response(turn.clone(), 1);
    for request in [RequestKey::response(turn.clone(), 0), floor.clone()] {
        transcript.upsert_web_search(
            WebSearchKey {
                request,
                id: "ws".into(),
            },
            WebSearchPhase::Searching,
            None,
            ts,
        );
    }
    transcript.assistant_mut(&RequestKey::response(other, 0));
    let floors = HashMap::from([(turn.clone(), 1)]);
    transcript.install_preview_records_with(&[], &floors, Some(&turn), &HashSet::new());
    assert_eq!(transcript.len(), agent_card::PREVIEW_BLOCKS);
    assert!(matches!(&transcript.blocks[0], Block::WebSearch(step) if step.key.request == floor));
    assert!(matches!(&transcript.blocks[1], Block::Assistant { key, .. } if key == &floor));
    let epoch = transcript.mutation_epoch;
    assert!(!transcript.retire_unpositioned_responses(&floors, Some(&turn)));
    assert_eq!(transcript.mutation_epoch, epoch);
    assert!(transcript.remove_unpositioned_response(&floor));
    assert_eq!(transcript.len(), agent_card::PREVIEW_BLOCKS - 2);
}

#[test]
fn sort_history_anchors_unpositioned_blocks_within_their_turn_across_all_sources() {
    use minicore_host_protocol::TurnOutcome;

    let turn_a: TurnId = "00000000000000000001".parse().unwrap();
    let turn_b: TurnId = "00000000000000000002".parse().unwrap();
    let ts: Timestamp = serde_json::from_value(serde_json::json!("2026-11-13T10:00:00Z")).unwrap();
    let src = |position: u64, turn_id: &TurnId| HistorySource {
        execution: None,
        remote_delivery: None,
        position,
        recorded_at: ts,
        turn_id: Some(turn_id.clone()),
        response_index: Some(0),
        part: 0,
    };
    let user = |text: &str| Block::User {
        text: text.into(),
        kind: UserKind::Prompt,
        at: None,
        expanded: None,
    };
    let turn_end = |turn: &TurnId| Block::TurnEnd {
        turn_id: turn.clone(),
        outcome: TurnOutcome::Completed,
        finished_at: None,
        reason: None,
        fault_code: None,
        duration: None,
        requests: 1,
        tool_rounds: 0,
        changes: None,
    };
    let thinking = |turn: &TurnId, text: &str| Block::Assistant {
        key: RequestKey::response(turn.clone(), 0),
        reasoning: text.into(),
        text: String::new(),
        streaming: false,
        partial: true,
        expanded: None,
    };
    fn label(block: &Block) -> &str {
        match block {
            Block::User { text, .. } => text.as_str(),
            Block::Assistant { reasoning, .. } => reasoning.as_str(),
            Block::Tool(call) => call.name.as_str(),
            Block::TurnEnd { .. } => "end",
            _ => "other",
        }
    }

    // Counterexample: User A (pos=10) -> Thinking A (unpos) -> TurnEnd A (unpos) -> User B (pos=11).
    let mut transcript = Transcript::default();
    let b_at = transcript.push(user("B"));
    transcript.add_history_source(b_at, src(11, &turn_b));
    transcript.push(turn_end(&turn_a));
    transcript.push(thinking(&turn_a, "thinkA"));
    let a_at = transcript.push(user("A"));
    transcript.add_history_source(a_at, src(10, &turn_a));
    transcript.sort_history();
    assert_eq!(
        transcript.blocks().iter().map(label).collect::<Vec<_>>(),
        ["A", "thinkA", "end", "B"]
    );
    assert_eq!(transcript.history_source(0).unwrap().position, 10);
    assert_eq!(transcript.history_source(3).unwrap().position, 11);
    let epoch = transcript.mutation_epoch;
    transcript.sort_history();
    assert_eq!(transcript.mutation_epoch, epoch);

    // Positioned TurnEnd A anchors unpositioned Thinking A immediately before TurnEnd A.
    let mut with_end = Transcript::default();
    let a_at = with_end.push(user("A"));
    with_end.add_history_source(a_at, src(10, &turn_a));
    let end_at = with_end.push(turn_end(&turn_a));
    with_end.add_history_source(end_at, src(12, &turn_a));
    with_end.push(thinking(&turn_a, "thinkA"));
    let b_at = with_end.push(user("B"));
    with_end.add_history_source(b_at, src(13, &turn_b));
    with_end.sort_history();
    assert_eq!(
        with_end.blocks().iter().map(label).collect::<Vec<_>>(),
        ["A", "thinkA", "end", "B"]
    );

    // Multi-source Tool A (pos=10, 12) sets turn_max_pos[A] = 12 so unpositioned
    // blocks land after an intervening pos=11 record, not after first() == 10.
    let mut multi = Transcript::default();
    let tool_at = multi.push(Block::Tool(Box::new(ToolCall::new(
        ToolCallRef {
            turn_id: turn_a.clone(),
            tool_call_id: "t1".parse().unwrap(),
        },
        "toolA",
    ))));
    multi.add_history_source(tool_at, src(10, &turn_a));
    multi.add_history_source(tool_at, src(12, &turn_a));
    let mid_at = multi.push(user("mid"));
    multi.add_history_source(mid_at, src(11, &turn_b));
    multi.push(thinking(&turn_a, "thinkA"));
    multi.push(turn_end(&turn_a));
    let after_at = multi.push(user("after"));
    multi.add_history_source(after_at, src(13, &turn_b));
    multi.sort_history();
    assert_eq!(
        multi.blocks().iter().map(label).collect::<Vec<_>>(),
        ["toolA", "mid", "thinkA", "end", "after"]
    );
}

#[test]
fn regroup_range_and_closed_duration_ignore_interleaved_turns() {
    use minicore_host_protocol::TurnOutcome;
    use std::time::Duration;

    let turn_a: TurnId = "00000000000000000001".parse().unwrap();
    let turn_b: TurnId = "00000000000000000002".parse().unwrap();
    let stamp = |secs: u8| -> Timestamp {
        serde_json::from_value(serde_json::json!(format!("2026-11-13T10:00:{secs:02}Z"))).unwrap()
    };
    let src = |position: u64, turn: &TurnId, secs: u8| HistorySource {
        execution: None,
        remote_delivery: None,
        position,
        recorded_at: stamp(secs),
        turn_id: Some(turn.clone()),
        response_index: Some(0),
        part: 0,
    };
    let tool = |turn: &TurnId, id: &str| {
        let mut call = ToolCall::new(
            ToolCallRef {
                turn_id: turn.clone(),
                tool_call_id: id.parse().unwrap(),
            },
            "read",
        );
        call.set_state(ToolState::Succeeded);
        Block::Tool(Box::new(call))
    };
    let end = |turn: &TurnId| Block::TurnEnd {
        turn_id: turn.clone(),
        outcome: TurnOutcome::Completed,
        finished_at: None,
        reason: None,
        fault_code: None,
        duration: None,
        requests: 1,
        tool_rounds: 0,
        changes: None,
    };
    let user = |text: &str| Block::User {
        text: text.into(),
        kind: UserKind::Prompt,
        at: None,
        expanded: None,
    };

    let mut transcript = Transcript::default();
    let ua = transcript.push(user("A0"));
    transcript.add_history_source(ua, src(0, &turn_a, 0));
    let a1 = transcript.push(tool(&turn_a, "a1"));
    transcript.add_history_source(a1, src(1, &turn_a, 1));
    let a2 = transcript.push(tool(&turn_a, "a2"));
    transcript.add_history_source(a2, src(2, &turn_a, 1));

    // Interleaved Turn B prompt and finish sit inside Turn A's index span.
    let ub = transcript.push(user("B"));
    transcript.add_history_source(ub, src(3, &turn_b, 2));
    let b1 = transcript.push(tool(&turn_b, "b1"));
    transcript.add_history_source(b1, src(4, &turn_b, 2));
    let b2 = transcript.push(tool(&turn_b, "b2"));
    transcript.add_history_source(b2, src(5, &turn_b, 2));
    let eb = transcript.push(end(&turn_b));
    transcript.add_history_source(eb, src(6, &turn_b, 3));

    let ua2 = transcript.push(user("A1"));
    transcript.add_history_source(ua2, src(7, &turn_a, 5));
    let a3 = transcript.push(tool(&turn_a, "a3"));
    transcript.add_history_source(a3, src(8, &turn_a, 6));
    let a4 = transcript.push(tool(&turn_a, "a4"));
    transcript.add_history_source(a4, src(9, &turn_a, 6));
    let ea = transcript.push(end(&turn_a));
    transcript.add_history_source(ea, src(10, &turn_a, 10));

    transcript.regroup(&turn_b);
    let b_head_before = transcript.grouping(b1).clone();
    transcript.regroup(&turn_a);
    assert_eq!(transcript.grouping(b1), &b_head_before);

    let Grouping::Head {
        summary: seg0,
        segment: 0,
        ..
    } = transcript.grouping(a1).clone()
    else {
        panic!(
            "expected Turn A segment 0 head, got {:?}",
            transcript.grouping(a1)
        );
    };
    assert_eq!(seg0.duration, Some(Duration::from_secs(5)));
    let Grouping::Head {
        summary: seg1,
        segment: 1,
        ..
    } = transcript.grouping(a3).clone()
    else {
        panic!(
            "expected Turn A segment 1 head, got {:?}",
            transcript.grouping(a3)
        );
    };
    assert_eq!(seg1.duration, Some(Duration::from_secs(5)));
}
