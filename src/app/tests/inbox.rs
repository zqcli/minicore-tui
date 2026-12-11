use crossterm::event::{KeyCode, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use minicore_host_protocol::{MessageMode, SessionRef};
use serde_json::json;

use super::harness::Harness;
use crate::app::inbox::InboxTab;
use crate::app::{Action, Overlay, Panel};
use crate::testing::{ModelCall, NativeHost, real_bounded};
use crate::transcript::Block;

async fn launch_member(
    h: &mut Harness,
    parent: ModelCall,
    id: &str,
    member: &str,
    text: &str,
) -> (ModelCall, ModelCall, SessionRef) {
    let parent_loop = parent.context.loop_id;
    parent.tool(
        id,
        json!({
            "action": "create",
            "member": member,
            "text": text
        }),
    );
    let first = h.next_call().await;
    let second = h.next_call().await;
    let (parent, child) = if first.context.loop_id == parent_loop {
        (first, second)
    } else {
        (second, first)
    };
    let receipt = parent.tool_result().unwrap();
    let child_ref = SessionRef {
        agent_id: serde_json::from_value(receipt["agent_id"].clone()).unwrap(),
        session_id: serde_json::from_value(receipt["session_id"].clone()).unwrap(),
    };
    (parent, child, child_ref)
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
}

#[tokio::test]
async fn inbox_child_navigation_suspends_and_restores_the_sessions_sidebar() {
    let mut h = Harness::from_native(NativeHost::with_agent_tool().await).await;
    let parent_target = h.native.target.clone();
    h.app
        .composer
        .set_text("Delegate work while the parent continues");
    h.app.on_action(Action::Submit { follow: false });
    let root = h.next_call().await;
    let (parent, child, child_target) =
        launch_member(&mut h, root, "inbox-child", "worker", "Work independently").await;
    h.app.open_sessions_sidebar();
    let filter = parent_target.session_id.to_string();
    h.app.sessions_sidebar_mut().unwrap().list.filter = filter.clone();
    h.app.jump_to_inbox_target(child_target.clone());
    h.until(|app| {
        app.resident
            .current()
            .is_some_and(|s| s.address() == child_target && s.live.is_some())
    })
    .await;
    assert!(h.app.sidebar.is_none());
    assert!(!h.render_text(110, 24).contains("Conversation unavailable"));
    assert_eq!(h.app.return_target(), Some(&parent_target));

    h.ctrl(KeyCode::Esc);
    h.until(|app| !app.resident.current().unwrap().is_busy())
        .await;
    assert!(child.context.cancellation.is_cancelled());
    assert!(!parent.context.cancellation.is_cancelled());
    drop(child);

    h.press(KeyCode::Esc);
    assert_eq!(h.app.resident.current().unwrap().address(), parent_target);
    assert_eq!(h.app.sessions_sidebar().unwrap().list.filter, filter);
    assert_eq!(
        h.app.sessions_sidebar().unwrap().selected_target.as_ref(),
        Some(&parent_target)
    );
    parent.text("Parent work completed");
    parent.finish();
    settle(&mut h).await;
    h.finish().await;
}

#[tokio::test]
async fn tasks_shows_agent_and_role_and_supports_structured_and_multiword_filters() {
    let mut h = Harness::from_native(NativeHost::with_agent_tool().await).await;
    let agent_name = h.app.catalog.agents[0].name.clone();
    let role_name = h.app.catalog.agents[0].role.clone();
    assert!(!role_name.is_empty(), "host must expose AgentSummary.role");

    h.app.composer.set_text("Launch a named worker");
    h.app.on_action(Action::Submit { follow: false });
    let root = h.next_call().await;
    let (parent, child_call, child_ref) =
        launch_member(&mut h, root, "launch-1", "researcher", "Audit auth routes").await;
    h.app.refresh_catalogs();
    h.until(|app| app.sessions().any(|s| s.id == child_ref.session_id))
        .await;

    h.app.open_panel(Panel::Delegations);
    h.until(|app| app.resident.find(&child_ref).is_some()).await;
    let wide = h.render_text(120, 24);
    assert!(
        wide.contains(&format!("{agent_name} ({role_name})")),
        "expected Agent (Role) in compact detail header:\n{wide}"
    );

    // Structured prefix filters: agent:, role:, status:, plus multi-word AND.
    for (query, expect_match) in [
        (format!("agent:{agent_name} role:{role_name}"), true),
        (format!("r:{role_name} status:running researcher"), true),
        ("role:nonexistent-role".to_owned(), false),
        ("status:failed".to_owned(), false),
    ] {
        h.type_text(&query);
        let screen = h.render_text(120, 24);
        if expect_match {
            assert!(
                screen.contains("showing 1/1"),
                "query {query:?} should match:\n{screen}"
            );
        } else {
            assert!(
                screen.contains("showing 0/1"),
                "query {query:?} should not match:\n{screen}"
            );
        }
        h.key(KeyCode::Char('u'), KeyModifiers::CONTROL);
    }

    child_call.text("Audit complete");
    child_call.finish();
    parent.text("All done");
    parent.finish();
    settle(&mut h).await;
    h.finish().await;
}

#[tokio::test]
async fn agent_send_stays_visible_with_structured_card_and_receiver_uses_neutral_agent_message() {
    let mut h = Harness::from_native(NativeHost::with_agent_tool().await).await;
    h.app.composer.set_text("Coordinate worker");
    h.app.on_action(Action::Submit { follow: false });
    let root = h.next_call().await;
    let (parent, child_call, child_ref) =
        launch_member(&mut h, root, "launch-2", "coder", "Initial task").await;

    // Parent sends a steer message to the running child.
    parent.tool(
        "send-1",
        json!({
            "action": "send",
            "member": "coder",
            "mode": "steer",
            "text": "Please also check TLS ALPN"
        }),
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
            .any(|call| call.key.tool_call_id().as_str() == "send-1" && call.has_result())
    })
    .await;

    // Sender transcript keeps `agent send` visible (NOT absorbed) and expands to a structured card.
    let send_index = h
        .app
        .resident
        .current()
        .unwrap()
        .transcript
        .blocks()
        .iter()
        .position(|block| matches!(block, Block::Tool(call) if call.key.tool_call_id().as_str() == "send-1"))
        .unwrap();
    assert!(
        !h.app
            .resident
            .current()
            .unwrap()
            .transcript
            .absorbed(send_index),
        "agent send must stay visible as a tool row"
    );
    h.app.view.tools_expanded = true;
    h.app.view.groups_expanded = true;
    let expanded_sender = h.render_text(100, 30);
    assert!(
        expanded_sender.contains("→ To "),
        "expected outgoing communication summary in sender transcript:\n{expanded_sender}"
    );
    assert!(
        expanded_sender.contains("Please also check TLS ALPN"),
        "expected send body in structured card:\n{expanded_sender}"
    );
    assert!(
        expanded_sender.contains("accepted"),
        "expected structured send card instead of raw JSON:\n{expanded_sender}"
    );

    // Let child consume the steer and finish.
    child_call.tool(
        "inspect-self",
        json!({"action": "inspect", "target": "self"}),
    );
    let child_after_steer = h.next_call().await;
    child_after_steer.text("Checked TLS ALPN");
    child_after_steer.finish();

    parent.text("Parent finished");
    parent.finish();
    settle(&mut h).await;

    // Open child session and verify incoming agent messages use Block::AgentMessage, not Block::User.
    h.open(&child_ref).await;
    let child_session = h.app.resident.current().unwrap();
    let agent_msgs: Vec<_> = child_session
        .transcript
        .blocks()
        .iter()
        .filter_map(|block| match block {
            Block::AgentMessage { text, mode, .. } => Some((text.as_str(), *mode)),
            _ => None,
        })
        .collect();
    assert!(
        agent_msgs
            .iter()
            .any(|(text, _)| text.contains("Initial task")),
        "expected Initial task as Block::AgentMessage, got: {agent_msgs:?}"
    );
    assert!(
        agent_msgs
            .iter()
            .any(|(text, mode)| text.contains("Please also check TLS ALPN")
                && *mode == Some(MessageMode::Steer)),
        "expected steered AgentMessage, got: {agent_msgs:?}"
    );
    assert!(
        !child_session
            .transcript
            .blocks()
            .iter()
            .any(|block| matches!(block, Block::User { text, .. } if text.contains("Please also check TLS ALPN"))),
        "agent message must never render as Block::User"
    );

    let rendered_child = h.render_text(100, 24);
    assert!(
        rendered_child.contains("Please also check TLS ALPN"),
        "{rendered_child}"
    );
    assert!(
        rendered_child.contains("│"),
        "expected neutral thin rail │ on receiver AgentMessage:\n{rendered_child}"
    );
    h.finish().await;
}

#[tokio::test]
async fn dual_channel_inbox_isolates_editor_bar_and_routes_every_entry_point() {
    let mut h = Harness::from_native(NativeHost::with_agent_tool().await).await;
    h.app.composer.set_text("Start coordinator");
    h.app.on_action(Action::Submit { follow: false });
    let root = h.next_call().await;
    let (parent, child_call, child_ref) = launch_member(
        &mut h,
        root,
        "launch-3",
        "worker",
        "Hold while messages queue",
    )
    .await;

    // Queue 2 agent steers + 1 agent follow-up onto the busy child.
    parent.tool(
        "s1",
        json!({"action": "send", "member": "worker", "mode": "steer", "text": "Agent steer one"}),
    );
    let parent = h.next_call().await;
    parent.tool(
        "s2",
        json!({"action": "send", "member": "worker", "mode": "steer", "text": "Agent steer two"}),
    );
    let parent = h.next_call().await;
    parent.tool(
        "f1",
        json!({"action": "send", "member": "worker", "mode": "follow_up", "text": "Agent follow-up one"}),
    );
    let parent = h.next_call().await;

    // Queue 2 user messages onto the busy parent.
    h.app.composer.set_text("User steer first");
    h.app.on_action(Action::Submit { follow: false });
    h.app.composer.set_text("User follow-up second");
    h.app.on_action(Action::Submit { follow: true });

    h.until(|app| {
        let user_ok = app
            .resident
            .current()
            .and_then(|s| s.queue.as_ref())
            .is_some_and(|q| q.next_step.len() == 1 && q.next_turn.len() == 1);
        let tasks = crate::app::overlay::task_items(app);
        let agent_ok = crate::app::inbox::agent_inbox_counts(app, &tasks) == (2, 1);
        user_ok && agent_ok
    })
    .await;

    // Editor top 1-line bar shows ONLY the latest User message + (+1 more · click),
    // while the activity bar right side shows the Agent inbox badge `2⇥ 1↳ · /inbox`.
    let screen = h.render_text(100, 24);
    let user_rect = h.app.hits.user_queue_hit;
    assert!(
        !user_rect.is_empty(),
        "user_queue_hit rect must be recorded"
    );
    let user_bar_row = screen
        .lines()
        .nth(usize::from(user_rect.y))
        .unwrap_or_default();
    assert!(
        user_bar_row.contains("User follow-up second (+1 more · click)"),
        "expected 1-line latest user queue bar:\n{screen}"
    );
    assert!(
        !user_bar_row.contains("Agent steer"),
        "agent inbox messages must NOT leak into the editor user bar:\n{user_bar_row}"
    );
    assert!(
        screen.contains("2⇥ 1↳ · /inbox"),
        "expected Agent inbox badge on status bar:\n{screen}"
    );
    assert!(screen.contains("1 running · ctrl+b"), "{screen}");

    // Clicking the editor top 1-line bar opens Inbox on `User` tab.
    h.app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: user_rect.x + 2,
        row: user_rect.y,
        modifiers: KeyModifiers::NONE,
    });
    assert!(matches!(
        h.app.overlay,
        Overlay::Inbox {
            tab: InboxTab::User,
            ..
        }
    ));
    h.press(KeyCode::Esc);
    assert!(h.app.overlay.is_none());

    // Clicking the status bar Agent badge opens Inbox on `Agent` tab.
    let badge_rect = h.app.hits.inbox_badge_hit;
    assert!(
        !badge_rect.is_empty(),
        "inbox_badge_hit rect must be recorded"
    );
    h.app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: badge_rect.x,
        row: badge_rect.y,
        modifiers: KeyModifiers::NONE,
    });
    assert!(matches!(
        h.app.overlay,
        Overlay::Inbox {
            tab: InboxTab::Agent,
            ..
        }
    ));
    h.until(|app| app.dock.inbox_queues.contains_key(&child_ref))
        .await;
    let agent_sheet = h.render_text(100, 24);
    assert!(agent_sheet.contains("Agent steer one"), "{agent_sheet}");
    assert!(agent_sheet.contains("Agent steer two"), "{agent_sheet}");
    assert!(agent_sheet.contains("Agent follow-up one"), "{agent_sheet}");
    assert!(
        !agent_sheet.contains("User steer first"),
        "Agent tab must not show User items:\n{agent_sheet}"
    );
    h.press(KeyCode::Esc);

    // `/inbox` defaults to `All` tab; `/inbox user` opens `User`; `/inbox agent` opens `Agent`.
    h.app.composer.set_text("/inbox");
    h.press(KeyCode::Enter);
    assert!(matches!(
        h.app.overlay,
        Overlay::Inbox {
            tab: InboxTab::All,
            ..
        }
    ));
    h.press(KeyCode::Esc);

    // From Ctrl+B Tasks, Detail shows inline `⚠ 2⇥ 1↳ ... · ctrl+i`,
    // and pressing Ctrl+I opens Inbox scoped to Target, with Esc returning to Tasks!
    h.app.open_panel(Panel::Delegations);
    h.until(|app| app.resident.find(&child_ref).is_some()).await;
    let tasks_screen = h.render_text(120, 24);
    assert!(
        tasks_screen.contains("⚠ 2⇥ 1↳") && tasks_screen.contains("ctrl+i"),
        "expected inline Inbox badge in Tasks detail:\n{tasks_screen}"
    );
    h.key(KeyCode::Char('i'), KeyModifiers::CONTROL);
    assert!(matches!(
        &h.app.overlay,
        Overlay::Inbox {
            tab: InboxTab::Target { session, .. },
            ..
        } if session == &child_ref
    ));
    assert!(h.app.is_tasks_sidebar_visible());
    h.press(KeyCode::Esc);
    assert!(
        h.app.overlay.is_none() && h.app.is_tasks_sidebar_visible(),
        "Esc from Tasks-opened Inbox must return to Tasks"
    );
    h.press(KeyCode::Esc);

    // Clean up all turns.
    child_call.text("done step 1");
    child_call.finish();
    let child_followup = h.next_call().await;
    child_followup.text("done follow-up");
    child_followup.finish();
    parent.text("parent done");
    parent.finish();
    settle(&mut h).await;
    h.finish().await;
}

#[tokio::test]
async fn inbox_rejects_agent_edits_without_removing_or_resending_messages() {
    let mut h = Harness::from_native(NativeHost::with_agent_tool().await).await;
    h.app.composer.set_text("Coordinate worker");
    h.app.on_action(Action::Submit { follow: false });
    let root = h.next_call().await;
    let (mut parent, child_call, child_ref) =
        launch_member(&mut h, root, "launch-edit", "worker", "Keep working").await;

    for (id, mode) in [("steer-edit", "steer"), ("follow-edit", "follow_up")] {
        parent.tool(
            id,
            json!({"action": "send", "member": "worker", "mode": mode, "text": id}),
        );
        parent = h.next_call().await;
        assert_eq!(
            parent.tool_result().unwrap()["result"]["delivery"],
            "accepted"
        );
    }

    h.until(|app| {
        let tasks = crate::app::overlay::task_items(app);
        crate::app::inbox::agent_inbox_counts(app, &tasks) == (1, 1)
    })
    .await;
    h.app.composer.set_text("Keep my draft");
    h.app.open_inbox(InboxTab::Agent, None);
    h.until(|app| {
        app.dock.inbox_queues.get(&child_ref).is_some_and(|queue| {
            queue.agent_next_step.len() == 1 && queue.agent_next_turn.len() == 1
        })
    })
    .await;
    let client = h.native.client.session(child_ref.clone());
    let before = client.inputs(crate::app::tasks::options()).await.unwrap();
    for _ in 0..2 {
        h.app.feedback.notices.clear();
        h.press(KeyCode::Char('e'));
        assert_eq!(
            h.notices(),
            ["Agent messages cannot be edited; use c to copy"]
        );
        assert!(h.app.dock.inbox_edit.is_none());
        assert!(matches!(h.app.overlay, Overlay::Inbox { .. }));
        assert_eq!(h.app.composer.text(), "Keep my draft");

        let after = client.inputs(crate::app::tasks::options()).await.unwrap();
        assert_eq!(after, before);
        assert!(after.next_step.is_empty() && after.next_turn.is_empty());
        h.press(KeyCode::Down);
    }

    child_call.text("First pass complete");
    child_call.finish();
    let child_steer = h.next_call().await;
    child_steer.text("Steer complete");
    child_steer.finish();
    let child_followup = h.next_call().await;
    child_followup.text("Follow-up complete");
    child_followup.finish();
    parent.text("Done");
    parent.finish();
    settle(&mut h).await;
    h.finish().await;
}

#[tokio::test]
async fn inbox_sheet_edits_via_composer_without_auto_resend_and_removes_with_confirm() {
    let mut h = Harness::opened().await;
    // Pause session so user messages stay safely queued on Host.
    h.app.composer.set_text("/pause");
    h.press(KeyCode::Enter);
    h.until(|app| app.resident.current().is_some_and(|s| s.paused()))
        .await;

    h.app.composer.set_text("First queued item");
    h.app.on_action(Action::Submit { follow: false });
    h.app.composer.set_text("Second queued item");
    h.app.on_action(Action::Submit { follow: true });
    h.until(|app| {
        app.resident
            .current()
            .and_then(|s| s.queue.as_ref())
            .is_some_and(|q| q.next_step.len() == 1 && q.next_turn.len() == 1)
    })
    .await;

    // Open `/inbox user` and press `e` to edit the first item.
    h.app.composer.set_text("/inbox user");
    h.press(KeyCode::Enter);
    assert!(matches!(
        h.app.overlay,
        Overlay::Inbox {
            tab: InboxTab::User,
            ..
        }
    ));
    h.press(KeyCode::Char('e'));
    h.until(|app| app.dock.inbox_edit.is_some()).await;
    assert!(h.app.overlay.is_none());
    assert_eq!(h.app.composer.text(), "First queued item");
    let edit_screen = h.render_text(100, 20);
    assert!(
        edit_screen.contains("Editing queued steer"),
        "expected 1-line edit banner above composer:\n{edit_screen}"
    );
    assert!(
        edit_screen.contains("Second queued item · click / alt+↑ edit"),
        "removed item must disappear immediately from the user queue bar:\n{edit_screen}"
    );

    // Pressing Esc cancels edit mode WITHOUT silently re-sending, keeping text in composer!
    h.press(KeyCode::Esc);
    assert!(h.app.dock.inbox_edit.is_none());
    assert_eq!(h.app.composer.text(), "First queued item");
    assert_eq!(
        h.app
            .resident
            .current()
            .unwrap()
            .queue
            .as_ref()
            .unwrap()
            .next_step
            .len(),
        0,
        "Esc must never auto-resend a removed message"
    );

    // Clear composer, open `/inbox user`, remove the remaining item with `d` + `y`.
    h.app.composer.clear();
    h.app.composer.set_text("/inbox user");
    h.press(KeyCode::Enter);
    h.press(KeyCode::Char('d'));
    let confirm_screen = h.render_text(100, 20);
    assert!(
        confirm_screen.contains("Remove queued message from Host?"),
        "expected y/n removal confirmation:\n{confirm_screen}"
    );
    h.press(KeyCode::Char('y'));
    h.until(|app| {
        app.resident
            .current()
            .and_then(|s| s.queue.as_ref())
            .is_some_and(|q| q.next_step.is_empty() && q.next_turn.is_empty())
    })
    .await;

    h.finish().await;
}
