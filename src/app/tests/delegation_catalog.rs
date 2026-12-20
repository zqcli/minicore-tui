use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use minicore_host_core::*;
use minicore_host_protocol::*;
use minicore_host_runtime::model::WebSearchPhase;
use minicore_host_runtime::tools::{ToolOutput, ToolResultOutcome};
use serde_json::{Value, json};

use super::harness::Harness;
use crate::app::agent_cards::{Read, preview_history};
use crate::app::overlay::{
    async_tasks, async_tasks_for, matching_sessions, session_target, short_session_id,
};
use crate::app::tasks::OutputRead;
use crate::app::tree::TreeMode;
use crate::app::usage::UsageSessionTarget;
use crate::app::{Action, App, LaunchSettings, Msg, Overlay, Ready, SessionOp, tasks};
use crate::testing::{ModelCall, real_bounded};
use crate::transcript::agent_card::{AgentCard, DelegationKey, PREVIEW_BLOCKS, PREVIEW_BYTES};
use crate::transcript::{Block, RequestKey, WebSearchKey};
use crate::usage::UsageTab;

fn card<'a>(app: &'a App, id: &str) -> Option<&'a AgentCard> {
    let session = app
        .tasks_sidebar()
        .and_then(|tb| app.resident.find(&tb.root))
        .or_else(|| app.resident.current())?;
    session
        .transcript
        .tool_calls()
        .find(|call| call.key.tool_call_id().as_str() == id)?
        .agent_card
        .as_deref()
}

fn answer(app: &App, id: &str) -> String {
    card(app, id)
        .and_then(|card| card.transcript.last_answer())
        .unwrap_or("")
        .to_owned()
}

fn observer_key(app: &App, child: &SessionRef) -> DelegationKey {
    app.agent_cards
        .observers
        .keys()
        .find(|key| key.child == *child)
        .cloned()
        .expect("observer for delegated child")
}

fn child_ref(receipt: &Value) -> SessionRef {
    SessionRef {
        agent_id: serde_json::from_value(receipt["agent_id"].clone()).unwrap(),
        session_id: serde_json::from_value(receipt["session_id"].clone()).unwrap(),
    }
}

async fn dispatch_from(
    h: &mut Harness,
    caller: ModelCall,
    id: &str,
    arguments: Value,
) -> (ModelCall, ModelCall) {
    let caller_loop = caller.context.loop_id;
    caller.tool(id, arguments);
    let first = h.next_call().await;
    let second = h.next_call().await;
    let (caller, child) = if first.context.loop_id == caller_loop {
        (first, second)
    } else {
        (second, first)
    };
    assert_eq!(caller.context.loop_id, caller_loop);
    assert_ne!(child.context.loop_id, caller_loop);
    (caller, child)
}

async fn launch_member(
    h: &mut Harness,
    parent: ModelCall,
    member: &str,
    mode: &str,
    allow_delegation: bool,
    text: &str,
) -> (ModelCall, ModelCall, SessionRef) {
    let args = json!({
        "action": "create",
        "member": member,
        "mode": mode,
        "allow_delegation": allow_delegation,
        "text": text,
    });
    let (parent, child) = dispatch_from(h, parent, member, args).await;
    let target = child_ref(&parent.tool_result().unwrap());
    (parent, child, target)
}

async fn host_baseline(
    h: &Harness,
    categories: impl IntoIterator<Item = EventCategory>,
) -> SubscribeResult<StateEvent> {
    let request = SubscribeRequest {
        scope: SubscriptionScope::Host {
            host_id: h.native.client.initial_info().host_id.clone(),
        },
        categories: categories.into_iter().collect(),
    };
    let sub = real_bounded(h.native.client.subscribe(request, tasks::options()))
        .await
        .unwrap();
    let result = sub.result().clone();
    drop(sub);
    result
}

async fn wait_model_output(
    watcher: &mut minicore_host::ClientSubscription,
    child: &SessionRef,
    needle: &str,
) {
    real_bounded(async {
        while let Some(ObservationNotification::Event(push)) = watcher.recv().await.unwrap() {
            if let ObservationEvent::Activity(ActivityEvent::ModelOutput { source, data }) =
                push.event
                && source.turn.session.agent_id == child.agent_id
                && source.turn.session.session_id == child.session_id
                && data.text.contains(needle)
            {
                break;
            }
        }
    })
    .await;
}

async fn recv_catalogs_ok(h: &mut Harness) -> Ready {
    real_bounded(async {
        loop {
            let msg = h.messages.recv().await.unwrap();
            if let Msg::Catalogs(Ok(ready)) = msg {
                return ready;
            }
            h.app.on_msg(msg);
        }
    })
    .await
}

fn clone_stale_ready(ready: &Ready, child: &SessionRef, older: Timestamp) -> Ready {
    let mut agents = ready.agents.clone();
    for row in agents.iter_mut().flat_map(|a| &mut a.sessions) {
        if row.agent_id == child.agent_id && row.id == child.session_id {
            row.delegated_by = None;
            row.delegation_root = None;
            row.last_activity_at = older;
        }
    }
    Ready {
        config: None,
        agents,
        selected_agent: ready.selected_agent.clone(),
    }
}

fn clear_catalog_origin(app: &mut App, child: &SessionRef) {
    for row in app.catalog.agents.iter_mut().flat_map(|a| &mut a.sessions) {
        if row.agent_id == child.agent_id && row.id == child.session_id {
            row.delegated_by = None;
            row.delegation_root = None;
        }
    }
}

fn session_identity(h: &Harness, target: &SessionRef) -> SessionIdentity {
    let initial = h.native.client.initial_info();
    SessionIdentity {
        host_id: initial.host_id.clone(),
        host_incarnation: initial.host_incarnation.clone(),
        agent_id: target.agent_id.clone(),
        session_id: target.session_id.clone(),
    }
}

async fn create_memory_session(h: &Harness) -> SessionRef {
    let initial = h.native.client.initial_info();
    let agent_id = h.native.target.agent_id.clone();
    let receipt = real_bounded(h.native.client.create_session(
        SessionCreate {
            operation_id: tasks::operation_id().unwrap(),
            target: AgentRef {
                host_id: initial.host_id.clone(),
                agent_id: agent_id.clone(),
            },
            mode: Some(StorageMode::Memory),
            overrides: Some(SessionOverrides::default()),
            initial_message: None,
        },
        tasks::options(),
    ))
    .await
    .unwrap();
    SessionRef {
        agent_id,
        session_id: receipt.session_id.expect("memory session id"),
    }
}

async fn send_user(h: &Harness, target: &SessionRef, text: &str) {
    real_bounded(h.native.client.session(&target.session_id).send(
        BindingExpectation::Current {},
        MessageInput {
            message_id: MessageId::new().unwrap(),
            mode: MessageMode::FollowUp,
            text: text.into(),
            in_reply_to: None,
        },
        tasks::options(),
    ))
    .await
    .unwrap();
}

async fn finish_parent_and_children(mut h: Harness, parent: ModelCall) {
    parent.text("All done");
    parent.finish();
    h.reply_until("Child done", |app| {
        let cur = app.resident.current().unwrap();
        let state = &cur.state.data;
        let queues_empty = state.next_step.is_empty()
            && state.next_turn.is_empty()
            && state.agent_next_step.is_empty()
            && state.agent_next_turn.is_empty();
        !cur.is_busy()
            && queues_empty
            && cur
                .transcript
                .tool_calls()
                .filter_map(|t| t.agent_card.as_ref())
                .all(|c| c.outcome().is_some())
    })
    .await;
    h.finish().await;
}

// ---------------------------------------------------------------------------
// Part A: Agent Card history generation state machine & reconnect (item 1.4)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn fresh_observer_stashes_baseline_until_history_returns() {
    let mut h = Harness::with_agent_tool().await;
    let root = h.submit_call("Run long child").await;
    let (parent, mut working, child) =
        launch_member(&mut h, root, "long-hist", "memory", false, "long task").await;
    for i in 0..26 {
        working.text(&format!("Round {i}"));
        working.tool(
            &format!("step-{i}"),
            json!({"action": "inspect", "target": "team"}),
        );
        working = h.next_call().await;
        assert!(working.tool_result().is_some());
    }
    let live_answer = "Active round 26 output";
    working.text(live_answer);
    h.until(|app| answer(app, "long-hist") == live_answer && !app.agent_cards.is_reading())
        .await;

    let association = card(&h.app, "long-hist").unwrap().association.clone();
    let key = observer_key(&h.app, &child);
    let turn_id = card(&h.app, "long-hist")
        .unwrap()
        .turn
        .as_ref()
        .unwrap()
        .0
        .turn_id
        .clone();

    // Fresh Observer attaches mid-run; hold Read::History after baseline lands.
    h.app.agent_cards = Default::default();
    h.app.register_delegation(&association);
    let mut baseline_seen = false;
    let held_history = real_bounded(async {
        let mut held = None;
        while !(baseline_seen && held.is_some()) {
            let msg = h.messages.recv().await.unwrap();
            match &msg {
                Msg::AgentCardRead(k, r)
                    if *k == key && matches!(r.as_ref(), Read::Baseline { .. }) =>
                {
                    baseline_seen = true;
                    h.app.on_msg(msg);
                }
                Msg::AgentCardRead(k, r)
                    if *k == key && matches!(r.as_ref(), Read::History { .. }) =>
                {
                    held = Some(msg);
                }
                _ => {
                    h.app.on_msg(msg);
                }
            }
        }
        held.unwrap()
    })
    .await;

    let obs = &h.app.agent_cards.observers[&key];
    assert_eq!(obs.history_epoch, 1);
    assert_eq!(obs.synced_epoch, 0);
    assert_eq!(obs.reading_epoch, Some(1));
    assert!(
        obs.pending_baseline
            .as_ref()
            .is_some_and(|(ep, pos)| *ep == 1 && !pos.is_empty()),
        "baseline positions must wait in pending_baseline"
    );
    assert!(obs.outputs.is_empty());
    assert!(
        !card(&h.app, "long-hist")
            .unwrap()
            .transcript
            .blocks()
            .iter()
            .any(|b| matches!(b, Block::Assistant { text, .. } if text.contains("Round 0")))
    );

    h.app.on_msg(held_history);
    h.until(|app| !app.agent_cards.is_reading()).await;

    let obs = &h.app.agent_cards.observers[&key];
    assert_eq!(obs.synced_epoch, 1);
    assert!(obs.pending_baseline.is_none());
    assert!(obs.model_floor.get(&turn_id).copied().unwrap_or(0) >= 26);
    assert!(h.app.agent_cards.buffered_outputs() <= 2);
    let rebuilt = card(&h.app, "long-hist").unwrap();
    assert!(rebuilt.transcript.len() <= PREVIEW_BLOCKS);
    assert_eq!(rebuilt.transcript.last_answer(), Some(live_answer));
    assert!(
        !rebuilt
            .transcript
            .blocks()
            .iter()
            .any(|b| matches!(b, Block::Assistant { text, .. } if text.contains("Round 0")))
    );

    working.finish();
    finish_parent_and_children(h, parent).await;
}

#[tokio::test]
async fn synced_card_reconnect_baseline_invalidates_epoch_and_stashes_positions() {
    let mut h = Harness::with_agent_tool().await;
    let root = h.submit_call("Reconnect baseline test").await;
    let (parent, mut working, child) =
        launch_member(&mut h, root, "reconn", "memory", false, "work").await;
    working.text("Round 0 answer");
    working.tool("t-0", json!({"action": "inspect", "target": "team"}));
    working = h.next_call().await;
    assert!(working.tool_result().is_some());

    let key = observer_key(&h.app, &child);
    h.until(|app| {
        app.agent_cards
            .observers
            .get(&key)
            .is_some_and(|obs| obs.synced_epoch > 0)
            && !app.agent_cards.is_reading()
            && app.agent_cards.buffered_outputs() == 0
    })
    .await;
    let old_synced = h.app.agent_cards.observers[&key].synced_epoch;
    let turn_id = card(&h.app, "reconn")
        .unwrap()
        .turn
        .as_ref()
        .unwrap()
        .0
        .turn_id
        .clone();

    let mut watcher = real_bounded(h.native.client.subscribe(
        SubscribeRequest {
            scope: SubscriptionScope::Host {
                host_id: h.native.client.initial_info().host_id.clone(),
            },
            categories: [EventCategory::Output].into(),
        },
        tasks::options(),
    ))
    .await
    .unwrap();

    // Advance rounds while disconnecting App reducer from live events.
    for i in 1..=2 {
        working.text(&format!("Round {i}"));
        working.tool(
            &format!("t-{i}"),
            json!({"action": "inspect", "target": "team"}),
        );
        working = real_bounded(h.native.calls.recv()).await.unwrap();
        assert!(working.tool_result().is_some());
    }
    let live_answer = "Round 3 live";
    working.text(live_answer);
    wait_model_output(&mut watcher, &child, live_answer).await;
    drop(watcher);

    let baseline = host_baseline(&h, [EventCategory::State, EventCategory::Output]).await;
    assert!(baseline.output_positions.len() >= 4);
    while h.messages.try_recv().is_ok() {}

    h.app.on_msg(Msg::HostBaseline(baseline));
    let obs = &h.app.agent_cards.observers[&key];
    let target_epoch = obs.history_epoch;
    assert!(target_epoch > old_synced);
    assert_eq!(obs.synced_epoch, old_synced);
    assert_eq!(obs.reading_epoch, Some(target_epoch));
    assert!(
        obs.pending_baseline
            .as_ref()
            .is_some_and(|(ep, pos)| *ep == target_epoch && !pos.is_empty())
    );
    assert_eq!(h.app.agent_cards.buffered_outputs(), 0);
    assert!(
        !card(&h.app, "reconn")
            .unwrap()
            .transcript
            .blocks()
            .iter()
            .any(|b| matches!(
                b,
                Block::Assistant { text, streaming: true, .. }
                    if text.contains("Round 1") || text.contains("Round 2")
            ))
    );

    // Only apply AgentCardRead messages so dropped pre-baseline events stay dropped.
    real_bounded(async {
        while h.app.agent_cards.observers[&key].synced_epoch < target_epoch
            || h.app.agent_cards.is_reading()
        {
            let msg = h.messages.recv().await.unwrap();
            if matches!(msg, Msg::AgentCardRead(..)) {
                h.app.on_msg(msg);
            }
        }
    })
    .await;

    let obs = &h.app.agent_cards.observers[&key];
    assert_eq!(obs.synced_epoch, target_epoch);
    assert!(obs.pending_baseline.is_none());
    assert!(obs.model_floor.get(&turn_id).copied().unwrap_or(0) >= 3);
    assert!(h.app.agent_cards.buffered_outputs() <= 2);
    let updated = card(&h.app, "reconn").unwrap();
    assert_eq!(updated.transcript.last_answer(), Some(live_answer));
    assert!(updated.transcript.blocks().iter().all(|b| !matches!(
        b,
        Block::Assistant { text, streaming: true, .. }
            if text.contains("Round 0") || text.contains("Round 1") || text.contains("Round 2")
    )));

    working.finish();
    finish_parent_and_children(h, parent).await;
}

#[tokio::test]
async fn in_flight_history_read_with_same_through_triggers_terminal_followup_read() {
    let mut h = Harness::with_agent_tool().await;
    let root = h.submit_call("Same endpoint terminal test").await;
    let (parent, working, child) =
        launch_member(&mut h, root, "same-end", "memory", false, "work").await;

    let mut watcher = real_bounded(h.native.client.subscribe(
        SubscribeRequest {
            scope: SubscriptionScope::Host {
                host_id: h.native.client.initial_info().host_id.clone(),
            },
            categories: [EventCategory::Output].into(),
        },
        tasks::options(),
    ))
    .await
    .unwrap();

    // Hold the first Read::History { epoch: 1, through: turn_a }.
    let (key, held_first, turn_a) = real_bounded(async {
        loop {
            let msg = h.messages.recv().await.unwrap();
            if let Msg::AgentCardRead(k, r) = &msg
                && k.child == child
                && let Read::History { epoch, through, .. } = r.as_ref()
            {
                assert_eq!(*epoch, 1);
                let key = k.clone();
                let through = through.clone();
                return (key, msg, through);
            }
            h.app.on_msg(msg);
        }
    })
    .await;

    assert_eq!(h.app.agent_cards.observers[&key].history_epoch, 1);
    assert_eq!(h.app.agent_cards.observers[&key].reading_epoch, Some(1));
    assert_eq!(h.app.agent_cards.observers[&key].synced_epoch, 0);

    // Emit partial text and fail the same Turn while epoch 1 is still in flight.
    working.text("Partial before fail");
    wait_model_output(&mut watcher, &child, "Partial before fail").await;
    drop(watcher);
    working.fail("Simulated failure");

    real_bounded(async {
        while !h.app.agent_cards.observers[&key]
            .finished_turns
            .contains(&turn_a)
        {
            let msg = h.messages.recv().await.unwrap();
            assert!(
                !matches!(&msg, Msg::AgentCardRead(k, r)
                    if *k == key
                        && matches!(r.as_ref(), Read::History { epoch, .. } if *epoch >= 2)),
                "must not spawn epoch >= 2 while epoch 1 is in flight"
            );
            h.app.on_msg(msg);
        }
    })
    .await;

    let queued_epoch = h.app.agent_cards.observers[&key].history_epoch;
    assert!(queued_epoch >= 2);
    assert_eq!(
        card(&h.app, "same-end").unwrap().history_end(),
        Some(&turn_a)
    );
    assert_eq!(h.app.agent_cards.observers[&key].reading_epoch, Some(1));
    assert_eq!(h.app.agent_cards.observers[&key].synced_epoch, 0);

    // Returning stale epoch 1 must not advance synced_epoch or bump history_epoch.
    h.app.on_msg(held_first);
    let obs = &h.app.agent_cards.observers[&key];
    assert_eq!(obs.synced_epoch, 0);
    assert_eq!(obs.history_epoch, queued_epoch);
    assert_eq!(obs.reading_epoch, Some(queued_epoch));

    let followup = real_bounded(async {
        loop {
            let msg = h.messages.recv().await.unwrap();
            if let Msg::AgentCardRead(k, r) = &msg
                && *k == key
                && let Read::History { epoch, through, .. } = r.as_ref()
            {
                assert_eq!(*epoch, queued_epoch);
                assert_eq!(*through, turn_a);
                return msg;
            }
            h.app.on_msg(msg);
        }
    })
    .await;
    h.app.on_msg(followup);
    h.until(|app| !app.agent_cards.is_reading()).await;

    let obs = &h.app.agent_cards.observers[&key];
    assert!(obs.synced_epoch >= queued_epoch);
    assert_eq!(obs.synced_epoch, obs.history_epoch);
    assert_eq!(obs.reading_epoch, None);
    let final_card = card(&h.app, "same-end").unwrap();
    assert_eq!(
        final_card.turn.as_ref().map(|(_, t)| (t.state, t.outcome)),
        Some((TurnState::Finished, Some(TurnOutcome::Failed)))
    );
    assert!(final_card.transcript.blocks().iter().any(|b| matches!(
        b,
        Block::Assistant { text, streaming: false, partial: true, .. }
            if text.contains("Partial before fail")
    )));

    finish_parent_and_children(h, parent).await;
}

// ---------------------------------------------------------------------------
// Part B: Delegated catalog convergence & Sessions/Tasks mutual exclusion
// ---------------------------------------------------------------------------

#[tokio::test]
async fn memory_persistent_and_nested_children_hide_from_sessions() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = Harness::with_persistent_agent_tool(dir.path()).await;
    let root = h.native.target.clone();

    // Seed one turn on root so we can fork a regular session from it.
    let seed = h.submit_call("seed").await;
    seed.text("seeded");
    seed.finish();
    h.until(|app| {
        let cur = app.resident.current().unwrap();
        !cur.is_busy()
            && cur.transcript.last_answer() == Some("seeded")
            && cur
                .transcript
                .blocks()
                .iter()
                .any(|block| matches!(block, Block::TurnEnd { .. }))
    })
    .await;

    h.app.on_action(Action::OpenTree(TreeMode::Fork));
    h.until(|app| matches!(&app.overlay, Overlay::Tree(t) if !t.loading))
        .await;
    h.press(KeyCode::Enter);
    h.until(|app| app.overlay.is_none() && app.resident.current().unwrap().address() != root)
        .await;
    let fork_child = h.app.resident.current().unwrap().address();
    let normal_memory = create_memory_session(&h).await;

    // One baseline refresh before any delegation so both normal sessions exist.
    h.app.refresh_catalogs();
    h.until(|app| {
        !app.catalog.loading
            && app.session_summary(&normal_memory).is_some()
            && app.session_summary(&fork_child).is_some()
    })
    .await;

    h.open(&root).await;
    h.app.open_sessions_sidebar();
    assert!(h.app.sessions_sidebar().unwrap().rows.contains(&root));
    assert!(
        h.app
            .sessions_sidebar()
            .unwrap()
            .rows
            .contains(&normal_memory)
    );
    assert!(h.app.sessions_sidebar().unwrap().rows.contains(&fork_child));

    // Dispatch memory L1, persistent L1, and L2 nested children with NO manual refresh_catalogs().
    send_user(&h, &root, "Coordinate children").await;
    let root_call = h.next_call().await;
    let (root_call, mem_call, mem_child) =
        launch_member(&mut h, root_call, "mem-child", "memory", true, "mem task").await;
    let (root_call, pers_call, pers_child) = launch_member(
        &mut h,
        root_call,
        "pers-child",
        "persistent",
        false,
        "pers task",
    )
    .await;
    let (mem_call, l2_call, l2_child) =
        launch_member(&mut h, mem_call, "grand-child", "memory", false, "l2 task").await;

    h.until(|app| {
        let tasks = async_tasks_for(app, &root);
        [&mem_child, &pers_child, &l2_child].iter().all(|c| {
            app.session_summary(c)
                .is_some_and(|s| s.delegated_by.is_some())
                && tasks
                    .iter()
                    .any(|t| t.session_id() == c.session_id.as_str())
        })
    })
    .await;

    assert_eq!(
        h.app
            .session_summary(&l2_child)
            .unwrap()
            .delegation_root
            .as_ref(),
        Some(&root)
    );
    let sb = h.app.sessions_sidebar().unwrap();
    let rows = h.app.picker_session_rows(&sb.rows);
    let counts = h
        .app
        .count_picker_sessions(&rows, Timestamp::now().unix_milliseconds());
    let shown = matching_sessions(rows.iter().copied(), "");
    assert_eq!(counts.total, rows.len());
    assert_eq!(shown.len(), counts.total);
    for visible in [&root, &normal_memory, &fork_child] {
        assert!(sb.rows.contains(visible), "expected visible {visible:?}");
        assert!(shown.iter().any(|s| session_target(s) == *visible));
    }
    for hidden in [&mem_child, &pers_child, &l2_child] {
        assert!(!sb.rows.contains(hidden), "must hide delegated {hidden:?}");
        assert!(shown.iter().all(|s| session_target(s) != *hidden));
        assert!(
            matching_sessions(
                h.app.sessions(),
                short_session_id(hidden.session_id.as_str())
            )
            .is_empty()
        );
    }
    let task_items = async_tasks(&h.app);
    for name in ["mem-child", "pers-child", "grand-child"] {
        assert!(
            task_items.iter().any(|t| t.task_name() == Some(name)),
            "missing task {name}"
        );
    }

    l2_call.text("l2 ok");
    l2_call.finish();
    mem_call.text("mem ok");
    mem_call.finish();
    pers_call.text("pers ok");
    pers_call.finish();
    finish_parent_and_children(h, root_call).await;
}

#[tokio::test]
async fn stale_catalogs_never_flash_back_and_failed_due_keeps_pending_updates() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = Harness::with_persistent_agent_tool(dir.path()).await;
    let root = h.native.target.clone();
    h.app.open_sessions_sidebar();

    let parent = h.submit_call("Stale catalog test").await;
    let (parent, working, child) =
        launch_member(&mut h, parent, "stale-cat", "persistent", false, "work").await;

    // Wait until a real catalog payload contains the child.
    h.until(|app| app.session_summary(&child).is_some()).await;
    h.app.refresh_catalogs();
    let real_ready = recv_catalogs_ok(&mut h).await;
    let now_ms = Timestamp::now().unix_milliseconds();
    let older = Timestamp::from_unix_milliseconds(1).unwrap();
    let t1_at = Timestamp::from_unix_milliseconds(now_ms + 60_000).unwrap();
    let t2_at = Timestamp::from_unix_milliseconds(now_ms + 120_000).unwrap();
    let due_at = Timestamp::from_unix_milliseconds(now_ms + 180_000).unwrap();

    // T1: active delegation races with a stale catalog lacking delegated_by and with older time.
    assert!(h.app.catalog.loading);
    h.app
        .observe_delegation_origin(&child, Some(&root), Some(&root), false);
    h.app
        .catalog
        .note_activity(session_identity(&h, &child), t1_at);
    let stale_t1 = clone_stale_ready(&real_ready, &child, older);
    h.app.on_msg(Msg::Catalogs(Ok(stale_t1)));

    let summary = h.app.session_summary(&child).unwrap();
    assert_eq!(summary.delegated_by.as_ref(), Some(&root));
    assert!(summary.last_activity_at >= t1_at);
    assert!(!h.app.sessions_sidebar().unwrap().rows.contains(&child));
    assert!(
        matching_sessions(h.app.sessions(), "")
            .iter()
            .all(|s| s.id != child.session_id)
    );

    // T2: settle child (delegation == None), then replay stale catalog.
    working.text("done");
    working.finish();
    h.until(|app| {
        card(app, "stale-cat").is_some_and(|c| {
            c.outcome() == Some(TurnOutcome::Completed)
                && c.state
                    .as_ref()
                    .is_some_and(|s| s.data.delegation.is_none())
        })
    })
    .await;

    h.app.refresh_catalogs();
    assert!(h.app.catalog.loading);
    h.app
        .observe_delegation_origin(&child, Some(&root), Some(&root), false);
    h.app
        .catalog
        .note_activity(session_identity(&h, &child), t2_at);
    let stale_t2 = clone_stale_ready(&real_ready, &child, older);
    h.app.on_msg(Msg::Catalogs(Ok(stale_t2)));

    let summary = h.app.session_summary(&child).unwrap();
    assert_eq!(summary.delegated_by.as_ref(), Some(&root));
    assert!(summary.last_activity_at >= t2_at);
    assert!(!h.app.sessions_sidebar().unwrap().rows.contains(&child));
    assert!(
        matching_sessions(h.app.sessions(), "")
            .iter()
            .all(|s| s.id != child.session_id)
    );

    // Failed read while due == true must keep pending_updates, show error, and replay on retry.
    h.until(|app| !app.catalog.loading).await;
    h.app.refresh_catalogs();
    assert!(h.app.catalog.loading);
    h.app
        .observe_delegation_origin(&child, Some(&root), Some(&root), false);
    h.app
        .catalog
        .note_activity(session_identity(&h, &child), due_at);
    h.app.catalog.due = true;
    h.app
        .on_msg(Msg::Catalogs(Err("transient catalog read failure".into())));

    assert!(
        h.notices()
            .iter()
            .any(|n| n.contains("transient catalog read failure"))
    );
    assert!(!h.app.catalog.pending_updates.is_empty());
    assert!(h.app.catalog.loading);
    assert!(!h.app.catalog.due);

    h.until(|app| !app.catalog.loading).await;
    assert!(h.app.catalog.pending_updates.is_empty());
    let summary = h.app.session_summary(&child).unwrap();
    assert_eq!(summary.delegated_by.as_ref(), Some(&root));
    assert!(summary.last_activity_at >= due_at);

    finish_parent_and_children(h, parent).await;
}

#[tokio::test]
async fn interleaved_delegation_entry_orders_preserve_origin_without_redundant_refresh() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = Harness::with_persistent_agent_tool(dir.path()).await;
    let root = h.native.target.clone();
    let root_epoch = h.app.resident.current().unwrap().epoch;
    h.app.open_sessions_sidebar();

    let mut watcher = real_bounded(
        h.native.client.subscribe(
            SubscribeRequest {
                scope: SubscriptionScope::Host {
                    host_id: h.native.client.initial_info().host_id.clone(),
                },
                categories: [
                    EventCategory::State,
                    EventCategory::Output,
                    EventCategory::Completion,
                    EventCategory::Message,
                ]
                .into(),
            },
            tasks::options(),
        ),
    )
    .await
    .unwrap();

    let parent = h.submit_call("Interleaved origins").await;
    let (parent, working, child) =
        launch_member(&mut h, parent, "interleave", "persistent", false, "work").await;

    let mut session_event: Option<ObservationEvent> = None;
    let mut delegation_event: Option<ObservationEvent> = None;
    let mut association: Option<DelegationAssociation> = None;
    real_bounded(async {
        while session_event.is_none() || association.is_none() {
            let Some(ObservationNotification::Event(push)) = watcher.recv().await.unwrap() else {
                continue;
            };
            match &push.event {
                ObservationEvent::State(StateEvent::Session { source, data })
                    if source.agent_id == child.agent_id
                        && source.session_id == child.session_id
                        && data.delegation.is_some() =>
                {
                    association = data.delegation.as_deref().cloned();
                    session_event = Some(push.event);
                }
                ObservationEvent::Activity(
                    ActivityEvent::MessageBound { data, .. }
                    | ActivityEvent::MessageAccepted { data, .. },
                ) if data.delegations.iter().any(|d| d.child == child) => {
                    delegation_event = Some(push.event);
                }
                _ => {}
            }
        }
    })
    .await;
    let state_baseline = host_baseline(&h, [EventCategory::State]).await;
    let toolcall_event = state_baseline
        .initial_states
        .into_iter()
        .find(|state| {
            matches!(
                state,
                StateEvent::Toolcall { data, .. }
                    if data.delegations.iter().any(|d| d.child == child)
            )
        })
        .map(ObservationEvent::State);

    working.text("done");
    working.finish();
    let mut settled_session_event: Option<ObservationEvent> = None;
    real_bounded(async {
        while settled_session_event.is_none() || delegation_event.is_none() {
            let Some(ObservationNotification::Event(push)) = watcher.recv().await.unwrap() else {
                continue;
            };
            match &push.event {
                ObservationEvent::State(StateEvent::Session { source, data })
                    if source.agent_id == child.agent_id
                        && source.session_id == child.session_id
                        && data.delegation.is_none()
                        && data.active_turn_id.is_none() =>
                {
                    settled_session_event = Some(push.event);
                }
                ObservationEvent::Activity(
                    ActivityEvent::MessageBound { data, .. }
                    | ActivityEvent::MessageAccepted { data, .. },
                ) if data.delegations.iter().any(|d| d.child == child) => {
                    delegation_event = Some(push.event);
                }
                _ => {}
            }
        }
    })
    .await;
    drop(watcher);

    let association = association.unwrap();
    let session_event = session_event.unwrap();
    let settled_session_event = settled_session_event.unwrap();
    let delegation_event = delegation_event.unwrap();
    let toolcall_event = toolcall_event.unwrap();
    h.until(|app| app.session_summary(&child).is_some() && !app.catalog.loading)
        .await;

    // (a) MessageBound/MessageAccepted & Toolcall before Session snapshot.
    clear_catalog_origin(&mut h.app, &child);
    h.app.agent_cards = Default::default();
    h.app.host_observed(delegation_event);
    assert_eq!(
        h.app.session_summary(&child).unwrap().delegated_by.as_ref(),
        Some(&root)
    );
    clear_catalog_origin(&mut h.app, &child);
    h.app
        .resident
        .get_mut(root_epoch)
        .unwrap()
        .tool_revisions
        .clear();
    h.app.on_session_event(root_epoch, toolcall_event);
    assert_eq!(
        h.app.session_summary(&child).unwrap().delegated_by.as_ref(),
        Some(&root)
    );

    // (b) Resident subscription arrives before Host global subscription.
    h.open(&child).await;
    let child_epoch = h.app.resident.find(&child).unwrap().epoch;
    let child_ctrl = h
        .app
        .resident
        .get(child_epoch)
        .unwrap()
        .state
        .data
        .controller_revision;
    let session_event = match session_event {
        ObservationEvent::State(StateEvent::Session { source, mut data }) => {
            data.controller_revision = child_ctrl.saturating_add(1);
            ObservationEvent::State(StateEvent::Session { source, data })
        }
        other => other,
    };
    clear_catalog_origin(&mut h.app, &child);
    h.app
        .resident
        .get_mut(child_epoch)
        .unwrap()
        .info
        .delegated_by = None;
    h.app
        .resident
        .get_mut(child_epoch)
        .unwrap()
        .info
        .delegation_root = None;
    h.app.on_session_event(child_epoch, session_event);
    assert_eq!(
        h.app
            .resident
            .get(child_epoch)
            .unwrap()
            .info
            .delegated_by
            .as_ref(),
        Some(&root)
    );
    assert_eq!(
        h.app.session_summary(&child).unwrap().delegated_by.as_ref(),
        Some(&root)
    );

    // Finish parent so both `root` and `child` are idle and eligible for eviction.
    h.open(&root).await;
    parent.text("All done");
    parent.finish();
    h.reply_until("Child done", |app| {
        let cur = app.resident.current().unwrap();
        let state = &cur.state.data;
        let queues_empty = state.next_step.is_empty()
            && state.next_turn.is_empty()
            && state.agent_next_step.is_empty()
            && state.agent_next_turn.is_empty();
        !cur.is_busy() && queues_empty
    })
    .await;

    // (c) Parent and root are non-resident when association arrives.
    let other = h.another_session().await;
    h.open(&other).await;
    h.app.evict_idle_sessions(&[&other], 1);
    assert!(h.app.resident.find(&root).is_none());
    assert!(h.app.resident.find(&child).is_none());
    clear_catalog_origin(&mut h.app, &child);
    h.app.agent_cards = Default::default();
    h.app.register_delegation(&association);
    assert_eq!(
        h.app.session_summary(&child).unwrap().delegated_by.as_ref(),
        Some(&root)
    );
    assert!(h.app.agent_cards.observers.is_empty());

    // (d) Duplicate observation does not queue refresh; settled state keeps origin.
    h.until(|app| !app.catalog.loading).await;
    h.app.catalog.loading = true;
    h.app.catalog.due = false;
    h.app.register_delegation(&association);
    assert!(!h.app.catalog.due);
    h.app.host_observed(settled_session_event);
    assert_eq!(
        h.app.session_summary(&child).unwrap().delegated_by.as_ref(),
        Some(&root)
    );
    h.app.catalog.loading = false;

    h.finish().await;
}

#[tokio::test]
async fn stale_opened_after_settle_backfills_origin_rejects_stale_info_and_keeps_cleared_title() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = Harness::with_persistent_agent_tool(dir.path()).await;
    let root = h.native.target.clone();
    let parent = h.submit_call("Stale Opened test").await;
    let (parent, working, child) =
        launch_member(&mut h, parent, "named-child", "persistent", false, "work").await;

    h.until(|app| {
        app.session_summary(&child)
            .is_some_and(|s| s.delegated_by.as_ref() == Some(&root))
            && card(app, "named-child").is_some()
    })
    .await;
    let assoc = card(&h.app, "named-child").unwrap().association.clone();
    assert_eq!(assoc.name.as_deref(), Some("named-child"));

    let mut stale_opened = real_bounded(tasks::open(
        h.native.client.clone(),
        child.clone(),
        LaunchSettings::default(),
        None,
    ))
    .await
    .unwrap();
    stale_opened.info.delegated_by = None;
    stale_opened.info.delegation_root = None;
    stale_opened.state.data.delegation = None;

    working.text("done");
    working.finish();
    h.until(|app| {
        card(app, "named-child").is_some_and(|c| {
            c.outcome() == Some(TurnOutcome::Completed)
                && c.state
                    .as_ref()
                    .is_some_and(|s| s.data.delegation.is_none())
        })
    })
    .await;

    // From root, Usage discovers the delegated subagent target.
    h.app.open_usage(UsageTab::Session);
    let (targets, _) = h.app.selected_usage_target();
    assert!(
        targets.iter().any(|t| {
            matches!(t, UsageSessionTarget::Subagent { target, .. } if target == &child)
        })
    );
    h.app.overlay = Overlay::None;

    // Install stale Opened without reducing follow-up SessionOp::Info yet.
    let child_epoch = h.app.install_opened(*stale_opened, true);
    let session = h.app.resident.get(child_epoch).unwrap();
    assert_eq!(session.info.delegated_by.as_ref(), Some(&root));
    assert_eq!(h.app.resolve_tasks_root().as_ref(), Some(&root));

    let binding_revision = session.binding_revision();
    for (label, expected) in [
        ("pause", "Child session paused"),
        ("resume", "Child session resumed"),
    ] {
        h.app.on_msg(Msg::Session(
            child_epoch,
            Box::new(SessionOp::Mutation {
                binding_revision,
                label: label.into(),
                result: Ok(()),
            }),
        ));
        assert_eq!(
            h.app.feedback.flash.as_ref().map(|(text, _)| text.as_str()),
            Some(expected)
        );
    }

    // Late same-config_revision SessionOp::Info with delegated_by: None must not roll back.
    let session = h.app.resident.get(child_epoch).unwrap();
    let mut stale_info = session.info.clone();
    stale_info.delegated_by = None;
    stale_info.delegation_root = None;
    let info_gen = session.info_generation;
    let controller = session.state.data.controller_revision;
    h.app.on_msg(Msg::Session(
        child_epoch,
        Box::new(SessionOp::Info(info_gen, controller, Ok(stale_info))),
    ));
    assert_eq!(
        h.app
            .resident
            .get(child_epoch)
            .unwrap()
            .info
            .delegated_by
            .as_ref(),
        Some(&root)
    );

    // Explicitly clear child title, then inject delegation.name; title must remain None.
    let child_client = h.native.client.session(&child.session_id);
    let current_info = real_bounded(child_client.info(tasks::options()))
        .await
        .unwrap();
    real_bounded(tasks::update(
        &child_client,
        BindingExpectation::Current {},
        current_info.config_revision,
        SessionUpdateChanges {
            title: NullablePatch::Clear,
            ..Default::default()
        },
    ))
    .await
    .unwrap();
    h.app.refresh_session_info_for(child_epoch);
    h.app.refresh_catalogs();
    h.until(|app| {
        app.resident
            .get(child_epoch)
            .is_some_and(|s| s.info.title.is_none())
            && app
                .session_summary(&child)
                .is_some_and(|s| s.title.is_none())
            && !app.catalog.loading
    })
    .await;

    let mut data = h.app.resident.get(child_epoch).unwrap().state.data.clone();
    data.controller_revision = data.controller_revision.saturating_add(1);
    data.delegation = Some(Box::new(assoc));
    h.app.on_session_event(
        child_epoch,
        ObservationEvent::State(StateEvent::Session {
            source: session_identity(&h, &child),
            data: Box::new(data),
        }),
    );
    assert!(
        h.app
            .resident
            .get(child_epoch)
            .unwrap()
            .info
            .title
            .is_none()
    );
    assert!(h.app.session_summary(&child).unwrap().title.is_none());

    h.open(&root).await;
    finish_parent_and_children(h, parent).await;
}

#[tokio::test]
async fn selected_row_delegation_protects_sidebar_and_delete_rebind_clear_pending() {
    let mut h = Harness::with_agent_tool().await;
    let root = h.native.target.clone();
    let target_row = h.another_session().await;
    let neighbor_b = h.another_session().await;
    let to_delete = h.another_session().await;

    h.app.refresh_catalogs();
    h.until(|app| {
        !app.catalog.loading
            && app.session_summary(&target_row).is_some()
            && app.session_summary(&neighbor_b).is_some()
            && app.session_summary(&to_delete).is_some()
    })
    .await;

    h.open(&target_row).await;
    h.app.composer.set_text("Active composer draft");
    h.app.open_sessions_sidebar();
    let order_without_target: Vec<_> = h
        .app
        .sessions_sidebar()
        .unwrap()
        .rows
        .iter()
        .filter(|r| *r != &target_row)
        .cloned()
        .collect();
    let fg_before = h.app.resident.current().unwrap().address();
    assert_eq!(fg_before, target_row);

    h.app.start_rename();
    for ch in "Temp rename".chars() {
        h.app
            .on_rename_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    assert!(h.app.sessions_sidebar().unwrap().renaming.is_some());

    // Becoming delegated removes the row, cancels rename, preserves order and draft, no jump.
    h.app
        .observe_delegation_origin(&target_row, Some(&root), Some(&root), false);
    let sb = h.app.sessions_sidebar().unwrap();
    assert!(!sb.rows.contains(&target_row));
    assert_eq!(sb.rows, order_without_target);
    assert!(sb.renaming.is_none());
    assert_eq!(h.app.resident.current().unwrap().address(), fg_before);
    assert!(
        h.app
            .on_rename_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            .is_none()
    );
    assert_eq!(h.app.composer.text(), "Active composer draft");

    // Rebind clears old pending_updates and rejects stale binding revisions.
    let old_rev = h.app.session_summary(&neighbor_b).unwrap().binding_revision;
    let other_agent = AgentId::new().unwrap();
    let mut stale_summary = h.app.session_summary(&neighbor_b).unwrap().clone();
    stale_summary.binding_revision = old_rev;
    h.app.catalog.loading = true;
    h.app
        .catalog
        .note_delegation(&neighbor_b, Some(&root), Some(&root));
    assert!(h.app.catalog.pending_updates.contains_key(&neighbor_b));

    let mut rebind_data = real_bounded(
        h.native
            .client
            .session(&neighbor_b.session_id)
            .state(tasks::options()),
    )
    .await
    .unwrap()
    .data;
    rebind_data.binding_revision = old_rev + 1;
    let initial = h.native.client.initial_info();
    h.app.on_host_state(StateEvent::Session {
        source: SessionIdentity {
            host_id: initial.host_id.clone(),
            host_incarnation: initial.host_incarnation.clone(),
            agent_id: other_agent.clone(),
            session_id: neighbor_b.session_id.clone(),
        },
        data: Box::new(rebind_data),
    });
    assert!(!h.app.catalog.pending_updates.contains_key(&neighbor_b));
    h.app
        .on_host_state(StateEvent::Membership(SessionMembershipChanged {
            host_id: initial.host_id.clone(),
            host_incarnation: initial.host_incarnation.clone(),
            session_id: neighbor_b.session_id.clone(),
            agent_id: neighbor_b.agent_id.clone(),
            binding_revision: old_rev + 1,
            change: SessionMembershipChangeKind::Left {
                to_agent_id: other_agent,
            },
        }));
    let mut stale_agent = h
        .app
        .catalog
        .agents
        .iter()
        .find(|agent| agent.id == neighbor_b.agent_id)
        .cloned()
        .expect("agent for neighbor_b");
    stale_agent.sessions = vec![stale_summary];
    h.app.install_catalog_bindings(vec![stale_agent]);
    assert!(h.app.session_summary(&neighbor_b).is_none());
    h.app.catalog.loading = false;

    // Delete removes session from catalog and sidebar without lingering pending_updates.
    h.app.catalog.loading = true;
    h.app
        .catalog
        .note_delegation(&to_delete, Some(&root), Some(&root));
    h.app.catalog.loading = false;
    real_bounded(h.native.client.session(&to_delete.session_id).delete(
        BindingExpectation::Current {},
        tasks::operation_id().unwrap(),
        true,
        tasks::options(),
    ))
    .await
    .unwrap();
    h.until(|app| {
        app.session_summary(&to_delete).is_none()
            && !app.sessions_sidebar().unwrap().rows.contains(&to_delete)
            && !app.catalog.loading
    })
    .await;
    assert!(!h.app.catalog.pending_updates.contains_key(&to_delete));

    h.open(&root).await;
    h.finish().await;
}

// ---------------------------------------------------------------------------
// Part C: rev-0266-final regression tests (High 2, Medium 1-4, Low 1-2)
// ---------------------------------------------------------------------------

fn synthetic_tool_events(
    turn: &TurnIdentity,
    id: &str,
    pos: u64,
    prefix: &str,
    final_end: u64,
) -> (
    ToolCallIdentity,
    ToolCallRef,
    OutputSource,
    ObservationEvent,
    ObservationEvent,
    ObservationEvent,
) {
    let source = ToolCallIdentity {
        turn: turn.clone(),
        tool_call_id: id.parse().unwrap(),
    };
    let tool_ref = ToolCallRef {
        turn_id: turn.turn_id.clone(),
        tool_call_id: source.tool_call_id.clone(),
    };
    let output_source = OutputSource::Toolcall {
        source: source.clone(),
    };
    let started = ObservationEvent::Activity(ActivityEvent::ToolStarted {
        source: source.clone(),
        data: ToolInvocationData {
            name: "bash".into(),
            arguments: json!({}),
        },
    });
    let delta = ObservationEvent::Activity(ActivityEvent::ToolOutput {
        source: source.clone(),
        data: OutputDelta {
            channel: "stdout".into(),
            start: 0,
            end: prefix.len() as u64,
            text: prefix.into(),
        },
    });
    let finished = ObservationEvent::Activity(ActivityEvent::ToolFinished {
        source: source.clone(),
        data: Box::new(ToolFinishedData {
            history_position: pos,
            recorded_at: Timestamp::now(),
            result: ToolResultData {
                outcome: ToolResultOutcome::Success,
                output: ToolOutput::new("ok").unwrap(),
            },
            output_positions: vec![ChannelPosition {
                channel: "stdout".into(),
                end: final_end,
            }],
        }),
    });
    (source, tool_ref, output_source, started, delta, finished)
}

fn tool_output_read(
    observer_id: u64,
    source: &ToolCallIdentity,
    start: u64,
    end: u64,
    text: &str,
) -> Read {
    Read::Output {
        observer_id,
        source: OutputSource::Toolcall {
            source: source.clone(),
        },
        channel: "stdout".into(),
        result: Box::new(Ok(OutputRead::Tool(ToolTextSnapshot {
            source: source.clone(),
            data: TextRangeData {
                channel: "stdout".into(),
                start,
                end,
                text: text.into(),
                has_more: false,
            },
        }))),
    }
}

#[tokio::test]
async fn reconnect_history_retires_stale_streaming_and_search_preserves_uncommitted_higher_ri() {
    let mut h = Harness::with_agent_tool().await;
    let root = h.submit_call("High 2 reconnect retire").await;
    let (parent, mut working, child) =
        launch_member(&mut h, root, "retire-ws", "memory", false, "long task").await;

    h.until(|app| app.agent_cards.observers.keys().any(|k| k.child == child))
        .await;
    let key = observer_key(&h.app, &child);
    h.until(|app| {
        app.agent_cards
            .observers
            .get(&key)
            .is_some_and(|obs| obs.synced_epoch >= 1)
            && card(app, "retire-ws").is_some_and(|c| c.turn.is_some())
            && !app.agent_cards.is_reading()
    })
    .await;
    let turn = card(&h.app, "retire-ws")
        .unwrap()
        .turn
        .as_ref()
        .unwrap()
        .0
        .clone();
    let turn_id = turn.turn_id.clone();
    let req0 = RequestKey::response(turn_id.clone(), 0);
    let stale_text = "stale-prefix-answer";
    h.app
        .host_observed(ObservationEvent::Activity(ActivityEvent::ModelOutput {
            source: ModelOutputIdentity {
                turn: turn.clone(),
                response_index: 0,
            },
            data: OutputDelta {
                channel: "text".into(),
                start: 0,
                end: stale_text.len() as u64,
                text: stale_text.into(),
            },
        }));
    h.app
        .host_observed(ObservationEvent::Activity(ActivityEvent::WebSearch {
            source: ModelOutputIdentity {
                turn: turn.clone(),
                response_index: 0,
            },
            data: WebSearchEventData {
                id: "ws-stale".into(),
                phase: WebSearchPhase::Searching,
                action: None,
                recorded_at: Timestamp::now(),
            },
        }));
    let ws_key = WebSearchKey {
        request: req0.clone(),
        id: "ws-stale".into(),
    };
    assert!(
        card(&h.app, "retire-ws")
            .unwrap()
            .transcript
            .blocks()
            .iter()
            .any(|b| {
                matches!(b, Block::Assistant { key: k, text, streaming: true, .. }
            if k == &req0 && text == stale_text)
            })
    );
    assert!(
        card(&h.app, "retire-ws")
            .unwrap()
            .transcript
            .blocks()
            .iter()
            .any(|b| { matches!(b, Block::WebSearch(step) if step.key == ws_key) })
    );

    let mut state_watcher = real_bounded(h.native.client.subscribe(
        SubscribeRequest {
            scope: SubscriptionScope::Host {
                host_id: h.native.client.initial_info().host_id.clone(),
            },
            categories: [EventCategory::Completion].into(),
        },
        tasks::options(),
    ))
    .await
    .unwrap();

    // Advance more than PREVIEW_BLOCKS (24) committed records without feeding App reducer.
    for i in 0..14 {
        working.text(&format!("Committed {i}"));
        working.tool(
            &format!("r-{i}"),
            json!({"action": "inspect", "target": "team"}),
        );
        working = real_bounded(h.native.calls.recv()).await.unwrap();
        assert!(working.tool_result().is_some());
    }
    let fresh_answer = "fresh-committed-answer";
    working.text(fresh_answer);
    working.tool("final-tool", json!({"action": "inspect", "target": "team"}));
    working = real_bounded(h.native.calls.recv()).await.unwrap();
    assert!(working.tool_result().is_some());

    while h.messages.try_recv().is_ok() {}
    let baseline = host_baseline(&h, [EventCategory::State, EventCategory::Output]).await;
    h.app.on_msg(Msg::HostBaseline(baseline));
    let target_epoch = h.app.agent_cards.observers[&key].history_epoch;
    let held_history = real_bounded(async {
        loop {
            let msg = h.messages.recv().await.unwrap();
            if let Msg::AgentCardRead(k, r) = &msg
                && *k == key
                && matches!(r.as_ref(), Read::History { epoch, .. } if *epoch == target_epoch)
            {
                return msg;
            }
        }
    })
    .await;

    // Inject an uncommitted higher response_index (ACP wave) before Read::History returns.
    let acp_text = "acp-uncommitted-wave";
    h.app
        .host_observed(ObservationEvent::Activity(ActivityEvent::ModelOutput {
            source: ModelOutputIdentity {
                turn: turn.clone(),
                response_index: 99,
            },
            data: OutputDelta {
                channel: "text".into(),
                start: 0,
                end: acp_text.len() as u64,
                text: acp_text.into(),
            },
        }));
    assert!(
        card(&h.app, "retire-ws")
            .unwrap()
            .transcript
            .blocks()
            .iter()
            .any(|b| {
                matches!(b, Block::Assistant { text, streaming: true, .. } if text == acp_text)
            })
    );

    h.app.on_msg(held_history);
    let obs = &h.app.agent_cards.observers[&key];
    assert!(obs.model_floor.get(&turn_id).copied().unwrap_or(0) >= 15);
    let rebuilt = card(&h.app, "retire-ws").unwrap();
    assert!(rebuilt.transcript.len() <= PREVIEW_BLOCKS);
    assert!(rebuilt.transcript.blocks().iter().all(|b| {
        !matches!(b, Block::Assistant { key: k, .. } if k == &req0)
            && !matches!(b, Block::Assistant { text, .. } if text.contains(stale_text))
            && !matches!(b, Block::WebSearch(step) if step.key == ws_key)
    }));
    assert!(rebuilt.transcript.blocks().iter().any(|b| {
        matches!(b, Block::Assistant { text, streaming: false, .. } if text == fresh_answer)
    }));
    assert!(rebuilt.transcript.blocks().iter().any(|b| {
        matches!(b, Block::Assistant { text, streaming: true, .. } if text == acp_text)
    }));

    // TurnFinished in history records finished_turns and settles lingering streaming wave.
    working.finish();
    real_bounded(async {
        while let Some(ObservationNotification::Event(push)) = state_watcher.recv().await.unwrap() {
            if let ObservationEvent::Activity(ActivityEvent::TurnFinished { source, .. }) =
                push.event
                && source.turn_id == turn_id
                && source.session.session_id == child.session_id
            {
                break;
            }
        }
    })
    .await;
    drop(state_watcher);

    let client = h.native.client.session(&child.session_id);
    let win = real_bounded(preview_history(&client, &key.task_message_id, &turn_id))
        .await
        .unwrap();
    assert!(
        win.items
            .iter()
            .any(|r| matches!(r.item, HistoryItemData::TurnFinished { .. }))
    );
    assert!(
        !h.app.agent_cards.observers[&key]
            .finished_turns
            .contains(&turn_id)
    );
    let (obs_id, next_epoch) = {
        let obs = h.app.agent_cards.observers.get_mut(&key).unwrap();
        obs.history_epoch += 1;
        obs.reading_epoch = Some(obs.history_epoch);
        (obs.id, obs.history_epoch)
    };
    h.app.agent_card_read(
        key.clone(),
        Read::History {
            observer_id: obs_id,
            epoch: next_epoch,
            through: turn_id.clone(),
            result: Ok(win),
        },
    );
    assert!(
        h.app.agent_cards.observers[&key]
            .finished_turns
            .contains(&turn_id)
    );
    assert!(
        card(&h.app, "retire-ws")
            .unwrap()
            .transcript
            .blocks()
            .iter()
            .any(|b| {
                matches!(b, Block::Assistant { text, streaming: false, .. } if text == acp_text)
            })
    );

    finish_parent_and_children(h, parent).await;
}

#[tokio::test]
async fn stale_observer_id_history_and_output_rejected_after_parent_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = Harness::with_persistent_agent_tool(dir.path()).await;
    let root = h.native.target.clone();
    let parent = h.submit_call("Medium 1 observer id").await;
    let (parent, working, child) =
        launch_member(&mut h, parent, "reopen-obs", "persistent", false, "work").await;

    // Hold Observer #1's Read::History { observer_id: id1, epoch: 1 }.
    let (key, id1, held_h1) = real_bounded(async {
        loop {
            let msg = h.messages.recv().await.unwrap();
            if let Msg::AgentCardRead(k, r) = &msg
                && k.child == child
                && let Read::History {
                    observer_id, epoch, ..
                } = r.as_ref()
            {
                assert_eq!(*epoch, 1);
                return (k.clone(), *observer_id, msg);
            }
            h.app.on_msg(msg);
        }
    })
    .await;
    assert_eq!(h.app.agent_cards.observers[&key].id, id1);

    let mut watcher = real_bounded(h.native.client.subscribe(
        SubscribeRequest {
            scope: SubscriptionScope::Host {
                host_id: h.native.client.initial_info().host_id.clone(),
            },
            categories: [EventCategory::Output].into(),
        },
        tasks::options(),
    ))
    .await
    .unwrap();
    let active_text = "active-obs-output";
    working.text(active_text);
    wait_model_output(&mut watcher, &child, active_text).await;
    drop(watcher);

    let turn = card(&h.app, "reopen-obs")
        .unwrap()
        .turn
        .as_ref()
        .unwrap()
        .0
        .clone();
    let (tool_src, _, tool_out, started, delta, finished) =
        synthetic_tool_events(&turn, "obs-tool", 50, "a", 3);

    // Settle parent turn so root becomes idle and can be evicted while child stays active.
    parent.text("parent done");
    parent.finish();
    h.until(|app| {
        let cur = app.resident.current().unwrap();
        !cur.is_busy()
            && cur.transcript.last_answer() == Some("parent done")
            && cur
                .transcript
                .blocks()
                .iter()
                .any(|block| matches!(block, Block::TurnEnd { .. }))
    })
    .await;
    let other = h.another_session().await;
    h.open(&other).await;
    h.app.evict_idle_sessions(&[&other], 1);
    assert!(h.app.resident.find(&root).is_none());
    assert!(h.app.agent_cards.observers.is_empty());

    h.app.open_session(root.clone());
    let mut baseline2_seen = false;
    let (id2, held_h2) = real_bounded(async {
        let mut held = None;
        while h.app.nav.loading_session
            || h.app.resident.current().is_none_or(|s| s.address() != root)
            || !baseline2_seen
            || held.is_none()
        {
            let msg = h.messages.recv().await.unwrap();
            match &msg {
                Msg::AgentCardRead(k, r)
                    if *k == key && matches!(r.as_ref(), Read::Baseline { .. }) =>
                {
                    baseline2_seen = true;
                    h.app.on_msg(msg);
                }
                Msg::AgentCardRead(k, r)
                    if *k == key && matches!(r.as_ref(), Read::History { .. }) =>
                {
                    let Read::History {
                        observer_id, epoch, ..
                    } = r.as_ref()
                    else {
                        unreachable!()
                    };
                    assert_eq!(*epoch, 1);
                    held = Some((*observer_id, msg));
                }
                _ => {
                    h.app.on_msg(msg);
                }
            }
        }
        held.unwrap()
    })
    .await;
    assert_ne!(id1, id2);
    let obs2 = &h.app.agent_cards.observers[&key];
    assert_eq!(obs2.history_epoch, 1);
    assert_eq!(obs2.reading_epoch, Some(1));
    assert_eq!(obs2.synced_epoch, 0);
    assert!(obs2.pending_baseline.is_some());

    // Seed a failed tool channel on Observer #2 so stale Read::Output must not clear it.
    h.app.host_observed(started);
    h.app.host_observed(delta);
    h.app.host_observed(finished);
    h.app.agent_card_read(
        key.clone(),
        Read::Output {
            observer_id: id2,
            source: tool_out.clone(),
            channel: "stdout".into(),
            result: Box::new(Err(CallError::Connection {
                message: "obs2-err".into(),
            })),
        },
    );
    assert!(
        card(&h.app, "reopen-obs")
            .unwrap()
            .observation_error
            .as_deref()
            .is_some_and(|e| e.contains("obs2-err"))
    );

    // Stale Observer #1 replies with matching epoch=1 must be completely rejected.
    h.app.on_msg(held_h1);
    h.app
        .agent_card_read(key.clone(), tool_output_read(id1, &tool_src, 1, 3, "bc"));
    let obs2 = &h.app.agent_cards.observers[&key];
    assert_eq!(obs2.reading_epoch, Some(1));
    assert_eq!(obs2.synced_epoch, 0);
    assert!(obs2.pending_baseline.is_some());
    assert!(
        card(&h.app, "reopen-obs")
            .unwrap()
            .observation_error
            .as_deref()
            .is_some_and(|e| e.contains("obs2-err"))
    );
    let ch = obs2
        .outputs
        .iter()
        .find(|o| o.matches(&tool_out, "stdout"))
        .unwrap();
    assert!(ch.failed && ch.rendered == 1);

    // Observer #2's own Read::History completes sync normally while keeping tool error.
    h.app.on_msg(held_h2);
    let obs2 = &h.app.agent_cards.observers[&key];
    assert_eq!(obs2.reading_epoch, None);
    assert_eq!(obs2.synced_epoch, 1);
    assert!(obs2.pending_baseline.is_none());
    assert!(
        card(&h.app, "reopen-obs")
            .unwrap()
            .observation_error
            .as_deref()
            .is_some_and(|e| e.contains("obs2-err"))
    );

    working.finish();
    h.reply_until("Child done", |app| {
        let cur = app.resident.current().unwrap();
        !cur.is_busy()
            && !app.agent_cards.is_reading()
            && cur
                .transcript
                .tool_calls()
                .filter_map(|t| t.agent_card.as_ref())
                .all(|c| c.outcome().is_some())
    })
    .await;
    h.finish().await;
}

#[tokio::test]
async fn agent_card_tool_tail_preserves_prefix_truncation_and_recovers_after_failure() {
    let mut h = Harness::with_agent_tool().await;
    let root = h.submit_call("Medium 2 tool tail").await;
    let (parent, mut working, child) =
        launch_member(&mut h, root, "tool-tail", "memory", false, "run tool").await;

    working.text("seeded");
    working.tool("seed-tool", json!({"action": "inspect", "target": "team"}));
    working = h.next_call().await;
    assert!(working.tool_result().is_some());

    let key = observer_key(&h.app, &child);
    h.until(|app| {
        app.agent_cards
            .observers
            .get(&key)
            .is_some_and(|obs| obs.synced_epoch >= 1)
            && card(app, "tool-tail").is_some_and(|c| c.turn.is_some())
            && !app.agent_cards.is_reading()
    })
    .await;
    let obs_id = h.app.agent_cards.observers[&key].id;
    let turn = card(&h.app, "tool-tail")
        .unwrap()
        .turn
        .as_ref()
        .unwrap()
        .0
        .clone();
    let turn_id = turn.turn_id.clone();

    // Sub-scenario A: prefix "abc" + ToolFinished(end=6) + tail [3..6) "def" => "abcdef".
    let (s1, k1, o1, st1, d1, f1) = synthetic_tool_events(&turn, "tail-a", 100, "abc", 6);
    h.app.host_observed(st1);
    h.app.host_observed(d1);
    assert_eq!(
        card(&h.app, "tool-tail")
            .unwrap()
            .transcript
            .find_tool(&k1)
            .unwrap()
            .output_content(),
        ["abc"]
    );
    h.app.host_observed(f1);
    let call_after_finish = card(&h.app, "tool-tail")
        .unwrap()
        .transcript
        .find_tool(&k1)
        .unwrap();
    assert!(!call_after_finish.is_output_from_result());
    assert_eq!(call_after_finish.output_content(), ["abc"]);
    h.app
        .agent_card_read(key.clone(), tool_output_read(obs_id, &s1, 3, 6, "def"));
    assert_eq!(
        card(&h.app, "tool-tail")
            .unwrap()
            .transcript
            .find_tool(&k1)
            .unwrap()
            .output_content(),
        ["abcdef"]
    );
    assert!(
        h.app.agent_cards.observers[&key]
            .closed
            .iter()
            .any(|(s, c)| s == &o1 && c == "stdout")
    );

    // Sub-scenario A2: buffer start > 0 marks call.truncated and card.truncated after push.
    let long_len = PREVIEW_BYTES + 50;
    let long_prefix = "a".repeat(long_len);
    let (st_src, st_ref, st_out, st_s, st_d, st_f) = synthetic_tool_events(
        &turn,
        "tail-trunc",
        101,
        &long_prefix,
        (long_len + 3) as u64,
    );
    h.app.host_observed(st_s);
    h.app.host_observed(st_d);
    assert!(
        h.app.agent_cards.observers[&key]
            .outputs
            .iter()
            .find(|o| o.matches(&st_out, "stdout"))
            .unwrap()
            .buffer
            .start()
            > 0
    );
    h.app.host_observed(st_f);
    h.app.agent_card_read(
        key.clone(),
        tool_output_read(
            obs_id,
            &st_src,
            long_len as u64,
            (long_len + 3) as u64,
            "END",
        ),
    );
    let c_after = card(&h.app, "tool-tail").unwrap();
    let t_after = c_after.transcript.find_tool(&st_ref).unwrap();
    assert!(t_after.output_content().join("").ends_with("END"));
    assert!(t_after.truncated);
    assert!(c_after.truncated);

    // Fetch a real non-empty HistoryWindow to confirm it does not mask failed tool output.
    let client = h.native.client.session(&child.session_id);
    let win = real_bounded(preview_history(&client, &key.task_message_id, &turn_id))
        .await
        .unwrap();
    assert!(!win.items.is_empty());

    // Sub-scenario B1: failed tail read survives Read::History, recovers on RetryRecovery.
    let (e1_src, e1_ref, e1_out, e1_s, e1_d, e1_f) =
        synthetic_tool_events(&turn, "tail-err1", 102, "abc", 6);
    h.app.host_observed(e1_s);
    h.app.host_observed(e1_d);
    h.app.host_observed(e1_f);
    h.app.agent_card_read(
        key.clone(),
        Read::Output {
            observer_id: obs_id,
            source: e1_out.clone(),
            channel: "stdout".into(),
            result: Box::new(Err(CallError::Connection {
                message: "drop-1".into(),
            })),
        },
    );
    assert!(
        card(&h.app, "tool-tail")
            .unwrap()
            .observation_error
            .is_some()
    );
    assert!(
        h.app.agent_cards.observers[&key]
            .outputs
            .iter()
            .any(|o| o.matches(&e1_out, "stdout") && o.failed && o.rendered == 3)
    );
    assert!(
        h.app.agent_cards.observers[&key]
            .closed
            .iter()
            .all(|(s, _)| s != &e1_out)
    );
    let next_ep = {
        let obs = h.app.agent_cards.observers.get_mut(&key).unwrap();
        obs.history_epoch += 1;
        obs.reading_epoch = Some(obs.history_epoch);
        obs.history_epoch
    };
    h.app.agent_card_read(
        key.clone(),
        Read::History {
            observer_id: obs_id,
            epoch: next_ep,
            through: turn_id.clone(),
            result: Ok(win.clone()),
        },
    );
    assert!(
        card(&h.app, "tool-tail")
            .unwrap()
            .observation_error
            .is_some(),
        "successful Read::History must not mask failed tool output"
    );
    h.app.on_action(Action::RetryRecovery);
    assert!(
        h.app.agent_cards.observers[&key]
            .outputs
            .iter()
            .any(|o| o.matches(&e1_out, "stdout") && !o.failed)
    );
    h.app
        .agent_card_read(key.clone(), tool_output_read(obs_id, &e1_src, 3, 6, "def"));
    let c_b1 = card(&h.app, "tool-tail").unwrap();
    assert_eq!(
        c_b1.transcript.find_tool(&e1_ref).unwrap().output_content(),
        ["abcdef"]
    );
    assert!(c_b1.observation_error.is_none());
    assert!(
        h.app.agent_cards.observers[&key]
            .outputs
            .iter()
            .all(|o| !o.matches(&e1_out, "stdout"))
    );

    // Sub-scenario B2: failed tail read recovers on reconnect host_baseline.
    let (e2_src, e2_ref, e2_out, e2_s, e2_d, e2_f) =
        synthetic_tool_events(&turn, "tail-err2", 103, "abc", 6);
    h.app.host_observed(e2_s);
    h.app.host_observed(e2_d);
    h.app.host_observed(e2_f);
    h.app.agent_card_read(
        key.clone(),
        Read::Output {
            observer_id: obs_id,
            source: e2_out.clone(),
            channel: "stdout".into(),
            result: Box::new(Err(CallError::Connection {
                message: "drop-2".into(),
            })),
        },
    );
    assert!(
        card(&h.app, "tool-tail")
            .unwrap()
            .observation_error
            .is_some()
    );
    let baseline = host_baseline(&h, [EventCategory::State, EventCategory::Output]).await;
    h.app.on_msg(Msg::HostBaseline(baseline));
    assert!(
        h.app.agent_cards.observers[&key]
            .outputs
            .iter()
            .any(|o| o.matches(&e2_out, "stdout") && !o.failed)
    );
    let reconn_ep = h.app.agent_cards.observers[&key].history_epoch;
    h.app.agent_card_read(
        key.clone(),
        Read::History {
            observer_id: obs_id,
            epoch: reconn_ep,
            through: turn_id,
            result: Ok(win),
        },
    );
    h.app
        .agent_card_read(key.clone(), tool_output_read(obs_id, &e2_src, 3, 6, "def"));
    let c_b2 = card(&h.app, "tool-tail").unwrap();
    assert_eq!(
        c_b2.transcript.find_tool(&e2_ref).unwrap().output_content(),
        ["abcdef"]
    );
    assert!(c_b2.observation_error.is_none());
    assert!(
        h.app.agent_cards.observers[&key]
            .outputs
            .iter()
            .all(|o| !o.matches(&e2_out, "stdout"))
    );

    working.finish();
    finish_parent_and_children(h, parent).await;
}

#[tokio::test]
async fn toolcall_delegation_decoupled_from_parent_residency_and_window_bounds() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = Harness::with_persistent_agent_tool(dir.path()).await;
    let root = h.native.target.clone();
    let mut watcher = real_bounded(h.native.client.subscribe(
        SubscribeRequest {
            scope: SubscriptionScope::Host {
                host_id: h.native.client.initial_info().host_id.clone(),
            },
            categories: [EventCategory::State].into(),
        },
        tasks::options(),
    ))
    .await
    .unwrap();

    let parent = h.submit_call("Medium 3 toolcall origin").await;
    let (parent, working, child) =
        launch_member(&mut h, parent, "tc-origin", "persistent", false, "work").await;
    let (finished_tc, tc_ref) = real_bounded(async {
        loop {
            let Some(ObservationNotification::Event(push)) = watcher.recv().await.unwrap() else {
                continue;
            };
            if let ObservationEvent::State(StateEvent::Toolcall { source, data }) = &push.event
                && data.state == ToolCallState::Finished
                && data.delegations.iter().any(|d| d.child == child)
            {
                let r = ToolCallRef {
                    turn_id: source.turn.turn_id.clone(),
                    tool_call_id: source.tool_call_id.clone(),
                };
                return (push.event, r);
            }
        }
    })
    .await;

    working.text("done");
    working.finish();
    let settled_session = real_bounded(async {
        loop {
            let Some(ObservationNotification::Event(push)) = watcher.recv().await.unwrap() else {
                continue;
            };
            if let ObservationEvent::State(StateEvent::Session { source, data }) = &push.event
                && source.agent_id == child.agent_id
                && source.session_id == child.session_id
                && data.delegation.is_none()
                && data.active_turn_id.is_none()
            {
                return push.event;
            }
        }
    })
    .await;
    drop(watcher);

    h.until(|app| app.session_summary(&child).is_some() && !app.catalog.loading)
        .await;
    h.app.refresh_catalogs();
    let real_ready = recv_catalogs_ok(&mut h).await;
    let stale_ready = clone_stale_ready(
        &real_ready,
        &child,
        Timestamp::from_unix_milliseconds(1).unwrap(),
    );
    h.app.on_msg(Msg::Catalogs(Ok(real_ready)));

    // Settle parent turn so root becomes idle and can be genuinely evicted.
    parent.text("parent done");
    parent.finish();
    h.reply_until("Child done", |app| {
        let cur = app.resident.current().unwrap();
        let state = &cur.state.data;
        let queues_empty = state.next_step.is_empty()
            && state.next_turn.is_empty()
            && state.agent_next_step.is_empty()
            && state.agent_next_turn.is_empty();
        !cur.is_busy()
            && queues_empty
            && !app.catalog.loading
            && !app.agent_cards.is_reading()
            && cur
                .transcript
                .tool_calls()
                .filter_map(|t| t.agent_card.as_ref())
                .all(|c| c.outcome().is_some())
    })
    .await;

    // Sub-scenario A: parent not resident when StateEvent::Toolcall arrives.
    let other = h.another_session().await;
    h.open(&other).await;
    h.app.evict_idle_sessions(&[&other], 1);
    assert!(h.app.resident.find(&root).is_none());
    clear_catalog_origin(&mut h.app, &child);
    h.app.agent_cards = Default::default();
    h.app.open_sessions_sidebar();
    // T0: catalog read already in flight before StateEvent::Toolcall arrives.
    h.app.refresh_catalogs();
    assert!(h.app.catalog.loading);
    h.app.host_observed(finished_tc.clone());
    assert_eq!(
        h.app.session_summary(&child).unwrap().delegated_by.as_ref(),
        Some(&root)
    );
    h.app.host_observed(settled_session);
    h.app.on_msg(Msg::Catalogs(Ok(stale_ready)));
    assert_eq!(
        h.app.session_summary(&child).unwrap().delegated_by.as_ref(),
        Some(&root)
    );
    assert!(!h.app.sessions_sidebar().unwrap().rows.contains(&child));
    assert!(
        matching_sessions(h.app.sessions(), "")
            .iter()
            .all(|s| s.id != child.session_id)
    );
    h.until(|app| !app.catalog.loading && !app.catalog.due)
        .await;

    // Sub-scenario B: parent resident, tool finished and absent from loaded window.
    h.open(&root).await;
    let root_epoch = h.app.resident.find(&root).unwrap().epoch;
    clear_catalog_origin(&mut h.app, &child);
    h.app.agent_cards = Default::default();
    {
        let parent_session = h.app.resident.get_mut(root_epoch).unwrap();
        parent_session.transcript = Default::default();
        parent_session.completed.insert(tc_ref.turn_id.clone());
        parent_session.tool_revisions.clear();
    }
    h.app.open_sessions_sidebar();
    h.app.on_session_event(root_epoch, finished_tc);
    assert_eq!(
        h.app.session_summary(&child).unwrap().delegated_by.as_ref(),
        Some(&root)
    );
    assert!(!h.app.sessions_sidebar().unwrap().rows.contains(&child));
    assert!(
        h.app
            .resident
            .get(root_epoch)
            .unwrap()
            .transcript
            .find_tool(&tc_ref)
            .is_none()
    );

    h.finish().await;
}

#[tokio::test]
async fn stale_initial_baseline_cannot_overwrite_or_clear_newer_pending_baseline() {
    let mut h = Harness::with_agent_tool().await;
    let root = h.submit_call("Medium 4 baseline gen").await;
    let (parent, working, child) =
        launch_member(&mut h, root, "base-gen", "memory", false, "work").await;

    let mut watcher = real_bounded(h.native.client.subscribe(
        SubscribeRequest {
            scope: SubscriptionScope::Host {
                host_id: h.native.client.initial_info().host_id.clone(),
            },
            categories: [EventCategory::Output].into(),
        },
        tasks::options(),
    ))
    .await
    .unwrap();
    let live_msg = "live-twenty-byte-msg";
    assert_eq!(live_msg.len(), 20);
    working.text(live_msg);
    wait_model_output(&mut watcher, &child, live_msg).await;
    drop(watcher);

    h.until(|app| answer(app, "base-gen") == live_msg && !app.agent_cards.is_reading())
        .await;
    let association = card(&h.app, "base-gen").unwrap().association.clone();
    let key = observer_key(&h.app, &child);

    h.app.agent_cards = Default::default();
    h.app.register_delegation(&association);
    let (obs_id, base_epoch, base_gen, initial_sub) = real_bounded(async {
        loop {
            let msg = h.messages.recv().await.unwrap();
            match msg {
                Msg::AgentCardRead(k, r) if k == key => {
                    if let Read::Baseline {
                        observer_id,
                        epoch,
                        generation,
                        result,
                    } = *r
                    {
                        return (observer_id, epoch, generation, result.unwrap());
                    }
                }
                Msg::AgentCardRead(..) => {}
                other => {
                    h.app.on_msg(other);
                }
            }
        }
    })
    .await;
    assert_eq!(base_gen, 0);
    assert_eq!(h.app.agent_cards.observers[&key].baseline_generation, 0);

    // Reconnect host_baseline bumps baseline_generation and stashes end=20.
    let reconnect = host_baseline(&h, [EventCategory::State, EventCategory::Output]).await;
    assert!(reconnect.output_positions.iter().any(|p| p.end == 20));
    h.app.on_msg(Msg::HostBaseline(reconnect));
    let obs = &h.app.agent_cards.observers[&key];
    let current_gen = obs.baseline_generation;
    assert!(current_gen > 0);
    assert_eq!(obs.reading_epoch, Some(obs.history_epoch));
    let pos_20 = obs
        .pending_baseline
        .as_ref()
        .and_then(|(_, positions)| positions.iter().find(|p| p.end == 20))
        .cloned()
        .expect("pending_baseline with end=20");

    let mut empty_sub = initial_sub.clone();
    empty_sub.output_positions.clear();
    let mut smaller_pos = pos_20.clone();
    smaller_pos.end = 5;
    let mut smaller_sub = initial_sub;
    smaller_sub.output_positions = vec![smaller_pos];

    // Stale generation=0 (empty and end=5) and same-generation (empty and end=5) must keep end=20.
    for (base_gen_i, sub) in [
        (0, empty_sub.clone()),
        (0, smaller_sub.clone()),
        (current_gen, empty_sub),
        (current_gen, smaller_sub),
    ] {
        h.app.agent_card_read(
            key.clone(),
            Read::Baseline {
                observer_id: obs_id,
                epoch: base_epoch,
                generation: base_gen_i,
                result: Ok(sub),
            },
        );
        assert!(
            h.app.agent_cards.observers[&key]
                .pending_baseline
                .as_ref()
                .is_some_and(
                    |(_, positions)| positions.iter().any(|p| p.source == pos_20.source
                        && p.channel == pos_20.channel
                        && p.end == 20)
                ),
            "baseline gen={base_gen_i} must not clear or downgrade pending end=20"
        );
    }

    h.until(|app| {
        app.agent_cards
            .observers
            .get(&key)
            .is_some_and(|o| o.synced_epoch == o.history_epoch && o.pending_baseline.is_none())
            && !app.agent_cards.is_reading()
    })
    .await;
    assert_eq!(answer(&h.app, "base-gen"), live_msg);

    working.finish();
    finish_parent_and_children(h, parent).await;
}

#[tokio::test]
async fn host_observed_first_delegation_triggers_single_catalog_refresh_without_flashback() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = Harness::with_persistent_agent_tool(dir.path()).await;
    let root = h.native.target.clone();
    let mut watcher = real_bounded(h.native.client.subscribe(
        SubscribeRequest {
            scope: SubscriptionScope::Host {
                host_id: h.native.client.initial_info().host_id.clone(),
            },
            categories: [EventCategory::State].into(),
        },
        tasks::options(),
    ))
    .await
    .unwrap();

    let parent = h.submit_call("Low 1+2 single refresh").await;
    let (parent, working, child) =
        launch_member(&mut h, parent, "single-cat", "persistent", false, "work").await;
    let session_event = real_bounded(async {
        loop {
            let Some(ObservationNotification::Event(push)) = watcher.recv().await.unwrap() else {
                continue;
            };
            if let ObservationEvent::State(StateEvent::Session { source, data }) = &push.event
                && source.agent_id == child.agent_id
                && source.session_id == child.session_id
                && data.delegation.is_some()
            {
                return push.event;
            }
        }
    })
    .await;
    drop(watcher);

    h.until(|app| app.session_summary(&child).is_some() && !app.catalog.loading)
        .await;
    h.app.refresh_catalogs();
    let real_ready = recv_catalogs_ok(&mut h).await;
    let stale_ready_a = clone_stale_ready(
        &real_ready,
        &child,
        Timestamp::from_unix_milliseconds(1).unwrap(),
    );
    let stale_ready_b = clone_stale_ready(
        &real_ready,
        &child,
        Timestamp::from_unix_milliseconds(1).unwrap(),
    );
    h.app.on_msg(Msg::Catalogs(Ok(real_ready)));
    working.text("done");
    working.finish();
    h.until(|app| !app.catalog.loading && !app.catalog.due)
        .await;

    // Sub-scenario A: non-resident child with simultaneous catalog facts change.
    assert!(h.app.resident.find(&child).is_none());
    clear_catalog_origin(&mut h.app, &child);
    h.app.nav.pending_states.remove(&child);
    h.app.agent_cards = Default::default();
    h.app.catalog.pending_updates.clear();
    h.app.catalog.due = false;
    h.app.open_sessions_sidebar();
    assert!(h.app.sessions_sidebar().unwrap().rows.contains(&child));
    while h.messages.try_recv().is_ok() {}

    h.app.host_observed(session_event.clone());
    assert!(h.app.catalog.loading);
    assert!(!h.app.catalog.due);
    let sb = h.app.sessions_sidebar().unwrap();
    assert!(!sb.rows.contains(&child));
    let rows = h.app.picker_session_rows(&sb.rows);
    let counts = h
        .app
        .count_picker_sessions(&rows, Timestamp::now().unix_milliseconds());
    assert_eq!(counts.total, rows.len());
    h.app.on_msg(Msg::Catalogs(Ok(stale_ready_a)));
    assert_eq!(
        h.app.session_summary(&child).unwrap().delegated_by.as_ref(),
        Some(&root)
    );
    assert!(!h.app.sessions_sidebar().unwrap().rows.contains(&child));
    let mut spawned = 0;
    real_bounded(async {
        loop {
            if matches!(h.messages.recv().await.unwrap(), Msg::Catalogs(_)) {
                spawned += 1;
                break;
            }
        }
    })
    .await;
    while let Ok(msg) = h.messages.try_recv() {
        if matches!(msg, Msg::Catalogs(_)) {
            spawned += 1;
        }
    }
    assert_eq!(spawned, 1);
    assert!(!h.app.catalog.due);

    // Sub-scenario B: resident child with simultaneous catalog facts change.
    h.open(&child).await;
    let child_epoch = h.app.resident.find(&child).unwrap().epoch;
    let child_ctrl = h
        .app
        .resident
        .get(child_epoch)
        .unwrap()
        .state
        .data
        .controller_revision;
    h.open(&root).await;
    h.until(|app| !app.catalog.loading && !app.catalog.due)
        .await;
    clear_catalog_origin(&mut h.app, &child);
    {
        let child_session = h.app.resident.get_mut(child_epoch).unwrap();
        child_session.info.delegated_by = None;
        child_session.info.delegation_root = None;
    }
    h.app.agent_cards = Default::default();
    h.app.catalog.pending_updates.clear();
    h.app.catalog.due = false;
    h.app.open_sessions_sidebar();
    assert!(h.app.sessions_sidebar().unwrap().rows.contains(&child));
    let resident_event = match session_event {
        ObservationEvent::State(StateEvent::Session { source, mut data }) => {
            data.controller_revision = child_ctrl.saturating_add(1);
            data.scheduling = Scheduling::Paused;
            data.status = SessionStatus::Paused;
            ObservationEvent::State(StateEvent::Session { source, data })
        }
        other => other,
    };
    while h.messages.try_recv().is_ok() {}

    h.app.host_observed(resident_event);
    assert!(h.app.catalog.loading);
    assert!(!h.app.catalog.due);
    let sb = h.app.sessions_sidebar().unwrap();
    assert!(!sb.rows.contains(&child));
    assert_eq!(
        h.app
            .resident
            .get(child_epoch)
            .unwrap()
            .info
            .delegated_by
            .as_ref(),
        Some(&root)
    );
    let rows = h.app.picker_session_rows(&sb.rows);
    let counts = h
        .app
        .count_picker_sessions(&rows, Timestamp::now().unix_milliseconds());
    assert_eq!(counts.total, rows.len());
    h.app.on_msg(Msg::Catalogs(Ok(stale_ready_b)));
    assert_eq!(
        h.app.session_summary(&child).unwrap().delegated_by.as_ref(),
        Some(&root)
    );
    assert!(!h.app.sessions_sidebar().unwrap().rows.contains(&child));
    let mut spawned = 0;
    real_bounded(async {
        loop {
            if matches!(h.messages.recv().await.unwrap(), Msg::Catalogs(_)) {
                spawned += 1;
                break;
            }
        }
    })
    .await;
    while let Ok(msg) = h.messages.try_recv() {
        if matches!(msg, Msg::Catalogs(_)) {
            spawned += 1;
        }
    }
    assert_eq!(spawned, 1);
    assert!(!h.app.catalog.due);

    finish_parent_and_children(h, parent).await;
}

// ---------------------------------------------------------------------------
// Part D: rev-0266-final re-review regressions (Medium 1-3, Low 1)
// ---------------------------------------------------------------------------

fn tool_delta_ch(source: &ToolCallIdentity, channel: &str, text: &str) -> ObservationEvent {
    ObservationEvent::Activity(ActivityEvent::ToolOutput {
        source: source.clone(),
        data: OutputDelta {
            channel: channel.into(),
            start: 0,
            end: text.len() as u64,
            text: text.into(),
        },
    })
}

fn tool_finished_channels(
    source: &ToolCallIdentity,
    pos: u64,
    positions: &[(&str, u64)],
) -> ObservationEvent {
    ObservationEvent::Activity(ActivityEvent::ToolFinished {
        source: source.clone(),
        data: Box::new(ToolFinishedData {
            history_position: pos,
            recorded_at: Timestamp::now(),
            result: ToolResultData {
                outcome: ToolResultOutcome::Success,
                output: ToolOutput::new("ok").unwrap(),
            },
            output_positions: positions
                .iter()
                .map(|(ch, end)| ChannelPosition {
                    channel: (*ch).into(),
                    end: *end,
                })
                .collect(),
        }),
    })
}

fn tool_channel_read(
    observer_id: u64,
    source: &ToolCallIdentity,
    channel: &str,
    start: u64,
    end: u64,
    text: &str,
) -> Read {
    Read::Output {
        observer_id,
        source: OutputSource::Toolcall {
            source: source.clone(),
        },
        channel: channel.into(),
        result: Box::new(Ok(OutputRead::Tool(ToolTextSnapshot {
            source: source.clone(),
            data: TextRangeData {
                channel: channel.into(),
                start,
                end,
                text: text.into(),
                has_more: false,
            },
        }))),
    }
}

fn tool_channel_err(observer_id: u64, source: &OutputSource, channel: &str, message: &str) -> Read {
    Read::Output {
        observer_id,
        source: source.clone(),
        channel: channel.into(),
        result: Box::new(Err(CallError::Connection {
            message: message.into(),
        })),
    }
}

fn model_text_delta(turn: &TurnIdentity, ri: u64, text: &str) -> ObservationEvent {
    ObservationEvent::Activity(ActivityEvent::ModelOutput {
        source: ModelOutputIdentity {
            turn: turn.clone(),
            response_index: ri,
        },
        data: OutputDelta {
            channel: "text".into(),
            start: 0,
            end: text.len() as u64,
            text: text.into(),
        },
    })
}

#[tokio::test]
async fn agent_card_dual_channel_tool_tail_and_history_preserve_streamed_output() {
    let mut h = Harness::with_agent_tool().await;
    let root = h.submit_call("Medium 1 dual channel tail").await;
    let (parent, mut working, child) =
        launch_member(&mut h, root, "dual-tail", "memory", false, "run tools").await;

    working.text("seeded");
    working.tool("seed-dual", json!({"action": "inspect", "target": "team"}));
    working = h.next_call().await;
    assert!(working.tool_result().is_some());

    let key = observer_key(&h.app, &child);
    h.until(|app| {
        app.agent_cards
            .observers
            .get(&key)
            .is_some_and(|obs| obs.synced_epoch >= 1)
            && card(app, "dual-tail").is_some_and(|c| c.turn.is_some())
            && !app.agent_cards.is_reading()
    })
    .await;
    let obs_id = h.app.agent_cards.observers[&key].id;
    let turn = card(&h.app, "dual-tail")
        .unwrap()
        .turn
        .as_ref()
        .unwrap()
        .0
        .clone();
    let turn_id = turn.turn_id.clone();
    let client = h.native.client.session(&child.session_id);
    let win = real_bounded(preview_history(&client, &key.task_message_id, &turn_id))
        .await
        .unwrap();
    assert!(!win.items.is_empty());

    // 1. Single-side gap: stdout has [0..3) and needs [3..6); stderr is already complete.
    let (s1, k1, o1, st1, _, _) = synthetic_tool_events(&turn, "dual-one", 200, "", 6);
    h.app.host_observed(st1);
    h.app.host_observed(tool_delta_ch(&s1, "stdout", "abc"));
    h.app
        .host_observed(tool_delta_ch(&s1, "stderr", "warning\n"));
    h.app.host_observed(tool_finished_channels(
        &s1,
        200,
        &[("stdout", 6), ("stderr", 8)],
    ));
    let call = card(&h.app, "dual-tail")
        .unwrap()
        .transcript
        .find_tool(&k1)
        .unwrap();
    assert!(!call.is_output_from_result());
    let before = call.output_content().join("");
    assert!(before.contains("abc") && before.contains("warning"));
    assert!(
        h.app.agent_cards.observers[&key]
            .outputs
            .iter()
            .any(|o| o.matches(&o1, "stdout") && o.fixed_final && o.rendered == 3)
    );
    h.app.agent_card_read(
        key.clone(),
        tool_channel_read(obs_id, &s1, "stdout", 3, 6, "def"),
    );
    let joined = card(&h.app, "dual-tail")
        .unwrap()
        .transcript
        .find_tool(&k1)
        .unwrap()
        .output_content()
        .join("");
    assert_eq!(joined, "abcwarningdef");
    assert!(
        h.app.agent_cards.observers[&key]
            .outputs
            .iter()
            .all(|o| o.buffer.source() != &o1)
    );

    // 2. Dual-side gaps in both completion orders preserve all prefixes and tails.
    for (id, pos, stdout_first) in [("dual-sf", 201, true), ("dual-fs", 202, false)] {
        let (src, tref, osrc, st, _, _) = synthetic_tool_events(&turn, id, pos, "", 4);
        h.app.host_observed(st);
        h.app.host_observed(tool_delta_ch(&src, "stdout", "a1"));
        h.app.host_observed(tool_delta_ch(&src, "stderr", "b1"));
        h.app.host_observed(tool_finished_channels(
            &src,
            pos,
            &[("stdout", 4), ("stderr", 4)],
        ));
        assert!(
            !card(&h.app, "dual-tail")
                .unwrap()
                .transcript
                .find_tool(&tref)
                .unwrap()
                .is_output_from_result()
        );
        let first = if stdout_first {
            ("stdout", "a2")
        } else {
            ("stderr", "b2")
        };
        let second = if stdout_first {
            ("stderr", "b2")
        } else {
            ("stdout", "a2")
        };
        h.app.agent_card_read(
            key.clone(),
            tool_channel_read(obs_id, &src, first.0, 2, 4, first.1),
        );
        h.app.agent_card_read(
            key.clone(),
            tool_channel_read(obs_id, &src, second.0, 2, 4, second.1),
        );
        let out = card(&h.app, "dual-tail")
            .unwrap()
            .transcript
            .find_tool(&tref)
            .unwrap()
            .output_content()
            .join("");
        let expected = if stdout_first { "a1b1a2b2" } else { "a1b1b2a2" };
        assert_eq!(out, expected);
        assert!(
            h.app.agent_cards.observers[&key]
                .outputs
                .iter()
                .all(|o| o.buffer.source() != &osrc)
        );
    }

    // 3. In-flight tail survives Read::History containing ToolResult; verify 1-arg public API.
    let (sh, kh, oh, sth, _, _) = synthetic_tool_events(&turn, "dual-hist", 203, "", 6);
    h.app.host_observed(sth);
    h.app.host_observed(tool_delta_ch(&sh, "stdout", "abc"));
    h.app
        .host_observed(tool_delta_ch(&sh, "stderr", "warning\n"));
    h.app.host_observed(tool_finished_channels(
        &sh,
        203,
        &[("stdout", 6), ("stderr", 8)],
    ));
    let mut win_with_result = win.clone();
    win_with_result.items.push(HistoryRecordData {
        execution: None,
        delegations: Vec::new(),
        position: 203,
        recorded_at: Timestamp::now(),
        turn_id: Some(turn_id.clone()),
        response_index: Some(1),
        item: HistoryItemData::ToolResult {
            tool_call_id: sh.tool_call_id.clone(),
            name: "bash".into(),
            result: ToolResultData {
                outcome: ToolResultOutcome::Success,
                output: ToolOutput::new("history-fallback").unwrap(),
            },
        },
    });
    let next_ep = {
        let obs = h.app.agent_cards.observers.get_mut(&key).unwrap();
        obs.history_epoch += 1;
        obs.reading_epoch = Some(obs.history_epoch);
        obs.history_epoch
    };
    h.app.agent_card_read(
        key.clone(),
        Read::History {
            observer_id: obs_id,
            epoch: next_ep,
            through: turn_id,
            result: Ok(win_with_result),
        },
    );
    let mid = card(&h.app, "dual-tail")
        .unwrap()
        .transcript
        .find_tool(&kh)
        .unwrap();
    let mid_text = mid.output_content().join("");
    assert!(mid_text.contains("abc") && mid_text.contains("warning"));
    assert!(!mid_text.contains("history-fallback"));
    assert!(!mid.is_output_from_result());

    // Medium 3: public 1-arg Transcript::install_preview_records signature stays intact.
    let mut standalone = crate::transcript::Transcript::default();
    standalone.install_preview_records(&win.items);
    assert!(!standalone.is_empty());

    h.app.agent_card_read(
        key.clone(),
        tool_channel_read(obs_id, &sh, "stdout", 3, 6, "def"),
    );
    let final_text = card(&h.app, "dual-tail")
        .unwrap()
        .transcript
        .find_tool(&kh)
        .unwrap()
        .output_content()
        .join("");
    assert_eq!(final_text, "abcwarningdef");
    assert!(
        h.app.agent_cards.observers[&key]
            .outputs
            .iter()
            .all(|o| o.buffer.source() != &oh)
    );

    working.finish();
    finish_parent_and_children(h, parent).await;
}

#[tokio::test]
async fn agent_card_error_isolation_and_dual_channel_retry_interleaving() {
    let mut h = Harness::with_agent_tool().await;
    let root = h.submit_call("Medium 2 error isolation").await;
    let (parent, mut working, child) =
        launch_member(&mut h, root, "err-iso", "memory", false, "run tools").await;

    working.text("seeded");
    working.tool("seed-err", json!({"action": "inspect", "target": "team"}));
    working = h.next_call().await;
    assert!(working.tool_result().is_some());

    let key = observer_key(&h.app, &child);
    h.until(|app| {
        app.agent_cards
            .observers
            .get(&key)
            .is_some_and(|obs| obs.synced_epoch >= 1)
            && card(app, "err-iso").is_some_and(|c| c.turn.is_some())
            && !app.agent_cards.is_reading()
    })
    .await;
    let obs_id = h.app.agent_cards.observers[&key].id;
    let turn = card(&h.app, "err-iso")
        .unwrap()
        .turn
        .as_ref()
        .unwrap()
        .0
        .clone();
    let turn_id = turn.turn_id.clone();
    let client = h.native.client.session(&child.session_id);
    let win = real_bounded(preview_history(&client, &key.task_message_id, &turn_id))
        .await
        .unwrap();
    assert!(!win.items.is_empty());

    // 1. HostObservationError survives Read::Output(Ok) and Read::History(Ok) until baseline.
    let (sh, kh, oh, sth, dh, fh) = synthetic_tool_events(&turn, "iso-host", 300, "abc", 6);
    h.app.host_observed(sth);
    h.app.host_observed(dh);
    h.app.host_observed(fh);
    h.app.agent_observation_error("host stream dropped".into());
    assert_eq!(
        h.app.agent_cards.observers[&key].host_error.as_deref(),
        Some("host stream dropped")
    );
    assert_eq!(
        card(&h.app, "err-iso")
            .unwrap()
            .observation_error
            .as_deref(),
        Some("host stream dropped")
    );
    h.app.agent_card_read(
        key.clone(),
        tool_channel_read(obs_id, &sh, "stdout", 3, 6, "def"),
    );
    assert_eq!(
        card(&h.app, "err-iso")
            .unwrap()
            .transcript
            .find_tool(&kh)
            .unwrap()
            .output_content(),
        ["abcdef"]
    );
    assert!(
        h.app.agent_cards.observers[&key]
            .outputs
            .iter()
            .all(|o| o.buffer.source() != &oh)
    );
    assert_eq!(
        card(&h.app, "err-iso")
            .unwrap()
            .observation_error
            .as_deref(),
        Some("host stream dropped")
    );
    let next_ep = {
        let obs = h.app.agent_cards.observers.get_mut(&key).unwrap();
        obs.history_epoch += 1;
        obs.reading_epoch = Some(obs.history_epoch);
        obs.history_epoch
    };
    h.app.agent_card_read(
        key.clone(),
        Read::History {
            observer_id: obs_id,
            epoch: next_ep,
            through: turn_id,
            result: Ok(win),
        },
    );
    assert_eq!(
        card(&h.app, "err-iso")
            .unwrap()
            .observation_error
            .as_deref(),
        Some("host stream dropped")
    );
    let baseline = host_baseline(&h, [EventCategory::State, EventCategory::Output]).await;
    h.app.on_msg(Msg::HostBaseline(baseline));
    assert!(h.app.agent_cards.observers[&key].host_error.is_none());
    assert!(card(&h.app, "err-iso").unwrap().observation_error.is_none());
    h.until(|app| !app.agent_cards.is_reading()).await;

    // 2. Dual-channel failures keep remaining channel's error until both recover.
    let (sd, kd, od, std_ev, _, _) = synthetic_tool_events(&turn, "iso-dual", 301, "", 4);
    h.app.host_observed(std_ev);
    h.app.host_observed(tool_delta_ch(&sd, "stdout", "a1"));
    h.app.host_observed(tool_delta_ch(&sd, "stderr", "b1"));
    h.app.host_observed(tool_finished_channels(
        &sd,
        301,
        &[("stdout", 4), ("stderr", 4)],
    ));
    h.app.agent_card_read(
        key.clone(),
        tool_channel_err(obs_id, &od, "stdout", "stdout-boom"),
    );
    h.app.agent_card_read(
        key.clone(),
        tool_channel_err(obs_id, &od, "stderr", "stderr-boom"),
    );
    assert!(
        h.app.agent_cards.observers[&key]
            .outputs
            .iter()
            .filter(|o| o.buffer.source() == &od)
            .all(|o| o.failed && o.error.is_some())
    );
    h.app.on_action(Action::RetryRecovery);
    assert!(
        h.app.agent_cards.observers[&key]
            .outputs
            .iter()
            .filter(|o| o.buffer.source() == &od)
            .all(|o| !o.failed && o.error.is_some())
    );
    h.app.agent_card_read(
        key.clone(),
        tool_channel_read(obs_id, &sd, "stdout", 2, 4, "a2"),
    );
    assert!(
        card(&h.app, "err-iso")
            .unwrap()
            .observation_error
            .as_deref()
            .is_some_and(|e| e.contains("stderr-boom"))
    );
    assert!(
        h.app.agent_cards.observers[&key]
            .outputs
            .iter()
            .all(|o| !o.matches(&od, "stdout"))
    );
    assert!(h.app.agent_cards.observers[&key].outputs.iter().any(|o| {
        o.matches(&od, "stderr")
            && o.error
                .as_deref()
                .is_some_and(|e| e.contains("stderr-boom"))
    }));
    h.app.agent_card_read(
        key.clone(),
        tool_channel_read(obs_id, &sd, "stderr", 2, 4, "b2"),
    );
    let c_final = card(&h.app, "err-iso").unwrap();
    assert!(c_final.observation_error.is_none());
    let text = c_final
        .transcript
        .find_tool(&kd)
        .unwrap()
        .output_content()
        .join("");
    assert!(
        text.contains("a1") && text.contains("b1") && text.contains("a2") && text.contains("b2")
    );
    assert!(
        h.app.agent_cards.observers[&key]
            .outputs
            .iter()
            .all(|o| o.buffer.source() != &od)
    );

    working.finish();
    finish_parent_and_children(h, parent).await;
}

#[tokio::test]
async fn preview_trim_retires_orphaned_fixed_final_tool_channels() {
    let mut h = Harness::with_agent_tool().await;
    let root = h.submit_call("Low 1 orphan tool trim").await;
    let (parent, mut working, child) =
        launch_member(&mut h, root, "orphan-trim", "memory", false, "run tools").await;

    working.text("seeded");
    working.tool("seed-trim", json!({"action": "inspect", "target": "team"}));
    working = h.next_call().await;
    assert!(working.tool_result().is_some());

    let key = observer_key(&h.app, &child);
    h.until(|app| {
        app.agent_cards
            .observers
            .get(&key)
            .is_some_and(|obs| obs.synced_epoch >= 1)
            && card(app, "orphan-trim").is_some_and(|c| c.turn.is_some())
            && !app.agent_cards.is_reading()
    })
    .await;
    let obs_id = h.app.agent_cards.observers[&key].id;
    let turn = card(&h.app, "orphan-trim")
        .unwrap()
        .turn
        .as_ref()
        .unwrap()
        .0
        .clone();

    // 1. !reading orphaned fixed_final failed tool retires immediately on card.trim().
    let (_, k_idle, o_idle, st_idle, d_idle, f_idle) =
        synthetic_tool_events(&turn, "orphan-idle", 400, "abc", 6);
    h.app.host_observed(st_idle);
    h.app.host_observed(d_idle);
    h.app.host_observed(f_idle);
    h.app.agent_card_read(
        key.clone(),
        tool_channel_err(obs_id, &o_idle, "stdout", "orphan-err"),
    );
    assert!(
        card(&h.app, "orphan-trim")
            .unwrap()
            .observation_error
            .is_some()
    );
    for i in 0..PREVIEW_BLOCKS {
        h.app
            .host_observed(model_text_delta(&turn, 10 + i as u64, "filler"));
    }
    let obs = &h.app.agent_cards.observers[&key];
    assert!(
        card(&h.app, "orphan-trim")
            .unwrap()
            .transcript
            .find_tool(&k_idle)
            .is_none()
    );
    assert!(obs.outputs.iter().all(|o| !o.matches(&o_idle, "stdout")));
    assert!(
        obs.closed
            .iter()
            .any(|(s, c)| s == &o_idle && c == "stdout")
    );
    assert!(
        card(&h.app, "orphan-trim")
            .unwrap()
            .observation_error
            .is_none()
    );

    // 2. reading == true orphaned fixed_final tool retires once its late Read::Output lands.
    let (_, k_fly, o_fly, st_fly, d_fly, f_fly) =
        synthetic_tool_events(&turn, "orphan-flight", 401, "abc", 6);
    h.app.host_observed(st_fly);
    h.app.host_observed(d_fly);
    h.app.host_observed(f_fly);
    assert!(
        h.app.agent_cards.observers[&key]
            .outputs
            .iter()
            .any(|o| o.matches(&o_fly, "stdout") && o.reading)
    );
    for i in 0..PREVIEW_BLOCKS {
        h.app
            .host_observed(model_text_delta(&turn, 40 + i as u64, "filler"));
    }
    assert!(
        card(&h.app, "orphan-trim")
            .unwrap()
            .transcript
            .find_tool(&k_fly)
            .is_none()
    );
    assert!(
        h.app.agent_cards.observers[&key]
            .outputs
            .iter()
            .any(|o| o.matches(&o_fly, "stdout") && o.reading)
    );
    h.app.agent_card_read(
        key.clone(),
        tool_channel_err(obs_id, &o_fly, "stdout", "late-orphan"),
    );
    let obs = &h.app.agent_cards.observers[&key];
    assert!(obs.outputs.iter().all(|o| !o.matches(&o_fly, "stdout")));
    assert!(obs.closed.iter().any(|(s, c)| s == &o_fly && c == "stdout"));
    assert!(
        card(&h.app, "orphan-trim")
            .unwrap()
            .observation_error
            .is_none()
    );

    working.finish();
    finish_parent_and_children(h, parent).await;
}

fn tool_delta_range(
    source: &ToolCallIdentity,
    channel: &str,
    start: u64,
    text: &str,
) -> ObservationEvent {
    ObservationEvent::Activity(ActivityEvent::ToolOutput {
        source: source.clone(),
        data: OutputDelta {
            channel: channel.into(),
            start,
            end: start + text.len() as u64,
            text: text.into(),
        },
    })
}

fn history_with_tool_result(
    base: &crate::history::HistoryWindow,
    turn_id: &TurnId,
    pos: u64,
    tool_call_id: &ToolCallId,
    text: &str,
) -> crate::history::HistoryWindow {
    let mut win = base.clone();
    win.items.push(HistoryRecordData {
        execution: None,
        delegations: Vec::new(),
        position: pos,
        recorded_at: Timestamp::now(),
        turn_id: Some(turn_id.clone()),
        response_index: Some(1),
        item: HistoryItemData::ToolResult {
            tool_call_id: tool_call_id.clone(),
            name: "bash".into(),
            result: ToolResultData {
                outcome: ToolResultOutcome::Success,
                output: ToolOutput::new(text).unwrap(),
            },
        },
    });
    win
}

#[tokio::test]
async fn history_tool_result_before_tool_finished_preserves_streamed_prefix_and_tail() {
    let mut h = Harness::with_agent_tool().await;
    let root = h.submit_call("History before ToolFinished").await;
    let (parent, mut working, child) =
        launch_member(&mut h, root, "hist-race", "memory", false, "run tools").await;

    working.text("seeded");
    working.tool("seed-race", json!({"action": "inspect", "target": "team"}));
    working = h.next_call().await;
    assert!(working.tool_result().is_some());

    let key = observer_key(&h.app, &child);
    h.until(|app| {
        app.agent_cards
            .observers
            .get(&key)
            .is_some_and(|obs| obs.synced_epoch >= 1)
            && card(app, "hist-race").is_some_and(|c| c.turn.is_some())
            && !app.agent_cards.is_reading()
    })
    .await;
    let obs_id = h.app.agent_cards.observers[&key].id;
    let turn = card(&h.app, "hist-race")
        .unwrap()
        .turn
        .as_ref()
        .unwrap()
        .0
        .clone();
    let turn_id = turn.turn_id.clone();
    let client = h.native.client.session(&child.session_id);
    let base_win = real_bounded(preview_history(&client, &key.task_message_id, &turn_id))
        .await
        .unwrap();
    let deliver_history = |app: &mut App, pos: u64, id: &ToolCallId, text: &str| {
        let ep = {
            let obs = app.agent_cards.observers.get_mut(&key).unwrap();
            obs.history_epoch += 1;
            obs.reading_epoch = Some(obs.history_epoch);
            obs.history_epoch
        };
        let win = history_with_tool_result(&base_win, &turn_id, pos, id, text);
        app.agent_card_read(
            key.clone(),
            Read::History {
                observer_id: obs_id,
                epoch: ep,
                through: turn_id.clone(),
                result: Ok(win),
            },
        );
    };

    // 1. Read::History(ToolResult) -> ToolFinished(9) -> Read::Output([3..6)="def").
    let (s1, k1, o1, st1, d1, f1) = synthetic_tool_events(&turn, "race-1", 500, "abc", 9);
    h.app.host_observed(st1);
    h.app.host_observed(d1);
    h.app
        .host_observed(tool_delta_range(&s1, "stdout", 6, "ghi"));
    assert!(
        h.app.agent_cards.observers[&key]
            .outputs
            .iter()
            .any(|o| o.matches(&o1, "stdout") && o.reading && o.rendered == 3)
    );
    deliver_history(&mut h.app, 500, &s1.tool_call_id, "history-fallback");
    let mid1 = card(&h.app, "hist-race")
        .unwrap()
        .transcript
        .find_tool(&k1)
        .unwrap();
    assert_eq!(mid1.output_content(), ["abc"]);
    assert!(!mid1.is_output_from_result());
    h.app.host_observed(f1);
    assert!(
        h.app.agent_cards.observers[&key]
            .outputs
            .iter()
            .any(|o| o.matches(&o1, "stdout") && o.fixed_final)
    );
    h.app.agent_card_read(
        key.clone(),
        tool_channel_read(obs_id, &s1, "stdout", 3, 6, "def"),
    );
    assert_eq!(
        card(&h.app, "hist-race")
            .unwrap()
            .transcript
            .find_tool(&k1)
            .unwrap()
            .output_content(),
        ["abcdefghi"]
    );
    let obs = &h.app.agent_cards.observers[&key];
    assert!(obs.outputs.iter().all(|o| !o.matches(&o1, "stdout")));
    assert!(obs.closed.iter().any(|(s, c)| s == &o1 && c == "stdout"));

    // 2. Read::History -> Read::Output("def") -> ToolFinished(12) -> Read::Output("jkl").
    let (s2, k2, o2, st2, d2, _) = synthetic_tool_events(&turn, "race-2", 501, "abc", 12);
    h.app.host_observed(st2);
    h.app.host_observed(d2);
    h.app
        .host_observed(tool_delta_range(&s2, "stdout", 6, "ghi"));
    deliver_history(&mut h.app, 501, &s2.tool_call_id, "history-fallback");
    h.app.agent_card_read(
        key.clone(),
        tool_channel_read(obs_id, &s2, "stdout", 3, 6, "def"),
    );
    assert_eq!(
        card(&h.app, "hist-race")
            .unwrap()
            .transcript
            .find_tool(&k2)
            .unwrap()
            .output_content(),
        ["abcdefghi"]
    );
    let obs = &h.app.agent_cards.observers[&key];
    assert!(obs.outputs.iter().any(|o| o.matches(&o2, "stdout")));
    assert!(obs.closed.iter().all(|(s, _)| s != &o2));
    h.app
        .host_observed(tool_finished_channels(&s2, 501, &[("stdout", 12)]));
    h.app.agent_card_read(
        key.clone(),
        tool_channel_read(obs_id, &s2, "stdout", 9, 12, "jkl"),
    );
    assert_eq!(
        card(&h.app, "hist-race")
            .unwrap()
            .transcript
            .find_tool(&k2)
            .unwrap()
            .output_content(),
        ["abcdefghijkl"]
    );
    let obs = &h.app.agent_cards.observers[&key];
    assert!(obs.outputs.iter().all(|o| !o.matches(&o2, "stdout")));
    assert!(obs.closed.iter().any(|(s, c)| s == &o2 && c == "stdout"));

    // 3. Read::History -> Read::Output(Err) -> ToolFinished(9) -> RetryRecovery -> Output("def").
    let (s3, k3, o3, st3, d3, f3) = synthetic_tool_events(&turn, "race-3", 502, "abc", 9);
    h.app.host_observed(st3);
    h.app.host_observed(d3);
    h.app
        .host_observed(tool_delta_range(&s3, "stdout", 6, "ghi"));
    deliver_history(&mut h.app, 502, &s3.tool_call_id, "history-fallback");
    h.app.agent_card_read(
        key.clone(),
        tool_channel_err(obs_id, &o3, "stdout", "gap-err"),
    );
    assert!(
        card(&h.app, "hist-race")
            .unwrap()
            .observation_error
            .as_deref()
            .is_some_and(|e| e.contains("gap-err"))
    );
    assert!(
        h.app.agent_cards.observers[&key]
            .outputs
            .iter()
            .any(|o| o.matches(&o3, "stdout") && o.failed && o.rendered == 3)
    );
    h.app.host_observed(f3);
    h.app.on_action(Action::RetryRecovery);
    h.app.agent_card_read(
        key.clone(),
        tool_channel_read(obs_id, &s3, "stdout", 3, 6, "def"),
    );
    let c3 = card(&h.app, "hist-race").unwrap();
    assert_eq!(
        c3.transcript.find_tool(&k3).unwrap().output_content(),
        ["abcdefghi"]
    );
    assert!(c3.observation_error.is_none());
    let obs = &h.app.agent_cards.observers[&key];
    assert!(obs.outputs.iter().all(|o| !o.matches(&o3, "stdout")));
    assert!(obs.closed.iter().any(|(s, c)| s == &o3 && c == "stdout"));

    // 4. Negative control: missed ToolFinished + no gap replaces with canonical result.
    let (s4, k4, o4, st4, d4, _) = synthetic_tool_events(&turn, "race-4", 503, "abc", 3);
    h.app.host_observed(st4);
    h.app.host_observed(d4);
    h.app
        .host_observed(ObservationEvent::State(StateEvent::Toolcall {
            source: s4.clone(),
            data: ToolCallStateData {
                runner_revision: 1,
                response_index: 1,
                name: "bash".into(),
                state: ToolCallState::Finished,
                delegations: Vec::new(),
                outcome: Some(ToolResultOutcome::Success),
            },
        }));
    deliver_history(&mut h.app, 503, &s4.tool_call_id, "canonical-full");
    let call4 = card(&h.app, "hist-race")
        .unwrap()
        .transcript
        .find_tool(&k4)
        .unwrap();
    assert_eq!(call4.output_content(), ["canonical-full"]);
    assert!(call4.is_output_from_result());
    let obs = &h.app.agent_cards.observers[&key];
    assert!(obs.outputs.iter().all(|o| !o.matches(&o4, "stdout")));
    assert!(obs.closed.iter().any(|(s, c)| s == &o4 && c == "stdout"));

    // 5. Repeated same-position History switches back to canonical result once, idempotently.
    let (s5, k5, o5, st5, d5, _) = synthetic_tool_events(&turn, "race-5", 504, "abc", 6);
    h.app.host_observed(st5);
    h.app.host_observed(d5);
    let win5 = history_with_tool_result(&base_win, &turn_id, 504, &s5.tool_call_id, "abcdef");
    let send_win5 = |app: &mut App| {
        let ep = {
            let obs = app.agent_cards.observers.get_mut(&key).unwrap();
            obs.history_epoch += 1;
            obs.reading_epoch = Some(obs.history_epoch);
            obs.history_epoch
        };
        app.agent_card_read(
            key.clone(),
            Read::History {
                observer_id: obs_id,
                epoch: ep,
                through: turn_id.clone(),
                result: Ok(win5.clone()),
            },
        );
    };
    let tool_block_rev = |app: &App, target: &ToolCallRef| {
        let transcript = &card(app, "hist-race").unwrap().transcript;
        let at = transcript
            .blocks()
            .iter()
            .position(|b| matches!(b, Block::Tool(call) if call.key.call_ref() == Some(target)))
            .unwrap();
        transcript.revisions().nth(at).unwrap()
    };
    send_win5(&mut h.app);
    let call5 = card(&h.app, "hist-race")
        .unwrap()
        .transcript
        .find_tool(&k5)
        .unwrap();
    assert_eq!(call5.output_content(), ["abc"]);
    assert!(!call5.is_output_from_result());
    assert!(
        h.app.agent_cards.observers[&key]
            .outputs
            .iter()
            .any(|o| o.matches(&o5, "stdout"))
    );
    let rev_before = tool_block_rev(&h.app, &k5);
    h.app
        .host_observed(ObservationEvent::State(StateEvent::Toolcall {
            source: s5.clone(),
            data: ToolCallStateData {
                runner_revision: 1,
                response_index: 1,
                name: "bash".into(),
                state: ToolCallState::Finished,
                delegations: Vec::new(),
                outcome: Some(ToolResultOutcome::Success),
            },
        }));
    send_win5(&mut h.app);
    let call5 = card(&h.app, "hist-race")
        .unwrap()
        .transcript
        .find_tool(&k5)
        .unwrap();
    assert_eq!(call5.output_content(), ["abcdef"]);
    assert!(call5.is_output_from_result());
    let rev_after = tool_block_rev(&h.app, &k5);
    assert!(rev_after > rev_before);
    let obs = &h.app.agent_cards.observers[&key];
    assert!(obs.outputs.iter().all(|o| !o.matches(&o5, "stdout")));
    assert!(obs.closed.iter().any(|(s, c)| s == &o5 && c == "stdout"));
    send_win5(&mut h.app);
    assert_eq!(tool_block_rev(&h.app, &k5), rev_after);

    // 6. Preserved running tool accepts reconnect baseline output_positions.
    let (s6, k6, o6, st6, d6, f6) = synthetic_tool_events(&turn, "race-6", 505, "abc", 6);
    h.app.host_observed(st6);
    h.app.host_observed(d6);
    deliver_history(&mut h.app, 505, &s6.tool_call_id, "abcdef");
    assert!(
        !card(&h.app, "hist-race")
            .unwrap()
            .transcript
            .find_tool(&k6)
            .unwrap()
            .is_output_from_result()
    );
    let mut baseline = host_baseline(&h, [EventCategory::State, EventCategory::Output]).await;
    baseline.initial_states.push(StateEvent::Toolcall {
        source: s6.clone(),
        data: ToolCallStateData {
            runner_revision: 1,
            response_index: 1,
            name: "bash".into(),
            state: ToolCallState::Running,
            delegations: Vec::new(),
            outcome: None,
        },
    });
    baseline.output_positions.push(OutputPosition {
        source: o6.clone(),
        channel: "stdout".into(),
        end: 6,
    });
    h.app.on_msg(Msg::HostBaseline(baseline));
    let reconn_ep = h.app.agent_cards.observers[&key].history_epoch;
    let win6 = history_with_tool_result(&base_win, &turn_id, 505, &s6.tool_call_id, "abcdef");
    h.app.agent_card_read(
        key.clone(),
        Read::History {
            observer_id: obs_id,
            epoch: reconn_ep,
            through: turn_id.clone(),
            result: Ok(win6),
        },
    );
    assert!(h.app.agent_cards.observers[&key].outputs.iter().any(|o| {
        o.matches(&o6, "stdout")
            && o.reading
            && o.buffer
                .next_read(16 * 1024)
                .is_some_and(|req| req.start == 3 && req.end == 6)
    }));
    h.app.agent_card_read(
        key.clone(),
        tool_channel_read(obs_id, &s6, "stdout", 3, 6, "def"),
    );
    h.app.host_observed(f6);
    assert_eq!(
        card(&h.app, "hist-race")
            .unwrap()
            .transcript
            .find_tool(&k6)
            .unwrap()
            .output_content(),
        ["abcdef"]
    );
    let obs = &h.app.agent_cards.observers[&key];
    assert!(obs.outputs.iter().all(|o| !o.matches(&o6, "stdout")));
    assert!(obs.closed.iter().any(|(s, c)| s == &o6 && c == "stdout"));

    working.finish();
    finish_parent_and_children(h, parent).await;
}
