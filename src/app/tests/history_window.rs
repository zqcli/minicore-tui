use std::collections::HashSet;

use minicore_host_core::*;
use minicore_host_protocol::*;
use minicore_host_runtime::model::{
    AssistantPart, ModelFinishReason, Usage, WebSearchCall, WebSearchPhase,
};
use minicore_host_runtime::tools::{ToolOutput, ToolResultOutcome};
use serde_json::json;

use super::harness::Harness;
use crate::app::{Action, App, Msg, Scroll, Session, SessionOp, tasks::OutputRead};
use crate::history::{HistoryError, HistoryWindow};
use crate::testing::real_bounded;
use crate::transcript::{Block, Grouping, RequestKey};

fn stamp(ms: i64) -> Timestamp {
    Timestamp::from_unix_milliseconds(ms).unwrap()
}

fn turn_ident(session: &Session, turn_id: &TurnId) -> TurnIdentity {
    TurnIdentity {
        session: session.identity(),
        turn_id: turn_id.clone(),
        load_id: session.state.data.load_id.clone(),
    }
}

fn tool_ident(session: &Session, turn_id: &TurnId, id: &str) -> ToolCallIdentity {
    ToolCallIdentity {
        turn: turn_ident(session, turn_id),
        tool_call_id: id.parse().unwrap(),
    }
}

fn model_ident(session: &Session, turn_id: &TurnId, response_index: u64) -> ModelOutputIdentity {
    ModelOutputIdentity {
        turn: turn_ident(session, turn_id),
        response_index,
    }
}

fn tool_key(source: &ToolCallIdentity) -> ToolCallRef {
    ToolCallRef {
        turn_id: source.turn.turn_id.clone(),
        tool_call_id: source.tool_call_id.clone(),
    }
}

fn turn_state_data(
    state: TurnState,
    rev: u64,
    phase: Option<TurnPhase>,
    requests: u64,
    outcome: Option<TurnOutcome>,
    history_position: Option<u64>,
) -> TurnStateData {
    let finished = state == TurnState::Finished;
    serde_json::from_value(json!({
        "history_position": history_position,
        "recorded_at": finished.then_some("2026-12-20T00:00:00Z"),
        "finished_at": finished.then_some("2026-12-20T00:00:00Z"),
        "state": state,
        "runner_revision": rev,
        "config_revision": 0,
        "outcome": outcome,
        "requests": requests,
        "tool_rounds": 0,
        "phase": phase,
        "model_retry": null,
        "model_attempts": [1],
        "fault": null,
    }))
    .unwrap()
}

fn tool_state_data(name: &str, state: ToolCallState, rev: u64, ri: u64) -> ToolCallStateData {
    ToolCallStateData {
        runner_revision: rev,
        response_index: ri,
        name: name.into(),
        state,
        delegations: Vec::new(),
        outcome: (state == ToolCallState::Finished).then_some(ToolResultOutcome::Success),
    }
}

fn tool_started(
    source: ToolCallIdentity,
    name: &str,
    arguments: serde_json::Value,
) -> ObservationEvent {
    ObservationEvent::Activity(ActivityEvent::ToolStarted {
        source,
        data: ToolInvocationData {
            name: name.into(),
            arguments,
        },
    })
}

fn tool_delta(source: ToolCallIdentity, start: u64, end: u64, text: &str) -> ObservationEvent {
    ObservationEvent::Activity(ActivityEvent::ToolOutput {
        source,
        data: OutputDelta {
            channel: "stdout".into(),
            start,
            end,
            text: text.into(),
        },
    })
}

fn tool_finished(
    source: ToolCallIdentity,
    pos: u64,
    output_end: u64,
    outcome: ToolResultOutcome,
) -> ObservationEvent {
    ObservationEvent::Activity(ActivityEvent::ToolFinished {
        source,
        data: Box::new(ToolFinishedData {
            history_position: pos,
            recorded_at: stamp(100 + pos as i64),
            result: ToolResultData {
                outcome,
                output: ToolOutput::new("ok").unwrap(),
            },
            output_positions: vec![ChannelPosition {
                channel: "stdout".into(),
                end: output_end,
            }],
        }),
    })
}

fn model_delta(
    source: ModelOutputIdentity,
    channel: &str,
    start: u64,
    end: u64,
    text: &str,
) -> ObservationEvent {
    ObservationEvent::Activity(ActivityEvent::ModelOutput {
        source,
        data: OutputDelta {
            channel: channel.into(),
            start,
            end,
            text: text.into(),
        },
    })
}

fn ws_event(
    source: ModelOutputIdentity,
    id: &str,
    phase: WebSearchPhase,
    at_ms: i64,
) -> ObservationEvent {
    ObservationEvent::Activity(ActivityEvent::WebSearch {
        source,
        data: WebSearchEventData {
            id: id.into(),
            phase,
            action: None,
            recorded_at: stamp(at_ms),
        },
    })
}

fn partial_searching_record(pos: u64, turn_id: &TurnId, ri: u64, at_ms: i64) -> HistoryRecordData {
    let ws = WebSearchCall::new("ws_p", WebSearchPhase::Searching, None).unwrap();
    HistoryRecordData {
        execution: None,
        delegations: Vec::new(),
        position: pos,
        recorded_at: stamp(at_ms),
        turn_id: Some(turn_id.clone()),
        response_index: Some(ri),
        item: HistoryItemData::Partial {
            partial: ModelPartialData {
                content: vec![
                    AssistantPart::WebSearch(ws),
                    AssistantPart::Text("cut off".into()),
                ],
                incomplete_tool_calls: Vec::new(),
                usage: None,
            },
        },
    }
}

fn turn_finished_event(
    source: TurnIdentity,
    outcome: TurnOutcome,
    pos: Option<u64>,
    rev: u64,
) -> ObservationEvent {
    ObservationEvent::Activity(ActivityEvent::TurnFinished {
        source,
        data: Box::new(turn_state_data(
            TurnState::Finished,
            rev,
            None,
            1,
            Some(outcome),
            pos,
        )),
    })
}

fn terminal_count(app: &App, target: &SessionRef) -> usize {
    app.resident.find(target).map_or(0, |session| {
        session
            .transcript
            .blocks()
            .iter()
            .filter(|block| matches!(block, Block::TurnEnd { .. }))
            .count()
    })
}

fn worked_heads(session: &Session) -> Vec<(TurnId, usize, bool)> {
    (0..session.transcript.len())
        .filter_map(|i| match session.transcript.grouping(i) {
            Grouping::Head {
                turn,
                segment,
                summary,
                ..
            } => Some((turn.clone(), *segment, summary.live)),
            _ => None,
        })
        .collect()
}

fn assert_no_duplicate_heads(session: &Session) {
    let heads = worked_heads(session);
    let unique: HashSet<_> = heads.iter().map(|(t, s, _)| (t, s)).collect();
    assert_eq!(
        heads.len(),
        unique.len(),
        "duplicate Worked heads: {heads:?}"
    );
}

async fn seed_completed_turns(
    h: &mut Harness,
    target: &SessionRef,
    first_fail: bool,
    total: usize,
) {
    for idx in 1..=total {
        let prompt = format!("turn {idx}");
        let call = h.submit_call(&prompt).await;
        if first_fail && idx == 1 {
            call.fail("old provider error");
        } else {
            call.text(&format!("reply {idx}"));
            call.finish();
        }
        h.until(|app| terminal_count(app, target) == idx && !app.is_busy())
            .await;
    }
}

async fn finished_turns_from_host(
    h: &Harness,
    target: &SessionRef,
) -> Vec<(TurnId, u64, TurnOutcome)> {
    let client = h.native.client.session(&target.session_id);
    let mut window = real_bounded(HistoryWindow::forward(&client, 100))
        .await
        .unwrap();
    let mut records = std::mem::take(&mut window.items);
    while window.has_more() {
        records.extend(real_bounded(window.next_page(&client, 100)).await.unwrap());
    }
    records
        .into_iter()
        .filter_map(|r| match r.item {
            HistoryItemData::TurnFinished { terminal, .. } => {
                Some((r.turn_id?, r.position, terminal.outcome))
            }
            _ => None,
        })
        .collect()
}

async fn send_raw(h: &Harness, target: &SessionRef, text: &str) {
    real_bounded(h.native.client.session(&target.session_id).send(
        BindingExpectation::Current {},
        MessageInput {
            message_id: MessageId::new().unwrap(),
            mode: MessageMode::Steer,
            text: text.into(),
            in_reply_to: None,
        },
        CallOptions::default(),
    ))
    .await
    .unwrap();
}

#[tokio::test(start_paused = true)]
async fn truncated_turns_below_floor_stay_clipped_across_reopen_and_paging() {
    let mut h = Harness::opened().await;
    let target = h.native.target.clone();
    seed_completed_turns(&mut h, &target, true, 22).await;

    let turns = finished_turns_from_host(&h, &target).await;
    let (t1, t1_pos, t1_outcome) = turns[0].clone();
    let (t2, t2_pos, t2_outcome) = turns[1].clone();
    assert_eq!(t1_outcome, TurnOutcome::Failed);
    assert_eq!(t2_outcome, TurnOutcome::Completed);

    let client = h.native.client.session(&target.session_id);
    let t1_res = real_bounded(client.turn_result(t1.clone(), CallOptions::default()))
        .await
        .unwrap();
    let t2_res = real_bounded(client.turn_result(t2.clone(), CallOptions::default()))
        .await
        .unwrap();

    h.app.feedback.last_error = None;
    h.app.feedback.notices.clear();
    h.app.resident.remove(&target);
    h.open(&target).await;

    let epoch = h.app.resident.current().unwrap().epoch;
    let floor = {
        let session = h.app.resident.get(epoch).unwrap();
        let floor = session
            .loaded_history_floor()
            .expect("tail should truncate");
        assert!(t1_pos < floor && t2_pos < floor);
        assert_eq!(session.hidden_items(), floor as usize);
        assert_no_duplicate_heads(session);
        assert!(
            (0..session.transcript.len()).all(|i| session.transcript.history_source(i).is_some())
        );
        floor
    };
    assert!(h.app.feedback.last_error.is_none());

    // Replay below-floor turn results, state, model output, and tool finish.
    let (t1_src, t1_model, t1_tool) = {
        let s = h.app.resident.get(epoch).unwrap();
        (
            turn_ident(s, &t1),
            model_ident(s, &t1, 0),
            tool_ident(s, &t1, "old_tool"),
        )
    };
    h.app.install_turn(epoch, &t1, t1_res);
    h.app.install_turn(epoch, &t2, t2_res);
    h.app.on_session_event(
        epoch,
        turn_finished_event(t1_src, TurnOutcome::Failed, Some(t1_pos), 9),
    );
    h.app.on_session_event(
        epoch,
        model_delta(t1_model.clone(), "reasoning", 0, 5, "stale"),
    );
    h.app.on_session_event(
        epoch,
        tool_finished(t1_tool, t1_pos, 4, ToolResultOutcome::Failed),
    );
    {
        let s = h.app.resident.get(epoch).unwrap();
        assert!(s.completed.contains(&t1) && s.completed.contains(&t2));
        assert!(worked_heads(s).iter().all(|(t, _, _)| t != &t1 && t != &t2));
        assert!((0..s.transcript.len()).all(|i| s.transcript.history_source(i).is_some()));
        assert!(h.app.feedback.last_error.is_none());
    }

    // Hold SessionOp::Older in flight and verify floor remains intact.
    h.app.load_older_for(epoch);
    let older_msg = real_bounded(async {
        loop {
            let msg = h.messages.recv().await.unwrap();
            if matches!(
                &msg,
                Msg::Session(e, op)
                    if *e == epoch && matches!(op.as_ref(), SessionOp::Older { .. })
            ) {
                break msg;
            }
            h.app.on_msg(msg);
        }
    })
    .await;
    {
        let s = h.app.resident.get(epoch).unwrap();
        assert!(s.loading_older);
        assert_eq!(s.loaded_history_floor(), Some(floor));
    }
    h.app
        .on_session_event(epoch, model_delta(t1_model, "text", 0, 5, "ghost"));
    assert!(
        h.app
            .resident
            .get(epoch)
            .unwrap()
            .transcript
            .blocks()
            .iter()
            .all(|b| !matches!(b, Block::Assistant { text, .. } if text == "ghost"))
    );

    h.app.on_msg(older_msg);
    let s = h.app.resident.get(epoch).unwrap();
    assert_eq!(s.loaded_history_floor(), None);
    assert_eq!(s.hidden_items(), 0);
    assert_no_duplicate_heads(s);
    let positions: Vec<u64> = (0..s.transcript.len())
        .flat_map(|i| {
            s.transcript
                .history_sources(i)
                .iter()
                .map(|src| src.position)
        })
        .collect();
    assert!(positions.windows(2).all(|w| w[0] <= w[1]));
    let unique: HashSet<u64> = positions.into_iter().collect();
    for pos in 0..s.history_upper_bound {
        assert!(unique.contains(&pos), "missing history position {pos}");
    }
    h.finish().await;
}

#[tokio::test(start_paused = true)]
async fn active_long_turn_and_detached_agent_card_respect_history_floor() {
    let mut h = Harness::with_agent_tool().await;
    let target = h.native.target.clone();
    let parent = h.submit_call("long turn with child").await;
    let parent_loop = parent.context.loop_id;
    parent.tool(
        "worker",
        json!({"action": "create", "member": "worker", "text": "child task"}),
    );
    let first = h.next_call().await;
    let second = h.next_call().await;
    let (mut parent, child) = if first.context.loop_id == parent_loop {
        (first, second)
    } else {
        (second, first)
    };
    let receipt = parent.tool_result().unwrap();
    let child_target = SessionRef {
        agent_id: serde_json::from_value(receipt["agent_id"].clone()).unwrap(),
        session_id: serde_json::from_value(receipt["session_id"].clone()).unwrap(),
    };
    h.until(|app| {
        app.agent_cards
            .observers
            .iter()
            .any(|(k, o)| k.child == child_target && o.location.is_some())
    })
    .await;
    let (deleg_key, association) = {
        let (key, observer) = h
            .app
            .agent_cards
            .observers
            .iter()
            .find(|(k, _o)| k.child == child_target)
            .unwrap();
        let (ep, origin) = observer.location.as_ref().unwrap();
        let assoc = h
            .app
            .resident
            .get(*ep)
            .unwrap()
            .transcript
            .find_tool(origin)
            .unwrap()
            .agent_card
            .as_ref()
            .unwrap()
            .association
            .clone();
        (key.clone(), assoc)
    };
    let origin = association.origin.clone();

    // Generate 60 additional records inside the same active turn.
    for idx in 0..30 {
        parent.tool(
            &format!("insp_{idx}"),
            json!({"action": "inspect", "target": "team"}),
        );
        parent = h.next_call().await;
    }

    let client = h.native.client.session(&target.session_id);
    let head = real_bounded(HistoryWindow::forward(&client, 10))
        .await
        .unwrap();
    let origin_pos = head
        .items
        .iter()
        .find(|r| {
            matches!(
                &r.item,
                HistoryItemData::ToolResult { tool_call_id, .. }
                    if tool_call_id == &origin.tool_call_id
            )
        })
        .unwrap()
        .position;

    h.app.resident.remove(&target);
    h.app.agent_cards = Default::default();
    h.open(&target).await;
    let epoch = h.app.resident.current().unwrap().epoch;
    let floor = {
        let s = h.app.resident.get(epoch).unwrap();
        let floor = s
            .loaded_history_floor()
            .expect("active turn tail truncates");
        assert!(origin_pos < floor);
        assert_eq!(s.state.data.active_turn_id.as_ref(), Some(&origin.turn_id));
        floor
    };

    // Part A: backlogged ri=0 output and early tool events cannot revive below floor.
    let (ri0_src, origin_src) = {
        let s = h.app.resident.get(epoch).unwrap();
        (
            model_ident(s, &origin.turn_id, 0),
            tool_ident(s, &origin.turn_id, origin.tool_call_id.as_str()),
        )
    };
    h.app.on_session_event(
        epoch,
        model_delta(ri0_src.clone(), "reasoning", 0, 5, "stale"),
    );
    h.app
        .on_session_event(epoch, model_delta(ri0_src, "text", 0, 4, "old!"));
    h.app
        .on_session_event(epoch, tool_started(origin_src.clone(), "agent", json!({})));
    h.app
        .on_session_event(epoch, tool_delta(origin_src.clone(), 0, 3, "old"));
    h.app.on_session_event(
        epoch,
        tool_finished(
            origin_src.clone(),
            origin_pos,
            3,
            ToolResultOutcome::Success,
        ),
    );
    {
        let s = h.app.resident.get(epoch).unwrap();
        assert!(s.transcript.find_tool(&origin).is_none());
        assert!(s.transcript.blocks().iter().all(|b| !matches!(
            b,
            Block::Assistant { text, reasoning, .. } if text == "old!" || reasoning == "stale"
        )));
    }

    // Part B: simulate ToolStarted ahead of Finished with a mounted AgentCard.
    h.app.session_mut(epoch).tool_revisions.remove(&origin);
    let anchor_block = (0..h.app.session_mut(epoch).transcript.len())
        .find(|&i| {
            h.app
                .session_mut(epoch)
                .transcript
                .history_source(i)
                .is_some()
        })
        .unwrap();
    h.app.view.scroll = Scroll::Anchor {
        block: anchor_block,
        offset: 0,
    };
    h.app
        .on_session_event(epoch, tool_started(origin_src.clone(), "agent", json!({})));
    h.app.register_delegation(&association);
    {
        let obs = h.app.agent_cards.observers.get(&deleg_key).unwrap();
        assert_eq!(obs.location.as_ref(), Some(&(epoch, origin.clone())));
        assert!(obs.card.is_none());
    }
    h.app.on_session_event(
        epoch,
        tool_finished(origin_src, origin_pos, 0, ToolResultOutcome::Success),
    );
    {
        let s = h.app.resident.get(epoch).unwrap();
        assert!(s.transcript.find_tool(&origin).is_none());
        let obs = h.app.agent_cards.observers.get(&deleg_key).unwrap();
        assert!(obs.location.is_none());
        assert!(obs.card.is_some());
        assert!(h.app.agent_cards.pending.contains(&deleg_key));
    }

    // Paging older loads the positioned record and reattaches the card.
    h.app.load_older_for(epoch);
    h.until(|app| {
        app.resident
            .get(epoch)
            .unwrap()
            .loaded_history_floor()
            .is_none()
    })
    .await;
    {
        let s = h.app.resident.get(epoch).unwrap();
        assert!(s.transcript.find_tool(&origin).is_some());
        let at = s
            .transcript
            .blocks()
            .iter()
            .position(|b| matches!(b, Block::Tool(c) if c.key.call_ref() == Some(&origin)))
            .unwrap();
        assert!(s.transcript.history_source(at).is_some());
        let obs = h.app.agent_cards.observers.get(&deleg_key).unwrap();
        assert_eq!(obs.location.as_ref(), Some(&(epoch, origin)));
        assert!(obs.card.is_none());
        assert!(!h.app.agent_cards.pending.contains(&deleg_key));
        assert!(floor > origin_pos);
    }

    child.text("child done");
    child.finish();
    parent.text("parent done");
    parent.finish();
    h.reply_until("ack", |app| !app.is_busy()).await;
    h.finish().await;
}

#[tokio::test(start_paused = true)]
async fn acp_overlap_keeps_uncommitted_ri0_stream_when_phase_is_tools() {
    let mut h = Harness::opened().await;
    let target = h.native.target.clone();
    let call = h.submit_call("acp overlap").await;
    h.until(|app| {
        app.resident
            .find(&target)
            .is_some_and(|s| s.state.data.active_turn_id.is_some())
    })
    .await;
    let epoch = h.app.resident.current().unwrap().epoch;
    let (turn_src, ri0_src, turn_id) = {
        let s = h.app.resident.get(epoch).unwrap();
        let tid = s.state.data.active_turn_id.clone().unwrap();
        (turn_ident(s, &tid), model_ident(s, &tid, 0), tid)
    };
    let baseline = SubscribeResult {
        subscription_id: SubscriptionId::new().unwrap(),
        initial_states: vec![StateEvent::Turn {
            source: turn_src,
            data: Box::new(turn_state_data(
                TurnState::Running,
                0,
                Some(TurnPhase::Tools),
                2,
                None,
                None,
            )),
        }],
        output_positions: vec![OutputPosition {
            source: OutputSource::Model {
                source: ri0_src.clone(),
            },
            channel: "text".into(),
            end: 11,
        }],
    };
    h.app.install_baseline(epoch, true, baseline);
    assert!(h.app.session_mut(epoch).outputs.iter().any(|o| matches!(
        o.buffer.source(),
        OutputSource::Model { source }
            if source.turn.turn_id == turn_id && source.response_index == 0
    )));
    h.app
        .on_session_event(epoch, model_delta(ri0_src, "text", 0, 11, "wave0 reply"));
    let key = RequestKey::response(turn_id, 0);
    assert!(
        h.app
            .session_mut(epoch)
            .transcript
            .blocks()
            .iter()
            .any(|b| {
                matches!(
                    b,
                    Block::Assistant { key: k, text, streaming: true, .. }
                        if k == &key && text == "wave0 reply"
                )
            })
    );

    call.text("wave0 reply");
    call.finish();
    h.until(|app| terminal_count(app, &target) == 1 && !app.is_busy())
        .await;
    h.finish().await;
}

#[tokio::test(start_paused = true)]
async fn tool_output_tail_completion_baseline_isolation_and_failed_recovery() {
    let mut h = Harness::opened().await;
    let target = h.native.target.clone();
    let call = h.submit_call("tool streaming cases").await;
    h.until(|app| {
        app.resident
            .find(&target)
            .is_some_and(|s| s.state.data.active_turn_id.is_some())
    })
    .await;
    let epoch = h.app.resident.current().unwrap().epoch;
    let tid = h
        .app
        .resident
        .get(epoch)
        .unwrap()
        .state
        .data
        .active_turn_id
        .clone()
        .unwrap();

    // 4a: prefix -> Finished state -> ToolFinished with larger end fills tail.
    let s4a = tool_ident(h.app.resident.get(epoch).unwrap(), &tid, "t4a");
    let k4a = tool_key(&s4a);
    let o4a = OutputSource::Toolcall {
        source: s4a.clone(),
    };
    h.app
        .on_session_event(epoch, tool_started(s4a.clone(), "bash", json!({})));
    h.app
        .on_session_event(epoch, tool_delta(s4a.clone(), 0, 3, "abc"));
    h.app.on_session_event(
        epoch,
        ObservationEvent::State(StateEvent::Toolcall {
            source: s4a.clone(),
            data: tool_state_data("bash", ToolCallState::Finished, 10, 0),
        }),
    );
    assert_eq!(
        h.app
            .session_mut(epoch)
            .transcript
            .find_tool(&k4a)
            .unwrap()
            .output_content(),
        ["abc"]
    );
    h.app.on_session_event(
        epoch,
        tool_finished(s4a.clone(), 1, 6, ToolResultOutcome::Success),
    );
    h.app.output_read_result(
        epoch,
        o4a,
        "stdout".into(),
        Ok(OutputRead::Tool(ToolTextSnapshot {
            source: s4a,
            data: TextRangeData {
                channel: "stdout".into(),
                start: 3,
                end: 6,
                text: "def".into(),
                has_more: false,
            },
        })),
    );
    assert_eq!(
        h.app
            .session_mut(epoch)
            .transcript
            .find_tool(&k4a)
            .unwrap()
            .output_content(),
        ["abcdef"]
    );

    // 4b: T0 Running@100 baseline must not freeze fixed_final from local rev=20 Finished.
    let s4b = tool_ident(h.app.resident.get(epoch).unwrap(), &tid, "t4b");
    let k4b = tool_key(&s4b);
    let o4b = OutputSource::Toolcall {
        source: s4b.clone(),
    };
    h.app
        .on_session_event(epoch, tool_started(s4b.clone(), "bash", json!({})));
    h.app
        .on_session_event(epoch, tool_delta(s4b.clone(), 0, 4, "head"));
    h.app.on_session_event(
        epoch,
        ObservationEvent::State(StateEvent::Toolcall {
            source: s4b.clone(),
            data: tool_state_data("bash", ToolCallState::Finished, 20, 0),
        }),
    );
    let t0 = SubscribeResult {
        subscription_id: SubscriptionId::new().unwrap(),
        initial_states: vec![StateEvent::Toolcall {
            source: s4b.clone(),
            data: tool_state_data("bash", ToolCallState::Running, 10, 0),
        }],
        output_positions: vec![OutputPosition {
            source: o4b.clone(),
            channel: "stdout".into(),
            end: 100,
        }],
    };
    h.app.install_baseline(epoch, true, t0);
    {
        let ch = h
            .app
            .session_mut(epoch)
            .outputs
            .iter()
            .find(|o| o.matches(&o4b, "stdout"))
            .unwrap();
        assert!(!ch.fixed_final);
    }
    h.app.output_read_result(
        epoch,
        o4b.clone(),
        "stdout".into(),
        Ok(OutputRead::Tool(ToolTextSnapshot {
            source: s4b.clone(),
            data: TextRangeData {
                channel: "stdout".into(),
                start: 4,
                end: 100,
                text: "x".repeat(96),
                has_more: false,
            },
        })),
    );
    assert!(
        h.app
            .session_mut(epoch)
            .closed_outputs
            .iter()
            .all(|c| c.source != o4b)
    );
    h.app.on_session_event(
        epoch,
        tool_finished(s4b.clone(), 2, 120, ToolResultOutcome::Success),
    );
    h.app.output_read_result(
        epoch,
        o4b.clone(),
        "stdout".into(),
        Ok(OutputRead::Tool(ToolTextSnapshot {
            source: s4b,
            data: TextRangeData {
                channel: "stdout".into(),
                start: 100,
                end: 120,
                text: "y".repeat(20),
                has_more: false,
            },
        })),
    );
    let expected = format!("head{}{}", "x".repeat(96), "y".repeat(20));
    assert_eq!(
        h.app
            .session_mut(epoch)
            .transcript
            .find_tool(&k4b)
            .unwrap()
            .output_content(),
        [expected.as_str()]
    );
    assert!(
        h.app
            .session_mut(epoch)
            .closed_outputs
            .iter()
            .any(|c| c.source == o4b && c.end == 120)
    );

    // 4c: failed prefix read stays open and resumes without duplicating bytes.
    let s4c = tool_ident(h.app.resident.get(epoch).unwrap(), &tid, "t4c");
    let k4c = tool_key(&s4c);
    let o4c = OutputSource::Toolcall {
        source: s4c.clone(),
    };
    h.app
        .on_session_event(epoch, tool_started(s4c.clone(), "bash", json!({})));
    h.app
        .on_session_event(epoch, tool_delta(s4c.clone(), 0, 3, "abc"));
    h.app.on_session_event(
        epoch,
        tool_finished(s4c.clone(), 3, 6, ToolResultOutcome::Success),
    );
    h.app.output_read_result(
        epoch,
        o4c.clone(),
        "stdout".into(),
        Err(CallError::Connection {
            message: "drop".into(),
        }),
    );
    {
        let s = h.app.session_mut(epoch);
        assert!(s.closed_outputs.iter().all(|c| c.source != o4c));
        let ch = s
            .outputs
            .iter()
            .find(|o| o.matches(&o4c, "stdout"))
            .unwrap();
        assert!(ch.failed && ch.rendered == 3 && ch.buffer.end() == 3);
        assert!(ch.buffer.text().is_empty());
    }
    h.app.on_action(Action::RetryRecovery);
    {
        let ch = h
            .app
            .session_mut(epoch)
            .outputs
            .iter()
            .find(|o| o.matches(&o4c, "stdout"))
            .unwrap();
        assert!(!ch.failed);
    }
    h.app.output_read_result(
        epoch,
        o4c.clone(),
        "stdout".into(),
        Ok(OutputRead::Tool(ToolTextSnapshot {
            source: s4c,
            data: TextRangeData {
                channel: "stdout".into(),
                start: 3,
                end: 6,
                text: "def".into(),
                has_more: false,
            },
        })),
    );
    assert_eq!(
        h.app
            .session_mut(epoch)
            .transcript
            .find_tool(&k4c)
            .unwrap()
            .output_content(),
        ["abcdef"]
    );
    assert!(
        h.app
            .session_mut(epoch)
            .closed_outputs
            .iter()
            .any(|c| c.source == o4c && c.end == 6)
    );

    call.text("done");
    call.finish();
    h.until(|app| terminal_count(app, &target) == 1 && !app.is_busy())
        .await;
    h.finish().await;
}

#[tokio::test(start_paused = true)]
async fn resubscribe_pending_tool_outputs_survive_stale_history_ok_and_err() {
    let mut h = Harness::with_agent_tool().await;
    let target = h.native.target.clone();
    let epoch = h.app.resident.current().unwrap().epoch;
    let old_gen = h.app.session_mut(epoch).subscription_generation;

    // Start an old-generation History refresh and hold its reply.
    h.app.refresh_history(epoch);
    let old_window = real_bounded(async {
        loop {
            let msg = h.messages.recv().await.unwrap();
            if let Msg::Session(e, op) = msg
                && e == epoch
                && let SessionOp::History {
                    generation,
                    result: Ok(window),
                } = *op
                && generation == old_gen
            {
                break window;
            }
        }
    })
    .await;

    // Run a real tool turn on Host without reducing it into App yet.
    let mut events = real_bounded(crate::app::tasks::subscribe_session(
        &h.native.client,
        target.clone(),
    ))
    .await
    .unwrap();
    send_raw(&h, &target, "run race tool").await;
    let call = real_bounded(h.native.calls.recv()).await.unwrap();
    call.tool("race_tool", json!({"action": "inspect", "target": "team"}));
    let call = real_bounded(h.native.calls.recv()).await.unwrap();
    call.text("race done");
    call.finish();

    real_bounded(async {
        loop {
            let notification = events.recv().await.unwrap().unwrap();
            if let ObservationNotification::Event(push) = notification
                && matches!(
                    push.event,
                    ObservationEvent::Activity(ActivityEvent::TurnFinished { .. })
                )
            {
                break;
            }
        }
    })
    .await;
    drop(events);
    let client = h.native.client.session(&target.session_id);
    let tail = real_bounded(HistoryWindow::tail(&client, 60))
        .await
        .unwrap();
    let race_tid = tail
        .items
        .iter()
        .find_map(|r| match &r.item {
            HistoryItemData::ToolResult { tool_call_id, .. }
                if tool_call_id.as_str() == "race_tool" =>
            {
                r.turn_id.clone()
            }
            _ => None,
        })
        .unwrap();

    // Advance subscription generation and install resubscribe baseline.
    let new_gen = old_gen + 1;
    let race_src = {
        let s = h.app.session_mut(epoch);
        s.subscription_generation = new_gen;
        ToolCallIdentity {
            turn: TurnIdentity {
                session: s.identity(),
                turn_id: race_tid.clone(),
                load_id: None,
            },
            tool_call_id: "race_tool".parse().unwrap(),
        }
    };
    let race_key = tool_key(&race_src);
    let race_out = OutputSource::Toolcall {
        source: race_src.clone(),
    };
    h.app.on_op(
        epoch,
        SessionOp::Baseline {
            generation: new_gen,
            is_resubscribe: true,
            baseline: SubscribeResult {
                subscription_id: SubscriptionId::new().unwrap(),
                initial_states: vec![StateEvent::Toolcall {
                    source: race_src.clone(),
                    data: tool_state_data("agent", ToolCallState::Finished, 1, 0),
                }],
                output_positions: vec![OutputPosition {
                    source: race_out.clone(),
                    channel: "stdout".into(),
                    end: 6,
                }],
            },
        },
    );
    assert!(matches!(
        &h.app.session_mut(epoch).pending_tool_outputs,
        Some((pending_gen, items)) if *pending_gen == new_gen && items.len() == 1
    ));

    // Stale Err must not clear new-gen pending_tool_outputs.
    h.app.session_mut(epoch).history_gate.loading = true;
    h.app.session_mut(epoch).history_gate.due = false;
    h.app.on_op(
        epoch,
        SessionOp::History {
            generation: old_gen,
            result: Err(HistoryError::Invalid("stale".into())),
        },
    );
    assert!(matches!(
        &h.app.session_mut(epoch).pending_tool_outputs,
        Some((pending_gen, _)) if *pending_gen == new_gen
    ));

    // Stale Ok must not clear pending_tool_outputs; queued due refreshes new_gen.
    h.app.session_mut(epoch).history_gate.loading = true;
    h.app.session_mut(epoch).history_gate.due = true;
    h.app.on_op(
        epoch,
        SessionOp::History {
            generation: old_gen,
            result: Ok(old_window),
        },
    );
    assert!(matches!(
        &h.app.session_mut(epoch).pending_tool_outputs,
        Some((pending_gen, _)) if *pending_gen == new_gen
    ));

    h.until(|app| {
        app.resident
            .get(epoch)
            .unwrap()
            .pending_tool_outputs
            .is_none()
    })
    .await;
    assert!(
        h.app
            .session_mut(epoch)
            .transcript
            .find_tool(&race_key)
            .is_some()
    );
    assert!(
        h.app
            .session_mut(epoch)
            .outputs
            .iter()
            .any(|o| o.matches(&race_out, "stdout") && o.reading)
    );
    h.app.output_read_result(
        epoch,
        race_out,
        "stdout".into(),
        Ok(OutputRead::Tool(ToolTextSnapshot {
            source: race_src,
            data: TextRangeData {
                channel: "stdout".into(),
                start: 0,
                end: 6,
                text: "proc!\n".into(),
                has_more: false,
            },
        })),
    );
    assert_eq!(
        h.app
            .session_mut(epoch)
            .transcript
            .find_tool(&race_key)
            .unwrap()
            .output_content(),
        ["proc!"]
    );
    assert!(h.app.session_mut(epoch).outputs.is_empty());
    h.finish().await;
}

#[tokio::test(start_paused = true)]
async fn out_of_window_last_result_reads_once_and_in_window_failure_recovers() {
    let mut h = Harness::opened().await;
    let target = h.native.target.clone();
    seed_completed_turns(&mut h, &target, false, 22).await;

    let turns = finished_turns_from_host(&h, &target).await;
    let (t1, t1_pos, _) = turns[0].clone();

    h.app.resident.remove(&target);
    h.open(&target).await;
    let epoch = h.app.resident.current().unwrap().epoch;
    let floor = h
        .app
        .resident
        .get(epoch)
        .unwrap()
        .loaded_history_floor()
        .unwrap();
    assert!(t1_pos < floor);

    // Baseline already observed t1 < floor; evict t1 from `completed` to test the
    // saved-turn `last_result` path where `install_turn` reads once and caches completion.
    assert!(h.app.resident.get(epoch).unwrap().completed.contains(&t1));
    h.app.session_mut(epoch).completed.remove(&t1);
    let mut snap = h.app.resident.get(epoch).unwrap().state.clone();
    snap.data.controller_revision += 1;
    snap.data.last_result = Some(TurnRef {
        session_id: target.session_id.clone(),
        turn_id: t1.clone(),
    });
    h.app.apply_snapshot(epoch, snap.clone());
    assert!(h.app.resident.get(epoch).unwrap().turn_reads.contains(&t1));
    let turn_op = real_bounded(async {
        loop {
            let msg = h.messages.recv().await.unwrap();
            if let Msg::Session(e, op) = msg
                && e == epoch
                && matches!(op.as_ref(), SessionOp::Turn(id, Ok(_)) if id == &t1)
            {
                break *op;
            }
        }
    })
    .await;
    h.app.on_op(epoch, turn_op);
    {
        let s = h.app.resident.get(epoch).unwrap();
        assert!(s.completed.contains(&t1));
        assert!(s.turn_reads.is_empty());
        assert!(
            s.transcript
                .blocks()
                .iter()
                .all(|b| !matches!(b, Block::TurnEnd { turn_id, .. } if turn_id == &t1))
        );
    }

    for _ in 0..3 {
        snap.data.controller_revision += 1;
        h.app.apply_snapshot(epoch, snap.clone());
        assert!(h.app.resident.get(epoch).unwrap().turn_reads.is_empty());
    }

    // In-window turn read failure clears after explicit RetryRecovery.
    let before = terminal_count(&h.app, &target);
    let call = h.submit_call("recover me").await;
    call.text("recovered answer");
    call.finish();
    let failed_turn = real_bounded(async {
        loop {
            let msg = h.messages.recv().await.unwrap();
            if let Msg::Session(e, op) = msg {
                if e == epoch && matches!(op.as_ref(), SessionOp::Turn(id, Ok(_)) if id != &t1) {
                    let SessionOp::Turn(id, Ok(_)) = *op else {
                        unreachable!();
                    };
                    h.app.on_op(
                        epoch,
                        SessionOp::Turn(
                            id.clone(),
                            Err(CallError::Connection {
                                message: "injected failure".into(),
                            }),
                        ),
                    );
                    break id;
                }
                h.app.on_msg(Msg::Session(e, op));
            } else {
                h.app.on_msg(msg);
            }
        }
    })
    .await;
    {
        let s = h.app.resident.get(epoch).unwrap();
        assert!(s.failed_turn_reads.contains_key(&failed_turn));
        assert!(s.observation_error.is_some());
    }
    h.app.on_action(Action::RetryRecovery);
    h.until(|app| {
        let s = app.resident.get(epoch).unwrap();
        !s.failed_turn_reads.contains_key(&failed_turn) && terminal_count(app, &target) > before
    })
    .await;
    let s = h.app.resident.get(epoch).unwrap();
    assert!(s.observation_error.is_none());
    assert_eq!(s.transcript.last_answer(), Some("recovered answer"));
    h.finish().await;
}

#[tokio::test(start_paused = true)]
async fn interrupted_turns_and_partial_searching_settle_in_all_arrival_orders() {
    let mut h = Harness::opened().await;
    let target = h.native.target.clone();
    // Seed 3 records so Order 3 has a real backward HistoryWindow with has_more().
    seed_completed_turns(&mut h, &target, false, 1).await;
    let epoch = h.app.resident.current().unwrap().epoch;
    let client = h.app.resident.get(epoch).unwrap().client.clone();

    // Part A: Cancelled / Failed with no Partial settle streaming and live search.
    for (idx, outcome) in [TurnOutcome::Cancelled, TurnOutcome::Failed]
        .into_iter()
        .enumerate()
    {
        let tid: TurnId = format!("00000000000000000a0{idx}").parse().unwrap();
        let (tsrc, msrc) = {
            let s = h.app.resident.get(epoch).unwrap();
            (turn_ident(s, &tid), model_ident(s, &tid, 0))
        };
        h.app.on_session_event(
            epoch,
            model_delta(msrc.clone(), "reasoning", 0, 8, "thinking"),
        );
        h.app.on_session_event(
            epoch,
            ws_event(msrc, "ws_live", WebSearchPhase::Searching, 10),
        );
        h.app.on_session_event(
            epoch,
            turn_finished_event(tsrc, outcome, None, 10 + idx as u64),
        );

        let req = RequestKey::response(tid, 0);
        let blocks = h.app.resident.get(epoch).unwrap().transcript.blocks();
        assert!(blocks.iter().any(|b| matches!(
            b,
            Block::Assistant { key, streaming: false, partial: true, .. } if key == &req
        )));
        let step = blocks
            .iter()
            .find_map(|b| match b {
                Block::WebSearch(step) if step.key.request == req => Some(step),
                _ => None,
            })
            .unwrap();
        assert_eq!(step.phase, WebSearchPhase::Incomplete);
        assert_eq!(
            step.phases.last().map(|p| p.phase),
            Some(WebSearchPhase::Incomplete)
        );
        assert!(!step.is_live());
    }

    // Order 1: TurnFinished first, then Partial(Searching).
    let t1: TurnId = "00000000000000000b01".parse().unwrap();
    let t1_src = turn_ident(h.app.resident.get(epoch).unwrap(), &t1);
    h.app.on_session_event(
        epoch,
        turn_finished_event(t1_src, TurnOutcome::Cancelled, Some(20), 2),
    );
    h.app
        .install_records(epoch, &[partial_searching_record(19, &t1, 0, 19)]);

    // Order 2: Partial(Searching) first, then TurnFinished.
    let t2: TurnId = "00000000000000000b02".parse().unwrap();
    let t2_src = turn_ident(h.app.resident.get(epoch).unwrap(), &t2);
    h.app
        .install_records(epoch, &[partial_searching_record(21, &t2, 0, 21)]);
    h.app.on_session_event(
        epoch,
        turn_finished_event(t2_src, TurnOutcome::Failed, Some(22), 2),
    );

    // Order 3: Partial(Searching) loaded via SessionOp::Older.
    let t3: TurnId = "00000000000000000b03".parse().unwrap();
    let t3_src = turn_ident(h.app.resident.get(epoch).unwrap(), &t3);
    h.app.on_session_event(
        epoch,
        turn_finished_event(t3_src, TurnOutcome::Cancelled, Some(24), 2),
    );
    let mut older_window = real_bounded(HistoryWindow::tail(&client, 1)).await.unwrap();
    older_window.lower_bound = 0;
    older_window.next_cursor = None;
    h.app.on_op(
        epoch,
        SessionOp::Older {
            window: older_window,
            result: Ok(vec![partial_searching_record(23, &t3, 0, 23)]),
        },
    );

    // Order 4: Late non-terminal WebSearch events cannot revive settled steps.
    let t1_model = model_ident(h.app.resident.get(epoch).unwrap(), &t1, 0);
    h.app.on_session_event(
        epoch,
        ws_event(t1_model.clone(), "ws_p", WebSearchPhase::Searching, 500),
    );
    h.app.on_session_event(
        epoch,
        ws_event(t1_model, "ws_late", WebSearchPhase::InProgress, 501),
    );

    let blocks = h.app.resident.get(epoch).unwrap().transcript.blocks();
    for tid in [&t1, &t2, &t3] {
        let req = RequestKey::response(tid.clone(), 0);
        let step = blocks
            .iter()
            .find_map(|b| match b {
                Block::WebSearch(step) if step.key.request == req && step.key.id == "ws_p" => {
                    Some(step)
                }
                _ => None,
            })
            .unwrap();
        assert_eq!(step.phase, WebSearchPhase::Incomplete);
        assert!(!step.is_live());
    }
    assert!(blocks.iter().any(|b| matches!(
        b,
        Block::Assistant { key, streaming: false, partial: true, .. }
            if key == &RequestKey::response(t2.clone(), 0)
    )));
    assert!(
        blocks
            .iter()
            .all(|b| !matches!(b, Block::WebSearch(step) if step.key.id == "ws_late"))
    );
    h.finish().await;
}

fn model_finished(source: ModelOutputIdentity, pos: u64, end: u64, text: &str) -> ObservationEvent {
    ObservationEvent::Activity(ActivityEvent::ModelFinished {
        source,
        data: Box::new(ModelFinishedData {
            history_position: pos,
            recorded_at: stamp(200 + pos as i64),
            result: ModelResponseData {
                model: None,
                content: vec![AssistantPart::Text(text.into())],
                finish_reason: ModelFinishReason::Stop,
                usage: Usage::default(),
                usage_scope: UsageScope::SingleRequest,
                prompt_tokens: None,
                generated_tokens: None,
                timing: None,
            },
            output_positions: vec![ChannelPosition {
                channel: "text".into(),
                end,
            }],
        }),
    })
}

fn block_belongs_to_turn(block: &Block, turn: &TurnId) -> bool {
    match block {
        Block::Assistant { key, .. } => key.turn_id() == Some(turn),
        Block::WebSearch(step) => step.key.request.turn_id() == Some(turn),
        Block::Tool(call) => call.key.turn_id() == Some(turn),
        Block::TurnEnd { turn_id, .. } => turn_id == turn,
        _ => false,
    }
}

async fn open_before_history(h: &mut Harness, target: &SessionRef) -> u64 {
    let client = h.native.client.session(&target.session_id);
    let sub = real_bounded(crate::app::tasks::native_session_subscription(
        &h.native.client,
        target.clone(),
    ))
    .await
    .unwrap();
    let info = real_bounded(client.info(CallOptions::default()))
        .await
        .unwrap();
    let state = real_bounded(client.state(CallOptions::default()))
        .await
        .unwrap();
    h.app.resident.remove(target);
    let epoch = h.app.nav.next_epoch();
    h.app
        .resident
        .insert(Session::new(info, state, epoch, client));
    h.app.select_session(Some(epoch));
    h.app.pump_subscription(epoch, sub, false);
    epoch
}

async fn wait_for_turn_finished(events: &mut minicore_host::ClientSubscription) {
    real_bounded(async {
        loop {
            let notification = events.recv().await.unwrap().unwrap();
            if let ObservationNotification::Event(push) = notification
                && matches!(
                    push.event,
                    ObservationEvent::Activity(ActivityEvent::TurnFinished { .. })
                )
            {
                break;
            }
        }
    })
    .await;
}

fn assert_anchor_source(app: &App, epoch: u64, expected: &crate::transcript::HistorySource) {
    let Scroll::Anchor { block, offset: 2 } = app.view.scroll else {
        panic!("expected preserved Scroll::Anchor: {:?}", app.view.scroll);
    };
    assert_eq!(
        app.resident
            .get(epoch)
            .unwrap()
            .transcript
            .history_source(block),
        Some(expected)
    );
}

// Mixed boundary: real in-process Host produces Turn A/B, native subscription,
// tail(60) HistoryWindow, and turn_result; synthetic reducer events inject
// deterministic pre-tail unpositioned residuals, pending_tool_outputs, and
// out-of-window backlog replays (ModelFinished/TurnFinished).
#[tokio::test(start_paused = true)]
async fn subscribe_before_tail_discards_slid_out_turn_without_residuals() {
    let mut h = Harness::with_agent_tool().await;
    let target = h.native.target.clone();

    // T0: Turn A starts, and Subscribe completes before HistoryWindow::tail arrives.
    let call_a = h.submit_call("turn A").await;
    let epoch = open_before_history(&mut h, &target).await;
    let (turn_a, turn_a_src, turn_a_m0, turn_a_tool, sub_gen) = {
        let s = h.app.resident.get(epoch).unwrap();
        assert_eq!(s.loaded_history_floor(), None);
        let turn_a = s
            .state
            .data
            .active_turn_id
            .clone()
            .expect("Turn A active at T0");
        (
            turn_a.clone(),
            turn_ident(s, &turn_a),
            model_ident(s, &turn_a, 0),
            tool_ident(s, &turn_a, "ta_tool"),
            s.subscription_generation,
        )
    };
    h.app.on_session_event(
        epoch,
        model_delta(turn_a_m0.clone(), "reasoning", 0, 7, "think A"),
    );
    h.app.on_session_event(
        epoch,
        model_delta(turn_a_m0.clone(), "text", 0, 8, "answer A"),
    );
    h.app.on_session_event(
        epoch,
        ws_event(turn_a_m0.clone(), "ws_a", WebSearchPhase::Searching, 10),
    );
    h.app.on_session_event(
        epoch,
        tool_started(turn_a_tool.clone(), "bash", json!({"command": "echo a"})),
    );
    h.app
        .on_session_event(epoch, tool_delta(turn_a_tool.clone(), 0, 5, "out a"));
    assert!(
        h.app
            .resident
            .get(epoch)
            .unwrap()
            .transcript
            .blocks()
            .iter()
            .filter(|b| block_belongs_to_turn(b, &turn_a))
            .count()
            >= 3
    );

    // T1: Turn A finishes and Turn B runs 30 tool rounds on Host so Turn A slides below floor.
    let mut host_events = real_bounded(crate::app::tasks::subscribe_session(
        &h.native.client,
        target.clone(),
    ))
    .await
    .unwrap();
    call_a.reasoning("think A");
    call_a.text("answer A");
    call_a.finish();
    wait_for_turn_finished(&mut host_events).await;

    send_raw(&h, &target, "turn B").await;
    let mut call_b = real_bounded(h.native.calls.recv()).await.unwrap();
    for idx in 0..30 {
        call_b.tool(
            &format!("tb_{idx}"),
            json!({"action": "inspect", "target": "team"}),
        );
        call_b = real_bounded(h.native.calls.recv()).await.unwrap();
    }
    call_b.text("answer B");
    call_b.finish();
    wait_for_turn_finished(&mut host_events).await;
    drop(host_events);

    let turns = finished_turns_from_host(&h, &target).await;
    let (host_turn_a, turn_a_pos, _) = turns[0].clone();
    assert_eq!(host_turn_a, turn_a);
    let turn_b = turns[1].0.clone();
    let turn_b_tool = tool_ident(h.app.resident.get(epoch).unwrap(), &turn_b, "tb_keep");
    let client = h.native.client.session(&target.session_id);
    let turn_a_result = real_bounded(client.turn_result(turn_a.clone(), CallOptions::default()))
        .await
        .unwrap();

    // T2: Install Turn B's real 60-record tail to establish the loaded history floor.
    let tail = real_bounded(HistoryWindow::tail(&client, 60))
        .await
        .unwrap();
    h.app.on_op(
        epoch,
        SessionOp::History {
            generation: sub_gen,
            result: Ok(tail),
        },
    );
    let floor = h
        .app
        .resident
        .get(epoch)
        .unwrap()
        .loaded_history_floor()
        .expect("tail should exclude Turn A");
    assert!(turn_a_pos < floor);
    let (anchor_idx, anchor_source) = {
        let s = h.app.resident.get(epoch).unwrap();
        let idx = (0..s.transcript.len())
            .find(|&i| {
                s.transcript
                    .history_source(i)
                    .is_some_and(|src| src.turn_id.as_ref() == Some(&turn_b))
            })
            .unwrap();
        (idx, s.transcript.history_source(idx).unwrap().clone())
    };
    h.app.view.scroll = Scroll::Anchor {
        block: anchor_idx,
        offset: 2,
    };

    // Seed Turn A and Turn B pending_tool_outputs plus a failed read for Turn A.
    {
        let s = h.app.session_mut(epoch);
        s.pending_tool_outputs = Some((
            sub_gen,
            vec![
                (
                    OutputPosition {
                        source: OutputSource::Toolcall {
                            source: turn_a_tool.clone(),
                        },
                        channel: "stdout".into(),
                        end: 9,
                    },
                    false,
                ),
                (
                    OutputPosition {
                        source: OutputSource::Toolcall {
                            source: turn_b_tool,
                        },
                        channel: "stdout".into(),
                        end: 4,
                    },
                    false,
                ),
            ],
        ));
        s.failed_turn_reads
            .insert(turn_a.clone(), "stale err".into());
        s.observation_error = Some("stale err".into());
    }

    // Backlog events for Turn A: ModelFinished(ri=0) clears only ri=0 blocks and outputs.
    let turn_a_out_m0 = OutputSource::Model {
        source: turn_a_m0.clone(),
    };
    let turn_a_tool_ref = tool_key(&turn_a_tool);
    h.app
        .on_session_event(epoch, model_delta(turn_a_m0.clone(), "text", 8, 9, "!"));
    h.app.on_session_event(
        epoch,
        ws_event(turn_a_m0.clone(), "ws_a", WebSearchPhase::Searching, 11),
    );
    h.app.on_session_event(
        epoch,
        model_finished(turn_a_m0, turn_a_pos.saturating_sub(1), 9, "answer A!"),
    );
    {
        let s = h.app.resident.get(epoch).unwrap();
        assert!(s.transcript.blocks().iter().all(|b| !matches!(
            b,
            Block::Assistant { key, .. } if key.turn_id() == Some(&turn_a)
        )));
        assert!(s.transcript.blocks().iter().all(|b| !matches!(
            b,
            Block::WebSearch(step) if step.key.request.turn_id() == Some(&turn_a)
        )));
        assert!(s.transcript.find_tool(&turn_a_tool_ref).is_some());
        assert!(
            s.outputs
                .iter()
                .all(|o| o.buffer.source() != &turn_a_out_m0)
        );
        assert!(s.closed_outputs.iter().any(|c| c.source == turn_a_out_m0));
    }
    assert_anchor_source(&h.app, epoch, &anchor_source);

    // TurnFinished(< floor) invokes discard_out_of_window_turn and clears remaining Turn A state.
    h.app.on_session_event(
        epoch,
        turn_finished_event(turn_a_src, TurnOutcome::Completed, Some(turn_a_pos), 9),
    );
    {
        let s = h.app.resident.get(epoch).unwrap();
        assert!(s.completed.contains(&turn_a));
        assert!(
            s.transcript
                .blocks()
                .iter()
                .all(|b| !block_belongs_to_turn(b, &turn_a))
        );
        assert!(
            worked_heads(s)
                .iter()
                .all(|(t, _, live)| t != &turn_a && !live)
        );
        assert!(s.outputs.iter().all(|o| match o.buffer.source() {
            OutputSource::Model { source } => source.turn.turn_id != turn_a,
            OutputSource::Toolcall { source } => source.turn.turn_id != turn_a,
        }));
        let (pending_gen, items) = s.pending_tool_outputs.as_ref().unwrap();
        assert_eq!(*pending_gen, sub_gen);
        assert_eq!(items.len(), 1);
        assert!(matches!(
            &items[0].0.source,
            OutputSource::Toolcall { source } if source.turn.turn_id == turn_b
        ));
        assert!(!s.failed_turn_reads.contains_key(&turn_a));
        assert!(s.observation_error.is_none());
    }
    assert_anchor_source(&h.app, epoch, &anchor_source);

    // Also verify install_turn(< floor) routes through discard_out_of_window_turn.
    h.app
        .session_mut(epoch)
        .failed_turn_reads
        .insert(turn_a.clone(), "retry err".into());
    h.app.session_mut(epoch).observation_error = Some("retry err".into());
    h.app.install_turn(epoch, &turn_a, turn_a_result);
    {
        let s = h.app.resident.get(epoch).unwrap();
        assert!(!s.failed_turn_reads.contains_key(&turn_a));
        assert!(s.observation_error.is_none());
        assert!(
            s.transcript
                .blocks()
                .iter()
                .all(|b| !block_belongs_to_turn(b, &turn_a))
        );
    }
    assert_anchor_source(&h.app, epoch, &anchor_source);
    assert!(h.app.feedback.last_error.is_none());
    h.finish().await;
}

// Mixed boundary: real in-process Host produces the active 31-tool Turn,
// native subscription, and tail(60) HistoryWindow; synthetic reducer events
// inject pre-tail ri=0 Assistant/WebSearch residuals and ModelFinished(< floor).
#[tokio::test(start_paused = true)]
async fn out_of_window_ri0_model_finished_clears_only_ri0_in_active_long_turn() {
    let mut h = Harness::with_agent_tool().await;
    let target = h.native.target.clone();
    let mut call = h.submit_call("single long turn").await;
    for idx in 0..31 {
        call.tool(
            &format!("sl_{idx}"),
            json!({"action": "inspect", "target": "team"}),
        );
        call = h.next_call().await;
    }
    let client = h.native.client.session(&target.session_id);
    let head = real_bounded(HistoryWindow::forward(&client, 5))
        .await
        .unwrap();
    let (turn_id, ri0_pos) = head
        .items
        .iter()
        .find_map(|r| match r.item {
            HistoryItemData::Assistant { .. } if r.response_index == Some(0) => {
                Some((r.turn_id.clone()?, r.position))
            }
            _ => None,
        })
        .unwrap();

    let epoch = open_before_history(&mut h, &target).await;
    let (ri0_src, sub_gen) = {
        let s = h.app.resident.get(epoch).unwrap();
        (model_ident(s, &turn_id, 0), s.subscription_generation)
    };
    let ri0_key = RequestKey::response(turn_id.clone(), 0);
    let ri0_out = OutputSource::Model {
        source: ri0_src.clone(),
    };
    h.app.on_session_event(
        epoch,
        model_delta(ri0_src.clone(), "reasoning", 0, 9, "ri0 think"),
    );
    h.app.on_session_event(
        epoch,
        model_delta(ri0_src.clone(), "text", 0, 8, "ri0 text"),
    );
    h.app.on_session_event(
        epoch,
        ws_event(ri0_src.clone(), "ws_ri0", WebSearchPhase::Searching, 5),
    );

    let tail = real_bounded(HistoryWindow::tail(&client, 60))
        .await
        .unwrap();
    h.app.on_op(
        epoch,
        SessionOp::History {
            generation: sub_gen,
            result: Ok(tail),
        },
    );
    let floor = h
        .app
        .resident
        .get(epoch)
        .unwrap()
        .loaded_history_floor()
        .expect("long active turn should truncate");
    assert!(ri0_pos < floor);

    let (anchor_idx, anchor_source) = {
        let s = h.app.resident.get(epoch).unwrap();
        let idx = (0..s.transcript.len())
            .find(|&i| {
                matches!(s.transcript.blocks().get(i), Some(Block::Tool(_)))
                    && s.transcript.history_source(i).is_some()
            })
            .unwrap();
        (idx, s.transcript.history_source(idx).unwrap().clone())
    };
    h.app.view.scroll = Scroll::Anchor {
        block: anchor_idx,
        offset: 2,
    };

    // ri=0 blocks exist before ModelFinished(< floor) sweeps them.
    {
        let s = h.app.resident.get(epoch).unwrap();
        assert!(
            s.transcript
                .blocks()
                .iter()
                .any(|b| matches!(b, Block::Assistant { key, .. } if key == &ri0_key))
        );
        assert!(
            s.transcript
                .blocks()
                .iter()
                .any(|b| matches!(b, Block::WebSearch(step) if step.key.request == ri0_key))
        );
    }

    h.app
        .on_session_event(epoch, model_finished(ri0_src, ri0_pos, 8, "ri0 text"));
    {
        let s = h.app.resident.get(epoch).unwrap();
        assert!(
            s.transcript
                .blocks()
                .iter()
                .all(|b| !matches!(b, Block::Assistant { key, .. } if key == &ri0_key))
        );
        assert!(
            s.transcript
                .blocks()
                .iter()
                .all(|b| !matches!(b, Block::WebSearch(step) if step.key.request == ri0_key))
        );
        assert!(s.outputs.iter().all(|o| o.buffer.source() != &ri0_out));
        assert!(s.closed_outputs.iter().any(|c| c.source == ri0_out));
        assert!(s.transcript.len() >= 30);
    }
    assert_anchor_source(&h.app, epoch, &anchor_source);

    call.text("final answer");
    call.finish();
    h.until(|app| terminal_count(app, &target) == 1 && !app.is_busy())
        .await;
    let s = h.app.resident.get(epoch).unwrap();
    assert_eq!(s.transcript.last_answer(), Some("final answer"));
    assert!(
        s.transcript
            .blocks()
            .iter()
            .all(|b| !matches!(b, Block::Assistant { key, .. } if key == &ri0_key))
    );
    h.finish().await;
}

// Mixed boundary: real in-process Host produces the tool turn, old-gen History,
// Action::RetryRecovery -> Subscribe(Ok) generation bump, and new-gen History
// catch-up; ObservationEnded, pipe_tool's Baseline OutputPosition (AgentTool has
// no stdout stream), stale old-gen History replay, and output_read_result are
// synthetic reducer inputs forcing the race deterministically.
async fn assert_retry_recovery_survives_stale_history(stale_is_err: bool) {
    let mut h = Harness::with_agent_tool().await;
    let target = h.native.target.clone();
    let epoch = h.app.resident.current().unwrap().epoch;
    let old_gen = h.app.session_mut(epoch).subscription_generation;

    // Start a real old-gen History refresh and intercept its reply while leaving gate loading.
    h.app.refresh_history(epoch);
    let old_window = real_bounded(async {
        loop {
            let msg = h.messages.recv().await.unwrap();
            if let Msg::Session(e, op) = msg
                && e == epoch
                && let SessionOp::History {
                    generation,
                    result: Ok(window),
                } = *op
                && generation == old_gen
            {
                break window;
            }
        }
    })
    .await;

    // Drop the old observation stream first so the subsequent Host turn is missed by App.
    if let Some(task) = h.app.session_mut(epoch).subscription_task.take() {
        task.abort();
    }
    while h.messages.try_recv().is_ok() {}
    h.app.on_op(
        epoch,
        SessionOp::ObservationEnded {
            generation: old_gen,
            error: Some(CallError::Connection {
                message: "stream dropped".into(),
            }),
            resync: false,
        },
    );
    assert!(h.app.session_mut(epoch).observation_error.is_some());

    // Run a real tool turn on Host while the stream is disconnected.
    let mut events = real_bounded(crate::app::tasks::subscribe_session(
        &h.native.client,
        target.clone(),
    ))
    .await
    .unwrap();
    send_raw(&h, &target, "run pipeline tool").await;
    let call = real_bounded(h.native.calls.recv()).await.unwrap();
    call.tool("pipe_tool", json!({"action": "inspect", "target": "team"}));
    let call = real_bounded(h.native.calls.recv()).await.unwrap();
    call.text("pipeline done");
    call.finish();
    wait_for_turn_finished(&mut events).await;
    drop(events);

    let client = h.native.client.session(&target.session_id);
    let tail = real_bounded(HistoryWindow::tail(&client, 60))
        .await
        .unwrap();
    let pipe_tid = tail
        .items
        .iter()
        .find_map(|r| match &r.item {
            HistoryItemData::ToolResult { tool_call_id, .. }
                if tool_call_id.as_str() == "pipe_tool" =>
            {
                r.turn_id.clone()
            }
            _ => None,
        })
        .unwrap();
    let host_state = real_bounded(client.state(CallOptions::default()))
        .await
        .unwrap();
    let pipe_src = {
        let s = h.app.resident.get(epoch).unwrap();
        ToolCallIdentity {
            turn: TurnIdentity {
                session: s.identity(),
                turn_id: pipe_tid,
                load_id: host_state.data.load_id,
            },
            tool_call_id: "pipe_tool".parse().unwrap(),
        }
    };
    let pipe_key = tool_key(&pipe_src);
    let pipe_out = OutputSource::Toolcall {
        source: pipe_src.clone(),
    };

    // Drive Action::RetryRecovery (no manual gate or generation edits).
    // Discard any Host-wide messages buffered while the stream was disconnected.
    while h.messages.try_recv().is_ok() {}
    h.app.on_action(Action::RetryRecovery);

    // Intercept the real SessionOp::Subscribe reply spawned by RetryRecovery.
    // Hold State/Turn replies that might race ahead of Subscribe so the
    // baseline genuinely lands before the tool host is installed.
    let sub = real_bounded(async {
        loop {
            let msg = h.messages.recv().await.unwrap();
            if let Msg::Session(e, op) = msg {
                if e == epoch && matches!(op.as_ref(), SessionOp::Subscribe(Ok(_))) {
                    let SessionOp::Subscribe(Ok(sub)) = *op else {
                        unreachable!();
                    };
                    break sub;
                }
                if e == epoch && matches!(op.as_ref(), SessionOp::State(_) | SessionOp::Turn(..)) {
                    continue;
                }
                h.app.on_msg(Msg::Session(e, op));
            } else {
                h.app.on_msg(msg);
            }
        }
    })
    .await;
    let mut baseline = sub.result().clone();
    h.app.on_op(epoch, SessionOp::Subscribe(Ok(sub)));
    let new_gen = h.app.session_mut(epoch).subscription_generation;
    assert!(new_gen > old_gen);
    baseline.output_positions.push(OutputPosition {
        source: pipe_out.clone(),
        channel: "stdout".into(),
        end: 6,
    });
    h.app.on_op(
        epoch,
        SessionOp::Baseline {
            generation: new_gen,
            is_resubscribe: true,
            baseline,
        },
    );
    assert!(matches!(
        &h.app.session_mut(epoch).pending_tool_outputs,
        Some((pending_gen, items)) if *pending_gen == new_gen && items.len() == 1
    ));

    // Replay stale old-gen History (Err or Ok); App itself triggers the new-gen catch-up.
    let stale_result = if stale_is_err {
        Err(HistoryError::Invalid("stale err".into()))
    } else {
        Ok(old_window)
    };
    h.app.on_op(
        epoch,
        SessionOp::History {
            generation: old_gen,
            result: stale_result,
        },
    );
    assert!(matches!(
        &h.app.session_mut(epoch).pending_tool_outputs,
        Some((pending_gen, items)) if *pending_gen == new_gen && items.len() == 1
    ));

    h.until(|app| {
        app.resident
            .get(epoch)
            .unwrap()
            .pending_tool_outputs
            .is_none()
    })
    .await;
    assert!(
        h.app
            .session_mut(epoch)
            .transcript
            .find_tool(&pipe_key)
            .is_some()
    );
    assert!(
        h.app
            .session_mut(epoch)
            .outputs
            .iter()
            .any(|o| o.matches(&pipe_out, "stdout") && o.reading)
    );
    h.app.output_read_result(
        epoch,
        pipe_out.clone(),
        "stdout".into(),
        Ok(OutputRead::Tool(ToolTextSnapshot {
            source: pipe_src,
            data: TextRangeData {
                channel: "stdout".into(),
                start: 0,
                end: 6,
                text: "tail!\n".into(),
                has_more: false,
            },
        })),
    );
    let s = h.app.session_mut(epoch);
    assert_eq!(
        s.transcript.find_tool(&pipe_key).unwrap().output_content(),
        ["tail!"]
    );
    assert!(s.outputs.is_empty());
    assert!(
        s.closed_outputs
            .iter()
            .any(|c| c.source == pipe_out && c.end == 6)
    );
    h.finish().await;
}

#[tokio::test(start_paused = true)]
async fn real_retry_recovery_pipeline_preserves_pending_tool_outputs() {
    assert_retry_recovery_survives_stale_history(true).await;
    assert_retry_recovery_survives_stale_history(false).await;
}

// Mixed boundary: real in-process Host produces the active 61-tool Turn
// (123 records, tail(60) floor = 63) and reopen baseline without touching
// tool_revisions; synthetic reducer events replay out-of-window Finished,
// ToolStarted, ToolOutput, and ToolFinished(< floor) interleavings.
#[tokio::test(start_paused = true)]
async fn active_long_turn_reopen_blocks_below_floor_finished_tool_without_mutating_revisions() {
    let mut h = Harness::with_agent_tool().await;
    let target = h.native.target.clone();
    let mut call = h.submit_call("61 tool calls in one turn").await;
    for idx in 0..61 {
        call.tool(
            &format!("long_{idx}"),
            json!({"action": "inspect", "target": "team"}),
        );
        call = h.next_call().await;
    }
    let client = h.native.client.session(&target.session_id);
    let head = real_bounded(HistoryWindow::forward(&client, 10))
        .await
        .unwrap();
    let (turn_id, first_pos) = head
        .items
        .iter()
        .find_map(|r| match &r.item {
            HistoryItemData::ToolResult { tool_call_id, .. }
                if tool_call_id.as_str() == "long_0" =>
            {
                Some((r.turn_id.clone()?, r.position))
            }
            _ => None,
        })
        .unwrap();

    h.app.resident.remove(&target);
    h.open(&target).await;
    let epoch = h.app.resident.current().unwrap().epoch;
    let (floor, first_src) = {
        let s = h.app.resident.get(epoch).unwrap();
        let floor = s
            .loaded_history_floor()
            .expect("61 tool calls truncate tail");
        assert!(first_pos < floor);
        assert!(floor >= 60);
        assert_eq!(s.state.data.active_turn_id.as_ref(), Some(&turn_id));
        (floor, tool_ident(s, &turn_id, "long_0"))
    };
    let first_key = tool_key(&first_src);
    let first_out = OutputSource::Toolcall {
        source: first_src.clone(),
    };
    assert!(
        h.app
            .session_mut(epoch)
            .transcript
            .find_tool(&first_key)
            .is_none()
    );

    // Replay Finished state, start, delta, ToolFinished(< floor), and delayed start/delta.
    h.app.on_session_event(
        epoch,
        ObservationEvent::State(StateEvent::Toolcall {
            source: first_src.clone(),
            data: tool_state_data("agent", ToolCallState::Finished, 1, 0),
        }),
    );
    h.app
        .on_session_event(epoch, tool_started(first_src.clone(), "agent", json!({})));
    h.app
        .on_session_event(epoch, tool_delta(first_src.clone(), 0, 5, "stale"));
    h.app.on_session_event(
        epoch,
        tool_finished(first_src.clone(), first_pos, 5, ToolResultOutcome::Success),
    );
    h.app
        .on_session_event(epoch, tool_started(first_src.clone(), "agent", json!({})));
    h.app
        .on_session_event(epoch, tool_delta(first_src, 0, 5, "stale"));
    {
        let s = h.app.resident.get(epoch).unwrap();
        assert!(first_pos < floor);
        assert!(s.transcript.find_tool(&first_key).is_none());
        assert!(s.outputs.iter().all(|o| o.buffer.source() != &first_out));
    }

    call.text("long turn finished");
    call.finish();
    h.until(|app| terminal_count(app, &target) == 1 && !app.is_busy())
        .await;
    let s = h.app.resident.get(epoch).unwrap();
    assert!(s.transcript.find_tool(&first_key).is_none());
    assert_no_duplicate_heads(s);
    h.finish().await;
}
