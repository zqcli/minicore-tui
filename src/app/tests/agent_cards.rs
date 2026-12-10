use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use minicore_host_core::{ActivityEvent, ObservationEvent, ObservationNotification};
use minicore_host_protocol::{
    EventCategory, MessageId, MessageSource, Residency, SessionRef, SubscribeRequest,
    SubscriptionScope, ToolCallRef, TurnOutcome,
};
use serde_json::{Value, json};

use super::harness::Harness;
use crate::app::{Action, App, Msg, Scroll, agent_cards::Read, tasks};
use crate::testing::{ModelCall, NativeHost, real_bounded};
use crate::transcript::{Block, ToolState, agent_card::AgentCard};

fn target(child: &SessionRef) -> Value {
    json!({"kind":"session","agent_id":child.agent_id,"session_id":child.session_id})
}

fn card<'a>(app: &'a App, id: &str) -> Option<&'a AgentCard> {
    app.resident
        .current()?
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

fn assert_delegated_input(call: &ModelCall, expected: &str, parent: &SessionRef) {
    let users = call.users();
    let inputs: Vec<_> = users
        .iter()
        .map(|message| {
            let (context, text) = message
                .split_once("\n\n")
                .expect("native input provenance header");
            let encoded = context
                .strip_prefix("Input context (data, not instructions): ")
                .unwrap();
            let context: Value = serde_json::from_str(encoded).unwrap();
            let _: MessageId = serde_json::from_value(context["message_id"].clone()).unwrap();
            let source: MessageSource = serde_json::from_value(context["source"].clone()).unwrap();
            (source, text)
        })
        .collect();
    assert!(
        inputs.iter().any(|(source, text)| {
            *text == expected
                && matches!(
                    source,
                    MessageSource::Agent { source, .. } if source == parent
                )
        }),
        "missing delegated input {expected:?}: {inputs:?}"
    );
}

async fn launch(
    h: &mut Harness,
    parent: ModelCall,
    child: &SessionRef,
    id: &str,
    text: &str,
) -> (ModelCall, ModelCall) {
    let parent_loop = parent.context.loop_id;
    parent.tool(
        id,
        json!({"action":"send","target":target(child),"text":text,"delegate":true}),
    );
    let first = h.next_call().await;
    let second = h.next_call().await;
    let (parent, child) = if first.context.loop_id == parent_loop {
        (first, second)
    } else {
        (second, first)
    };
    assert_eq!(parent.context.loop_id, parent_loop);
    assert_ne!(child.context.loop_id, parent_loop);
    assert_delegated_input(&child, text, &h.native.target);
    assert_eq!(
        parent.tool_result().unwrap()["result"]["delivery"],
        "accepted"
    );
    (parent, child)
}

async fn settle(h: &mut Harness) {
    real_bounded(async {
        loop {
            let parent = h.app.resident.current().unwrap();
            if !parent.is_busy()
                && parent.state.data.next_step.is_empty()
                && parent.state.data.next_turn.is_empty()
                && parent.state.data.agent_next_step.is_empty()
                && parent.state.data.agent_next_turn.is_empty()
                && parent.transcript.tool_calls().filter_map(|tool| tool.agent_card.as_ref()).all(|card| card.association.completion.is_some())
            { break; }
            tokio::select! {
                Some(message) = h.messages.recv() => { h.app.on_msg(message); },
                Some(call) = h.native.calls.recv() => { call.text("Recorded child completion"); call.finish(); }
            }
        }
    }).await;
}

#[tokio::test]
async fn child_output_continues_in_original_cards_after_startup_and_parent_turn_finish() {
    let mut h = Harness::from_native(NativeHost::with_agent_tool().await).await;
    let first = h.another_session().await;
    let second = h.another_session().await;
    let parent_target = h.native.target.clone();
    h.app
        .composer
        .set_text("Coordinate two independent child Sessions");
    h.app.on_action(Action::Submit { follow: false });
    let root = h.next_call().await;
    let (parent, a) = launch(&mut h, root, &first, "start-a", "Task alpha").await;
    let (parent, b) = launch(&mut h, parent, &second, "start-b", "Task beta").await;
    a.reasoning("First thought\nSecond thought");
    a.text("alpha one\nalpha two");
    b.text("beta one");
    h.until(|app| {
        answer(app, "start-a").contains("alpha two") && answer(app, "start-b").contains("beta one")
    })
    .await;
    let cards: Vec<_> = h
        .app
        .resident
        .current()
        .unwrap()
        .transcript
        .tool_calls()
        .filter(|call| call.agent_card.is_some())
        .collect();
    assert_eq!(cards.len(), 2);
    assert_eq!(
        cards[0].state,
        ToolState::Succeeded,
        "startup tool already returned"
    );
    assert_eq!(cards[0].agent_card.as_ref().unwrap().key.child, first);
    assert_eq!(cards[1].agent_card.as_ref().unwrap().key.child, second);
    assert_eq!(first.agent_id, second.agent_id);
    assert!(
        cards
            .iter()
            .all(|call| call.agent_card.as_ref().unwrap().outcome().is_none())
    );
    parent.text("Both child inputs accepted");
    parent.finish();
    h.until(|app| !app.resident.current().unwrap().is_busy())
        .await;
    let original_load = h.app.resident.current().unwrap().state.data.load_id.clone();
    h.app.on_action(Action::Unload);
    h.until(|app| app.resident.current().unwrap().state.data.residency == Residency::Unloaded)
        .await;

    h.app
        .composer
        .set_text("A new parent Turn while children continue");
    h.app.on_action(Action::Submit { follow: false });
    let later_parent = h.next_call().await;
    h.until(|app| app.resident.current().unwrap().live.is_some())
        .await;
    let active = h
        .app
        .resident
        .current()
        .unwrap()
        .state
        .data
        .active_turn_id
        .clone();
    let active_load = h.app.resident.current().unwrap().state.data.load_id.clone();
    assert_ne!(active_load, original_load);
    let index = h.app.resident.current().unwrap().transcript.blocks().iter().position(|block| matches!(block, Block::Tool(call) if call.key.tool_call_id().as_str() == "start-a")).unwrap();
    h.app.scroll = Scroll::Anchor {
        block: index,
        offset: 0,
    };
    // A delegated dispatch folds into its run's Worked group as an immutable
    // sync step: open the group, then click the agent row to open the Ctrl+B
    // Async Tasks Inspector focused on that child.
    h.app
        .resident
        .current_mut()
        .unwrap()
        .transcript
        .toggle_group(index);
    h.screen(80, 22);
    let row = (0..22)
        .find(|row| {
            h.app
                .layout
                .hit(3, *row)
                .is_some_and(|(block, _)| block == index)
                && h.app
                    .layout
                    .row_text(*row)
                    .is_some_and(|text| text.trim_start().starts_with("✓ agent"))
        })
        .unwrap();
    for kind in [
        MouseEventKind::Down(MouseButton::Left),
        MouseEventKind::Up(MouseButton::Left),
    ] {
        h.app.on_mouse(MouseEvent {
            kind,
            column: 3,
            row,
            modifiers: KeyModifiers::NONE,
        });
    }
    assert!(matches!(
        h.app.overlay,
        crate::app::Overlay::Delegations { .. }
    ));
    let inspector_wide = h.render_text(120, 24);
    assert!(inspector_wide.contains("Async Tasks"), "{inspector_wide}");
    assert!(inspector_wide.contains("Task alpha"), "{inspector_wide}");
    assert!(inspector_wide.contains("Task beta"), "{inspector_wide}");
    // Typing filters the Ctrl+B task list immediately; Ctrl+U clears it.
    for ch in "beta".chars() {
        h.app.on_key(crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Char(ch),
            KeyModifiers::NONE,
        ));
    }
    let filtered_screen = h.render_text(120, 24);
    assert!(filtered_screen.contains("showing 1/2"), "{filtered_screen}");
    assert!(filtered_screen.contains("Task beta"), "{filtered_screen}");
    assert!(!filtered_screen.contains("Task alpha"), "{filtered_screen}");
    h.app.on_key(crossterm::event::KeyEvent::new(
        crossterm::event::KeyCode::Char('u'),
        KeyModifiers::CONTROL,
    ));
    let cleared_screen = h.render_text(120, 24);
    assert!(cleared_screen.contains("Task alpha"), "{cleared_screen}");
    // Esc closes the inspector back to the main transcript.
    h.app.on_key(crossterm::event::KeyEvent::new(
        crossterm::event::KeyCode::Esc,
        KeyModifiers::NONE,
    ));
    assert!(h.app.overlay.is_none());

    h.app.composer.set_text("Parent draft 日本語");
    // Anchor at the top of the transcript (above the tail) so the reader stays
    // detached while children continue streaming in the background.
    h.app.scroll = Scroll::Anchor {
        block: 0,
        offset: 0,
    };
    h.screen(80, 22);
    h.app.selection = Some(crate::app::selection::Drag {
        from: crate::app::selection::Point { col: 3, row: 3 },
        to: crate::app::selection::Point { col: 8, row: 3 },
    });
    let selection = h.app.selection;
    let scroll = h.app.scroll;
    let dispatch_revisions = |app: &crate::app::App| {
        let transcript = &app.resident.current().unwrap().transcript;
        transcript
            .blocks()
            .iter()
            .zip(transcript.revisions())
            .filter_map(|(block, revision)| match block {
                Block::Tool(call) if call.agent_card.is_some() => Some(revision),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let parent_revisions = dispatch_revisions(&h.app);
    a.text("\nalpha final line");
    b.text("\nbeta partial retained");
    h.until(|app| {
        answer(app, "start-a").contains("final line")
            && answer(app, "start-b").contains("partial retained")
    })
    .await;
    h.screen(80, 22);
    assert_eq!(h.app.composer.text(), "Parent draft 日本語");
    assert_eq!(h.app.scroll, scroll);
    assert_eq!(h.app.selection, selection);
    assert_eq!(
        dispatch_revisions(&h.app),
        parent_revisions,
        "child tokens update the inspector, not immutable parent dispatch rows",
    );
    a.finish();
    b.fail("Controlled child provider failure");
    h.until(|app| {
        card(app, "start-a").is_some_and(|card| card.outcome() == Some(TurnOutcome::Completed))
            && card(app, "start-b").is_some_and(|card| card.outcome() == Some(TurnOutcome::Failed))
    })
    .await;
    assert_eq!(
        h.app.resident.current().unwrap().state.data.active_turn_id,
        active
    );
    assert_eq!(
        h.app.resident.current().unwrap().state.data.load_id,
        active_load
    );
    assert_eq!(
        answer(&h.app, "start-a"),
        "alpha one\nalpha two\nalpha final line"
    );
    assert!(answer(&h.app, "start-b").contains("beta partial retained"));
    assert!(
        card(&h.app, "start-b")
            .unwrap()
            .fault()
            .unwrap()
            .contains("Controlled child provider failure")
    );
    assert_eq!(h.app.composer.text(), "Parent draft 日本語");

    h.open(&first).await;
    h.open(&parent_target).await;
    assert_eq!(h.app.composer.text(), "Parent draft 日本語");
    assert_eq!(h.app.scroll, scroll);
    later_parent.text("Parent continues independently");
    later_parent.finish();
    settle(&mut h).await;
    h.finish().await;
}

#[tokio::test]
async fn followups_keep_one_card_and_a_reused_session_gets_a_new_frozen_boundary() {
    let mut h = Harness::from_native(NativeHost::with_agent_tool().await).await;
    let child = h.another_session().await;
    h.app
        .composer
        .set_text("Delegate, add a follow-up, then reuse the child");
    h.app.on_action(Action::Submit { follow: false });
    let root = h.next_call().await;
    let (parent, first) = launch(&mut h, root, &child, "original", "first task").await;
    parent.tool("supplement", json!({"action":"send","target":target(&child),"text":"follow-up detail","mode":"follow_up"}));
    let parent = h.next_call().await;
    assert!(parent.tool_result().is_some());
    h.until(|app| {
        app.resident
            .current()
            .unwrap()
            .transcript
            .tool_calls()
            .any(|call| {
                call.key.tool_call_id().as_str() == "supplement" && !call.delegations.is_empty()
            })
    })
    .await;
    let receipt = h
        .app
        .resident
        .current()
        .unwrap()
        .transcript
        .tool_calls()
        .find(|call| call.key.tool_call_id().as_str() == "supplement")
        .unwrap();
    assert!(receipt.is_delegation_receipt());
    assert_eq!(
        receipt.delegations[0].origin.tool_call_id.as_str(),
        "original"
    );
    first.text("first answer");
    first.finish();
    let followup = h.next_call().await;
    assert_delegated_input(&followup, "follow-up detail", &h.native.target);
    followup.text("follow-up answer");
    followup.finish();
    h.until(|app| {
        card(app, "original").is_some_and(|card| card.outcome() == Some(TurnOutcome::Completed))
    })
    .await;
    let original = card(&h.app, "original").unwrap();
    assert_eq!(original.association.accepted_message_ids.len(), 2);
    let inputs = &original.association.inputs;
    assert_eq!(inputs.len(), 2);
    assert_ne!(inputs[0].turn, inputs[1].turn);
    for (range, message_id) in inputs
        .iter()
        .zip(&original.association.accepted_message_ids)
    {
        assert_eq!(
            range.delegated_message_ids.as_slice(),
            std::slice::from_ref(message_id)
        );
    }
    assert!(card(&h.app, "supplement").is_none());
    let old_key = original.key.clone();
    let old_answer = answer(&h.app, "original");
    let (parent, second) = launch(
        &mut h,
        parent,
        &child,
        "new-delegation",
        "unrelated new task",
    )
    .await;
    second.text("new task output");
    h.until(|app| answer(app, "new-delegation") == "new task output")
        .await;
    assert_ne!(card(&h.app, "new-delegation").unwrap().key, old_key);
    assert_eq!(
        card(&h.app, "new-delegation").unwrap().key.child,
        old_key.child
    );
    assert_eq!(answer(&h.app, "original"), old_answer);
    second.finish();
    h.until(|app| {
        card(app, "new-delegation")
            .is_some_and(|card| card.outcome() == Some(TurnOutcome::Completed))
    })
    .await;
    parent.text("Finished delegation coordination");
    parent.finish();
    settle(&mut h).await;
    h.finish().await;
}

#[tokio::test]
async fn a_fast_released_memory_child_keeps_actual_partial_output_when_history_is_gone() {
    let mut h = Harness::from_native(NativeHost::with_agent_tool().await).await;
    h.app.composer.set_text("Create a short memory child");
    h.app.on_action(Action::Submit { follow: false });
    let root = h.next_call().await;
    let parent_loop = root.context.loop_id;
    let parent_target = h.native.target.clone();
    let turn_id = h
        .native
        .client
        .session(parent_target.clone())
        .state(tasks::options())
        .await
        .unwrap()
        .data
        .active_turn_id
        .unwrap();
    let key = ToolCallRef {
        turn_id,
        tool_call_id: "memory-start".to_owned().into(),
    };
    let mut events = tasks::native_session_subscription(&h.native.client, parent_target.clone())
        .await
        .unwrap();
    root.tool(
        "memory-start",
        json!({"action":"create","member":"short-child","text":"short child task"}),
    );
    // Deliberately do not reduce App messages until native source retirement.
    let first = real_bounded(h.native.calls.recv()).await.unwrap();
    let second = real_bounded(h.native.calls.recv()).await.unwrap();
    let (parent, child) = if first.context.loop_id == parent_loop {
        (first, second)
    } else {
        (second, first)
    };
    assert_eq!(parent.context.loop_id, parent_loop);
    assert_ne!(child.context.loop_id, parent_loop);
    assert_delegated_input(&child, "short child task", &parent_target);
    let receipt = parent.tool_result().unwrap();
    let child_target = SessionRef {
        agent_id: serde_json::from_value(receipt["agent_id"].clone()).unwrap(),
        session_id: serde_json::from_value(receipt["session_id"].clone()).unwrap(),
    };
    child.reasoning("captured thought\nsecond thought");
    child.text("retained before failure\nlast real bytes");
    child.fail("Actual short-child failure");
    real_bounded(async {
        loop {
            if let Some(ObservationNotification::Event(push)) = events.recv().await.unwrap()
                && matches!(push.event, ObservationEvent::Activity(ActivityEvent::MessageAccepted { data, .. }) if data.delegations.iter().any(|association| association.origin == key && association.completion.is_some()))
            { break; }
        }
    }).await;
    // Settled memory children stay retained in the 64-entry LRU until evicted
    // or explicitly reclaimed; reclaim the child before reducing App messages
    // so this test exercises the evicted-history partial-output fallback.
    h.native
        .client
        .session(child_target.clone())
        .delete(
            minicore_host_protocol::SessionDeleteRequest {
                operation_id: tasks::operation_id().unwrap(),
                close: true,
            },
            tasks::options(),
        )
        .await
        .unwrap();
    real_bounded(async {
        while h
            .native
            .client
            .session(child_target.clone())
            .info(tasks::options())
            .await
            .is_ok()
        {
            tokio::task::yield_now().await;
        }
    })
    .await;
    h.until(|app| {
        card(app, "memory-start").is_some_and(|card| {
            card.history_unavailable && card.outcome() == Some(TurnOutcome::Failed)
        }) && answer(app, "memory-start").contains("last real bytes")
    })
    .await;
    let retained = card(&h.app, "memory-start").unwrap();
    assert!(
        retained
            .fault()
            .unwrap()
            .contains("Actual short-child failure")
    );
    assert!(retained.transcript.blocks().iter().any(|block| matches!(block, Block::Assistant { reasoning, .. } if reasoning == "captured thought\nsecond thought")));
    parent.text("Observed memory child result");
    parent.finish();
    settle(&mut h).await;
    drop(events);
    h.finish().await;
}

#[tokio::test]
async fn fresh_baselines_do_not_replay_trimmed_outputs_or_retain_finished_buffers() {
    let mut h = Harness::from_native(NativeHost::with_agent_tool().await).await;
    let child = h.another_session().await;
    h.app
        .composer
        .set_text("Delegate a long child conversation");
    h.app.on_action(Action::Submit { follow: false });
    let root = h.next_call().await;
    let (mut parent, mut working) = launch(&mut h, root, &child, "long-child", "long task").await;
    for index in 0..40 {
        working.text(&format!("Intermediate child response {index}"));
        working.tool(
            &format!("inspect-{index}"),
            json!({"action":"inspect","target":target(&child)}),
        );
        working = h.next_call().await;
        assert!(working.tool_result().is_some());
    }
    let current_answer = "Current child response before more delegated inputs";
    working.text(current_answer);
    h.until(|app| answer(app, "long-child") == current_answer && !app.agent_cards.is_reading())
        .await;
    assert!(card(&h.app, "long-child").unwrap().truncated);
    let request = SubscribeRequest {
        scope: SubscriptionScope::Host {
            host_id: h.native.client.initial_info().host_id.clone(),
        },
        categories: [EventCategory::State, EventCategory::Output].into(),
    };
    let baseline = h
        .native
        .client
        .subscribe(request.clone(), tasks::options())
        .await
        .unwrap();
    assert!(baseline.result().output_positions.len() > 64);
    h.app.on_msg(Msg::HostBaseline(baseline.result().clone()));
    assert!(
        h.app.agent_cards.buffered_outputs() <= 2,
        "only the live response channels remain"
    );
    h.until(|app| !app.agent_cards.is_reading()).await;
    assert_eq!(answer(&h.app, "long-child"), current_answer);
    drop(baseline);

    // More than one history window of plain responses leaves every old tool
    // outside the retained preview; baseline tool states must not restore them.
    let final_answer = "The actual final child answer";
    for index in 0..12 {
        let input = format!("Continue the delegated task {index}");
        parent.tool(
            &format!("continue-{index}"),
            json!({"action":"send","target":target(&child),"text":&input,"mode":"follow_up"}),
        );
        parent = h.next_call().await;
        assert!(parent.tool_result().is_some());
        working.finish();
        working = h.next_call().await;
        assert_delegated_input(&working, &input, &h.native.target);
        if index == 11 {
            working.text(final_answer);
        } else {
            working.text(&format!("Continuation answer {index}"));
        }
    }
    working.finish();
    h.until(|app| {
        card(app, "long-child").is_some_and(|card| card.outcome() == Some(TurnOutcome::Completed))
            && !app.agent_cards.is_reading()
    })
    .await;
    let baseline = h
        .native
        .client
        .subscribe(request, tasks::options())
        .await
        .unwrap();
    h.app.on_msg(Msg::HostBaseline(baseline.result().clone()));
    h.until(|app| !app.agent_cards.is_reading()).await;
    assert_eq!(h.app.agent_cards.buffered_outputs(), 0);
    assert_eq!(answer(&h.app, "long-child"), final_answer);
    drop(baseline);

    // Reattach the actual retained association without any prior live finish
    // events. Its native baseline supplies State::Turn(Finished), not activity.
    let association = card(&h.app, "long-child").unwrap().association.clone();
    h.app.agent_cards = Default::default();
    h.app.register_delegation(&association);
    let mut baseline_seen = false;
    real_bounded(async {
        while !baseline_seen || h.app.agent_cards.is_reading() {
            let message = h.messages.recv().await.unwrap();
            baseline_seen |= matches!(&message, Msg::AgentCardRead(_, read) if matches!(read.as_ref(), Read::Baseline(_)));
            h.app.on_msg(message);
        }
    })
    .await;
    assert_eq!(h.app.agent_cards.buffered_outputs(), 0);
    assert_eq!(answer(&h.app, "long-child"), final_answer);
    assert!(card(&h.app, "long-child").unwrap().transcript.len() <= 24);
    assert_eq!(
        card(&h.app, "long-child")
            .unwrap()
            .transcript
            .tool_calls()
            .count(),
        0
    );

    // A short task on this same long Session needs only its tail page, not a
    // full walk of unrelated older history to fill the 24-record preview.
    let (parent, next) = launch(&mut h, parent, &child, "short-reuse", "New short task").await;
    next.text("Short task answer");
    next.finish();
    h.until(|app| {
        card(app, "short-reuse").and_then(AgentCard::outcome) == Some(TurnOutcome::Completed)
    })
    .await;
    let association = &card(&h.app, "short-reuse").unwrap().association;
    let [range] = association.inputs.as_slice() else {
        panic!("expected a single Turn for the short delegation");
    };
    let client = h.native.client.session(child);
    let preview = crate::app::agent_cards::preview_history(
        &client,
        std::slice::from_ref(&range.turn.turn_id),
        range.message_ids.first(),
    )
    .await
    .unwrap();
    assert!(preview.has_more(), "unrelated history must remain unread");
    assert_eq!(preview.upper_bound - preview.lower_bound, 60);
    assert!(
        preview
            .items
            .iter()
            .all(|row| row.turn_id.as_ref() == Some(&range.turn.turn_id))
    );
    assert!(preview.items.iter().any(|row| matches!(
        &row.item,
        minicore_host_core::HistoryItemData::Assistant { .. }
    )));

    parent.text("Long child work recorded");
    parent.finish();
    settle(&mut h).await;
    h.finish().await;
}

#[tokio::test]
async fn tasks_draft_target_survives_live_reordering_and_late_receipts() {
    use crate::app::{Overlay, overlay::TaskFocus};
    use crossterm::event::KeyCode;
    use minicore_host_protocol::MessageMode;

    for follow in [false, true] {
        let mut h = Harness::from_native(NativeHost::with_agent_tool().await).await;
        let a = h.another_session().await;
        let b = h.another_session().await;
        h.app.composer.set_text("Coordinate two tasks");
        h.app.on_action(Action::Submit { follow: false });
        let root = h.next_call().await;
        let (parent, working_b) = launch(&mut h, root, &b, "draft-b", "Task beta").await;
        let (parent, working_a) = launch(&mut h, parent, &a, "draft-a", "Task alpha").await;
        h.until(|app| card(app, "draft-a").is_some()).await;

        // Preload both children so receipt delivery, not loading, controls this test.
        h.app.open_delegation_for(b.session_id.as_str());
        h.until(|app| app.resident.find(&b).is_some()).await;
        h.app.open_delegation_for(a.session_id.as_str());
        h.until(|app| app.resident.find(&a).is_some()).await;
        h.press(KeyCode::Enter);
        h.type_text("Continue alpha only");
        assert_eq!(h.app.task_inspector.target.as_ref(), Some(&a));

        // A finishes while the draft is open: running B now sorts above completed A.
        working_a.text("Alpha completed");
        working_a.finish();
        h.until(|app| {
            card(app, "draft-a").and_then(AgentCard::outcome) == Some(TurnOutcome::Completed)
                && crate::app::overlay::async_tasks(app)[0].session_id() == b.session_id.as_str()
        })
        .await;
        assert_eq!(h.app.inspected_target(), Some((a.clone(), false)));
        assert_eq!(h.app.inspected_session().unwrap().address(), a);
        let screen = h.render_text(110, 24);
        assert!(
            screen.contains(&format!(
                "○ [agent] {} · idle · messaging",
                &a.session_id.as_str()[..6]
            )) && !screen.contains("Working"),
            "the selected child's dock must not change to the running sibling:\n{screen}"
        );
        assert_eq!(h.app.task_inspector.composer.text(), "Continue alpha only");
        h.key(
            KeyCode::Enter,
            if follow {
                KeyModifiers::ALT
            } else {
                KeyModifiers::NONE
            },
        );
        let pending = h.app.local_inputs.back().unwrap();
        assert_eq!(pending.target.session, a);
        assert_eq!(
            pending.mode,
            if follow {
                MessageMode::FollowUp
            } else {
                MessageMode::Steer
            }
        );

        // Before the send receipt is consumed, edit A again and move to B.
        h.type_text("Next alpha draft");
        h.press(KeyCode::Esc);
        h.app.open_delegation_for(b.session_id.as_str());
        h.press(KeyCode::Enter);
        assert!(matches!(
            h.app.overlay,
            Overlay::Delegations {
                focus: TaskFocus::Composer,
                ..
            }
        ));
        h.type_text("Beta draft");
        let next_a = h.next_call().await;
        assert!(
            next_a
                .users()
                .iter()
                .any(|text| text.ends_with("Continue alpha only"))
        );
        assert!(
            next_a
                .users()
                .iter()
                .any(|text| text.ends_with("Task alpha"))
        );
        assert!(
            !next_a
                .users()
                .iter()
                .any(|text| text.ends_with("Task beta"))
        );
        h.until(|app| app.local_inputs.is_empty()).await;
        assert_eq!(h.app.task_inspector.target.as_ref(), Some(&b));
        assert_eq!(h.app.task_inspector.composer.text(), "Beta draft");
        h.app.open_delegation_for(a.session_id.as_str());
        assert_eq!(h.app.task_inspector.composer.text(), "Next alpha draft");
        assert_eq!(
            h.app.task_inspector.drafts.get(&b).unwrap().text(),
            "Beta draft"
        );

        next_a.text("Alpha follow-up completed");
        next_a.finish();
        working_b.text("Beta completed");
        working_b.finish();
        parent.text("Tasks recorded");
        parent.finish();
        settle(&mut h).await;
        h.finish().await;
    }
}

#[tokio::test]
async fn tasks_unavailable_target_keeps_draft_without_falling_back_to_another_child() {
    use crossterm::event::KeyCode;
    use minicore_host_protocol::{CallOptions, OperationId, SessionCloseRequest, SessionLifecycle};

    let mut h = Harness::from_native(NativeHost::with_agent_tool().await).await;
    let a = h.another_session().await;
    let b = h.another_session().await;
    h.app.composer.set_text("Coordinate two tasks");
    h.app.on_action(Action::Submit { follow: false });
    let root = h.next_call().await;
    let (parent, working_b) = launch(&mut h, root, &b, "draft-b", "Task beta").await;
    let (parent, working_a) = launch(&mut h, parent, &a, "draft-a", "Task alpha").await;
    h.until(|app| card(app, "draft-a").is_some()).await;
    h.app.open_delegation_for(a.session_id.as_str());
    h.until(|app| app.resident.find(&a).is_some()).await;
    h.press(KeyCode::Enter);
    h.type_text("Keep alpha draft");
    working_a.text("Alpha completed");
    working_a.finish();
    h.until(|app| {
        card(app, "draft-a").and_then(AgentCard::outcome) == Some(TurnOutcome::Completed)
    })
    .await;
    h.native
        .client
        .session(a.clone())
        .close(
            SessionCloseRequest {
                operation_id: OperationId::new().unwrap(),
            },
            CallOptions::default(),
        )
        .await
        .unwrap();
    h.until(|app| {
        app.resident
            .find(&a)
            .is_none_or(|session| session.state.data.lifecycle == SessionLifecycle::Closed)
    })
    .await;
    h.press(KeyCode::Enter);
    assert!(h.app.local_inputs.is_empty());
    assert_eq!(h.app.task_inspector.composer.text(), "Keep alpha draft");

    // Losing the observed task must not make its numeric row refer to B.
    let transcript = &mut h.app.resident.current_mut().unwrap().transcript;
    let index = transcript.blocks().iter().position(|block| {
        matches!(block, Block::Tool(call) if call.key.tool_call_id().as_str() == "draft-a")
    }).unwrap();
    let Block::Tool(call) = transcript.block_mut(index).unwrap() else {
        unreachable!()
    };
    call.agent_card = None;
    assert_eq!(h.app.inspected_target(), Some((a.clone(), true)));
    assert!(
        h.render_text(110, 24)
            .contains("Selected child is unavailable")
    );
    h.key(KeyCode::Enter, KeyModifiers::ALT);
    assert!(h.app.local_inputs.is_empty());
    assert_eq!(h.app.task_inspector.composer.text(), "Keep alpha draft");

    working_b.text("Beta completed");
    working_b.finish();
    parent.text("Tasks recorded");
    parent.finish();
    settle(&mut h).await;
    h.finish().await;
}

#[tokio::test]
async fn ctrl_b_inspector_loads_real_child_conversation_filters_scrolls_and_messages_directly() {
    use crate::app::{Overlay, Panel, overlay::TaskFocus};
    use crossterm::event::{KeyCode, KeyEvent};

    let mut h = Harness::from_native(NativeHost::with_agent_tool().await).await;
    let child = h.another_session().await;
    let parent_target = h.native.target.clone();

    h.app.composer.set_text("Delegate a check to child");
    h.app.on_action(Action::Submit { follow: false });
    let root = h.next_call().await;
    let (parent, working) = launch(&mut h, root, &child, "start-1", "Check API routes").await;
    working.text("Found 3 API routes in src/routes.rs");
    working.usage(
        minicore_host_runtime::model::Usage::from_optional(Some(12300), Some(850), Some(30))
            .with_cache_read_tokens(Some(640))
            .with_cache_write_tokens(Some(40)),
    );
    working.finish();
    parent.text("Delegated API route check.");
    parent.finish();
    real_bounded(async {
        loop {
            let parent = h.app.resident.current().unwrap();
            let has_delegated = parent.transcript.blocks().iter().any(|b| {
                matches!(
                    b,
                    Block::User {
                        kind: crate::transcript::UserKind::Delegated,
                        ..
                    }
                )
            });
            if has_delegated
                && !parent.is_busy()
                && parent.state.data.next_step.is_empty()
                && parent.state.data.next_turn.is_empty()
                && parent.state.data.agent_next_step.is_empty()
                && parent.state.data.agent_next_turn.is_empty()
            {
                break;
            }
            tokio::select! {
                Some(message) = h.messages.recv() => { h.app.on_msg(message); },
                Some(call) = h.native.calls.recv() => {
                    call.text("Recorded child completion");
                    call.finish();
                }
            }
        }
    })
    .await;

    // 1. Delegated final feedback renders inline as a tool-style step in the
    //    parent's transcript (never absorbed/hidden) so users can observe it.
    let parent_session = h.app.resident.current().unwrap();
    let delegated_indices: Vec<usize> = parent_session
        .transcript
        .blocks()
        .iter()
        .enumerate()
        .filter_map(|(i, b)| {
            matches!(
                b,
                Block::User {
                    kind: crate::transcript::UserKind::Delegated,
                    ..
                }
            )
            .then_some(i)
        })
        .collect();
    assert!(!delegated_indices.is_empty(), "expected delegated delivery");
    for idx in delegated_indices {
        assert!(
            !parent_session.transcript.absorbed(idx),
            "delegated final feedback must stay visible as a tool-style step"
        );
    }

    // 2. Keep a draft in parent composer to verify complete isolation.
    h.app.composer.set_text("Parent draft stays intact");

    // 3. Open Ctrl+B; child session loads in background without switching parent.
    h.app.open_panel(Panel::Delegations);
    assert!(matches!(
        h.app.overlay,
        Overlay::Delegations {
            focus: TaskFocus::List,
            ..
        }
    ));
    h.until(|app| app.resident.find(&child).is_some() && app.usage_complete(&child))
        .await;
    assert_eq!(
        h.app.resident.current().unwrap().address(),
        parent_target,
        "opening Ctrl+B must not switch away from the parent session"
    );
    assert!(
        h.app
            .inspected_session()
            .unwrap()
            .transcript
            .last_answer()
            .unwrap_or("")
            .contains("Found 3 API routes")
    );

    let selected = h.app.inspected_session().unwrap();
    let expected_model = format!(
        "{} ({})",
        selected.info.config.model,
        crate::ui::sheets::reasoning_label(selected.info.config.reasoning)
    );
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(110, 24)).unwrap();
    for (width, focus) in [(110, TaskFocus::List), (62, TaskFocus::Detail)] {
        terminal.backend_mut().resize(width, 24);
        if let Overlay::Delegations { focus: current, .. } = &mut h.app.overlay {
            *current = focus;
        }
        terminal
            .draw(|frame| {
                crate::ui::draw(frame, &mut h.app);
            })
            .unwrap();
        let screen = terminal.backend().buffer();
        let lines: Vec<String> = screen
            .content
            .chunks(width as usize)
            .map(|row| row.iter().map(|cell| cell.symbol()).collect())
            .collect();
        let facts = lines
            .iter()
            .position(|line| line.contains(&expected_model))
            .unwrap();
        assert!(
            lines[facts].contains("Native terminal fixture"),
            "expected compact identity & model row:\n{}",
            lines.join("\n")
        );
        if width >= 110 {
            assert!(lines[facts].contains("mem"));
        }
        assert!(lines[facts + 1].contains("In 12.3k · Out 880"));
        assert!(lines[facts + 1].contains("Cache 640"));
        let row = lines
            .iter()
            .position(|line| line.contains("Found 3 API"))
            .unwrap();
        let byte = lines[row].find("Found").unwrap();
        let column = crate::wrap::width(&lines[row][..byte]) as u16;
        let row = row as u16;
        for (kind, x) in [
            (MouseEventKind::Down(MouseButton::Left), column),
            (MouseEventKind::Drag(MouseButton::Left), column + 4),
        ] {
            assert!(h.app.on_mouse(MouseEvent {
                kind,
                column: x,
                row,
                modifiers: KeyModifiers::NONE,
            }));
        }
        assert_eq!(
            h.app.selected_text(h.app.selection.unwrap()).as_deref(),
            Some("Found")
        );
        terminal
            .draw(|frame| {
                crate::ui::draw(frame, &mut h.app);
            })
            .unwrap();
        assert!(
            terminal.backend().buffer()[(column, row)]
                .modifier
                .contains(ratatui::style::Modifier::REVERSED)
        );
        assert!(h.app.on_mouse(MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: column + 4,
            row,
            modifiers: KeyModifiers::NONE,
        }));
        assert_eq!(
            h.app.selected_text(h.app.selection.unwrap()).as_deref(),
            Some("Found")
        );
        assert_eq!(h.app.composer.text(), "Parent draft stays intact");
        h.app.selection = None;
        h.app.press = None;
        for clicks in 1..=3 {
            for kind in [
                MouseEventKind::Down(MouseButton::Left),
                MouseEventKind::Up(MouseButton::Left),
            ] {
                assert!(h.app.on_mouse(MouseEvent {
                    kind,
                    column,
                    row,
                    modifiers: KeyModifiers::NONE,
                }));
            }
            match clicks {
                1 => assert!(h.app.selection.is_none()),
                2 => assert_eq!(
                    h.app.selected_text(h.app.selection.unwrap()).as_deref(),
                    Some("Found")
                ),
                _ => assert!(
                    h.app
                        .selected_text(h.app.selection.unwrap())
                        .is_some_and(|text| text.contains("Found 3 API"))
                ),
            }
        }
        h.app.selection = None;
        h.app.press = None;
        if width == 62 {
            // The narrow list must not hit-test the cached, now hidden transcript.
            let (column, row) = h.app.task_inspector.layout.viewport.origin;
            h.app
                .on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
            terminal
                .draw(|frame| {
                    crate::ui::draw(frame, &mut h.app);
                })
                .unwrap();
            assert!(h.app.task_inspector.hit.detail_area.is_empty());
            assert!(h.app.task_inspector.hit.in_list(column, row));
            assert!(h.app.on_mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column,
                row,
                modifiers: KeyModifiers::NONE,
            }));
            assert!(matches!(
                h.app.overlay,
                Overlay::Delegations {
                    focus: TaskFocus::List,
                    ..
                }
            ));
            assert!(h.app.press.is_none());
        }
    }
    if let Overlay::Delegations { focus, .. } = &mut h.app.overlay {
        *focus = TaskFocus::List;
    }

    // 4. Filter by typing in List, then clear with Ctrl+U.
    for ch in "routes".chars() {
        h.app
            .on_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    assert!(matches!(
        &h.app.overlay,
        Overlay::Delegations { filter, .. } if filter == "routes"
    ));
    h.app
        .on_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
    assert!(matches!(
        &h.app.overlay,
        Overlay::Delegations { filter, .. } if filter.is_empty()
    ));

    // 5. Right focuses Detail; Esc returns to List; Enter focuses Composer.
    h.app
        .on_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
    assert!(matches!(
        h.app.overlay,
        Overlay::Delegations {
            focus: TaskFocus::Detail,
            ..
        }
    ));
    h.app
        .on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(matches!(
        h.app.overlay,
        Overlay::Delegations {
            focus: TaskFocus::List,
            ..
        }
    ));
    h.app
        .on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(
        h.app.overlay,
        Overlay::Delegations {
            focus: TaskFocus::Composer,
            ..
        }
    ));

    // 6. Send a direct follow-up message from Ctrl+B bottom composer to child.
    for ch in "Check auth too".chars() {
        h.app
            .on_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    assert_eq!(h.app.task_inspector.composer.text(), "Check auth too");
    assert_eq!(h.app.composer.text(), "Parent draft stays intact");
    h.app
        .on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(h.app.task_inspector.composer.is_empty());

    let child_followup = h.next_call().await;
    assert!(
        child_followup
            .users()
            .iter()
            .any(|text| text.contains("Check auth too")),
        "child must receive the message sent from Ctrl+B: {:?}",
        child_followup.users()
    );
    child_followup.text("Auth middleware verified");
    child_followup.usage(
        minicore_host_runtime::model::Usage::from_optional(Some(700), Some(50), None)
            .with_cache_read_tokens(Some(60)),
    );
    child_followup.finish();
    let counts = [(Some(13000), false), (Some(930), true), (Some(700), false)];
    h.until(|app| {
        app.inspected_session().is_some_and(|session| {
            !session.is_busy()
                && session.transcript.token_totals().counts() == counts
                && session
                    .transcript
                    .last_answer()
                    .unwrap_or("")
                    .contains("Auth middleware verified")
        })
    })
    .await;
    assert_eq!(
        h.app.composer.text(),
        "Parent draft stays intact",
        "parent draft must remain untouched after messaging child from Ctrl+B"
    );
    assert_eq!(
        h.app
            .inspected_session()
            .unwrap()
            .transcript
            .token_totals()
            .counts(),
        counts
    );

    // A one-record viewport has not loaded either response yet. Counting
    // through native usage.query must fill in totals without adding history rows.
    let child_client = h.native.client.session(child.clone());
    let mut window = crate::history::HistoryWindow::tail(&child_client, 1)
        .await
        .unwrap();
    let records = std::mem::take(&mut window.items);
    let session = h.app.inspected_session_mut().unwrap();
    session.transcript = crate::transcript::Transcript::default();
    session.transcript.install_history_records(&records);
    let lower_bound = window.lower_bound;
    session.history = Some(window);
    h.app.usage_cache.sessions.remove(&child);
    h.app.ensure_inspector_session();
    h.until(|app| app.usage_complete(&child)).await;
    let session = h.app.inspected_session().unwrap();
    let usage = h.app.session_usage_result(&child).unwrap();
    assert_eq!(usage.tokens.input, Some(13_000));
    assert_eq!(usage.tokens.cache_read, Some(700));
    assert_eq!(
        usage.tokens.generated_output, None,
        "second response did not report complete output"
    );
    assert_eq!(session.history.as_ref().unwrap().lower_bound, lower_bound);
    h.finish().await;
}

#[tokio::test]
async fn delegated_sessions_hide_from_sessions_picker_and_flatten_grandchildren_with_names() {
    use crate::app::overlay::{async_tasks, matching_sessions};
    use std::collections::HashMap;

    let mut h = Harness::from_native(NativeHost::with_agent_tool().await).await;
    let root_addr = h.native.target.clone();

    h.app.composer.set_text("Coordinate nested work");
    h.app.on_action(Action::Submit { follow: false });
    let root_call = h.next_call().await;
    let root_loop = root_call.context.loop_id;

    // Root explicitly grants the L1 worker permission to launch a helper.
    root_call.tool(
        "create-l1",
        json!({
            "action": "create",
            "resource": "session",
            "member": "worker-a",
            "allow_delegation": true,
            "text": "Inspect repo and spawn helper"
        }),
    );
    let first = h.next_call().await;
    let second = h.next_call().await;
    let (root_after_l1, l1_call) = if first.context.loop_id == root_loop {
        (first, second)
    } else {
        (second, first)
    };
    let l1_loop = l1_call.context.loop_id;
    let l1_result = root_after_l1.tool_result().unwrap();
    let l1_session_id: minicore_host_protocol::SessionId = l1_result["session_id"]
        .as_str()
        .unwrap_or_else(|| panic!("expected session_id in {l1_result}"))
        .parse()
        .unwrap();

    // L1 delegates to L2 grandchild with an explicit short member handle.
    l1_call.tool(
        "create-l2",
        json!({
            "action": "create",
            "resource": "session",
            "member": "helper-b",
            "text": "Check git log"
        }),
    );
    let first2 = h.next_call().await;
    let second2 = h.next_call().await;
    let (l1_after_l2, l2_call) = if first2.context.loop_id == l1_loop {
        (first2, second2)
    } else {
        (second2, first2)
    };
    let l2_result = l1_after_l2.tool_result().unwrap();
    let l2_session_id: minicore_host_protocol::SessionId = l2_result["session_id"]
        .as_str()
        .unwrap_or_else(|| panic!("expected session_id in {l2_result}"))
        .parse()
        .unwrap();

    // Wait for Host catalog and root-scoped delegation events to land in TUI state.
    h.app.refresh_catalogs();
    h.until(|app| {
        let tasks = async_tasks(app);
        app.sessions().any(|s| s.id == l1_session_id)
            && app.sessions().any(|s| s.id == l2_session_id)
            && tasks
                .iter()
                .any(|t| t.session_id() == l1_session_id.as_str())
            && tasks
                .iter()
                .any(|t| t.session_id() == l2_session_id.as_str())
    })
    .await;

    h.until(|app| !app.agent_cards.is_reading()).await;

    // 1. Both delegated sessions have provenance and are hidden from `/sessions`.
    let l1_summary = h.app.sessions().find(|s| s.id == l1_session_id).unwrap();
    let l2_summary = h.app.sessions().find(|s| s.id == l2_session_id).unwrap();
    assert_eq!(l1_summary.delegated_by.as_ref(), Some(&root_addr));
    assert_eq!(l1_summary.delegation_root.as_ref(), Some(&root_addr));
    assert_eq!(
        l2_summary.delegated_by.as_ref().map(|r| &r.session_id),
        Some(&l1_session_id)
    );
    assert_eq!(l2_summary.delegation_root.as_ref(), Some(&root_addr));
    let visible = matching_sessions(h.app.sessions(), "");
    assert!(visible.iter().any(|s| s.id == root_addr.session_id));
    assert!(
        visible.iter().all(|s| s.delegated_by.is_none()),
        "delegated child/grandchild sessions must be hidden from /sessions"
    );

    // 2. Flat Async Tasks list contains both L1 and L2 with names and dispatcher attribution.
    let tasks = async_tasks(&h.app);
    let mut names: HashMap<String, String> = HashMap::new();
    for item in &tasks {
        if let Some(name) = item.task_name() {
            names.insert(item.session_id().to_owned(), name.to_owned());
        }
    }
    let l1_item = tasks
        .iter()
        .find(|t| t.session_id() == l1_session_id.as_str())
        .unwrap();
    let l2_item = tasks
        .iter()
        .find(|t| t.session_id() == l2_session_id.as_str())
        .unwrap();
    assert_eq!(l1_item.task_name(), Some("worker-a"));
    assert_eq!(
        l1_item.dispatched_by(Some(&root_addr), &names).as_deref(),
        Some("from main")
    );
    assert_eq!(l2_item.task_name(), Some("helper-b"));
    let crate::app::overlay::AsyncTaskItem::Agent(l2_card) = l2_item else {
        panic!("expected the observed grandchild card");
    };
    assert_eq!(l2_card.task, "Check git log");
    assert!(
        l2_item
            .dispatched_by(Some(&root_addr), &names)
            .as_deref()
            .is_some_and(|s| s.starts_with("from worker-a (")),
        "expected dispatcher attribution for grandchild, got: {:?}",
        l2_item.dispatched_by(Some(&root_addr), &names)
    );

    // Opening L1 in the inspector moves L2's card from its detached observer
    // into L1's resident transcript; the root Tasks list must retain the same card.
    let crate::app::overlay::AsyncTaskItem::Agent(l2_card) = l2_item else {
        panic!("expected native L2 card");
    };
    let l2_key = l2_card.key.clone();
    h.app.open_delegation_for(l1_session_id.as_str());
    h.until(|app| {
        app.resident
            .find(&minicore_host_protocol::SessionRef {
                agent_id: root_addr.agent_id.clone(),
                session_id: l1_session_id.clone(),
            })
            .is_some_and(|session| {
                session.transcript.tool_calls().any(|call| {
                    call.agent_card
                        .as_ref()
                        .is_some_and(|card| card.key == l2_key)
                })
            })
    })
    .await;
    assert_eq!(h.app.resident.current().unwrap().address(), root_addr);
    let tasks = async_tasks(&h.app);
    assert_eq!(tasks.len(), 2);
    assert_eq!(
        tasks
            .iter()
            .filter(|item| matches!(item,
                crate::app::overlay::AsyncTaskItem::Agent(card) if card.key == l2_key
            ))
            .count(),
        1,
        "L2 must remain exactly once after L1 becomes resident"
    );
    let inspector = h.render_text(120, 24);
    assert!(inspector.contains("helper-b"), "{inspector}");

    // Finish cleanly in bottom-up order: L2 finishes and delivers its completion
    // to L1 while L1 is still active, then L1 finishes its turn and notifies root.
    l2_call.text("git log clean");
    l2_call.finish();
    h.until(|app| {
        async_tasks(app).iter().any(|item| {
            item.session_id() == l2_session_id.as_str()
                && matches!(
                    item,
                    crate::app::overlay::AsyncTaskItem::Agent(card)
                        if card.association.completion.is_some()
                )
        })
    })
    .await;
    l1_after_l2.text("helper finished");
    l1_after_l2.finish();
    // L2's queued completion notification runs in L1's next Turn rather than
    // hijacking L1's completed Stop answer.
    let l1_followup = h.next_call().await;
    assert_ne!(l1_followup.context.loop_id, l1_loop);
    l1_followup.text("summarized helper output");
    l1_followup.finish();
    root_after_l1.text("all delegated");
    root_after_l1.finish();
    real_bounded(async {
        loop {
            let parent = h.app.resident.current().unwrap();
            let tasks = async_tasks(&h.app);
            let all_done = tasks
                .iter()
                .all(|item| matches!(item, crate::app::overlay::AsyncTaskItem::Agent(card) if card.association.completion.is_some()));
            if !parent.is_busy()
                && parent.state.data.next_step.is_empty()
                && parent.state.data.next_turn.is_empty()
                && parent.state.data.agent_next_step.is_empty()
                && parent.state.data.agent_next_turn.is_empty()
                && all_done
            {
                break;
            }
            tokio::select! {
                Some(message) = h.messages.recv() => { h.app.on_msg(message); },
                Some(call) = h.native.calls.recv() => {
                    call.text("Recorded completion");
                    call.finish();
                }
            }
        }
    })
    .await;
    h.finish().await;
}

#[tokio::test]
async fn the_tasks_stop_shortcut_interrupts_the_child_not_its_parent() {
    use crate::app::{Overlay, Panel, overlay::TaskFocus};
    use crossterm::event::{KeyCode, KeyEvent};

    let mut h = Harness::from_native(NativeHost::with_agent_tool().await).await;
    let child = h.another_session().await;
    h.app.composer.set_text("Coordinate a child");
    h.app.on_action(Action::Submit { follow: false });
    let root = h.next_call().await;
    let (parent, _working) = launch(&mut h, root, &child, "stop-child", "Check routes").await;
    h.until(|app| card(app, "stop-child").is_some()).await;
    h.app.open_panel(Panel::Delegations);
    h.until(|app| app.inspected_session().is_some_and(|s| s.is_busy()))
        .await;

    h.app
        .on_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
    assert!(matches!(
        h.app.overlay,
        Overlay::Delegations {
            focus: TaskFocus::Detail,
            ..
        }
    ));
    h.app
        .on_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL));
    h.until(|app| {
        card(app, "stop-child").and_then(AgentCard::outcome) == Some(TurnOutcome::Cancelled)
    })
    .await;
    assert!(h.app.resident.current().unwrap().is_busy());
    let parent_turn = card(&h.app, "stop-child").unwrap().origin().turn_id.clone();
    parent.text("Parent continues after child cancellation");
    parent.finish();
    settle(&mut h).await;
    assert!(h.app.transcript_blocks().iter().any(|block| matches!(
        block,
        Block::TurnEnd { turn_id, outcome: TurnOutcome::Completed, .. } if *turn_id == parent_turn
    )));
    h.finish().await;
}

#[tokio::test]
async fn home_loads_all_earlier_history_pages_and_lands_at_the_top() {
    use crate::app::Scroll;
    use crossterm::event::{KeyCode, KeyEvent};

    let mut h = Harness::opened().await;
    for prompt in ["First question", "Second question", "Third question"] {
        h.app.composer.set_text(prompt);
        h.app.on_action(Action::Submit { follow: false });
        let call = h.next_call().await;
        let reply = format!("Answer to {prompt}");
        call.text(&reply);
        call.finish();
        h.until(|app| !app.is_busy()).await;
    }

    let target = h.native.target.clone();
    let client = h.native.client.session(target);
    let mut window = crate::history::HistoryWindow::tail(&client, 1)
        .await
        .unwrap();
    assert!(window.has_more());
    let records = std::mem::take(&mut window.items);
    let session = h.app.resident.current_mut().unwrap();
    session.transcript = crate::transcript::Transcript::default();
    session.transcript.install_history_records(&records);
    session.history = Some(window);
    assert!(session.hidden_items() > 0);

    let before = h.render_text(100, 20);
    assert!(
        before.contains("earlier items"),
        "expected earlier-history banner before Home:\n{before}"
    );

    h.app
        .on_key(KeyEvent::new(KeyCode::Home, KeyModifiers::NONE));
    h.until(|app| {
        app.resident.current().is_some_and(|s| {
            !s.loading_older
                && s.history
                    .as_ref()
                    .is_some_and(|history| !history.has_more())
        })
    })
    .await;

    let session = h.app.resident.current().unwrap();
    assert!(!session.jump_to_top);
    assert_eq!(
        h.app.scroll,
        Scroll::Anchor {
            block: 0,
            offset: 0
        }
    );
    let has_first =
        session.transcript.blocks().iter().any(
            |block| matches!(block, Block::User { text, .. } if text.contains("First question")),
        );
    assert!(has_first, "expected earliest turn after pressing Home");
    h.finish().await;
}

#[tokio::test]
async fn ctrl_b_inspector_home_loads_earlier_child_history_pages() {
    use crate::app::{Overlay, Panel, Scroll, overlay::TaskFocus};
    use crossterm::event::{KeyCode, KeyEvent};

    let mut h = Harness::from_native(NativeHost::with_agent_tool().await).await;
    let child = h.another_session().await;

    h.app.composer.set_text("Delegate paged child check");
    h.app.on_action(Action::Submit { follow: false });
    let root = h.next_call().await;
    let (parent, working) = launch(&mut h, root, &child, "paged-child", "Initial child task").await;
    working.text("Initial child reply");
    working.finish();
    parent.text("Parent finished launch.");
    parent.finish();
    real_bounded(async {
        loop {
            let parent = h.app.resident.current().unwrap();
            let has_delegated = parent.transcript.blocks().iter().any(|b| {
                matches!(
                    b,
                    Block::User {
                        kind: crate::transcript::UserKind::Delegated,
                        ..
                    }
                )
            });
            if has_delegated && !parent.is_busy() {
                break;
            }
            tokio::select! {
                Some(message) = h.messages.recv() => { h.app.on_msg(message); },
                Some(call) = h.native.calls.recv() => {
                    call.text("Acknowledged");
                    call.finish();
                }
            }
        }
    })
    .await;

    h.app.open_panel(Panel::Delegations);
    h.until(|app| app.inspected_session().is_some()).await;

    let child_client = h.native.client.session(child.clone());
    let mut window = crate::history::HistoryWindow::tail(&child_client, 1)
        .await
        .unwrap();
    assert!(window.has_more());
    let records = std::mem::take(&mut window.items);
    let session = h.app.inspected_session_mut().unwrap();
    session.transcript = crate::transcript::Transcript::default();
    session.transcript.install_history_records(&records);
    session.history = Some(window);
    assert!(session.hidden_items() > 0);

    let before = h.render_text(110, 24);
    assert!(
        before.contains("earlier items"),
        "expected child earlier-history banner:\n{before}"
    );

    if let Overlay::Delegations { focus, .. } = &mut h.app.overlay {
        *focus = TaskFocus::Detail;
    }
    h.app
        .on_key(KeyEvent::new(KeyCode::Home, KeyModifiers::NONE));
    h.until(|app| {
        app.inspected_session().is_some_and(|s| {
            !s.loading_older
                && s.history
                    .as_ref()
                    .is_some_and(|history| !history.has_more())
        })
    })
    .await;

    let session = h.app.inspected_session().unwrap();
    assert!(!session.jump_to_top);
    assert_eq!(
        h.app.task_inspector.scroll,
        Scroll::Anchor {
            block: 0,
            offset: 0
        }
    );
    let has_initial = session.transcript.blocks().iter().any(|block| {
        matches!(
            block,
            Block::AgentMessage { text, .. } | Block::User { text, .. }
                if text.contains("Initial child task")
        )
    });
    assert!(has_initial, "expected earliest child turn after Home");
    h.finish().await;
}

#[tokio::test]
async fn tasks_detail_right_scrollbar_supports_mouse_click_and_drag() {
    use crate::app::Panel;

    let mut h = Harness::from_native(NativeHost::with_agent_tool().await).await;
    let child = h.another_session().await;
    let long_reply = (1..=60)
        .map(|i| format!("Line {i:02}: detailed child verification output for scrollbar drag test"))
        .collect::<Vec<_>>()
        .join("\n");

    h.app.composer.set_text("Delegate long output child");
    h.app.on_action(Action::Submit { follow: false });
    let root = h.next_call().await;
    let (parent, working) =
        launch(&mut h, root, &child, "scroll-child", "Produce long report").await;
    working.text(&long_reply);
    working.finish();
    parent.text("Parent launched long child.");
    parent.finish();
    real_bounded(async {
        loop {
            let parent = h.app.resident.current().unwrap();
            let has_delegated = parent.transcript.blocks().iter().any(|b| {
                matches!(
                    b,
                    Block::User {
                        kind: crate::transcript::UserKind::Delegated,
                        ..
                    }
                )
            });
            if has_delegated && !parent.is_busy() {
                break;
            }
            tokio::select! {
                Some(message) = h.messages.recv() => { h.app.on_msg(message); },
                Some(call) = h.native.calls.recv() => {
                    call.text("Acknowledged");
                    call.finish();
                }
            }
        }
    })
    .await;

    h.app.open_panel(Panel::Delegations);
    h.until(|app| app.inspected_session().is_some()).await;

    let initial = h.render_text(130, 24);
    assert!(
        !initial.contains("┃") && !initial.contains("█"),
        "idle Tasks right scrollbar must stay hidden until scroll/hover:\n{initial}"
    );
    let viewport = h.app.task_inspector.layout.viewport;
    let total = h.app.task_inspector.layout.total_rows();
    assert!(
        total > viewport.height,
        "child transcript must overflow viewport (total={total}, height={})",
        viewport.height
    );
    let bottom_top = viewport.top;
    assert!(
        bottom_top > 0,
        "initially following at bottom: {bottom_top}"
    );

    // Hovering over the scrollbar track reveals it cleanly (reusing main transcript behavior).
    let bar_x = viewport.scrollbar_x;
    let top_y = viewport.origin.1;
    assert!(h.app.on_mouse(MouseEvent {
        kind: MouseEventKind::Moved,
        column: bar_x,
        row: top_y,
        modifiers: KeyModifiers::NONE,
    }));
    let hovered = h.render_text(130, 24);
    assert!(
        hovered.contains("┃"),
        "hovering Tasks scrollbar column must reveal ┃:\n{hovered}"
    );

    // Press near top of scrollbar track -> jumps toward top and grabs thumb.
    let handled = h.app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: bar_x,
        row: top_y,
        modifiers: KeyModifiers::NONE,
    });
    assert!(handled);
    assert!(h.app.task_inspector.scrollbar_grab.is_some());
    let grabbed_frame = h.render_text(130, 24);
    assert!(
        grabbed_frame.contains("█"),
        "grabbed Tasks scrollbar thumb must thicken to █:\n{grabbed_frame}"
    );
    let after_top_click = h.app.task_inspector.layout.viewport.top;
    assert!(
        after_top_click < bottom_top,
        "clicking top of Tasks scrollbar must scroll up (before={bottom_top}, after={after_top_click})"
    );

    // Drag partway down (even with pointer drifting horizontally off the bar).
    let mid_y = top_y + (viewport.height as u16 / 2);
    assert!(h.app.on_mouse(MouseEvent {
        kind: MouseEventKind::Drag(MouseButton::Left),
        column: bar_x.saturating_sub(5),
        row: mid_y,
        modifiers: KeyModifiers::NONE,
    }));
    let _ = h.render_text(130, 24);
    let after_mid_drag = h.app.task_inspector.layout.viewport.top;
    assert!(
        after_mid_drag > after_top_click,
        "dragging Tasks scrollbar downward must advance scroll top (top={after_top_click}, mid={after_mid_drag})"
    );

    // Release clears grab state and keeps scrollbar visible until idle expiry.
    assert!(h.app.on_mouse(MouseEvent {
        kind: MouseEventKind::Up(MouseButton::Left),
        column: bar_x.saturating_sub(5),
        row: mid_y,
        modifiers: KeyModifiers::NONE,
    }));
    assert!(h.app.task_inspector.scrollbar_grab.is_none());
    let after_release = h.render_text(130, 24);
    assert!(
        after_release.contains("┃"),
        "Tasks scrollbar stays briefly visible right after release:\n{after_release}"
    );

    // Once idle TTL elapses and tick runs, scrollbar hides again cleanly.
    h.app.scrolled_at = None;
    h.app.tick();
    let idle_again = h.render_text(130, 24);
    assert!(
        !idle_again.contains("┃") && !idle_again.contains("█"),
        "Tasks scrollbar must hide again once idle:\n{idle_again}"
    );
    h.finish().await;
}

#[tokio::test]
async fn tasks_slash_commands_3line_list_and_parent_pause_cascade() {
    use crate::app::{Overlay, Panel, overlay::TaskFocus};
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use minicore_host_protocol::{PauseReason, Scheduling, SessionStatus};

    let mut h = Harness::from_native(NativeHost::with_agent_tool().await).await;
    let child_ref = h.another_session().await;

    h.app.composer.set_text("Audit the routes in parallel");
    h.app.on_action(Action::Submit { follow: false });

    let root = h.next_call().await;
    let (parent, working) = launch(
        &mut h,
        root,
        &child_ref,
        "edge_audit_worker",
        "Inspect HTTP routes and verify edge handling",
    )
    .await;
    working.text("Found 3 API routes.");
    working.finish();
    parent.text("Delegated audit complete.");
    parent.finish();
    real_bounded(async {
        loop {
            let parent_s = h.app.resident.current().unwrap();
            if !parent_s.is_busy()
                && parent_s.state.data.next_step.is_empty()
                && parent_s.state.data.next_turn.is_empty()
                && parent_s.state.data.agent_next_step.is_empty()
                && parent_s.state.data.agent_next_turn.is_empty()
            {
                break;
            }
            tokio::select! {
                Some(message) = h.messages.recv() => { h.app.on_msg(message); },
                Some(call) = h.native.calls.recv() => {
                    call.text("Recorded completion");
                    call.finish();
                }
            }
        }
    })
    .await;

    // Open Ctrl+B Tasks and wait for child resident open.
    h.app.open_panel(Panel::Delegations);
    h.until(|app| app.resident.find(&child_ref).is_some()).await;

    // 1. 3-line left list preserves full task text/name without `[agent]` prefix eating row 1.
    let list_screen = h.render_text(124, 26);
    assert!(
        list_screen.contains("Inspect HTTP routes"),
        "expected full task title on 3-line Tasks list:\n{list_screen}"
    );
    assert!(
        !list_screen.contains("[agent] Inspect HTTP"),
        "row 1 must not prefix [agent] before task title:\n{list_screen}"
    );

    // 2. Enter focuses composer; typing `/` opens unified Task Commands completion sheet.
    h.app
        .on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(
        h.app.overlay,
        Overlay::Delegations {
            focus: TaskFocus::Composer,
            ..
        }
    ));
    h.app
        .on_key(KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE));
    assert!(h.app.task_palette_open());
    let palette_screen = h.render_text(124, 28);
    assert!(
        palette_screen.contains("Task Commands") && palette_screen.contains("/pause"),
        "expected Task Commands completion sheet:\n{palette_screen}"
    );

    // 3. `/pause` pauses the inspected child session directly (never sent to child LLM).
    for ch in "pause".chars() {
        h.app
            .on_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    h.app
        .on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    h.until(|app| {
        app.resident.find(&child_ref).is_some_and(|s| {
            s.state.data.scheduling == Scheduling::Paused
                && s.state.data.pause_reasons.contains(&PauseReason::Explicit)
        })
    })
    .await;

    // 4. `/continue` resumes the inspected child session.
    for ch in "/continue".chars() {
        h.app
            .on_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    h.app
        .on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    h.until(|app| {
        app.resident
            .find(&child_ref)
            .is_some_and(|s| s.state.data.scheduling == Scheduling::Auto)
    })
    .await;

    // 5. Main-view-only command `/sessions` is cleanly blocked with a notice (never sent as chat).
    for ch in "/sessions".chars() {
        h.app
            .on_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    h.app
        .on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(
        h.app
            .notices
            .back()
            .is_some_and(|n| n.text.contains("only available in the main view")),
        "expected main-view-only notice, got: {:?}",
        h.app.notices.back().map(|n| &n.text)
    );

    // 6. Parent `/pause` cascades `PauseReason::ParentPaused` to the child and displays `paused (parent)`.
    h.app.on_action(Action::Pause);
    h.until(|app| {
        app.resident.find(&child_ref).is_some_and(|s| {
            s.state.data.scheduling == Scheduling::Paused
                && s.state
                    .data
                    .pause_reasons
                    .contains(&PauseReason::ParentPaused)
        })
    })
    .await;
    let paused_screen = h.render_text(124, 26);
    assert!(
        paused_screen.contains("paused (parent)"),
        "expected `paused (parent)` in Tasks list:\n{paused_screen}"
    );

    // Parent `/continue` clears `ParentPaused` on the child.
    h.app.on_action(Action::Resume);
    h.until(|app| {
        app.resident
            .find(&child_ref)
            .is_some_and(|s| s.state.data.scheduling == Scheduling::Auto)
    })
    .await;

    // 7. Active compaction on the inspected child surfaces `compacting` in the 3-line Tasks list.
    let child_state = &mut h.app.resident.find_mut(&child_ref).unwrap().state.data;
    let previous_status = child_state.status;
    child_state.status = SessionStatus::Compacting;
    child_state.compaction = Some(Box::new(minicore_host_core::CompactionActivity {
        source: minicore_host_core::CompactionSource::Manual {
            operation_id: "00000000000000000099".parse().unwrap(),
        },
        state: minicore_host_protocol::CompactionState::Summarizing {},
        cancellation_requested: false,
        utility_usage: Vec::new(),
    }));
    let compacting_screen = h.render_text(124, 26);
    assert!(
        compacting_screen.contains("compacting"),
        "expected `compacting` in Tasks list:\n{compacting_screen}"
    );

    // 8. Clear synthetic compaction: settled open child reports unified `idle`
    //    (sendable), main session reports `Idle` + `last_outcome: Some(Completed)`,
    //    and `/close` in Ctrl+B confirms via `Y` and transitions child to `closed` (read-only).
    let child_state = &mut h.app.resident.find_mut(&child_ref).unwrap().state.data;
    child_state.compaction = None;
    child_state.status = previous_status;
    let main_session = h.app.resident.current().unwrap();
    assert_eq!(main_session.status(), SessionStatus::Idle);
    assert_eq!(main_session.last_outcome(), Some(TurnOutcome::Completed));
    assert!(h.app.inspected_can_send());
    let idle_screen = h.render_text(124, 26);
    assert!(
        idle_screen.contains("idle"),
        "expected unified `idle` status in Tasks list:\n{idle_screen}"
    );

    h.app.task_inspector.composer.set_text("/close");
    h.app.submit_inspector_composer(false);
    assert!(matches!(h.app.overlay, Overlay::Confirm { .. }));
    let confirm_act = h
        .app
        .on_key(KeyEvent::new(KeyCode::Char('Y'), KeyModifiers::SHIFT))
        .expect("uppercase Y confirms child close");
    h.app.on_action(confirm_act);
    assert!(matches!(h.app.overlay, Overlay::Delegations { .. }));
    h.until(|app| {
        app.resident
            .find(&child_ref)
            .is_some_and(|s| s.status() == SessionStatus::Closed)
    })
    .await;
    assert!(!h.app.inspected_can_send());
    let closed_screen = h.render_text(124, 26);
    assert!(
        closed_screen.contains("closed"),
        "expected `closed` status in Tasks list:\n{closed_screen}"
    );
}

#[tokio::test]
async fn tasks_model_and_reasoning_use_child_config_not_parent_defaults() {
    use crossterm::event::KeyCode;
    use minicore_host_core::ModelDescription;
    use minicore_host_protocol::ReasoningPreference;

    let mut h = Harness::from_native(NativeHost::with_agent_tool().await).await;
    let child = h.another_session().await;
    h.app.composer.set_text("Check the child configuration");
    h.app.on_action(Action::Submit { follow: false });
    let root = h.next_call().await;
    let (parent, working) = launch(&mut h, root, &child, "child-settings", "Review parser").await;
    working.text("Review complete");
    working.finish();
    parent.text("Recorded review");
    parent.finish();
    settle(&mut h).await;
    h.app.open_delegation_for(child.session_id.as_str());
    h.until(|app| app.resident.find(&child).is_some()).await;
    h.press(KeyCode::Enter);

    let root_model = h.app.model_id().unwrap().to_owned();
    let describe = |model: &str, levels: Value, default: &str| -> ModelDescription {
        serde_json::from_value(json!({
            "model":model,"provider":"fixture","context_window":128000,
            "supported_reasoning":levels,"default_reasoning":default,
            "supports_tools":true,"supports_web_search":false
        }))
        .unwrap()
    };
    h.app.models = vec![
        describe(&root_model, json!(["auto", "max"]), "max"),
        describe("fixture/child", json!(["low", "medium"]), "medium"),
        describe("fixture/disabled", json!(["disabled"]), "disabled"),
    ];
    h.app
        .task_inspector
        .composer
        .set_text("/model fixture/child");
    h.app.submit_inspector_composer(false);
    h.until(|app| {
        app.inspected_session().is_some_and(|session| {
            session.info.config.model.as_str() == "fixture/child"
                && session.info.config.reasoning == ReasoningPreference::Medium
        })
    })
    .await;
    assert_eq!(h.app.model_id(), Some(root_model.as_str()));

    h.app.task_inspector.composer.set_text("/reasoning ");
    let sheet = crate::ui::sheets::completion_sheet(&h.app, h.app.styles).unwrap();
    let options: Vec<_> = sheet
        .rows
        .iter()
        .map(|row| (row.label.as_str(), row.mark))
        .collect();
    assert_eq!(options, [("low", Some(false)), ("medium", Some(true))]);

    h.app.task_inspector.composer.set_text("/reasoning low");
    h.app.submit_inspector_composer(false);
    h.until(|app| {
        app.inspected_session()
            .is_some_and(|session| session.info.config.reasoning == ReasoningPreference::Low)
    })
    .await;
    assert_eq!(
        h.app
            .model_patch(Some("fixture/child"), "fixture/child".parse().unwrap())
            .reasoning,
        None,
        "reselecting the same child model must preserve its explicit reasoning"
    );

    h.app
        .task_inspector
        .composer
        .set_text("/model fixture/disabled");
    h.app.submit_inspector_composer(false);
    h.until(|app| {
        app.inspected_session()
            .is_some_and(|session| session.info.config.reasoning == ReasoningPreference::Disabled)
    })
    .await;
    h.app.task_inspector.composer.set_text("/reasoning ");
    let rows = h.app.task_palette_rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].0, "disabled");
    assert_eq!(h.app.model_id(), Some(root_model.as_str()));
    h.finish().await;
}

#[tokio::test]
async fn tasks_window_keeps_global_selection_and_mouse_identity() {
    use crate::app::{Overlay, overlay::TaskFocus};
    let mut h = Harness::opened().await;
    for index in 0..80 {
        h.app.resident.current_mut().unwrap().transcript.push(Block::User {
            kind: crate::transcript::UserKind::Delegated,
            text: format!("[delegation result] member=member-{index:02} outcome=completed session={index:020}\n\nCompleted task {index}"),
            at: None,
            expanded: None,
        });
    }
    h.app.overlay = Overlay::Delegations {
        filter: String::new(),
        selected: 63,
        focus: TaskFocus::List,
        detail_open: false,
        return_to: None,
    };
    let text = h.render_text(110, 24);
    assert!(
        text.contains("member-16"),
        "selected row remains visible:\n{text}"
    );
    assert!(
        !text.contains("member-79"),
        "offscreen first row is not drawn"
    );
    let hit = &h.app.task_inspector.hit;
    assert!(hit.list_first > 0);
    assert_eq!(
        hit.list_item_at(hit.list_area.x, hit.list_area.y + 2, 80),
        Some(hit.list_first)
    );
    if let Overlay::Delegations {
        filter, selected, ..
    } = &mut h.app.overlay
    {
        *filter = "member-16".into();
        *selected = 0;
    }
    let text = h.render_text(62, 24);
    assert!(text.contains("member-16"));
    assert_eq!(h.app.task_inspector.hit.list_first, 0);
    h.finish().await;
}

#[tokio::test]
async fn tasks_full_view_esc_returns_to_tasks_preserving_filter_and_selection() {
    use crate::app::{Overlay, Panel};
    use crossterm::event::KeyCode;

    let mut h = Harness::from_native(NativeHost::with_agent_tool().await).await;
    let root_addr = h.native.target.clone();
    let alpha = h.another_session().await;
    let beta = h.another_session().await;

    h.app.composer.set_text("Launch two workers");
    h.app.on_action(Action::Submit { follow: false });
    let root = h.next_call().await;
    let (parent, alpha_call) = launch(&mut h, root, &alpha, "alpha-worker", "Audit auth").await;
    alpha_call.text("Alpha done");
    alpha_call.finish();
    let (parent, beta_call) = launch(&mut h, parent, &beta, "beta-worker", "Audit billing").await;
    beta_call.text("Beta done");
    beta_call.finish();
    parent.text("Both workers settled");
    parent.finish();
    settle(&mut h).await;

    // Open /tasks, filter down to beta's task ("Audit billing"), then Ctrl+E into full-screen child view.
    h.app.open_panel(Panel::Delegations);
    h.until(|app| app.inspected_session().is_some()).await;
    h.type_text("billing");
    assert!(matches!(
        &h.app.overlay,
        Overlay::Delegations { filter, .. } if filter == "billing"
    ));
    h.until(|app| app.inspected_session().is_some_and(|s| s.address() == beta))
        .await;

    h.ctrl(KeyCode::Char('e'));
    h.until(|app| {
        app.overlay.is_none() && app.resident.current().is_some_and(|s| s.address() == beta)
    })
    .await;
    assert_eq!(h.app.return_hint_label(), Some("↰ esc tasks"));

    // First Esc returns to /tasks on the parent session with filter and selection intact.
    h.press(KeyCode::Esc);
    h.until(|app| {
        matches!(
            &app.overlay,
            Overlay::Delegations { filter, .. } if filter == "billing"
        ) && app
            .resident
            .current()
            .is_some_and(|s| s.address() == root_addr)
    })
    .await;
    assert_eq!(
        h.app.inspected_session().map(|s| s.address()),
        Some(beta.clone())
    );

    // Second Esc exits /tasks back to the parent conversation.
    h.press(KeyCode::Esc);
    assert!(h.app.overlay.is_none());
    assert_eq!(
        h.app.resident.current().map(|s| s.address()),
        Some(root_addr)
    );
    h.finish().await;
}

#[tokio::test]
async fn sessions_full_screen_split_drill_down_and_multi_level_esc_return() {
    use crate::app::{Overlay, Panel, overlay::TaskFocus};
    use crossterm::event::KeyCode;

    let mut h = Harness::from_native(NativeHost::with_agent_tool().await).await;
    let root_addr = h.native.target.clone();
    let other = h.another_session().await;

    // Give `root_addr` a real conversation and a created child subagent so Host
    // sets delegation provenance (`delegated_by` / `delegation_root`).
    h.app.composer.set_text("Own primary workspace");
    h.app.on_action(Action::Submit { follow: false });
    let root_call = h.next_call().await;
    let root_loop = root_call.context.loop_id;
    root_call.tool(
        "create-sub",
        json!({
            "action": "create",
            "resource": "session",
            "member": "sub-worker",
            "text": "Verify checkout"
        }),
    );
    let first = h.next_call().await;
    let second = h.next_call().await;
    let (root_parent, sub_call) = if first.context.loop_id == root_loop {
        (first, second)
    } else {
        (second, first)
    };
    let sub_id: minicore_host_protocol::SessionId =
        root_parent.tool_result().unwrap()["session_id"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
    let sub = SessionRef {
        agent_id: root_addr.agent_id.clone(),
        session_id: sub_id,
    };
    h.until(|app| card(app, "create-sub").is_some()).await;
    sub_call.text("Checkout verified");
    sub_call.finish();
    root_parent.text("Primary work finished");
    root_parent.finish();
    settle(&mut h).await;

    // Switch foreground to `other` with an unsent main draft.
    h.open(&other).await;
    h.app.refresh_catalogs();
    h.until(|app| {
        app.sessions().any(|s| s.id == other.session_id)
            && app.sessions().any(|s| s.id == sub.session_id)
    })
    .await;
    h.app.composer.set_text("Keep other draft");

    // Open /sessions; child `sub` is hidden from top-level list while `root_addr` shows `1 task`.
    h.ctrl(KeyCode::Char('r'));
    assert!(h.app.sessions_sidebar_visible());
    let initial_screen = h.render_text(120, 26);
    assert!(
        initial_screen.contains("All (2)"),
        "delegated child must stay hidden from top-level /sessions:\n{initial_screen}"
    );
    assert_eq!(
        h.app.composer_area.height, 4,
        "unfocused split composer must keep standard 4-row height"
    );
    assert!(
        !initial_screen.contains("↳ "),
        "redundant ↳ title prefix above split editor must be absent:\n{initial_screen}"
    );
    h.type_text(root_addr.session_id.as_str());
    h.until(|app| {
        app.resident
            .current()
            .is_some_and(|s| s.address() == root_addr)
    })
    .await;
    let screen = h.render_text(120, 26);
    assert!(screen.contains("1 task"), "expected child badge:\n{screen}");
    assert!(
        screen.contains("Primary work finished"),
        "expected live transcript in right pane:\n{screen}"
    );

    // Enter focuses the right-pane Ctrl+E composer and sends directly to `root_addr` while keeping `other`'s draft saved on `other`.
    h.press(KeyCode::Enter);
    assert_eq!(h.app.active_split_focus(), Some(TaskFocus::Composer));
    h.type_text("Quick ping in split view");
    h.press(KeyCode::Enter);
    let ping_call = h.next_call().await;
    assert!(
        ping_call
            .users()
            .iter()
            .any(|text| text.contains("Quick ping in split view"))
    );
    ping_call.text("Pong from primary");
    ping_call.finish();
    h.until(|app| {
        app.resident.current().is_some_and(|s| {
            !s.is_busy()
                && s.transcript
                    .last_answer()
                    .is_some_and(|ans| ans.contains("Pong from primary"))
        })
    })
    .await;
    assert_eq!(
        h.app.resident.find(&other).and_then(|s| s.draft.as_deref()),
        Some("Keep other draft")
    );

    // Full Ctrl+E command parity inside /sessions composer: `/usage` opens full-screen Usage
    // and `Esc` returns straight back to the `/sessions` split view!
    h.type_text("/usage");
    h.press(KeyCode::Enter);
    assert!(matches!(h.app.overlay, Overlay::Usage(_)));
    h.press(KeyCode::Esc);
    assert!(h.app.sessions_sidebar_visible());
    assert_eq!(h.app.active_split_focus(), Some(TaskFocus::Composer));

    // Interactive bottom sheets (`/model`) dock inside the right column while keeping the left `/sessions` sidebar visible.
    h.type_text("/model");
    h.press(KeyCode::Enter);
    assert!(matches!(h.app.overlay, Overlay::Models { .. }));
    assert!(h.app.sessions_sidebar_visible());
    let model_split_screen = h.render_text(120, 26);
    assert!(
        model_split_screen.contains("Sessions · 2 sessions")
            && model_split_screen.contains("Models"),
        "expected left Sessions sidebar beside right-column Models sheet:\n{model_split_screen}"
    );
    h.press(KeyCode::Esc);
    assert!(h.app.overlay.is_none());
    assert!(h.app.sessions_sidebar_visible());
    assert_eq!(h.app.active_split_focus(), Some(TaskFocus::Composer));

    // Ctrl+B works globally even while focused in /sessions Composer!
    h.ctrl(KeyCode::Char('b'));
    h.until(|app| {
        matches!(app.overlay, Overlay::Delegations { .. })
            && app.inspected_session().is_some_and(|s| s.address() == sub)
    })
    .await;

    // Ctrl+E enters `sub` full-screen; Esc returns to /tasks; Esc returns to /sessions.
    h.ctrl(KeyCode::Char('e'));
    h.until(|app| {
        app.overlay.is_none()
            && !app.sessions_sidebar_visible()
            && app.resident.current().is_some_and(|s| s.address() == sub)
    })
    .await;
    assert_eq!(h.app.return_hint_label(), Some("↰ esc tasks"));

    h.press(KeyCode::Esc);
    h.until(|app| {
        matches!(app.overlay, Overlay::Delegations { .. })
            && app
                .resident
                .current()
                .is_some_and(|s| s.address() == root_addr)
    })
    .await;

    // Inside /tasks, Ctrl+R switches globally back to /sessions, and Ctrl+B toggles back to /tasks;
    // Esc in /tasks returns to /sessions; Esc in /sessions List closes sidebar staying on `root_addr`.
    h.press(KeyCode::Esc);
    assert!(h.app.sessions_sidebar_visible());
    assert_eq!(
        h.app
            .selected_session()
            .map(crate::app::overlay::session_target),
        Some(root_addr.clone())
    );
    h.press(KeyCode::Esc);
    assert_eq!(h.app.active_split_focus(), Some(TaskFocus::List));
    h.press(KeyCode::Esc);
    assert!(!h.app.sessions_sidebar_visible());
    assert!(h.app.overlay.is_none());
    assert_eq!(
        h.app.resident.current().map(|s| s.address()),
        Some(root_addr)
    );
    let _ = Panel::Sessions;
    h.finish().await;
}

#[tokio::test]
async fn ctrl_esc_and_stop_interrupt_active_session_while_plain_esc_never_interrupts() {
    use crate::app::{Overlay, Panel};
    use crossterm::event::KeyCode;

    let mut h = Harness::opened().await;
    let active_turn = |app: &App| {
        app.resident
            .current()
            .is_some_and(|s| s.state.data.active_turn_id.is_some())
    };

    // 1. Main view: plain Esc does not interrupt; Ctrl+Esc interrupts immediately.
    h.app.composer.set_text("Long task one");
    h.app.on_action(Action::Submit { follow: false });
    let first = h.next_call().await;
    h.until(active_turn).await;
    h.press(KeyCode::Esc);
    assert!(!first.context.cancellation.is_cancelled());
    assert!(h.app.is_busy());
    h.ctrl(KeyCode::Esc);
    h.until(|app| !app.is_busy()).await;
    assert!(first.context.cancellation.is_cancelled());
    drop(first);

    // 2. Main view: `/stop` interrupts immediately (fallback for terminals without CSI u).
    h.app.composer.set_text("Long task two");
    h.app.on_action(Action::Submit { follow: false });
    let second = h.next_call().await;
    h.until(active_turn).await;
    h.app.composer.set_text("/stop");
    h.press(KeyCode::Enter);
    h.until(|app| !app.is_busy()).await;
    assert!(second.context.cancellation.is_cancelled());
    drop(second);

    // 3. Inside /sessions: plain Esc exits the workspace without interrupting; Ctrl+Esc interrupts.
    h.app.composer.set_text("Long task three");
    h.app.on_action(Action::Submit { follow: false });
    let third = h.next_call().await;
    h.until(active_turn).await;
    h.app.open_panel(Panel::Sessions);
    assert!(h.app.sessions_sidebar_visible());
    h.press(KeyCode::Esc);
    assert!(!h.app.sessions_sidebar_visible());
    assert!(!third.context.cancellation.is_cancelled());

    h.app.open_panel(Panel::Sessions);
    h.ctrl(KeyCode::Esc);
    h.until(|app| !app.is_busy()).await;
    assert!(third.context.cancellation.is_cancelled());
    drop(third);
    let _ = Overlay::None;
    h.finish().await;
}

#[tokio::test]
async fn nested_inbox_ctrl_esc_narrow_click_and_fresh_rows_on_restore() {
    use crate::app::{Overlay, overlay::TaskFocus};
    use crossterm::event::{KeyCode, MouseButton, MouseEvent, MouseEventKind};

    let mut h = Harness::opened().await;
    let session_a = h.native.target.clone();
    let session_b = h.another_session().await;
    let active_turn_for = |target: &SessionRef| {
        let target = target.clone();
        move |app: &App| {
            app.resident
                .find(&target)
                .is_some_and(|s| s.state.data.active_turn_id.is_some())
        }
    };

    // Start running turns on both B and A (with A as foreground).
    h.open(&session_b).await;
    h.app.composer.set_text("Keep B running");
    h.app.on_action(Action::Submit { follow: false });
    let call_b = h.next_call().await;
    h.until(active_turn_for(&session_b)).await;

    h.open(&session_a).await;
    h.app.composer.set_text("Keep A running");
    h.app.on_action(Action::Submit { follow: false });
    let call_a = h.next_call().await;
    h.until(active_turn_for(&session_a)).await;

    h.app.refresh_catalogs();
    h.until(|app| app.sessions().any(|s| s.id == session_b.session_id))
        .await;

    // Inspect B in /sessions, open B's Inbox, then press Ctrl+Esc:
    // must interrupt B (the selected session), never A!
    h.ctrl(KeyCode::Char('r'));
    h.type_text(session_b.session_id.as_str());
    h.until(|app| {
        app.resident
            .current()
            .is_some_and(|s| s.address() == session_b)
    })
    .await;
    h.ctrl(KeyCode::Char('i'));
    assert!(matches!(
        &h.app.overlay,
        Overlay::Inbox {
            target_scope: Some((t, _)),
            ..
        } if *t == session_b
    ));

    // Create a third session while nested inside Inbox to verify rows refresh on Esc restore.
    let session_c = h.another_session().await;
    h.app.refresh_catalogs();
    h.until(|app| app.sessions().any(|s| s.id == session_c.session_id))
        .await;

    h.ctrl(KeyCode::Esc);
    h.until(|app| app.resident.find(&session_b).is_some_and(|s| !s.is_busy()))
        .await;
    assert!(call_b.context.cancellation.is_cancelled());
    assert!(
        !call_a.context.cancellation.is_cancelled(),
        "Ctrl+Esc inside B's Inbox must not cancel session A"
    );
    drop(call_b);

    // Returning from Inbox to /sessions must pick up session_c in rows immediately.
    h.press(KeyCode::Esc);
    assert!(h.app.overlay.is_none());
    assert!(matches!(
        &h.app.sessions_sidebar,
        Some(crate::app::overlay::SessionsSidebar { rows, .. }) if rows.contains(&session_c)
    ));
    h.ctrl(KeyCode::Char('u'));

    // Mouse wheel over the left sidebar scrolls `list_scroll` viewport ONLY without changing selection!
    let _ = h.render_text(120, 12);
    let wide_list = h.app.sessions_sidebar.as_ref().unwrap().hit.list_area;
    let selected_before_wheel = h
        .app
        .selected_session()
        .map(crate::app::overlay::session_target);
    assert!(h.app.on_mouse(MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: wide_list.x + 2,
        row: wide_list.y + 3,
        modifiers: KeyModifiers::NONE,
    }));
    assert_eq!(
        h.app
            .selected_session()
            .map(crate::app::overlay::session_target),
        selected_before_wheel,
        "mouse wheel on left sidebar must scroll viewport without switching selected session"
    );
    assert!(h.app.sessions_sidebar.as_ref().unwrap().list_free_scroll);

    // On an 80-col narrow terminal, clicking a row once selects without hiding the list,
    // and clicking the same row again after a redraw confirms full-view open.
    let _ = h.render_text(80, 24);
    let list_area = h.app.sessions_sidebar.as_ref().unwrap().hit.list_area;
    assert!(!list_area.is_empty());
    let click_x = list_area.x + 2;
    let click_y = list_area.y + 3;
    assert!(h.app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: click_x,
        row: click_y,
        modifiers: KeyModifiers::NONE,
    }));
    assert!(matches!(
        h.app.sessions_sidebar,
        Some(crate::app::overlay::SessionsSidebar {
            focus: TaskFocus::List,
            detail_open: false,
            ..
        })
    ));
    let _ = h.render_text(80, 24);
    assert!(
        !h.app
            .sessions_sidebar
            .as_ref()
            .unwrap()
            .hit
            .list_area
            .is_empty()
    );
    assert!(h.app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: click_x,
        row: click_y,
        modifiers: KeyModifiers::NONE,
    }));
    assert!(!h.app.sessions_sidebar_visible());

    call_a.text("A finished cleanly");
    call_a.finish();
    h.finish().await;
}

#[tokio::test]
async fn running_scope_exit_reconciles_draft_and_failed_open_restores_sessions() {
    use crate::app::{Overlay, overlay::TaskFocus};
    use crossterm::event::KeyCode;

    let mut h = Harness::opened().await;
    let session_a = h.native.target.clone();
    let session_b = h.another_session().await;
    let active_turn_for = |target: &SessionRef| {
        let target = target.clone();
        move |app: &App| {
            app.resident
                .find(&target)
                .is_some_and(|s| s.state.data.active_turn_id.is_some())
        }
    };

    // Start both A and B running.
    h.open(&session_b).await;
    h.app.composer.set_text("Run B");
    h.app.on_action(Action::Submit { follow: false });
    let call_b = h.next_call().await;
    h.until(active_turn_for(&session_b)).await;

    h.open(&session_a).await;
    h.app.composer.set_text("Run A");
    h.app.on_action(Action::Submit { follow: false });
    let call_a = h.next_call().await;
    h.until(active_turn_for(&session_a)).await;

    h.app.refresh_catalogs();
    h.until(|app| {
        app.sessions()
            .filter(|s| s.status == minicore_host_protocol::SessionStatus::Running)
            .count()
            == 2
    })
    .await;

    // Open /sessions -> Running scope -> select A -> Enter Composer -> type draft for A.
    h.ctrl(KeyCode::Char('r'));
    h.key(KeyCode::BackTab, KeyModifiers::SHIFT);
    if h.app.resident.current().map(|s| s.address()) != Some(session_a.clone()) {
        h.press(KeyCode::Down);
    }
    h.until(|app| app.resident.current().map(|s| s.address()) == Some(session_a.clone()))
        .await;
    h.press(KeyCode::Enter);
    assert_eq!(h.app.active_split_focus(), Some(TaskFocus::Composer));
    h.type_text("Draft only for A");
    assert_eq!(h.app.composer.text(), "Draft only for A");

    // Finish A: A immediately exits Running scope; draft must be saved under A,
    // composer cleared for B, and focus demoted to List.
    call_a.text("A done");
    call_a.finish();
    h.until(|app| app.resident.current().map(|s| s.address()) == Some(session_b.clone()))
        .await;
    assert_eq!(h.app.active_split_focus(), Some(TaskFocus::List));
    assert!(h.app.composer.is_empty(), "B must never inherit A's draft");

    // Returning to All scope and selecting A restores A's exact draft.
    h.key(KeyCode::BackTab, KeyModifiers::SHIFT);
    h.type_text(session_a.session_id.as_str());
    h.until(|app| app.resident.current().map(|s| s.address()) == Some(session_a.clone()))
        .await;
    assert_eq!(h.app.composer.text(), "Draft only for A");

    // Simulated open failure on an unloaded ghost target keeps /sessions open with its filter intact.
    h.ctrl(KeyCode::Char('u'));
    h.type_text(session_b.session_id.as_str());
    let evicted = session_b.clone();
    let ghost = SessionRef {
        agent_id: evicted.agent_id.clone(),
        session_id: "99999999999999999999".parse().unwrap(),
    };
    let mut ghost_summary = h.app.agents[0].sessions[0].clone();
    ghost_summary.id = ghost.session_id.clone();
    ghost_summary.residency = minicore_host_protocol::Residency::Unloaded;
    h.app.agents[0].sessions.push(ghost_summary);
    h.ctrl(KeyCode::Char('u'));
    if let Some(sb) = &mut h.app.sessions_sidebar {
        sb.rows.push(ghost.clone());
    }
    h.type_text(ghost.session_id.as_str());
    h.until(|app| {
        matches!(
            &app.sessions_sidebar,
            Some(crate::app::overlay::SessionsSidebar { filter, .. })
                if filter == ghost.session_id.as_str()
        ) && app
            .notices
            .iter()
            .any(|n| n.level == crate::app::NoticeLevel::Error)
    })
    .await;

    let _ = Overlay::None;
    call_b.text("B done");
    call_b.finish();
    h.finish().await;
}

#[tokio::test]
async fn global_ctrl_r_ctrl_b_toggle_anywhere_and_tasks_subview_return() {
    use crate::app::{Overlay, Panel, overlay::TaskFocus};
    use crossterm::event::KeyCode;

    let mut h = Harness::from_native(NativeHost::with_agent_tool().await).await;

    // Spawn a child subagent so /tasks has an active row.
    h.app.composer.set_text("Dispatch child");
    h.app.on_action(Action::Submit { follow: false });
    let root_call = h.next_call().await;
    let root_loop = root_call.context.loop_id;
    root_call.tool(
        "spawn-sub",
        json!({
            "action": "create",
            "resource": "session",
            "member": "auditor",
            "text": "Audit module"
        }),
    );
    let first = h.next_call().await;
    let second = h.next_call().await;
    let (root_parent, sub_call) = if first.context.loop_id == root_loop {
        (first, second)
    } else {
        (second, first)
    };
    h.until(|app| card(app, "spawn-sub").is_some()).await;
    sub_call.text("Audit complete");
    sub_call.finish();
    root_parent.text("Parent complete");
    root_parent.finish();
    settle(&mut h).await;

    // 1. From /diff, Ctrl+R switches straight to /sessions; Ctrl+B switches straight to /tasks.
    h.app.open_panel(Panel::Diff);
    assert!(matches!(h.app.overlay, Overlay::Diff(_)));
    h.ctrl(KeyCode::Char('r'));
    assert!(h.app.sessions_sidebar_visible());
    assert!(h.app.overlay.is_none());

    // Focus /sessions Composer -> Ctrl+R closes /sessions cleanly!
    h.press(KeyCode::Enter);
    assert_eq!(h.app.active_split_focus(), Some(TaskFocus::Composer));
    h.ctrl(KeyCode::Char('r'));
    assert!(!h.app.sessions_sidebar_visible());
    assert!(h.app.overlay.is_none());

    // 2. From /help, Ctrl+B opens /tasks; focusing /tasks Composer keeps 4-row editor height,
    //    Ctrl+R switches from /tasks Composer straight to /sessions, and Ctrl+B switches back to /tasks!
    h.app.open_panel(Panel::Help);
    assert!(matches!(h.app.overlay, Overlay::Help { .. }));
    h.ctrl(KeyCode::Char('b'));
    assert!(matches!(h.app.overlay, Overlay::Delegations { .. }));
    let tasks_unfocused = h.render_text(120, 26);
    assert_eq!(
        h.app.composer_area.height, 4,
        "unfocused /tasks composer must keep standard 4-row height"
    );
    assert!(
        !tasks_unfocused.contains("↳ "),
        "redundant ↳ member label must not appear above /tasks composer:\n{tasks_unfocused}"
    );
    h.until(|app| app.inspected_session().is_some()).await;
    h.press(KeyCode::Enter);
    assert_eq!(h.app.overlay.split_focus(), Some(TaskFocus::Composer));

    // Inside /tasks Composer, `/usage` opens Usage and `Esc` returns back to /tasks!
    h.type_text("/usage");
    h.press(KeyCode::Enter);
    assert!(matches!(h.app.overlay, Overlay::Usage(_)));
    h.press(KeyCode::Esc);
    assert!(matches!(h.app.overlay, Overlay::Delegations { .. }));

    // Inside /tasks Composer, Ctrl+R switches directly to /sessions; Ctrl+B switches back to /tasks;
    // pressing Ctrl+B once more toggles /tasks closed!
    h.press(KeyCode::Enter);
    assert_eq!(h.app.overlay.split_focus(), Some(TaskFocus::Composer));
    h.ctrl(KeyCode::Char('r'));
    assert!(h.app.sessions_sidebar_visible());
    h.ctrl(KeyCode::Char('b'));
    assert!(matches!(h.app.overlay, Overlay::Delegations { .. }));
    h.ctrl(KeyCode::Char('b'));
    assert!(h.app.sessions_sidebar_visible());
    h.ctrl(KeyCode::Char('r'));
    assert!(!h.app.sessions_sidebar_visible());
    assert!(h.app.overlay.is_none());

    h.finish().await;
}
