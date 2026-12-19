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
    id: &str,
    text: &str,
) -> (ModelCall, ModelCall, SessionRef) {
    let parent_loop = parent.context.loop_id;
    parent.tool(id, json!({"action":"create","member":id,"text":text}));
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
    let receipt = parent.tool_result().unwrap();
    let child_ref = SessionRef {
        agent_id: serde_json::from_value(receipt["agent_id"].clone()).unwrap(),
        session_id: serde_json::from_value(receipt["session_id"].clone()).unwrap(),
    };
    (parent, child, child_ref)
}

async fn relaunch(
    h: &mut Harness,
    parent: ModelCall,
    id: &str,
    member: &str,
    text: &str,
) -> (ModelCall, ModelCall) {
    let parent_loop = parent.context.loop_id;
    parent.tool(
        id,
        json!({"action":"send","member":member,"mode":"follow_up","text":text}),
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
                && parent.transcript.tool_calls().filter_map(|tool| tool.agent_card.as_ref()).all(|card| card.outcome().is_some())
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
    let parent_target = h.native.target.clone();
    h.app
        .composer
        .set_text("Coordinate two independent child Sessions");
    h.app.on_action(Action::Submit { follow: false });
    let root = h.next_call().await;
    let (parent, a, first) = launch(&mut h, root, "task-alpha", "Task alpha").await;
    let (parent, b, second) = launch(&mut h, parent, "task-beta", "Task beta").await;
    a.reasoning("First thought\nSecond thought");
    a.text("alpha one\nalpha two");
    b.text("beta one");
    h.until(|app| {
        answer(app, "task-alpha").contains("alpha two")
            && answer(app, "task-beta").contains("beta one")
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
    assert!(
        h.app.animating(),
        "the idle parent still animates the independently running children"
    );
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
    let index = h.app.resident.current().unwrap().transcript.blocks().iter().position(|block| matches!(block, Block::Tool(call) if call.key.tool_call_id().as_str() == "task-alpha")).unwrap();
    h.app.view.scroll = Scroll::Anchor {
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
                .view
                .layout
                .hit(3, *row)
                .is_some_and(|(block, _)| block == index)
                && h.app
                    .view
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
    assert!(h.app.is_tasks_sidebar_visible());
    let inspector_wide = h.render_text(120, 24);
    assert!(inspector_wide.contains("Async Tasks"), "{inspector_wide}");
    assert!(inspector_wide.contains("task-alpha"), "{inspector_wide}");
    assert!(inspector_wide.contains("task-beta"), "{inspector_wide}");
    // Typing filters the Ctrl+B task list immediately; Ctrl+U clears it.
    for ch in "beta".chars() {
        h.app.on_key(crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Char(ch),
            KeyModifiers::NONE,
        ));
    }
    let filtered_screen = h.render_text(120, 24);
    assert!(filtered_screen.contains("showing 1/2"), "{filtered_screen}");
    assert_eq!(h.app.task_sidebar_rows().len(), 2);
    assert_eq!(h.app.tasks_sidebar().unwrap().hit.list_len, 1);
    assert!(filtered_screen.contains("task-beta"), "{filtered_screen}");
    assert!(!filtered_screen.contains("task-alpha"), "{filtered_screen}");
    h.app.on_key(crossterm::event::KeyEvent::new(
        crossterm::event::KeyCode::Char('u'),
        KeyModifiers::CONTROL,
    ));
    let cleared_screen = h.render_text(120, 24);
    assert!(cleared_screen.contains("task-alpha"), "{cleared_screen}");
    // Esc closes the inspector back to the main transcript.
    h.app.on_key(crossterm::event::KeyEvent::new(
        crossterm::event::KeyCode::Esc,
        KeyModifiers::NONE,
    ));
    assert!(h.app.overlay.is_none());

    h.app.composer.set_text("Parent draft 日本語");
    // Anchor at the top of the transcript (above the tail) so the reader stays
    // detached while children continue streaming in the background.
    h.app.view.scroll = Scroll::Anchor {
        block: 0,
        offset: 0,
    };
    h.screen(80, 22);
    h.app.view.selection = Some(crate::app::selection::Drag {
        from: crate::app::selection::Point { col: 3, row: 3 },
        to: crate::app::selection::Point { col: 8, row: 3 },
    });
    let selection = h.app.view.selection;
    let scroll = h.app.view.scroll;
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
        answer(app, "task-alpha").contains("final line")
            && answer(app, "task-beta").contains("partial retained")
    })
    .await;
    h.screen(80, 22);
    assert_eq!(h.app.composer.text(), "Parent draft 日本語");
    assert_eq!(h.app.view.scroll, scroll);
    assert_eq!(h.app.view.selection, selection);
    assert_eq!(
        dispatch_revisions(&h.app),
        parent_revisions,
        "child tokens update the inspector, not immutable parent dispatch rows",
    );
    a.finish();
    b.fail("Controlled child provider failure");
    h.until(|app| {
        card(app, "task-alpha").is_some_and(|card| card.outcome() == Some(TurnOutcome::Completed))
            && card(app, "task-beta")
                .is_some_and(|card| card.outcome() == Some(TurnOutcome::Failed))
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
        answer(&h.app, "task-alpha"),
        "alpha one\nalpha two\nalpha final line"
    );
    assert!(answer(&h.app, "task-beta").contains("beta partial retained"));
    assert!(
        card(&h.app, "task-beta")
            .unwrap()
            .fault()
            .unwrap()
            .contains("Controlled child provider failure")
    );
    assert_eq!(h.app.composer.text(), "Parent draft 日本語");

    h.open(&first).await;
    h.open(&parent_target).await;
    assert_eq!(h.app.composer.text(), "Parent draft 日本語");
    assert_eq!(h.app.view.scroll, scroll);
    later_parent.text("Parent continues independently");
    later_parent.finish();
    settle(&mut h).await;
    h.finish().await;
}

#[tokio::test]
async fn followups_keep_one_card_and_a_reused_session_gets_a_new_frozen_boundary() {
    let mut h = Harness::from_native(NativeHost::with_agent_tool().await).await;
    h.app
        .composer
        .set_text("Delegate, add a follow-up, then reuse the child");
    h.app.on_action(Action::Submit { follow: false });
    let root = h.next_call().await;
    let (parent, first, _child) = launch(&mut h, root, "original", "first task").await;
    parent.tool(
        "supplement",
        json!({"action":"send","member":"original","text":"follow-up detail","mode":"follow_up"}),
    );
    let parent = h.next_call().await;
    assert_eq!(
        parent.tool_result().unwrap()["result"]["delivery"],
        "accepted"
    );
    h.until(|app| {
        app.resident
            .current()
            .unwrap()
            .transcript
            .tool_calls()
            .any(|call| call.key.tool_call_id().as_str() == "supplement" && call.has_result())
    })
    .await;
    first.text("first answer");
    first.finish();
    let followup = h.next_call().await;
    assert_delegated_input(&followup, "follow-up detail", &h.native.target);
    followup.text("follow-up answer");
    followup.finish();
    h.until(|app| {
        card(app, "original").is_some_and(|card| {
            card.outcome() == Some(TurnOutcome::Completed)
                && card
                    .state
                    .as_ref()
                    .is_some_and(|s| s.data.delegation.is_none() && s.data.active_turn_id.is_none())
        }) && answer(app, "original") == "follow-up answer"
            && !app.agent_cards.is_reading()
    })
    .await;
    let original = card(&h.app, "original").unwrap();
    assert!(card(&h.app, "supplement").is_none());
    let old_key = original.key.clone();
    let old_answer = answer(&h.app, "original");
    let (parent, second) = relaunch(
        &mut h,
        parent,
        "new-delegation",
        "original",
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
    use crossterm::event::KeyCode;

    let mut h = Harness::from_native(NativeHost::with_agent_tool().await).await;
    h.app.composer.set_text("Create a short memory child");
    h.app.on_action(Action::Submit { follow: false });
    let root = h.next_call().await;
    let parent_loop = root.context.loop_id;
    let parent_target = h.native.target.clone();
    let turn_id = h
        .native
        .client
        .session(&parent_target.session_id)
        .state(tasks::options())
        .await
        .unwrap()
        .data
        .active_turn_id
        .unwrap();
    let key = ToolCallRef {
        turn_id,
        tool_call_id: "memory-start".parse().unwrap(),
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
    let thought = "captured thought\nsecond thought\n".repeat(20);
    child.reasoning(&thought);
    child.text("retained before failure\nlast real bytes");
    child.fail("Actual short-child failure");
    real_bounded(async {
        loop {
            if let Some(ObservationNotification::Event(push)) = events.recv().await.unwrap()
                && matches!(push.event, ObservationEvent::Activity(ActivityEvent::MessageAccepted { data, .. }) if data.delegations.iter().any(|association| association.origin == key && association.outcome.is_some()))
            { break; }
        }
    }).await;
    // Settled memory children stay retained in the 64-entry LRU until evicted
    // or explicitly reclaimed; reclaim the child before reducing App messages
    // so this test exercises the evicted-history partial-output fallback.
    h.native
        .client
        .session(&child_target.session_id)
        .delete(
            minicore_host_protocol::BindingExpectation::Current {},
            tasks::operation_id().unwrap(),
            true,
            tasks::options(),
        )
        .await
        .unwrap();
    real_bounded(async {
        while h
            .native
            .client
            .session(&child_target.session_id)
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
    assert!(
        retained.transcript.blocks().iter().any(
            |block| matches!(block, Block::Assistant { reasoning, .. } if reasoning == &thought)
        )
    );
    parent.text("Observed memory child result");
    parent.finish();
    settle(&mut h).await;

    // Opening Ctrl+B on the evicted memory child renders its retained read-only
    // AgentCard transcript preview without showing a composer or touching the parent draft.
    h.app
        .composer
        .set_text("Parent draft untouched by evicted child");
    h.app.open_panel(crate::app::Panel::Delegations);
    assert!(h.app.is_tasks_sidebar_visible());
    assert!(h.app.tasks_fallback_active());
    let evicted_screen = h.render_text(120, 24);
    assert!(
        evicted_screen.contains("retained before failure")
            && evicted_screen.contains("last real bytes"),
        "expected retained read-only preview for evicted memory child:\n{evicted_screen}"
    );
    assert!(
        h.app.hits.composer_area.is_empty(),
        "evicted memory child fallback must hide the composer"
    );

    // A long thought folded at the tail must not trap the preview below its first row.
    h.ctrl(KeyCode::Char('o'));
    h.render_text(120, 24);
    h.press(KeyCode::End);
    h.render_text(120, 24);
    h.ctrl(KeyCode::Char('o'));
    assert!(!h.render_text(120, 24).contains("retained before failure"));
    h.press(KeyCode::PageUp);
    assert!(h.render_text(120, 24).contains("retained before failure"));

    h.ctrl(KeyCode::Char('e'));
    assert!(h.app.is_tasks_sidebar_visible());
    assert_eq!(h.app.resident.current().unwrap().address(), parent_target);
    h.press(KeyCode::Esc);
    assert!(!h.app.is_tasks_sidebar_visible());
    assert_eq!(h.app.resident.current().unwrap().address(), parent_target);
    assert_eq!(
        h.app.composer.text(),
        "Parent draft untouched by evicted child"
    );

    drop(events);
    h.finish().await;
}

#[tokio::test]
async fn fresh_baselines_do_not_replay_trimmed_outputs_or_retain_finished_buffers() {
    let mut h = Harness::from_native(NativeHost::with_agent_tool().await).await;
    h.app
        .composer
        .set_text("Delegate a long child conversation");
    h.app.on_action(Action::Submit { follow: false });
    let root = h.next_call().await;
    let (mut parent, mut working, child) = launch(&mut h, root, "long-child", "long task").await;
    for index in 0..40 {
        working.text(&format!("Intermediate child response {index}"));
        working.tool(
            &format!("inspect-{index}"),
            json!({"action":"inspect","target":"team"}),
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
            json!({"action":"send","member":"long-child","text":&input,"mode":"follow_up"}),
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
        card(app, "long-child").is_some_and(|card| {
            card.outcome() == Some(TurnOutcome::Completed)
                && card
                    .state
                    .as_ref()
                    .is_some_and(|s| s.data.delegation.is_none() && s.data.active_turn_id.is_none())
        }) && answer(app, "long-child") == final_answer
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
            baseline_seen |= matches!(&message, Msg::AgentCardRead(_, read) if matches!(read.as_ref(), Read::Baseline(..)));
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
    let (parent, next) = relaunch(
        &mut h,
        parent,
        "short-reuse",
        "long-child",
        "New short task",
    )
    .await;
    next.text("Short task answer");
    next.finish();
    h.until(|app| {
        card(app, "short-reuse").is_some_and(|card| {
            card.outcome() == Some(TurnOutcome::Completed)
                && card.association.terminal_turn_id.is_some()
        })
    })
    .await;
    let association = &card(&h.app, "short-reuse").unwrap().association;
    let client = h.native.client.session(child.session_id);
    let preview = crate::app::agent_cards::preview_history(
        &client,
        &association.task_message_id,
        association.terminal_turn_id.as_ref().unwrap(),
    )
    .await
    .unwrap();
    assert!(preview.has_more(), "unrelated history must remain unread");
    assert_eq!(preview.upper_bound - preview.lower_bound, 60);
    let short_turn = preview
        .items
        .first()
        .and_then(|row| row.turn_id.as_ref())
        .unwrap();
    assert!(
        preview
            .items
            .iter()
            .all(|row| row.turn_id.as_ref() == Some(short_turn))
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
    use crate::app::overlay::{SessionScope, TaskFocus};
    use crossterm::event::KeyCode;
    use minicore_host_protocol::{MessageMode, SessionStatus};

    for follow in [false, true] {
        let mut h = Harness::from_native(NativeHost::with_agent_tool().await).await;
        h.app.composer.set_text("Coordinate two tasks");
        h.app.on_action(Action::Submit { follow: false });
        let root = h.next_call().await;
        let (parent, working_b, b) = launch(&mut h, root, "draft-b", "Task beta").await;
        let (parent, working_a, a) = launch(&mut h, parent, "draft-a", "Task alpha").await;
        h.until(|app| card(app, "draft-a").is_some()).await;

        // Preload both children so receipt delivery, not loading, controls this test.
        h.app
            .open_tasks_sidebar(None, Some(b.session_id.as_str().to_owned()));
        h.until(|app| app.resident.current().is_some_and(|s| s.address() == b))
            .await;
        h.app
            .open_tasks_sidebar(None, Some(a.session_id.as_str().to_owned()));
        h.until(|app| app.resident.current().is_some_and(|s| s.address() == a))
            .await;
        h.press(KeyCode::Enter);
        h.type_text("Continue alpha only");
        assert_eq!(
            h.app
                .tasks_sidebar()
                .and_then(|tb| tb.selected_target.as_ref()),
            Some(&a)
        );

        // A finishes while the draft is open. Fresh priority changes, browsing order does not.
        let order = |app: &App| {
            app.task_sidebar_rows()
                .iter()
                .map(|item| item.session_id().to_owned())
                .collect::<Vec<_>>()
        };
        let before = order(&h.app);
        working_a.text("Alpha completed");
        working_a.finish();
        h.until(|app| {
            card(app, "draft-a").and_then(AgentCard::outcome) == Some(TurnOutcome::Completed)
                && app
                    .resident
                    .find(&a)
                    .is_some_and(|s| s.status() == SessionStatus::Idle)
                && crate::app::overlay::async_tasks(app)[0].session_id() == b.session_id.as_str()
        })
        .await;
        assert_eq!(h.app.tasks_selected_live_target(), Some(a.clone()));
        assert_eq!(order(&h.app), before);
        let rows = h.app.task_sidebar_rows();
        let now = minicore_host_protocol::Timestamp::now().unix_milliseconds();
        let counts = h.app.count_picker_tasks(&rows, now);
        assert_eq!((counts.total, counts.active), (2, 1));
        let active = h
            .app
            .filter_picker_tasks(&rows, SessionScope::Active, "", now);
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].session_id(), b.session_id.as_str());
        assert_eq!(h.app.resident.current().unwrap().address(), a);
        let screen = h.render_text(110, 24);
        assert!(
            screen.contains(&format!(
                "○ [agent] draft-a #{} · idle · messaging",
                &a.session_id.as_str()[..6]
            )) && !screen.contains("Working"),
            "the selected child's dock must not change to the running sibling:\n{screen}"
        );
        assert_eq!(h.app.composer.text(), "Continue alpha only");
        h.key(
            KeyCode::Enter,
            if follow {
                KeyModifiers::ALT
            } else {
                KeyModifiers::NONE
            },
        );
        let pending = h.app.dock.local_inputs.back().unwrap();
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
        h.app
            .open_tasks_sidebar(None, Some(b.session_id.as_str().to_owned()));
        h.until(|app| app.resident.current().is_some_and(|s| s.address() == b))
            .await;
        h.press(KeyCode::Enter);
        assert!(h.app.is_tasks_sidebar_visible());
        assert_eq!(h.app.active_split_focus(), Some(TaskFocus::Composer));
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
        h.until(|app| app.dock.local_inputs.is_empty()).await;
        assert_eq!(
            h.app
                .tasks_sidebar()
                .and_then(|tb| tb.selected_target.as_ref()),
            Some(&b)
        );
        assert_eq!(h.app.composer.text(), "Beta draft");
        h.app
            .open_tasks_sidebar(None, Some(a.session_id.as_str().to_owned()));
        assert_eq!(h.app.composer.text(), "Next alpha draft");
        assert_eq!(
            h.app.resident.find(&b).map(|s| s.draft.text()),
            Some("Beta draft")
        );

        next_a.text("Alpha follow-up completed");
        next_a.finish();
        working_b.text("Beta completed");
        working_b.finish();
        parent.text("Tasks recorded");
        parent.finish();
        h.ctrl(KeyCode::Char('b'));
        settle(&mut h).await;
        h.finish().await;
    }
}

#[tokio::test]
async fn tasks_unavailable_target_keeps_draft_without_falling_back_to_another_child() {
    use crossterm::event::KeyCode;
    use minicore_host_protocol::{CallOptions, OperationId, SessionLifecycle};

    let mut h = Harness::from_native(NativeHost::with_agent_tool().await).await;
    let parent_target = h.native.target.clone();
    h.app.composer.set_text("Coordinate two tasks");
    h.app.on_action(Action::Submit { follow: false });
    let root = h.next_call().await;
    let (parent, working_b, _b) = launch(&mut h, root, "draft-b", "Task beta").await;
    let (parent, working_a, a) = launch(&mut h, parent, "draft-a", "Task alpha").await;
    h.until(|app| card(app, "draft-a").is_some()).await;
    h.app
        .open_tasks_sidebar(None, Some(a.session_id.as_str().to_owned()));
    h.until(|app| app.resident.current().is_some_and(|s| s.address() == a))
        .await;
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
        .session(&a.session_id)
        .close(
            minicore_host_protocol::BindingExpectation::Current {},
            OperationId::new().unwrap(),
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
    assert!(h.app.dock.local_inputs.is_empty());
    assert_eq!(h.app.composer.text(), "Keep alpha draft");

    // Losing the observed task must not make its numeric row refer to B.
    let transcript = &mut h.app.resident.find_mut(&parent_target).unwrap().transcript;
    let index = transcript
        .blocks()
        .iter()
        .position(|block| {
            matches!(block, Block::Tool(call) if call.key.tool_call_id().as_str() == "draft-a")
        })
        .unwrap();
    let Block::Tool(call) = transcript.block_mut(index).unwrap() else {
        unreachable!()
    };
    call.agent_card = None;
    assert_eq!(h.app.tasks_selected_live_target(), None);
    assert!(h.app.tasks_fallback_active());
    assert!(
        h.render_text(110, 24)
            .contains("Selected child is unavailable")
    );
    h.key(KeyCode::Enter, KeyModifiers::ALT);
    assert!(h.app.dock.local_inputs.is_empty());
    assert_eq!(h.app.composer.text(), "Keep alpha draft");
    assert!(h.app.tasks_selected_item().is_none());
    let foreground = h.app.resident.current().map(|session| session.address());
    h.app.tasks_sidebar_mut().unwrap().focus = crate::app::TaskFocus::List;
    h.press(KeyCode::Enter);
    assert_eq!(
        h.app.active_split_focus(),
        Some(crate::app::TaskFocus::List)
    );
    h.ctrl(KeyCode::Char('e'));
    assert!(h.app.is_tasks_sidebar_visible());
    assert_eq!(
        h.app.resident.current().map(|session| session.address()),
        foreground
    );

    h.app.open_panel(crate::app::Panel::Help);
    h.key(KeyCode::Char('x'), KeyModifiers::ALT);
    assert!(!parent.context.cancellation.is_cancelled());
    assert!(!working_b.context.cancellation.is_cancelled());
    h.app.overlay = crate::app::Overlay::None;

    working_b.text("Beta completed");
    working_b.finish();
    parent.text("Tasks recorded");
    parent.finish();
    h.ctrl(KeyCode::Char('b'));
    settle(&mut h).await;
    h.finish().await;
}

#[tokio::test]
async fn ctrl_b_inspector_loads_real_child_conversation_filters_scrolls_and_messages_directly() {
    use crate::app::{Panel, overlay::TaskFocus};
    use crossterm::event::{KeyCode, KeyEvent};

    let mut h = Harness::from_native(NativeHost::with_agent_tool().await).await;
    let parent_target = h.native.target.clone();

    h.app.composer.set_text("Delegate a check to child");
    h.app.on_action(Action::Submit { follow: false });
    let root = h.next_call().await;
    let (parent, working, child) = launch(&mut h, root, "start-1", "Check API routes").await;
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

    h.screen(110, 24);
    h.ctrl(KeyCode::Char('f'));
    h.type_text("Found 3 API routes");
    assert!(matches!(
        &h.app.overlay,
        crate::app::Overlay::Find { matches, .. } if matches.len() == 1
    ));
    h.press(KeyCode::Esc);

    // 2. Keep a draft in parent composer to verify complete per-session isolation.
    h.app.composer.set_text("Parent draft stays intact");

    // 3. Open Ctrl+B; child session loads directly into the shared Ctrl+E foreground
    //    engine while parent stays pinned in `resident` with its saved draft.
    h.app.open_panel(Panel::Delegations);
    assert!(h.app.is_tasks_sidebar_visible());
    assert_eq!(h.app.active_split_focus(), Some(TaskFocus::List));
    h.until(|app| {
        app.resident.current().is_some_and(|s| s.address() == child)
            && matches!(
                app.session_usage_summary(&child),
                crate::app::usage::SessionUsageSummaryState::Ready { .. }
            )
    })
    .await;
    assert_eq!(
        h.app.tasks_sidebar().map(|tb| &tb.root),
        Some(&parent_target),
        "TasksSidebar must stay anchored to parent root"
    );
    assert_eq!(
        h.app.resident.find(&parent_target).map(|s| s.draft.text()),
        Some("Parent draft stays intact"),
        "parent draft must be saved on root while browsing child in Ctrl+B"
    );
    assert!(
        h.app
            .resident
            .current()
            .unwrap()
            .transcript
            .last_answer()
            .unwrap_or("")
            .contains("Found 3 API routes")
    );

    // Closing /usage aborts its own read, then resumes the previously selected
    // Task's header query instead of leaving a cancelled Loading entry behind.
    h.app.open_usage(crate::usage::UsageTab::Session);
    assert!(h.app.usage_reading(&child));
    h.press(KeyCode::Esc);
    assert!(h.app.is_tasks_sidebar_visible());
    assert_eq!(
        h.app.tasks_sidebar().unwrap().selected_target.as_ref(),
        Some(&child)
    );
    assert!(h.app.usage_reading(&child));
    h.until(|app| {
        matches!(
            app.session_usage_summary(&child),
            crate::app::usage::SessionUsageSummaryState::Ready { .. }
        )
    })
    .await;

    h.screen(110, 24);
    h.ctrl(KeyCode::Char('f'));
    h.type_text("Found 3 API routes");
    assert!(matches!(
        &h.app.overlay,
        crate::app::Overlay::Find { matches, .. } if matches.len() == 1
    ));
    h.press(KeyCode::Esc);

    let selected = h.app.resident.current().unwrap();
    let expected_model = format!(
        "{} ({})",
        selected.info.config.model,
        crate::ui::sheets::reasoning_label(selected.info.config.reasoning)
    );
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(110, 24)).unwrap();
    for (width, focus) in [(110, TaskFocus::List), (62, TaskFocus::Detail)] {
        terminal.backend_mut().resize(width, 24);
        if let Some(tb) = h.app.tasks_sidebar_mut() {
            tb.focus = focus;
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
            h.app
                .selected_text(h.app.view.selection.unwrap())
                .as_deref(),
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
            h.app
                .selected_text(h.app.view.selection.unwrap())
                .as_deref(),
            Some("Found")
        );
        assert_eq!(
            h.app.resident.find(&parent_target).map(|s| s.draft.text()),
            Some("Parent draft stays intact")
        );
        h.app.view.selection = None;
        h.app.view.press = None;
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
                1 => assert!(h.app.view.selection.is_none()),
                2 => assert_eq!(
                    h.app
                        .selected_text(h.app.view.selection.unwrap())
                        .as_deref(),
                    Some("Found")
                ),
                _ => assert!(
                    h.app
                        .selected_text(h.app.view.selection.unwrap())
                        .is_some_and(|text| text.contains("Found 3 API"))
                ),
            }
        }
        h.app.view.selection = None;
        h.app.view.press = None;
        if width == 62 {
            // The narrow list must not hit-test the cached, now hidden transcript.
            let (column, row) = h.app.view.layout.viewport.origin;
            h.app
                .on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
            terminal
                .draw(|frame| {
                    crate::ui::draw(frame, &mut h.app);
                })
                .unwrap();
            assert!(h.app.tasks_sidebar().unwrap().hit.detail_area.is_empty());
            assert!(h.app.tasks_sidebar().unwrap().hit.in_list(column, row));
            assert!(h.app.on_mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column,
                row,
                modifiers: KeyModifiers::NONE,
            }));
            assert_eq!(h.app.active_split_focus(), Some(TaskFocus::List));
            assert!(h.app.view.press.is_none());
        }
    }
    if let Some(tb) = h.app.tasks_sidebar_mut() {
        tb.focus = TaskFocus::List;
    }

    // 4. Filter by typing in List, then clear with Ctrl+U.
    for ch in "routes".chars() {
        h.app
            .on_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    assert_eq!(
        h.app.tasks_sidebar().map(|tb| tb.list.filter.as_str()),
        Some("routes")
    );
    h.app
        .on_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
    assert_eq!(
        h.app.tasks_sidebar().map(|tb| tb.list.filter.as_str()),
        Some("")
    );

    // 5. Right focuses Detail; Esc returns to List; Enter focuses Composer.
    h.app
        .on_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
    assert_eq!(h.app.active_split_focus(), Some(TaskFocus::Detail));
    h.app
        .on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert_eq!(h.app.active_split_focus(), Some(TaskFocus::List));
    h.app
        .on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(h.app.active_split_focus(), Some(TaskFocus::Composer));

    // 6. Send a direct follow-up message from Ctrl+B bottom composer to child.
    for ch in "Check auth too".chars() {
        h.app
            .on_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    assert_eq!(h.app.composer.text(), "Check auth too");
    assert_eq!(
        h.app.resident.find(&parent_target).map(|s| s.draft.text()),
        Some("Parent draft stays intact")
    );
    h.press(KeyCode::Enter);
    assert!(h.app.composer.is_empty());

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
        app.resident.current().is_some_and(|session| {
            session.address() == child
                && !session.is_busy()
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
        h.app.resident.find(&parent_target).map(|s| s.draft.text()),
        Some("Parent draft stays intact"),
        "parent draft must remain untouched after messaging child from Ctrl+B"
    );
    assert_eq!(
        h.app
            .resident
            .current()
            .unwrap()
            .transcript
            .token_totals()
            .counts(),
        counts
    );

    // A one-record viewport has not loaded either response yet. Counting
    // through native usage.query must fill in totals without adding history rows.
    let child_client = h.native.client.session(&child.session_id);
    let mut window = crate::history::HistoryWindow::tail(&child_client, 1)
        .await
        .unwrap();
    let records = std::mem::take(&mut window.items);
    let session = h.app.resident.current_mut().unwrap();
    session.transcript = crate::transcript::Transcript::default();
    session.transcript.install_history_records(&records);
    let lower_bound = window.lower_bound;
    session.history = Some(window);
    // A forced full read upgrades any outstanding header query for this child.
    h.app.load_session_usage(child.clone(), true);
    h.until(|app| app.usage_complete(&child)).await;
    let session = h.app.resident.current().unwrap();
    let usage = h.app.session_usage_result(&child).unwrap();
    assert_eq!(usage.tokens.input, Some(13_000));
    assert_eq!(usage.tokens.cache_read, Some(700));
    assert_eq!(
        usage.tokens.generated_output,
        Some(930),
        "Host 0.17 generated_tokens counts output when reasoning is absent"
    );
    assert_eq!(session.history.as_ref().unwrap().lower_bound, lower_bound);

    // 7. Closing Ctrl+B returns foreground to parent root AND restores parent's saved draft!
    h.ctrl(KeyCode::Char('b'));
    assert!(!h.app.is_tasks_sidebar_visible());
    assert_eq!(h.app.resident.current().unwrap().address(), parent_target);
    assert_eq!(
        h.app.composer.text(),
        "Parent draft stays intact",
        "closing Ctrl+B must restore parent's saved draft verbatim"
    );

    // Model a loaded history page containing Host's result but not its dispatch.
    let transcript = &mut h.app.resident.current_mut().unwrap().transcript;
    let delivered = transcript
        .blocks()
        .iter()
        .find(|block| {
            matches!(block, Block::User { kind: crate::transcript::UserKind::Delegated, text, .. }
                if text.contains("Found 3 API routes in src/routes.rs"))
        })
        .unwrap()
        .clone();
    *transcript = crate::transcript::Transcript::default();
    transcript.push(delivered);

    // Unassociated delivered messages stay in the main transcript without
    // creating synthetic rows in Ctrl+B Tasks.
    h.ctrl(KeyCode::Char('b'));
    h.type_text("routes");
    assert!(h.app.tasks_selected_item().is_none());
    let list = h.render_text(62, 24);
    assert!(!list.contains("Origin dispatch is in earlier unloaded history"));
    h.ctrl(KeyCode::Char('b'));
    assert!(!h.app.is_tasks_sidebar_visible());
    assert_eq!(h.app.resident.current().unwrap().address(), parent_target);
    h.finish().await;
}

#[tokio::test]
async fn delegated_sessions_hide_from_sessions_picker_and_flatten_grandchildren_with_names() {
    use crate::app::overlay::{async_tasks, matching_sessions};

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
        l1_item.dispatched_by(&root_addr, &tasks).as_deref(),
        Some("from main")
    );
    assert_eq!(l2_item.task_name(), Some("helper-b"));
    let crate::app::overlay::AsyncTaskItem::Agent(l2_card) = l2_item;
    assert_eq!(l2_card.task, "Check git log");
    assert!(
        l2_item
            .dispatched_by(&root_addr, &tasks)
            .as_deref()
            .is_some_and(|s| s.starts_with("from worker-a (")),
        "expected dispatcher attribution for grandchild, got: {:?}",
        l2_item.dispatched_by(&root_addr, &tasks)
    );

    // Opening L1 in the inspector moves L2's card from its detached observer
    // into L1's resident transcript; the root Tasks list must retain the same card.
    let crate::app::overlay::AsyncTaskItem::Agent(l2_card) = l2_item;
    let l2_key = l2_card.key.clone();
    let l1_addr = minicore_host_protocol::SessionRef {
        agent_id: root_addr.agent_id.clone(),
        session_id: l1_session_id.clone(),
    };
    h.app
        .open_tasks_sidebar(None, Some(l1_session_id.as_str().to_owned()));
    h.until(|app| {
        app.resident
            .current()
            .filter(|session| session.address() == l1_addr)
            .is_some_and(|session| {
                session.transcript.tool_calls().any(|call| {
                    call.agent_card
                        .as_ref()
                        .is_some_and(|card| card.key == l2_key)
                })
            })
    })
    .await;
    assert_eq!(h.app.resident.current().unwrap().address(), l1_addr);
    assert_eq!(h.app.tasks_sidebar().map(|tb| &tb.root), Some(&root_addr));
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
                        if card.outcome().is_some()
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
                .all(|item| matches!(item, crate::app::overlay::AsyncTaskItem::Agent(card) if card.outcome().is_some()));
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

fn assert_sidebar_ctrl_x_is_inert(h: &mut Harness) {
    use crate::app::TaskFocus;
    use crossterm::event::KeyCode;

    assert!(h.app.is_busy() || h.app.compacting());
    for focus in [TaskFocus::List, TaskFocus::Detail] {
        assert_eq!(h.app.active_split_focus(), Some(focus));
        // Interrupt and cancel-compaction both clone the result sender synchronously
        // before spawning their Host operation. No task runs between these checks.
        let senders = h.app.host.tx.strong_count();
        h.ctrl(KeyCode::Char('x'));
        assert_eq!(h.app.host.tx.strong_count(), senders);
        assert_eq!(h.app.active_split_focus(), Some(focus));
        if focus == TaskFocus::List {
            h.press(KeyCode::Right);
        }
    }
    h.press(KeyCode::Esc);
}

fn manual_compaction() -> minicore_host_core::OwnedCompactionWork {
    minicore_host_core::OwnedCompactionWork {
        source: minicore_host_core::CompactionSource::Manual {
            operation_id: "00000000000000000099".parse().unwrap(),
        },
        state: minicore_host_protocol::CompactionState::Summarizing {},
        cancellation_requested: false,
    }
}

#[tokio::test]
async fn the_tasks_stop_shortcut_interrupts_the_child_not_its_parent() {
    use crate::app::Panel;
    use crossterm::event::KeyCode;

    let mut h = Harness::from_native(NativeHost::with_agent_tool().await).await;
    let parent_target = h.native.target.clone();
    h.app.composer.set_text("Coordinate a child");
    h.app.on_action(Action::Submit { follow: false });
    let root = h.next_call().await;
    let (parent, _working, child) = launch(&mut h, root, "stop-child", "Check routes").await;
    h.until(|app| card(app, "stop-child").is_some()).await;
    h.app.open_panel(Panel::Delegations);
    h.until(|app| {
        app.resident
            .current()
            .is_some_and(|s| s.address() == child && s.is_busy())
    })
    .await;

    assert_sidebar_ctrl_x_is_inert(&mut h);
    h.press(KeyCode::Right);
    for width in [120, 70] {
        let screen = h.render_text(width, 24);
        let editor = h.app.hits.composer_area;
        let lines: Vec<_> = screen.lines().collect();
        let y = usize::from(editor.y);
        assert!(lines[0].contains("esc list"), "{screen}");
        assert!(lines[y - 2].contains("Working"), "{screen}");
        assert!(
            lines[y - 1]
                .chars()
                .skip(usize::from(editor.x))
                .all(char::is_whitespace),
            "{screen}"
        );
    }
    h.key(KeyCode::Char('x'), KeyModifiers::ALT);
    h.until(|app| {
        card(app, "stop-child").and_then(AgentCard::outcome) == Some(TurnOutcome::Cancelled)
    })
    .await;
    assert!(h.app.resident.find(&parent_target).unwrap().is_busy());
    let parent_turn = card(&h.app, "stop-child").unwrap().origin().turn_id.clone();
    // Return to parent root and verify parent finishes normally.
    h.ctrl(KeyCode::Char('b'));
    assert_eq!(h.app.resident.current().unwrap().address(), parent_target);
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
    for (i, prompt) in ["First question", "Second question", "Third question"]
        .into_iter()
        .enumerate()
    {
        h.app.composer.set_text(prompt);
        h.app.on_action(Action::Submit { follow: false });
        let call = h.next_call().await;
        let reply = format!("Answer to {prompt}");
        call.text(&reply);
        call.finish();
        h.until(|app| !app.is_busy() && app.resident.current().unwrap().completed.len() == i + 1)
            .await;
    }

    let target = h.native.target.clone();
    let client = h.native.client.session(target.session_id);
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
        before.contains("earlier items") && !before.contains("MiniCore  v"),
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
        h.app.view.scroll,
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
    let loaded = h.render_text(100, 20);
    assert_eq!(loaded.matches("MiniCore  v").count(), 1, "{loaded}");
    assert!(
        loaded.contains("First question") && !loaded.contains("earlier items"),
        "{loaded}"
    );
    h.finish().await;
}

#[tokio::test]
async fn ctrl_b_inspector_home_loads_earlier_child_history_pages() {
    use crate::app::{Panel, Scroll, overlay::TaskFocus};
    use crossterm::event::{KeyCode, KeyEvent};

    let mut h = Harness::from_native(NativeHost::with_agent_tool().await).await;

    h.app.composer.set_text("Delegate paged child check");
    h.app.on_action(Action::Submit { follow: false });
    let root = h.next_call().await;
    let (parent, working, child) = launch(&mut h, root, "paged-child", "Initial child task").await;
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
    h.until(|app| app.resident.current().is_some_and(|s| s.address() == child))
        .await;

    let child_client = h.native.client.session(&child.session_id);
    let mut window = crate::history::HistoryWindow::tail(&child_client, 1)
        .await
        .unwrap();
    assert!(window.has_more());
    let records = std::mem::take(&mut window.items);
    let session = h.app.resident.current_mut().unwrap();
    session.transcript = crate::transcript::Transcript::default();
    session.transcript.install_history_records(&records);
    session.history = Some(window);
    assert!(session.hidden_items() > 0);

    let before = h.render_text(110, 24);
    assert!(
        before.contains("earlier items"),
        "expected child earlier-history banner:\n{before}"
    );

    if let Some(tb) = h.app.tasks_sidebar_mut() {
        tb.focus = TaskFocus::Detail;
    }
    h.app
        .on_key(KeyEvent::new(KeyCode::Home, KeyModifiers::NONE));
    h.until(|app| {
        app.resident.current().is_some_and(|s| {
            s.address() == child
                && !s.loading_older
                && s.history
                    .as_ref()
                    .is_some_and(|history| !history.has_more())
        })
    })
    .await;

    let session = h.app.resident.current().unwrap();
    assert!(!session.jump_to_top);
    assert_eq!(
        h.app.view.scroll,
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
    let long_reply = (1..=60)
        .map(|i| format!("Line {i:02}: detailed child verification output for scrollbar drag test"))
        .collect::<Vec<_>>()
        .join("\n");

    h.app.composer.set_text("Delegate long output child");
    h.app.on_action(Action::Submit { follow: false });
    let root = h.next_call().await;
    let (parent, working, child) =
        launch(&mut h, root, "scroll-child", "Produce long report").await;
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
    h.until(|app| app.resident.current().is_some_and(|s| s.address() == child))
        .await;

    let initial = h.render_text(130, 24);
    assert!(
        !initial.contains("┃") && !initial.contains("█"),
        "idle Tasks right scrollbar must stay hidden until scroll/hover:\n{initial}"
    );
    let viewport = h.app.view.layout.viewport;
    let total = h.app.view.layout.total_rows();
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
    assert!(h.app.view.scrollbar_grab.is_some());
    let grabbed_frame = h.render_text(130, 24);
    assert!(
        grabbed_frame.contains("█"),
        "grabbed Tasks scrollbar thumb must thicken to █:\n{grabbed_frame}"
    );
    let after_top_click = h.app.view.layout.viewport.top;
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
    let after_mid_drag = h.app.view.layout.viewport.top;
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
    assert!(h.app.view.scrollbar_grab.is_none());
    let after_release = h.render_text(130, 24);
    assert!(
        after_release.contains("┃"),
        "Tasks scrollbar stays briefly visible right after release:\n{after_release}"
    );

    // Once idle TTL elapses and tick runs, scrollbar hides again cleanly.
    h.app.view.scrolled_at = None;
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

    h.app.composer.set_text("Audit the routes in parallel");
    h.app.on_action(Action::Submit { follow: false });

    let root = h.next_call().await;
    let (parent, working, child_ref) = launch(
        &mut h,
        root,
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

    let parent_target = h.native.target.clone();

    // Open Ctrl+B Tasks and wait for child resident open.
    h.app.open_panel(Panel::Delegations);
    h.until(|app| {
        app.resident
            .current()
            .is_some_and(|s| s.address() == child_ref)
    })
    .await;

    // 1. 2-line left list preserves full task text/name without `[agent]` prefix eating row 1.
    let list_screen = h.render_text(124, 26);
    assert!(
        list_screen.contains("edge_audit_worker"),
        "expected full task title on Tasks list:\n{list_screen}"
    );
    assert!(
        list_screen.lines().any(|line| {
            let left = line.split('│').next().unwrap_or("");
            left.contains("edge_audit_worker") && !left.contains("[agent]")
        }),
        "row 1 in the left list must not prefix [agent] before task title:\n{list_screen}"
    );

    // 2. Enter focuses composer; typing `/` opens the unified Ctrl+E Commands completion sheet.
    h.press(KeyCode::Enter);
    assert!(h.app.is_tasks_sidebar_visible());
    assert_eq!(h.app.active_split_focus(), Some(TaskFocus::Composer));
    h.press(KeyCode::Char('/'));
    assert!(matches!(h.app.overlay, Overlay::Palette { .. }));
    let palette_screen = h.render_text(124, 28);
    assert!(
        palette_screen.contains("Commands") && palette_screen.contains("/sessions"),
        "expected unified Commands completion sheet:\n{palette_screen}"
    );

    // 3. `/pause` pauses the active child session directly (never sent to child LLM).
    h.type_text("pause");
    let pause_palette = h.render_text(124, 28);
    assert!(
        pause_palette.contains("/pause"),
        "expected /pause match in unified Commands sheet:\n{pause_palette}"
    );
    h.press(KeyCode::Enter);
    h.until(|app| {
        app.resident.find(&child_ref).is_some_and(|s| {
            s.state.data.scheduling == Scheduling::Paused
                && s.state.data.pause_reasons.contains(&PauseReason::Explicit)
        })
    })
    .await;

    // 4. `/continue` resumes the active child session.
    h.type_text("/continue");
    h.press(KeyCode::Enter);
    h.until(|app| {
        app.resident
            .find(&child_ref)
            .is_some_and(|s| s.state.data.scheduling == Scheduling::Auto)
    })
    .await;

    // 5. Full Ctrl+E command parity: `/sessions` works directly from Ctrl+B Composer,
    //    swapping seamlessly to `/sessions` on the root session, and Ctrl+B swaps right back!
    h.type_text("/sessions");
    h.press(KeyCode::Enter);
    assert!(h.app.is_sessions_sidebar_visible());
    assert_eq!(h.app.resident.current().unwrap().address(), parent_target);

    // 6. Parent `/pause` cascades `PauseReason::ParentPaused` to the child and displays `paused (parent)`.
    h.app.on_action(Action::Pause);
    h.ctrl(KeyCode::Char('b'));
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
    h.ctrl(KeyCode::Char('b'));
    assert_eq!(h.app.resident.current().unwrap().address(), parent_target);
    h.app.on_action(Action::Resume);
    h.ctrl(KeyCode::Char('b'));
    h.until(|app| {
        app.resident.current().is_some_and(|s| {
            s.address() == child_ref && s.state.data.scheduling == Scheduling::Auto
        })
    })
    .await;

    // 7. Active compaction on the inspected child surfaces `compacting` in the Tasks list.
    let child_state = &mut h.app.resident.find_mut(&child_ref).unwrap().state.data;
    let previous_status = child_state.status;
    child_state.status = SessionStatus::Compacting;
    child_state.owned_work.compaction = Some(manual_compaction());
    let compacting_screen = h.render_text(124, 26);
    assert_sidebar_ctrl_x_is_inert(&mut h);
    assert!(
        compacting_screen.contains("compacting"),
        "expected `compacting` in Tasks list:\n{compacting_screen}"
    );

    // 8. Clear synthetic compaction: settled open child reports unified `idle`
    //    (sendable), main session reports `Idle` + `last_outcome: Some(Completed)`,
    //    and `/close` in Ctrl+B confirms via `Y` and transitions child to `closed` (read-only).
    let child_state = &mut h.app.resident.find_mut(&child_ref).unwrap().state.data;
    child_state.owned_work.compaction = None;
    child_state.status = previous_status;
    let main_session = h.app.resident.find(&parent_target).unwrap();
    assert_eq!(main_session.status(), SessionStatus::Idle);
    assert_eq!(main_session.last_outcome(), Some(TurnOutcome::Completed));
    assert!(h.app.active_session_can_send());
    let idle_screen = h.render_text(124, 26);
    assert!(
        idle_screen.contains("idle"),
        "expected unified `idle` status in Tasks list:\n{idle_screen}"
    );

    h.press(KeyCode::Enter);
    assert_eq!(h.app.active_split_focus(), Some(TaskFocus::Composer));
    h.type_text("/close");
    h.press(KeyCode::Enter);
    assert!(matches!(h.app.overlay, Overlay::Confirm { .. }));
    let confirm_act = h
        .app
        .on_key(KeyEvent::new(KeyCode::Char('Y'), KeyModifiers::SHIFT))
        .expect("uppercase Y confirms child close");
    h.app.on_action(confirm_act);
    assert!(h.app.is_tasks_sidebar_visible());
    h.until(|app| {
        app.resident
            .find(&child_ref)
            .is_some_and(|s| s.status() == SessionStatus::Closed)
    })
    .await;
    assert!(!h.app.active_session_can_send());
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
    let parent_target = h.native.target.clone();
    h.app.composer.set_text("Check the child configuration");
    h.app.on_action(Action::Submit { follow: false });
    let root = h.next_call().await;
    let (parent, working, child) = launch(&mut h, root, "child-settings", "Review parser").await;
    working.text("Review complete");
    working.finish();
    parent.text("Recorded review");
    parent.finish();
    settle(&mut h).await;
    let root_model = h.app.model_id().unwrap().to_owned();
    h.app
        .open_tasks_sidebar(None, Some(child.session_id.as_str().to_owned()));
    h.until(|app| app.resident.current().is_some_and(|s| s.address() == child))
        .await;
    h.press(KeyCode::Enter);

    let describe = |model: &str, levels: Value, default: &str| -> ModelDescription {
        serde_json::from_value(json!({
            "model":model,"provider":"fixture","context_window":128000,
            "supported_reasoning":levels,"default_reasoning":default,
            "supports_tools":true,"supports_web_search":false
        }))
        .unwrap()
    };
    h.app.catalog.providers = vec![crate::testing::http_provider("fixture")];
    h.app.catalog.models = vec![
        describe(&root_model, json!(["auto", "max"]), "max"),
        describe("fixture/child", json!(["low", "medium"]), "medium"),
        describe("fixture/disabled", json!(["disabled"]), "disabled"),
    ];
    h.type_text("/model fixture/child");
    h.press(KeyCode::Enter);
    h.until(|app| {
        app.resident.current().is_some_and(|session| {
            session.address() == child
                && session.info.config.model.as_str() == "fixture/child"
                && session.info.config.reasoning == ReasoningPreference::Medium
        })
    })
    .await;
    assert_eq!(
        h.app
            .resident
            .find(&parent_target)
            .unwrap()
            .info
            .config
            .model
            .as_str(),
        root_model.as_str()
    );

    h.type_text("/reasoning ");
    let sheet = crate::ui::sheets::completion_sheet(&h.app, h.app.view.styles).unwrap();
    let options: Vec<_> = sheet
        .rows
        .iter()
        .map(|row| (row.label.as_str(), row.mark))
        .collect();
    assert_eq!(options, [("low", Some(false)), ("medium", Some(true))]);

    h.type_text("low");
    h.press(KeyCode::Enter);
    h.until(|app| {
        app.resident.current().is_some_and(|session| {
            session.address() == child && session.info.config.reasoning == ReasoningPreference::Low
        })
    })
    .await;
    assert_eq!(
        h.app
            .model_patch(Some("fixture/child"), "fixture/child".parse().unwrap())
            .reasoning,
        None,
        "reselecting the same child model must preserve its explicit reasoning"
    );

    h.type_text("/model fixture/disabled");
    h.press(KeyCode::Enter);
    h.until(|app| {
        app.resident.current().is_some_and(|session| {
            session.address() == child
                && session.info.config.reasoning == ReasoningPreference::Disabled
        })
    })
    .await;
    h.type_text("/reasoning ");
    let rows = h.app.palette_rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].0, "disabled");
    assert_eq!(
        h.app
            .resident
            .find(&parent_target)
            .unwrap()
            .info
            .config
            .model
            .as_str(),
        root_model.as_str()
    );
    h.finish().await;
}

#[tokio::test]
async fn child_message_inspects_open_memory_child_without_its_dispatch_in_the_tail() {
    use crossterm::event::KeyCode;
    use minicore_host_core::HistoryItemData;
    use minicore_host_protocol::{
        AgentMessageKind, AgentMessageRelation, SessionLifecycle, StorageMode,
    };

    let mut h = Harness::from_native(NativeHost::with_agent_tool().await).await;
    let root = h.native.target.clone();
    h.app.composer.set_text("Delegate work to a memory child");
    h.press(KeyCode::Enter);
    let start = h.next_call().await;
    let parent_loop = start.context.loop_id;
    start.tool(
        "old-dispatch",
        json!({"action":"create","member":"worker","mode":"memory","text":"Child task input"}),
    );
    let first = h.next_call().await;
    let (parent, child_call) = if first.context.loop_id == parent_loop {
        (first, None)
    } else {
        (h.next_call().await, Some(first))
    };
    assert_eq!(parent.context.loop_id, parent_loop);
    let receipt = parent.tool_result().expect("agent create tool receipt");
    assert_eq!(
        receipt["result"]["accepted"]["delivery"], "accepted",
        "agent create did not deliver the task: {receipt}"
    );
    let child = SessionRef {
        agent_id: serde_json::from_value(receipt["agent_id"].clone()).unwrap(),
        session_id: serde_json::from_value(receipt["session_id"].clone()).unwrap(),
    };
    let child_call = match child_call {
        Some(child_call) => child_call,
        None => h.next_call().await,
    };
    assert_ne!(child_call.context.loop_id, parent_loop);
    let child_loop = child_call.context.loop_id;
    let note = "Progress from the memory child";
    child_call.tool(
        "report",
        json!({"action":"send","target":"parent","mode":"follow_up","text":note}),
    );
    let child_after_report = h.next_call().await;
    assert_eq!(child_after_report.context.loop_id, child_loop);
    let receipt = child_after_report
        .tool_result()
        .expect("agent send tool receipt");
    assert_eq!(
        receipt["result"]["delivery"], "accepted",
        "agent send did not deliver the report: {receipt}"
    );
    parent.text("Dispatch accepted");
    parent.finish();
    let report_turn = h.next_call().await;
    assert!(
        report_turn
            .users()
            .iter()
            .any(|input| input.ends_with(note))
    );
    report_turn.text("Report received");
    report_turn.finish();
    h.until(|app| {
        app.resident.current().is_some_and(|session| {
            !session.is_busy() && session.transcript.last_answer() == Some("Report received")
        })
    })
    .await;

    // Install only the native tail beginning at the ordinary message. Its
    // source is the Child, and the originating dispatch is on an earlier page.
    let root_client = h.native.client.session(&root.session_id);
    let window = crate::history::HistoryWindow::tail(&root_client, 50)
        .await
        .unwrap();
    let position = window
        .items
        .iter()
        .find(|record| {
            matches!(&record.item, HistoryItemData::User {
                text,
                source: Some(MessageSource::Agent {
                    source,
                    relation: Some(AgentMessageRelation::Child),
                    message_kind: Some(AgentMessageKind::Message),
                    ..
                }),
                ..
            } if text == note && source == &child)
        })
        .unwrap()
        .position;
    let mut tail = crate::history::HistoryWindow::tail(&root_client, window.upper_bound - position)
        .await
        .unwrap();
    assert!(tail.has_more());
    let records = std::mem::take(&mut tail.items);
    let parent = h.app.resident.current_mut().unwrap();
    parent.transcript = crate::transcript::Transcript::default();
    parent.history = Some(tail);
    let epoch = parent.epoch;
    h.app.retire_agent_observers();
    h.app.install_records(epoch, &records);
    assert!(card(&h.app, "old-dispatch").is_none());
    assert!(crate::app::overlay::async_tasks_for(&h.app, &root).is_empty());
    assert!(h.app.resident.find(&child).is_none());
    h.app.composer.set_text("Keep the parent draft");
    h.app.view.groups_expanded = true;
    h.app.view.tools_expanded = true;

    let screen = h.render_text(114, 38);
    let link = "Inspect full child session";
    let (row, column) = screen
        .lines()
        .enumerate()
        .find_map(|(row, line)| {
            let byte = line.find(link)?;
            Some((row as u16, crate::wrap::width(&line[..byte]) as u16))
        })
        .unwrap_or_else(|| panic!("missing child inspect link:\n{screen}"));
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
    h.until(|app| {
        app.resident
            .current()
            .is_some_and(|session| session.address() == child)
    })
    .await;
    let session = h.app.resident.current().unwrap();
    assert_eq!(session.state.data.mode, StorageMode::Memory);
    assert_eq!(session.state.data.lifecycle, SessionLifecycle::Open);
    assert!(
        session
            .transcript
            .blocks()
            .iter()
            .any(|block| matches!(block,
                Block::AgentMessage { source: MessageSource::Agent {
                    source, relation: Some(AgentMessageRelation::Parent), ..
                }, .. } if source == &root
            ))
    );
    assert_eq!(h.app.return_target(), Some(&root));
    assert!(h.app.composer.is_empty());
    h.app.view.groups_expanded = true;
    h.app.view.tools_expanded = true;
    let child_screen = h.render_text(114, 38);
    assert!(child_screen.contains("Child task input"));
    assert!(!child_screen.contains(link));
    h.press(KeyCode::Esc);
    assert_eq!(h.app.resident.current().unwrap().address(), root);
    assert_eq!(h.app.composer.text(), "Keep the parent draft");

    child_after_report.text("Child work finished");
    child_after_report.finish();
    let result_turn = h.next_call().await;
    result_turn.text("Child result received");
    result_turn.finish();
    settle(&mut h).await;
    h.finish().await;
}

fn browse_sidebar_scrollbar(h: &mut Harness) {
    let before = h.app.sidebar.as_ref().unwrap();
    let selected = before.list.selected;
    let focus = before.focus;
    let active = h.app.resident.current().unwrap().address();
    let hit = before.hit;
    let x = hit.list_area.right() - 1;
    let top = hit.list_area.y + hit.list_header_rows;
    let bottom = hit.list_area.bottom() - 1;
    let mouse = |kind, column, row| MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    };
    let left = MouseButton::Left;
    h.app.composer.set_text("unsent draft");
    if focus == crate::app::TaskFocus::Composer {
        h.key(crossterm::event::KeyCode::Left, KeyModifiers::SHIFT);
    }
    assert!(h.app.on_mouse(mouse(MouseEventKind::Down(left), x, bottom)));
    assert!(h.app.sidebar.as_ref().unwrap().list.scroll > hit.list_first);
    assert!(h.app.on_mouse(mouse(MouseEventKind::Up(left), x, bottom)));
    h.screen(110, 24);
    assert!(h.app.on_mouse(mouse(MouseEventKind::Down(left), x, bottom)));
    h.screen(110, 24);
    assert!(
        h.app
            .on_mouse(mouse(MouseEventKind::Drag(left), x + 4, top))
    );
    assert!(h.app.on_mouse(mouse(MouseEventKind::Up(left), x + 4, top)));
    h.screen(110, 24);
    let after = h.app.sidebar.as_ref().unwrap();
    assert_eq!(after.hit.list_first, 0);
    assert_eq!(after.list.selected, selected);
    assert_eq!(after.focus, focus);
    assert_eq!(h.app.resident.current().unwrap().address(), active);
    assert_eq!(h.app.composer.text(), "unsent draft");
    if focus == crate::app::TaskFocus::Composer {
        assert_eq!(h.app.composer.selected_text(), Some("t"));
    }
    assert!(h.app.view.press.is_none() && h.app.view.selection.is_none());
    assert!(h.app.hits.sidebar_scrollbar_grab.is_none());
}

#[tokio::test]
async fn tasks_window_keeps_global_selection_and_mouse_identity() {
    let mut h = Harness::opened().await;
    let root = h.app.resident.current().unwrap().address();
    let incarnation = h.app.resident.current().unwrap().target().incarnation;
    for index in 0..80 {
        let origin = ToolCallRef {
            turn_id: "00000000000000000001".parse().unwrap(),
            tool_call_id: format!("dispatch-{index:02}").parse().unwrap(),
        };
        let association = minicore_host_protocol::DelegationAssociation {
            parent: root.clone(),
            root: None,
            origin: origin.clone(),
            child: SessionRef {
                agent_id: root.agent_id.clone(),
                session_id: format!("000000000000000001{index:02}").parse().unwrap(),
            },
            name: Some(format!("member-{index:02}")),
            task_message_id: format!("000000000000000002{index:02}").parse().unwrap(),
            outcome: Some(TurnOutcome::Completed),
            terminal_turn_id: Some("00000000000000000001".parse().unwrap()),
        };
        let mut card = AgentCard::new(incarnation.clone(), association);
        card.task = format!("Completed task {index}");
        let mut call = crate::transcript::ToolCall::new(origin, "agent");
        call.set_state(ToolState::Succeeded);
        call.agent_card = Some(Box::new(card));
        h.app
            .resident
            .current_mut()
            .unwrap()
            .transcript
            .push(Block::Tool(Box::new(call)));
    }
    let mut tb = crate::app::overlay::TasksSidebar::new(root);
    tb.list.selected = 63;
    h.app.sidebar = Some(crate::app::Sidebar::Tasks(tb));
    let text = h.render_text(110, 24);
    assert!(
        text.contains("member-16"),
        "selected row remains visible:\n{text}"
    );
    assert!(
        !text.contains("member-79"),
        "offscreen first row is not drawn"
    );
    let hit = h.app.tasks_sidebar().unwrap().hit;
    assert!(hit.list_first > 0);
    assert_eq!(
        hit.list_item_at(hit.list_area.x, hit.list_area.y + hit.list_header_rows, 80),
        Some(hit.list_first)
    );
    browse_sidebar_scrollbar(&mut h);
    if let Some(tb) = h.app.tasks_sidebar_mut() {
        tb.list.filter = "member-16".into();
        tb.list.selected = 0;
    }
    let text = h.render_text(62, 24);
    assert!(text.contains("member-16"));
    assert_eq!(h.app.tasks_sidebar().unwrap().hit.list_first, 0);
    // Browsing the wide list supersedes an earlier request to inspect a child.
    h.app.tasks_sidebar_mut().unwrap().detail_open = true;
    h.screen(120, 24);
    h.app.on_paste("-no-match");
    h.screen(70, 24);
    let tb = h.app.tasks_sidebar().unwrap();
    assert!(!tb.hit.list_area.is_empty() && tb.hit.detail_area.is_empty());
    assert_eq!(tb.focus, crate::app::TaskFocus::List);
    h.finish().await;
}

#[tokio::test]
async fn sessions_scrollbar_browses_without_leaving_the_composer() {
    use crossterm::event::KeyCode;

    let mut h = Harness::opened().await;
    for _ in 1..40 {
        let mut summary = h.app.catalog.agents[0].sessions[0].clone();
        summary.id = minicore_host_protocol::SessionId::new().unwrap();
        // Keep the selection near the top so pressing below the thumb can scroll down.
        summary.last_activity_at =
            minicore_host_protocol::Timestamp::from_unix_milliseconds(0).unwrap();
        h.app.catalog.agents[0].sessions.push(summary);
    }
    h.ctrl(KeyCode::Char('r'));
    h.press(KeyCode::Enter);
    assert_eq!(
        h.app.active_split_focus(),
        Some(crate::app::TaskFocus::Composer)
    );
    h.screen(110, 24);
    browse_sidebar_scrollbar(&mut h);
    h.finish().await;
}

#[tokio::test]
async fn tasks_full_view_esc_returns_to_tasks_preserving_filter_and_selection() {
    use crate::app::Panel;
    use crate::app::overlay::SessionScope;
    use crossterm::event::KeyCode;

    let mut h = Harness::from_native(NativeHost::with_agent_tool().await).await;
    let root_addr = h.native.target.clone();

    h.app.composer.set_text("Launch two workers");
    h.app.on_action(Action::Submit { follow: false });
    let root = h.next_call().await;
    let (parent, alpha_call, alpha) = launch(&mut h, root, "alpha-worker", "Audit auth").await;
    alpha_call.text("Alpha done");
    alpha_call.finish();
    let (parent, beta_call, beta) = launch(&mut h, parent, "beta-worker", "Audit billing").await;
    beta_call.text("Beta done");
    beta_call.finish();
    parent.text("Both workers settled");
    parent.finish();
    settle(&mut h).await;

    // Open /tasks, filter down to beta's task ("Audit billing"), then Ctrl+E into full-screen child view.
    h.app.open_panel(Panel::Delegations);
    h.until(|app| app.is_tasks_sidebar_visible() && !app.tasks_fallback_active())
        .await;
    h.type_text("billing");
    assert_eq!(
        h.app.tasks_sidebar().map(|tb| tb.list.filter.as_str()),
        Some("billing")
    );
    h.until(|app| app.resident.current().is_some_and(|s| s.address() == beta))
        .await;

    let rows = h.app.task_sidebar_rows();
    let picked = h.app.tasks_selected_item().unwrap();
    let cutoff = picked.last_activity_at(&h.app).unwrap().unix_milliseconds() + 86_400_000;
    let recent = |now| {
        h.app
            .filter_picker_tasks(&rows, SessionScope::Recently, "billing", now)
            .len()
    };
    assert_eq!(recent(cutoff), 1);
    assert_eq!(recent(cutoff + 1), 0);
    h.key(KeyCode::BackTab, KeyModifiers::SHIFT);
    assert_eq!(h.app.tasks_sidebar().unwrap().scope, SessionScope::Active);
    assert!(h.app.tasks_fallback_active());
    h.screen(120, 24);
    let tb = h.app.tasks_sidebar().unwrap();
    assert_eq!(tb.hit.list_len, 0);
    let (hit, _) = tb
        .tab_hits
        .iter()
        .find(|(_, scope)| *scope == SessionScope::Recently)
        .copied()
        .unwrap();
    assert!(h.app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: hit.x,
        row: hit.y,
        modifiers: KeyModifiers::NONE,
    }));
    assert_eq!(h.app.tasks_sidebar().unwrap().scope, SessionScope::Recently);
    assert_eq!(h.app.tasks_selected_live_target(), Some(beta.clone()));

    h.ctrl(KeyCode::Char('e'));
    h.until(|app| {
        app.overlay.is_none()
            && !app.is_tasks_sidebar_visible()
            && app.resident.current().is_some_and(|s| s.address() == beta)
    })
    .await;
    assert_eq!(h.app.return_hint_label(), Some("↰ esc tasks"));

    // First Esc returns to /tasks with filter and beta selection intact.
    h.press(KeyCode::Esc);
    h.until(|app| {
        app.tasks_sidebar().is_some_and(|tb| {
            tb.root == root_addr
                && tb.list.filter == "billing"
                && tb.scope == SessionScope::Recently
        }) && app.resident.current().is_some_and(|s| s.address() == beta)
    })
    .await;

    // Second Esc exits /tasks back to the parent conversation.
    h.press(KeyCode::Esc);
    assert!(h.app.overlay.is_none());
    assert!(!h.app.is_tasks_sidebar_visible());
    assert_eq!(
        h.app.resident.current().map(|s| s.address()),
        Some(root_addr.clone())
    );

    let outside_scope = h.another_session().await;
    h.app
        .open_tasks_sidebar(None, Some(outside_scope.session_id.as_str().to_owned()));
    assert!(!h.app.is_tasks_sidebar_visible());
    assert!(h.notices().contains(&"Selected child is unavailable"));
    assert_eq!(h.app.resident.current().unwrap().address(), root_addr);

    // Open the older task while its root is evicted. The foreground child
    // supplies its exact address until the root history is resident again.
    h.open(&alpha).await;
    h.app.composer.set_text("Keep alpha's draft during reload");
    h.app.resident.remove(&root_addr);
    h.app.retire_agent_observers();
    h.app
        .open_tasks_sidebar(None, Some(alpha.session_id.as_str().to_owned()));
    assert!(matches!(
        &h.app.nav.pending_restore,
        Some((pending, crate::app::ReturnOverlay::Tasks(tb)))
            if pending == &root_addr && tb.selected_target.as_ref() == Some(&alpha)
    ));
    h.until(|app| {
        app.tasks_sidebar()
            .is_some_and(|tb| tb.root == root_addr && tb.detail_open)
            && app.resident.current().is_some_and(|s| s.address() == alpha)
            && !app.tasks_fallback_active()
    })
    .await;
    assert_eq!(h.app.composer.text(), "Keep alpha's draft during reload");
    for width in [120, 70, 120, 70] {
        let screen = h.render_text(width, 24);
        if width == 70 {
            assert!(
                screen.lines().next().unwrap().contains("esc list"),
                "{screen}"
            );
            let tb = h.app.tasks_sidebar().unwrap();
            assert!(tb.hit.list_area.is_empty() && !tb.hit.detail_area.is_empty());
            assert_eq!(tb.focus, crate::app::TaskFocus::Detail);
            h.press(KeyCode::Down);
            assert_eq!(
                h.app.tasks_sidebar().unwrap().selected_target.as_ref(),
                Some(&alpha)
            );
        }
    }
    h.press(KeyCode::Esc);
    h.screen(70, 24);
    let tb = h.app.tasks_sidebar().unwrap();
    assert_eq!(tb.focus, crate::app::TaskFocus::List);
    assert!(!tb.hit.list_area.is_empty() && tb.hit.detail_area.is_empty());
    assert!(tb.hit.list_len >= 2);
    h.app
        .open_tasks_sidebar(None, Some(outside_scope.session_id.as_str().to_owned()));
    assert_eq!(
        h.app.tasks_sidebar().unwrap().selected_target.as_ref(),
        Some(&alpha)
    );
    assert_eq!(h.app.resident.current().unwrap().address(), alpha);
    assert_eq!(h.app.composer.text(), "Keep alpha's draft during reload");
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

    // The delegated child stays in the detail pane's Tasks count, not the top-level list.
    h.ctrl(KeyCode::Char('r'));
    assert!(h.app.is_sessions_sidebar_visible());
    let initial_screen = h.render_text(120, 26);
    assert!(
        initial_screen.contains("Sessions · 2 sessions"),
        "delegated child must stay hidden from top-level /sessions:\n{initial_screen}"
    );
    assert_eq!(
        h.app.hits.composer_area.height, 4,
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
    assert!(
        screen.contains("Tasks 1"),
        "expected detail count:\n{screen}"
    );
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
        h.app.resident.find(&other).map(|s| s.draft.text()),
        Some("Keep other draft")
    );

    // Full Ctrl+E command parity inside /sessions composer: `/usage` opens full-screen Usage
    // and `Esc` returns straight back to the `/sessions` split view!
    h.type_text("/usage");
    h.press(KeyCode::Enter);
    assert!(matches!(h.app.overlay, Overlay::Usage(_)));
    h.press(KeyCode::Esc);
    assert!(h.app.is_sessions_sidebar_visible());
    assert_eq!(h.app.active_split_focus(), Some(TaskFocus::Composer));

    // Interactive bottom sheets (`/model`) dock inside the right column while keeping the left `/sessions` sidebar visible.
    h.type_text("/model");
    h.press(KeyCode::Enter);
    assert!(matches!(h.app.overlay, Overlay::Models(_)));
    assert!(h.app.is_sessions_sidebar_visible());
    let model_split_screen = h.render_text(120, 26);
    assert!(
        model_split_screen.contains("Sessions · 2 sessions")
            && model_split_screen.contains("Models"),
        "expected left Sessions sidebar beside right-column Models sheet:\n{model_split_screen}"
    );
    h.press(KeyCode::Esc);
    assert!(h.app.overlay.is_none());
    assert!(h.app.is_sessions_sidebar_visible());
    assert_eq!(h.app.active_split_focus(), Some(TaskFocus::Composer));

    // Ctrl+B swaps directly from /sessions Composer to /tasks anchored on `root_addr`!
    h.ctrl(KeyCode::Char('b'));
    h.until(|app| {
        app.is_tasks_sidebar_visible()
            && app.tasks_sidebar().is_some_and(|tb| tb.root == root_addr)
            && app.resident.current().is_some_and(|s| s.address() == sub)
    })
    .await;

    // Ctrl+E enters `sub` full-screen; Esc returns to /tasks; Ctrl+R swaps back to /sessions on `root_addr`.
    h.ctrl(KeyCode::Char('e'));
    h.until(|app| {
        app.overlay.is_none()
            && !app.is_sidebar_visible()
            && app.resident.current().is_some_and(|s| s.address() == sub)
    })
    .await;
    assert_eq!(h.app.return_hint_label(), Some("↰ esc tasks"));

    h.press(KeyCode::Esc);
    h.until(|app| {
        app.is_tasks_sidebar_visible()
            && app.tasks_sidebar().is_some_and(|tb| tb.root == root_addr)
            && app.resident.current().is_some_and(|s| s.address() == sub)
    })
    .await;

    // Inside /tasks, Ctrl+R switches globally back to /sessions anchored on `root_addr`,
    // and Esc closes /sessions staying on `root_addr`.
    h.ctrl(KeyCode::Char('r'));
    assert!(h.app.is_sessions_sidebar_visible());
    assert_eq!(
        h.app
            .selected_session()
            .map(crate::app::overlay::session_target),
        Some(root_addr.clone())
    );
    assert_eq!(h.app.active_split_focus(), Some(TaskFocus::List));
    h.press(KeyCode::Esc);
    assert!(!h.app.is_sessions_sidebar_visible());
    assert!(h.app.overlay.is_none());
    assert_eq!(
        h.app.resident.current().map(|s| s.address()),
        Some(root_addr)
    );
    let _ = Panel::Sessions;
    h.finish().await;
}

#[tokio::test]
async fn alt_x_and_stop_interrupt_active_session_while_plain_esc_never_interrupts() {
    use crate::app::{Overlay, Panel};
    use crossterm::event::KeyCode;

    let mut h = Harness::opened().await;
    let active_turn = |app: &App| {
        app.resident
            .current()
            .is_some_and(|s| s.state.data.active_turn_id.is_some())
    };

    // 1. Main view: plain Esc does not interrupt; Alt+X interrupts immediately.
    h.app.composer.set_text("Long task one");
    h.app.on_action(Action::Submit { follow: false });
    let first = h.next_call().await;
    h.until(active_turn).await;
    h.press(KeyCode::Esc);
    h.app.composer.set_text("Preserve this draft");
    let senders = h.app.host.tx.strong_count();
    h.ctrl(KeyCode::Esc);
    assert_eq!(h.app.composer.text(), "Preserve this draft");
    h.key(KeyCode::Esc, KeyModifiers::ALT);
    assert_eq!(h.app.composer.text(), "Preserve this draft");
    h.key(
        KeyCode::Char('x'),
        KeyModifiers::CONTROL | KeyModifiers::ALT,
    );
    assert_eq!(h.app.host.tx.strong_count(), senders);
    assert!(!first.context.cancellation.is_cancelled());
    assert!(h.app.is_busy());
    h.key(KeyCode::Char('X'), KeyModifiers::ALT);
    h.until(|app| !app.is_busy()).await;
    assert!(first.context.cancellation.is_cancelled());
    drop(first);

    // 2. Main view: `/stop` interrupts immediately.
    h.app.composer.set_text("Long task two");
    h.app.on_action(Action::Submit { follow: false });
    let second = h.next_call().await;
    h.until(active_turn).await;
    h.app.composer.set_text("/stop");
    h.press(KeyCode::Enter);
    h.until(|app| !app.is_busy()).await;
    assert!(second.context.cancellation.is_cancelled());
    drop(second);

    // 3. Inside /sessions: plain Esc exits the workspace without interrupting; Alt+X interrupts.
    h.app.composer.set_text("Long task three");
    h.app.on_action(Action::Submit { follow: false });
    let third = h.next_call().await;
    h.until(active_turn).await;
    h.app.open_panel(Panel::Sessions);
    assert!(h.app.is_sessions_sidebar_visible());
    assert_sidebar_ctrl_x_is_inert(&mut h);
    h.press(KeyCode::Esc);
    assert!(!h.app.is_sessions_sidebar_visible());
    assert!(!third.context.cancellation.is_cancelled());

    h.app.open_panel(Panel::Sessions);
    h.key(KeyCode::Char('x'), KeyModifiers::ALT);
    h.until(|app| !app.is_busy()).await;
    assert!(third.context.cancellation.is_cancelled());
    drop(third);
    let state = &mut h.app.resident.current_mut().unwrap().state.data;
    state.status = minicore_host_protocol::SessionStatus::Compacting;
    state.owned_work.compaction = Some(manual_compaction());
    assert_sidebar_ctrl_x_is_inert(&mut h);
    let _ = Overlay::None;
    h.finish().await;
}

#[tokio::test]
async fn nested_inbox_alt_x_narrow_click_and_fresh_rows_on_restore() {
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

    // Inspect B in /sessions, open B's Inbox, then press Alt+X:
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
            target_scope: Some((t, _, _)),
            ..
        } if *t == session_b
    ));

    // Create a third session while nested inside Inbox to verify rows refresh on Esc restore.
    let session_c = h.another_session().await;
    h.app.refresh_catalogs();
    h.until(|app| app.sessions().any(|s| s.id == session_c.session_id))
        .await;

    h.key(KeyCode::Char('x'), KeyModifiers::ALT);
    h.until(|app| app.resident.find(&session_b).is_some_and(|s| !s.is_busy()))
        .await;
    assert!(call_b.context.cancellation.is_cancelled());
    assert!(
        !call_a.context.cancellation.is_cancelled(),
        "Alt+X inside B's Inbox must not cancel session A"
    );
    drop(call_b);

    // Returning from Inbox to /sessions must pick up session_c in rows immediately.
    h.press(KeyCode::Esc);
    assert!(h.app.overlay.is_none());
    assert!(matches!(
        h.app.sessions_sidebar(),
        Some(crate::app::overlay::SessionsSidebar { rows, .. }) if rows.contains(&session_c)
    ));
    h.ctrl(KeyCode::Char('u'));

    // Mouse wheel over the left sidebar scrolls `list_scroll` viewport ONLY without changing selection!
    let _ = h.render_text(120, 12);
    let wide_list = h.app.sessions_sidebar().unwrap().hit.list_area;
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
    assert!(h.app.sessions_sidebar().unwrap().list.free_scroll);

    // On an 80-col narrow terminal, clicking a row once selects without hiding the list,
    // and clicking the same row again after a redraw confirms full-view open.
    let _ = h.render_text(80, 24);
    let list_area = h.app.sessions_sidebar().unwrap().hit.list_area;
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
        h.app.sessions_sidebar(),
        Some(sb) if sb.focus == TaskFocus::List && !sb.detail_open
    ));
    let _ = h.render_text(80, 24);
    assert!(!h.app.sessions_sidebar().unwrap().hit.list_area.is_empty());
    assert!(h.app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: click_x,
        row: click_y,
        modifiers: KeyModifiers::NONE,
    }));
    assert!(!h.app.is_sessions_sidebar_visible());

    call_a.text("A finished cleanly");
    call_a.finish();
    h.finish().await;
}

#[tokio::test]
async fn active_scope_exit_keeps_draft_and_failed_open_restores_sessions() {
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

    // Open /sessions -> Active scope -> select A -> Enter Composer -> type draft for A.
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

    // A leaves Active passively. Its draft and foreground must not move to B.
    call_a.text("A done");
    call_a.finish();
    h.until(|app| app.selected_session().is_none()).await;
    assert_eq!(h.app.resident.current().unwrap().address(), session_a);
    assert_eq!(h.app.active_split_focus(), Some(TaskFocus::List));
    assert_eq!(h.app.composer.text(), "Draft only for A");

    // Only explicit navigation opens B. Returning to All can restore A's draft.
    h.press(KeyCode::Down);
    h.until(|app| app.resident.current().map(|s| s.address()) == Some(session_b.clone()))
        .await;
    assert!(h.app.composer.is_empty(), "B must never inherit A's draft");
    h.key(KeyCode::BackTab, KeyModifiers::SHIFT);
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
    let mut ghost_summary = h.app.catalog.agents[0].sessions[0].clone();
    ghost_summary.id = ghost.session_id.clone();
    ghost_summary.residency = minicore_host_protocol::Residency::Unloaded;
    h.app.catalog.agents[0].sessions.push(ghost_summary);
    h.ctrl(KeyCode::Char('u'));
    if let Some(sb) = h.app.sessions_sidebar_mut() {
        sb.rows.push(ghost.clone());
    }
    h.type_text(ghost.session_id.as_str());
    h.until(|app| {
        matches!(
            app.sessions_sidebar(),
            Some(sb) if sb.list.filter == ghost.session_id.as_str()
        ) && app
            .feedback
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
    assert!(h.app.is_sessions_sidebar_visible());
    assert!(h.app.overlay.is_none());

    // Focus /sessions Composer -> Ctrl+R closes /sessions cleanly!
    h.press(KeyCode::Enter);
    assert_eq!(h.app.active_split_focus(), Some(TaskFocus::Composer));
    h.ctrl(KeyCode::Char('r'));
    assert!(!h.app.is_sessions_sidebar_visible());
    assert!(h.app.overlay.is_none());

    let parent_target = h.native.target.clone();

    // 2. From /help, Ctrl+B opens /tasks; focusing /tasks Composer keeps 4-row editor height,
    //    reuses /usage, /diff, and @ file picker directly, and Ctrl+R <-> Ctrl+B swap seamlessly!
    h.app.open_panel(Panel::Help);
    assert!(matches!(h.app.overlay, Overlay::Help(_)));
    h.ctrl(KeyCode::Char('b'));
    assert!(h.app.is_tasks_sidebar_visible());
    h.until(|app| !app.tasks_fallback_active()).await;
    let tasks_unfocused = h.render_text(120, 26);
    assert_eq!(
        h.app.hits.composer_area.height, 4,
        "unfocused /tasks composer must keep standard 4-row height"
    );
    assert!(
        !tasks_unfocused.contains("↳ "),
        "redundant ↳ member label must not appear above /tasks composer:\n{tasks_unfocused}"
    );
    h.press(KeyCode::Enter);
    assert_eq!(h.app.active_split_focus(), Some(TaskFocus::Composer));

    // Inside /tasks Composer, `/usage`, `/diff`, and `@` file picker all reuse the Ctrl+E engine!
    h.type_text("/usage");
    h.press(KeyCode::Enter);
    assert!(matches!(h.app.overlay, Overlay::Usage(_)));
    h.press(KeyCode::Esc);
    assert!(h.app.is_tasks_sidebar_visible());
    assert_eq!(h.app.active_split_focus(), Some(TaskFocus::Composer));

    h.type_text("/diff");
    h.press(KeyCode::Enter);
    assert!(matches!(h.app.overlay, Overlay::Diff(_)));
    h.press(KeyCode::Esc);
    assert!(h.app.is_tasks_sidebar_visible());
    assert_eq!(h.app.active_split_focus(), Some(TaskFocus::Composer));

    h.press(KeyCode::Char('@'));
    assert!(matches!(h.app.overlay, Overlay::Files(_)));
    h.press(KeyCode::Esc);
    assert!(h.app.overlay.is_none());
    assert!(h.app.is_tasks_sidebar_visible());
    assert_eq!(h.app.active_split_focus(), Some(TaskFocus::Composer));
    h.ctrl(KeyCode::Char('u'));

    // Inside /tasks Composer, Ctrl+R swaps directly to /sessions on `parent_target`,
    // Ctrl+B swaps right back to /tasks, and pressing Ctrl+B once more toggles /tasks closed
    // returning foreground to `parent_target`!
    h.ctrl(KeyCode::Char('r'));
    assert!(h.app.is_sessions_sidebar_visible());
    assert_eq!(h.app.resident.current().unwrap().address(), parent_target);
    assert_eq!(
        h.app
            .selected_session()
            .map(crate::app::overlay::session_target),
        Some(parent_target.clone())
    );
    h.ctrl(KeyCode::Char('b'));
    assert!(h.app.is_tasks_sidebar_visible());
    h.ctrl(KeyCode::Char('b'));
    assert!(!h.app.is_sidebar_visible());
    assert!(h.app.overlay.is_none());
    assert_eq!(h.app.resident.current().unwrap().address(), parent_target);

    h.finish().await;
}

#[tokio::test]
async fn reused_child_history_reload_keeps_original_task_boundary() {
    let mut h = Harness::from_native(NativeHost::with_agent_tool().await).await;
    let target = h.native.target.clone();
    h.app
        .composer
        .set_text("Run two separate tasks on the same member");
    h.app.on_action(Action::Submit { follow: false });
    let root = h.next_call().await;
    let (parent, first, child) = launch(&mut h, root, "first-task", "first task").await;
    let client = h.native.client.session(child.session_id);
    client
        .send(
            minicore_host_protocol::BindingExpectation::Current {},
            minicore_host_protocol::MessageInput {
                message_id: MessageId::new().unwrap(),
                mode: minicore_host_protocol::MessageMode::FollowUp,
                text: "Follow up within the first task".into(),
                in_reply_to: None,
            },
            tasks::options(),
        )
        .await
        .unwrap();
    first.text("first task initial answer");
    first.finish();
    let followup = h.next_call().await;
    followup.text("first task answer");
    followup.finish();
    h.until(|app| {
        card(app, "first-task").is_some_and(|card| {
            card.outcome() == Some(TurnOutcome::Completed)
                && card
                    .state
                    .as_ref()
                    .is_some_and(|s| s.data.delegation.is_none() && s.data.active_turn_id.is_none())
        }) && !app.agent_cards.is_reading()
    })
    .await;
    let (parent, second) = relaunch(
        &mut h,
        parent,
        "second-task",
        "first-task",
        "unrelated second task",
    )
    .await;
    second.text("second task answer");
    second.finish();
    h.until(|app| {
        card(app, "second-task").is_some_and(|card| card.outcome() == Some(TurnOutcome::Completed))
            && !app.agent_cards.is_reading()
    })
    .await;
    assert_eq!(answer(&h.app, "first-task"), "first task answer");
    parent.text("Both tasks complete");
    parent.finish();
    settle(&mut h).await;
    h.until(|app| !app.agent_cards.is_reading()).await;

    // Normal eviction retires the root's readers before stale replies can arrive.
    let other = h.another_session().await;
    h.open(&other).await;
    h.app.evict_idle_sessions(&[&other], 1);
    assert!(h.app.resident.find(&target).is_none());
    assert!(h.app.agent_cards.observers.is_empty());
    h.open(&target).await;
    h.until(|app| card(app, "first-task").is_some() && !app.agent_cards.is_reading())
        .await;
    assert_eq!(
        answer(&h.app, "first-task"),
        "first task answer",
        "reloading task A's historical card must not read later task B's answer"
    );
    assert_eq!(answer(&h.app, "second-task"), "second task answer");
    let association = &card(&h.app, "first-task").unwrap().association;
    let missing = crate::app::agent_cards::preview_history(
        &client,
        &association.task_message_id,
        &minicore_host_protocol::TurnId::new().unwrap(),
    )
    .await
    .unwrap();
    assert!(
        missing.items.is_empty(),
        "a missing endpoint must not use the latest task"
    );
    h.finish().await;
}

#[tokio::test]
async fn retired_card_baseline_cannot_restore_a_task_from_the_previous_branch() {
    let mut h = Harness::from_native(NativeHost::with_agent_tool().await).await;
    let target = h.native.target.clone();
    h.app
        .composer
        .set_text("Start a task before changing history");
    h.app.on_action(Action::Submit { follow: false });
    let root = h.next_call().await;
    let (parent, child, child_target) = launch(&mut h, root, "old-task", "Old branch work").await;
    h.until(|app| card(app, "old-task").is_some()).await;
    let key = card(&h.app, "old-task").unwrap().key.clone();
    let subscription = tasks::subscribe_session(&h.native.client, child_target)
        .await
        .unwrap();
    let delayed_baseline = subscription.result().clone();
    drop(subscription);
    child.text("Old task completed");
    child.finish();
    h.until(|app| {
        card(app, "old-task").is_some_and(|card| {
            card.association.terminal_turn_id.is_some()
                && card
                    .state
                    .as_ref()
                    .is_some_and(|state| state.data.delegation.is_none())
        })
    })
    .await;
    parent.text("Parent completed");
    parent.finish();
    settle(&mut h).await;

    let epoch = h.app.resident.current().unwrap().epoch;
    h.native
        .client
        .session(target.session_id)
        .tree_select(
            minicore_host_protocol::SessionTreeSelectRequest {
                binding: minicore_host_protocol::BindingExpectation::Current {},
                reset_remote: false,
                turn_id: None,
                edit_prompt: false,
            },
            tasks::options(),
        )
        .await
        .unwrap();
    h.app.refresh_history(epoch);
    h.until(|app| {
        app.resident
            .current()
            .is_some_and(|s| s.epoch != epoch && s.history_upper_bound == 0)
    })
    .await;
    assert!(h.app.agent_cards.observers.is_empty());
    h.app.on_msg(Msg::AgentCardRead(
        key,
        Box::new(Read::Baseline(epoch, Ok(delayed_baseline))),
    ));
    assert!(h.app.agent_cards.observers.is_empty());
    h.finish().await;
}
