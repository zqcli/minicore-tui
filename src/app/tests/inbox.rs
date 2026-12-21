use crossterm::event::{KeyCode, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use minicore_host::SessionClient;
use minicore_host_protocol::{
    CallError, FaultKind, MessageAccepted, MessageId, MessageInput, MessageMode, SessionRef,
};
use serde_json::json;

use super::harness::Harness;
use crate::app::inbox::{self, InboxTab};
use crate::app::unconfirmed::{MAX_BYTES, MAX_OPERATIONS, ReviewMode, Status};
use crate::app::{Action, Msg, Overlay, Panel, PendingCreation, SessionOp, composer::Entry, tasks};
use crate::testing::{ModelCall, NativeHost, real_bounded};
use crate::transcript::Block;

pub(in crate::app) async fn launch_member(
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

pub(in crate::app) async fn settle(h: &mut Harness) {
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

    h.key(KeyCode::Char('x'), KeyModifiers::ALT);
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

const OLD_DRAFT: &str = "Keep the original composer draft";
const EDITED_BODY: &str = "  edited queue input\nwith the exact body\n";

async fn queue_follow_up(client: &SessionClient, text: &str) -> MessageId {
    client
        .send(
            minicore_host_protocol::BindingExpectation::Current {},
            MessageInput {
                message_id: MessageId::new().unwrap(),
                mode: MessageMode::FollowUp,
                text: text.into(),
                in_reply_to: None,
            },
            tasks::options(),
        )
        .await
        .unwrap()
        .message_id
}

async fn edit_nonresident_input(h: &mut Harness) -> SessionRef {
    let target = h.another_session().await;
    h.app.refresh_catalogs();
    h.until(|app| app.session_summary(&target).is_some()).await;
    edit_queued_input(h, target).await
}

pub(super) async fn edit_queued_input(h: &mut Harness, target: SessionRef) -> SessionRef {
    let client = h.native.client.session(&target.session_id);
    client
        .pause(
            minicore_host_protocol::BindingExpectation::Current {},
            tasks::operation_id().unwrap(),
            tasks::options(),
        )
        .await
        .unwrap();
    queue_follow_up(&client, "Original queued input").await;
    h.app.composer.set_text(OLD_DRAFT);
    h.app.open_inbox(
        InboxTab::Target {
            session: target.clone(),
            label: "Unopened target".into(),
        },
        None,
    );
    h.until(|app| {
        app.dock
            .inbox_queues
            .get(&target)
            .is_some_and(|queue| queue.list.next_turn.len() == 1)
    })
    .await;
    let queued_revision = h.app.dock.inbox_queues[&target].list.controller_revision;
    h.press(KeyCode::Char('e'));
    h.until(|app| app.dock.inbox_edit.is_some()).await;
    assert_eq!(h.app.composer.text(), "Original queued input");
    assert!(h.app.resident.find(&target).is_none());
    let removed = client.inputs(tasks::options()).await.unwrap();
    assert!(removed.next_turn.is_empty());
    h.until(|app| app.dock.inbox_queues[&target].list.controller_revision > queued_revision)
        .await;
    h.app.composer.set_text(EDITED_BODY);
    target
}

async fn local_push(h: &mut Harness, id: u64) -> Result<MessageAccepted, CallError> {
    real_bounded(async {
        loop {
            match h.messages.recv().await.unwrap() {
                Msg::LocalPushed(done, result) if done == id => break result,
                message => {
                    h.app.on_msg(message);
                }
            }
        }
    })
    .await
}

async fn finish_after_removing_paused_inputs(
    h: Harness,
    client: &SessionClient,
    message_ids: impl IntoIterator<Item = MessageId>,
) {
    // Graceful shutdown drains accepted input, but the fixture keeps this Session paused.
    for message_id in message_ids {
        client
            .remove_input(
                minicore_host_protocol::BindingExpectation::Current {},
                tasks::operation_id().unwrap(),
                message_id,
                None,
                tasks::options(),
            )
            .await
            .expect("remove verified follow-up before graceful shutdown");
    }
    let queue = client.inputs(tasks::options()).await.unwrap();
    assert!(queue.next_step.is_empty() && queue.next_turn.is_empty());
    h.finish().await;
}

async fn open_paused_user_inbox(h: &mut Harness, messages: &[&str]) -> Vec<MessageId> {
    let target = h.native.target.clone();
    let client = h.native.client.session(&target.session_id);
    client
        .pause(
            minicore_host_protocol::BindingExpectation::Current {},
            tasks::operation_id().unwrap(),
            tasks::options(),
        )
        .await
        .unwrap();
    let mut ids = Vec::with_capacity(messages.len());
    for text in messages {
        ids.push(queue_follow_up(&client, text).await);
    }
    h.app.composer.set_text(OLD_DRAFT);
    h.app.open_inbox(InboxTab::User, None);
    h.until(|app| {
        app.resident
            .find(&target)
            .and_then(|session| session.queue.as_ref())
            .is_some_and(|queue| queue.next_turn.len() == messages.len())
    })
    .await;
    ids
}

fn assert_no_inbox_confirmation(h: &Harness) {
    assert!(matches!(
        h.app.overlay,
        Overlay::Inbox {
            confirm_delete: None,
            ..
        }
    ));
}

#[tokio::test(start_paused = true)]
async fn card_availability_changes_cannot_revive_an_all_inbox_delete_confirmation() {
    use crate::app::agent_cards::Read;
    use minicore_host_protocol::{
        BindingExpectation, DelegationAssociation, Fault, Timestamp, ToolCallRef, TurnId,
    };

    let mut h = Harness::opened().await;
    let epoch = h.app.resident.current().unwrap().epoch;
    for label in ["one", "two", "three"] {
        let child = h.another_session().await;
        let client = h.native.client.session(&child.session_id);
        client
            .pause(
                BindingExpectation::Current {},
                tasks::operation_id().unwrap(),
                tasks::options(),
            )
            .await
            .unwrap();
        queue_follow_up(&client, label).await;
        h.app.register_delegation(&DelegationAssociation {
            root: None,
            parent: h.native.target.clone(),
            child,
            name: Some(label.into()),
            origin: ToolCallRef {
                turn_id: TurnId::new().unwrap(),
                tool_call_id: label.parse().unwrap(),
            },
            task_message_id: MessageId::new().unwrap(),
            outcome: None,
            terminal_turn_id: None,
        });
    }
    h.app.open_inbox(InboxTab::All, None);
    h.until(|app| inbox::collect_items(app, None).len() == 3)
        .await;
    // Give the three rows a strict order even if Host timestamps tie.
    for (i, queue) in h.app.dock.inbox_queues.values_mut().enumerate() {
        queue.list.next_turn[0].received_at =
            Some(Timestamp::from_unix_milliseconds(i as i64).unwrap());
    }
    let rows = inbox::collect_items(&h.app, None);
    let [a, b, c] = [rows[0].key(), rows[1].key(), rows[2].key()];
    h.press(KeyCode::Down);
    h.press(KeyCode::Char('d'));
    assert!(
        matches!(&h.app.overlay, Overlay::Inbox { confirm_delete: Some(key), .. } if key == &b)
    );

    let unavailable = |h: &mut Harness, row: &inbox::InboxEntryKey| {
        let mut keys = h.app.agent_cards.observers.keys();
        let key = keys.find(|key| key.child == row.target).unwrap().clone();
        let observer_id = h.app.agent_cards.observers.get(&key).unwrap().id;
        let error = CallError::Business(Fault::new(FaultKind::AgentSessionNotFound, "gone"));
        h.app.on_msg(Msg::AgentCardRead(
            key,
            Box::new(Read::Baseline {
                observer_id,
                epoch,
                generation: 0,
                result: Err(error),
            }),
        ));
    };
    unavailable(&mut h, &a);
    assert_eq!(h.app.selected_inbox_item().unwrap().key(), c);
    assert_no_inbox_confirmation(&h);
    unavailable(&mut h, &c);
    assert_eq!(h.app.selected_inbox_item().unwrap().key(), b);
    assert_no_inbox_confirmation(&h);
    h.press(KeyCode::Char('y'));

    // All three inputs, including the original selection, must still be on Host.
    for row in [a, c, b] {
        let client = h.native.client.session(&row.target.session_id);
        client
            .remove_input(
                BindingExpectation::Current {},
                tasks::operation_id().unwrap(),
                row.message_id,
                None,
                tasks::options(),
            )
            .await
            .unwrap();
    }
    h.finish().await;
}

#[tokio::test(start_paused = true)]
async fn inbox_removal_with_a_revision_gap_waits_for_the_authoritative_queue() {
    let mut h = Harness::opened().await;
    let ids = open_paused_user_inbox(&mut h, &["old A"]).await;
    let owner = h.app.resident.current().unwrap().target();
    let epoch = owner.epoch.unwrap();
    let binding = owner.binding_revision;
    let target = owner.session.clone();
    let client = h.native.client.session(&target.session_id);
    let original = h.app.inbox_queue(&target).unwrap().clone();
    h.press(KeyCode::Char('d'));
    assert!(h.render_text(110, 24).contains("Remove queued message"));

    // Hold the subscription messages. Deliver the removal receipt before a
    // read which saw both inputs, then deliver state before the fresh list.
    let second = queue_follow_up(&client, "new B").await;
    let intermediate = client.inputs(tasks::options()).await.unwrap();
    h.app.refresh_inputs(epoch);
    let receipt = client
        .remove_input(
            owner.binding(),
            tasks::operation_id().unwrap(),
            ids[0].clone(),
            None,
            tasks::options(),
        )
        .await
        .unwrap();
    let revision = receipt.result.controller_revision;
    assert_eq!(
        intermediate.controller_revision,
        original.controller_revision + 1
    );
    assert_eq!(revision, original.controller_revision + 2);
    let latest = client.state(tasks::options()).await.unwrap();
    let fresh = client.inputs(tasks::options()).await.unwrap();
    h.app.on_msg(Msg::InboxRemoved {
        target: owner,
        message_id: ids[0].clone(),
        edit: None,
        result: Ok(revision),
    });
    let assert_pending = |h: &mut Harness| {
        assert!(h.app.inbox_queue(&target).is_none());
        assert!(h.app.selected_inbox_item().is_none());
        assert_no_inbox_confirmation(h);
        let screen = h.render_text(110, 24);
        assert!(screen.contains("Loading queued messages"), "{screen}");
        assert!(!screen.contains("No queued messages"), "{screen}");
        assert!(!screen.contains("old A"), "{screen}");
        assert!(h.app.hits.user_queue_hit.is_empty());
    };
    assert_pending(&mut h);
    h.app.on_msg(Msg::Session(
        epoch,
        Box::new(SessionOp::Inputs(binding, Ok(intermediate))),
    ));
    assert_pending(&mut h);
    assert_eq!(
        h.app.resident.get(epoch).unwrap().queue.as_ref(),
        Some(&original)
    );
    h.app.apply_snapshot(epoch, latest);
    assert_pending(&mut h);
    h.app.on_msg(Msg::Session(
        epoch,
        Box::new(SessionOp::Inputs(binding, Ok(fresh.clone()))),
    ));
    assert_eq!(h.app.inbox_queue(&target), Some(&fresh));
    assert_eq!(
        h.app.selected_inbox_item().unwrap().record.input.message_id,
        second
    );
    let screen = h.render_text(110, 24);
    assert!(screen.contains("new B · click"), "{screen}");
    assert!(!screen.contains("old A"), "{screen}");
    finish_after_removing_paused_inputs(h, &client, [second]).await;
}

#[tokio::test(start_paused = true)]
async fn stale_or_failed_resident_inputs_hide_from_dock_and_cancel_inbox_confirmation() {
    let mut h = Harness::opened().await;
    let mut ids = open_paused_user_inbox(&mut h, &["first message"]).await;
    h.until(|app| !app.resident.current().unwrap().inputs_gate.loading)
        .await;
    let owner = h.app.resident.current().unwrap().target();
    let epoch = owner.epoch.unwrap();
    let client = h.native.client.session(&owner.session.session_id);
    h.press(KeyCode::Char('d'));
    let screen = h.render_text(110, 24);
    assert!(screen.contains("Remove queued message"), "{screen}");
    assert!(screen.contains("first message · click"), "{screen}");
    assert!(!h.app.hits.user_queue_hit.is_empty());

    ids.push(queue_follow_up(&client, "second message").await);
    h.app
        .apply_snapshot(epoch, client.state(tasks::options()).await.unwrap());
    let stale = h.render_text(110, 24);
    assert!(stale.contains("Loading queued messages"), "{stale}");
    assert!(!stale.contains("first message"), "{stale}");
    assert!(h.app.hits.user_queue_hit.is_empty());
    assert_no_inbox_confirmation(&h);

    let fresh = client.inputs(tasks::options()).await.unwrap();
    h.app.on_msg(Msg::Session(
        epoch,
        Box::new(SessionOp::Inputs(owner.binding_revision, Ok(fresh.clone()))),
    ));
    assert_eq!(
        h.app.selected_inbox_item().unwrap().record.input.message_id,
        ids[0]
    );
    assert!(!h.render_text(110, 24).contains("Remove queued message"));
    h.press(KeyCode::Char('y'));
    assert_eq!(client.inputs(tasks::options()).await.unwrap(), fresh);

    h.app.refresh_inputs(epoch);
    h.app.on_msg(Msg::Session(
        epoch,
        Box::new(SessionOp::Inputs(
            owner.binding_revision,
            Err(CallError::Protocol {
                message: "queue unavailable".into(),
            }),
        )),
    ));
    h.app.feedback.notices.clear();
    let failed = h.render_text(110, 24);
    assert!(failed.contains("queue unavailable"), "{failed}");
    assert!(!failed.contains("second message"), "{failed}");
    assert!(h.app.hits.user_queue_hit.is_empty());
    assert!(h.app.selected_inbox_item().is_none());
    finish_after_removing_paused_inputs(h, &client, ids).await;
}

#[tokio::test(start_paused = true)]
async fn stale_inbox_read_cannot_cross_a_binding_change() {
    let mut h = Harness::opened().await;
    let ids = open_paused_user_inbox(&mut h, &["must stay on A"]).await;
    let original = h.app.resident.current().unwrap().target();
    let client = h.native.client.session(&original.session.session_id);
    let old_queue = client.inputs(tasks::options()).await.unwrap();
    h.app.dock.inbox_queues.insert(
        original.session.clone(),
        inbox::CachedInboxQueue {
            binding_revision: original.binding_revision,
            list: old_queue.clone(),
        },
    );
    h.press(KeyCode::Char('d'));
    assert!(matches!(
        &h.app.overlay,
        Overlay::Inbox {
            confirm_delete: Some(_),
            ..
        }
    ));
    let mut snapshot = h.app.resident.current().unwrap().state.clone();
    snapshot.binding_revision += 1;
    snapshot.data.binding_revision = snapshot.binding_revision;
    snapshot.agent_id = minicore_host_protocol::AgentId::new().unwrap();
    snapshot.data.controller_revision += 1;
    h.app.apply_snapshot(original.epoch.unwrap(), snapshot);
    h.app.on_inbox_inputs(
        original.session.clone(),
        original.binding_revision,
        Ok(old_queue),
    );
    assert!(h.app.resident.current().unwrap().queue.is_none());
    assert!(!h.app.dock.inbox_queues.contains_key(&original.session));
    assert!(h.app.capture_target(&original.session).is_none());
    assert!(matches!(
        &h.app.overlay,
        Overlay::Inbox {
            confirm_delete: None,
            ..
        }
    ));
    assert!(
        inbox::collect_items(
            &h.app,
            Some(&(
                original.session,
                "old".into(),
                Some(original.binding_revision)
            ))
        )
        .is_empty()
    );
    h.press(KeyCode::Char('y'));
    finish_after_removing_paused_inputs(h, &client, ids).await;
}

async fn take_inbox_removal(h: &mut Harness, expected_id: &MessageId) -> Msg {
    real_bounded(async {
        loop {
            let message = h.messages.recv().await.unwrap();
            if let Msg::InboxRemoved {
                message_id,
                edit,
                result,
                ..
            } = &message
                && message_id == expected_id
            {
                assert!(edit.is_some());
                assert!(result.is_ok(), "Host did not remove the input: {result:?}");
                break message;
            }
            h.app.on_msg(message);
        }
    })
    .await
}

#[tokio::test]
async fn stale_inbox_edit_cannot_remove_a_replacement_with_the_same_id() {
    let mut h = Harness::opened().await;
    let ids = open_paused_user_inbox(&mut h, &["old user input"]).await;
    let owner = h.app.resident.current().unwrap().target();
    let client = h.native.client.session(&owner.session.session_id);
    let original = h.app.inbox_queue(&owner.session).unwrap().clone();

    // Hold subscription delivery so the editor still sees the original User
    // record while the real Host removes it and accepts a replacement.
    client
        .remove_input(
            owner.binding(),
            tasks::operation_id().unwrap(),
            ids[0].clone(),
            Some(original.controller_revision),
            tasks::options(),
        )
        .await
        .unwrap();
    client
        .send(
            owner.binding(),
            MessageInput {
                text: "replacement".into(),
                ..original.next_turn[0].input.clone()
            },
            tasks::options(),
        )
        .await
        .unwrap();
    let replacement = client.inputs(tasks::options()).await.unwrap();
    assert!(replacement.controller_revision > original.controller_revision);
    assert_eq!(replacement.next_turn[0].input.message_id, ids[0]);
    assert_eq!(h.app.inbox_queue(&owner.session), Some(&original));
    h.press(KeyCode::Char('e'));

    let reply = real_bounded(async {
        loop {
            let message = h.messages.recv().await.unwrap();
            if matches!(message, Msg::InboxRemoved { .. }) {
                break message;
            }
            h.app.on_msg(message);
        }
    })
    .await;
    assert!(matches!(&reply, Msg::InboxRemoved {
        edit: Some(edit), result: Err(CallError::Business(fault)), ..
    } if edit.text == "old user input" && fault.kind() == Some(FaultKind::SessionInputInvalid)));
    assert_eq!(client.inputs(tasks::options()).await.unwrap(), replacement);

    // The in-process fixture sends as Operator. Project the same surviving
    // record as Automation before the stale edit reply reaches the reducer.
    let mut automation = replacement;
    automation.next_turn[0].source = minicore_host_protocol::MessageSource::Automation {
        automation_id: "cron".parse().unwrap(),
    };
    assert!(h.app.install_inbox_queue(&owner, automation.clone()));
    h.app.on_msg(reply);
    assert_eq!(h.app.inbox_queue(&owner.session), Some(&automation));
    assert_eq!(h.app.composer.text(), OLD_DRAFT);
    assert!(h.app.dock.inbox_edit.is_none() && h.app.dock.inbox_edit_handoff.is_none());
    finish_after_removing_paused_inputs(h, &client, ids).await;
}

#[tokio::test]
async fn bulk_recall_advances_the_revision_after_each_removal() {
    let mut h = Harness::opened().await;
    open_paused_user_inbox(&mut h, &["first", "second"]).await;
    let client = h.native.client.session(&h.native.target.session_id);
    h.press(KeyCode::Esc);
    h.app.composer.clear();
    h.app.on_action(Action::RecallQueued);
    h.until(|app| !app.composer.is_empty()).await;
    assert_eq!(h.app.composer.text(), "firstsecond");
    assert!(
        client
            .inputs(tasks::options())
            .await
            .unwrap()
            .next_turn
            .is_empty()
    );
    h.finish().await;
}

#[tokio::test]
async fn inbox_removal_cancels_on_row_click_and_queue_reorder() {
    let mut h = Harness::opened().await;
    let ids = open_paused_user_inbox(&mut h, &["First queued", "Second queued"]).await;
    let client = h.native.client.session(&h.native.target.session_id);
    h.press(KeyCode::Char('d'));
    let prompt = "Remove queued message from Host?";
    let screen = h.render_text(100, 24);
    assert!(
        screen.contains(prompt) && screen.contains("› First queued"),
        "{screen}"
    );
    let list = h.app.hits.sheet_hit.list_rect();
    h.app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: list.x + 3,
        row: list.y + 1,
        modifiers: KeyModifiers::NONE,
    });
    let screen = h.render_text(100, 24);
    assert!(
        !screen.contains(prompt) && screen.contains("› Second queued"),
        "{screen}"
    );
    h.press(KeyCode::Char('y'));
    h.press(KeyCode::Char('d'));
    assert!(h.render_text(100, 24).contains(prompt));

    for kind in [MouseEventKind::ScrollUp, MouseEventKind::ScrollDown] {
        h.app.on_mouse(MouseEvent {
            kind,
            column: list.x + 3,
            row: list.y,
            modifiers: KeyModifiers::NONE,
        });
    }
    let screen = h.render_text(100, 24);
    assert!(
        !screen.contains(prompt) && screen.contains("› Second queued"),
        "{screen}"
    );
    h.press(KeyCode::Char('d'));

    // A new steer sorts ahead of both follow-ups, moving the selected row onto A.
    let steer = client
        .send(
            minicore_host_protocol::BindingExpectation::Current {},
            MessageInput {
                message_id: MessageId::new().unwrap(),
                mode: MessageMode::Steer,
                text: "New steer".into(),
                in_reply_to: None,
            },
            tasks::options(),
        )
        .await
        .unwrap()
        .message_id;
    h.app.refresh_inbox_queues(None);
    h.until(|app| {
        app.resident
            .current()
            .unwrap()
            .queue
            .as_ref()
            .is_some_and(|q| !q.next_step.is_empty())
    })
    .await;
    let screen = h.render_text(100, 24);
    assert!(
        !screen.contains(prompt) && screen.contains("› First queued"),
        "{screen}"
    );
    assert!(matches!(
        &h.app.overlay,
        Overlay::Inbox {
            confirm_delete: None,
            ..
        }
    ));
    h.press(KeyCode::Char('y'));
    h.press(KeyCode::Up);
    h.press(KeyCode::Char('d'));
    assert!(h.render_text(100, 24).contains("› New steer"));
    // Host consumes/removes the target before the user answers the prompt.
    client
        .remove_input(
            minicore_host_protocol::BindingExpectation::Current {},
            tasks::operation_id().unwrap(),
            steer,
            None,
            tasks::options(),
        )
        .await
        .unwrap();
    h.app.refresh_inbox_queues(None);
    h.until(|app| {
        app.resident
            .current()
            .unwrap()
            .queue
            .as_ref()
            .is_some_and(|q| q.next_step.is_empty())
    })
    .await;
    assert!(!h.render_text(100, 24).contains(prompt));
    h.press(KeyCode::Char('y'));
    h.press(KeyCode::Down);
    h.press(KeyCode::Char('d'));
    h.press(KeyCode::Char('y'));
    h.until(|app| {
        app.resident
            .current()
            .unwrap()
            .queue
            .as_ref()
            .is_some_and(|q| q.next_turn.len() == 1)
    })
    .await;
    let queue = client.inputs(tasks::options()).await.unwrap();
    assert!(queue.next_step.is_empty());
    assert_eq!(queue.next_turn.len(), 1);
    assert_eq!(queue.next_turn[0].input.message_id, ids[0]);
    finish_after_removing_paused_inputs(h, &client, [ids[0].clone()]).await;
}

#[tokio::test]
async fn inbox_edit_enter_requeues_slash_text_without_running_commands() {
    for text in ["/new", "/quit"] {
        let mut h = Harness::opened().await;
        let target = h.native.target.clone();
        let client = h.native.client.session(&target.session_id);
        client
            .pause(
                minicore_host_protocol::BindingExpectation::Current {},
                tasks::operation_id().unwrap(),
                tasks::options(),
            )
            .await
            .unwrap();
        h.app.composer.set_text(text);
        h.key(KeyCode::Enter, KeyModifiers::ALT);
        let id = h.app.dock.local_inputs[0].id;
        let receipt = local_push(&mut h, id).await.unwrap();
        let original_id = receipt.message_id.clone();
        h.app.on_msg(Msg::LocalPushed(id, Ok(receipt)));
        let initial_queue = client.inputs(tasks::options()).await.unwrap();
        assert_eq!(initial_queue.next_turn.len(), 1);
        assert_eq!(initial_queue.next_turn[0].input.text, text);
        assert_eq!(initial_queue.next_turn[0].input.message_id, original_id);

        let foreground = h.another_session().await;
        h.open(&foreground).await;
        h.app.composer.set_text(OLD_DRAFT);
        h.app.open_inbox(
            InboxTab::Target {
                session: target.clone(),
                label: "Original target".into(),
            },
            None,
        );
        h.until(|app| {
            app.resident
                .find(&target)
                .and_then(|session| session.queue.as_ref())
                .is_some_and(|queue| !queue.next_turn.is_empty())
        })
        .await;
        h.press(KeyCode::Char('e'));
        let removed = take_inbox_removal(&mut h, &original_id).await;
        h.app.on_msg(removed);
        assert!(h.app.dock.inbox_edit.is_some());
        assert_eq!(h.app.composer.text(), text);
        if text == "/quit" {
            h.app.composer.clear();
            h.type_text(text);
            assert!(h.app.overlay.is_none(), "typing opened the command palette");
            h.app.composer.clear();
            h.app.on_paste(text);
            assert!(
                h.app.overlay.is_none(),
                "pasting opened the command palette"
            );
        }

        h.press(KeyCode::Enter);
        assert!(!h.app.creating_session());
        assert!(!h.app.feedback.quit);
        assert!(h.app.dock.inbox_edit.is_none());
        assert_eq!(h.app.current_ref().as_ref(), Some(&foreground));
        assert_eq!(h.app.composer.text(), OLD_DRAFT);
        let id = h.app.dock.local_inputs[0].id;
        let receipt = local_push(&mut h, id).await.unwrap();
        assert_eq!(receipt.receiver(), target);
        let new_id = receipt.message_id.clone();
        assert_ne!(new_id, original_id);
        h.app.on_msg(Msg::LocalPushed(id, Ok(receipt)));
        assert!(h.app.dock.local_inputs.is_empty());
        let queue = client.inputs(tasks::options()).await.unwrap();
        assert!(queue.next_turn.is_empty());
        assert_eq!(queue.next_step.len(), 1);
        assert_eq!(queue.next_step[0].input.message_id, new_id);
        assert_eq!(queue.next_step[0].input.text, text);
        assert_eq!(queue.next_step[0].input.mode, MessageMode::Steer);
        finish_after_removing_paused_inputs(h, &client, [new_id]).await;
    }
}

#[tokio::test]
async fn switching_sessions_saves_inbox_edit_and_sends_new_draft_only_to_selected_session() {
    let mut h = Harness::opened().await;
    let a = h.native.target.clone();
    let b = h.another_session().await;
    let b_client = h.native.client.session(&b.session_id);
    b_client
        .pause(
            minicore_host_protocol::BindingExpectation::Current {},
            tasks::operation_id().unwrap(),
            tasks::options(),
        )
        .await
        .unwrap();
    h.until(|app| app.sessions().any(|row| row.id == b.session_id))
        .await;
    open_paused_user_inbox(&mut h, &["Original queued input"]).await;
    h.press(KeyCode::Char('e'));
    h.until(|app| app.dock.inbox_edit.is_some()).await;
    h.app.composer.set_text(EDITED_BODY);

    h.ctrl(KeyCode::Char('r'));
    assert!(h.app.is_sessions_sidebar_visible());
    h.app.on_paste(b.session_id.as_str());
    h.ctrl(KeyCode::Char('e'));
    h.until(|app| app.current_ref().as_ref() == Some(&b) && !app.nav.loading_session)
        .await;
    assert!(h.app.dock.inbox_edit.is_none());
    assert!(h.app.composer.is_empty());
    h.type_text("A new draft for B only");
    h.key(KeyCode::Enter, KeyModifiers::ALT);
    let id = h.app.dock.local_inputs[0].id;
    let receipt = local_push(&mut h, id).await.unwrap();
    assert_eq!(receipt.receiver(), b);
    let b_message = receipt.message_id.clone();
    h.app.on_msg(Msg::LocalPushed(id, Ok(receipt)));

    let a_client = h.native.client.session(&a.session_id);
    let a_inputs = a_client.inputs(tasks::options()).await.unwrap();
    assert!(a_inputs.next_step.is_empty() && a_inputs.next_turn.is_empty());
    let b_inputs = b_client.inputs(tasks::options()).await.unwrap();
    assert_eq!(b_inputs.next_turn.len(), 1);
    assert_eq!(b_inputs.next_turn[0].input.message_id, b_message);
    assert_eq!(b_inputs.next_turn[0].input.text, "A new draft for B only");

    h.open(&a).await;
    assert_eq!(h.app.composer.text(), OLD_DRAFT);
    h.app.on_action(Action::OpenInbox(InboxTab::All));
    let edit = h.app.dock.inbox_edit.as_ref().unwrap();
    assert_eq!(edit.target.session, a);
    assert_eq!(edit.previous_draft.text(), OLD_DRAFT);
    assert_eq!(h.app.composer.text(), EDITED_BODY);
    assert!(h.app.dock.local_inputs.is_empty());
    finish_after_removing_paused_inputs(h, &b_client, [b_message]).await;
}

#[tokio::test]
async fn second_inbox_edit_cannot_remove_another_input_while_first_edit_is_pending() {
    let mut h = Harness::opened().await;
    let ids = open_paused_user_inbox(&mut h, &["First queued input", "Second queued input"]).await;
    let client = h.native.client.session(&h.native.target.session_id);
    h.press(KeyCode::Char('e'));
    h.press(KeyCode::Down);
    h.press(KeyCode::Char('e'));
    assert_eq!(h.notices(), ["Finish the current Inbox edit first"]);
    assert_eq!(h.app.composer.text(), OLD_DRAFT);

    let removed = take_inbox_removal(&mut h, &ids[0]).await;
    h.app.on_msg(removed);
    assert_eq!(h.app.composer.text(), "First queued input");
    let edit = h.app.dock.inbox_edit.as_ref().unwrap();
    assert_eq!(edit.previous_draft.text(), OLD_DRAFT);
    let queue = client.inputs(tasks::options()).await.unwrap();
    assert_eq!(queue.next_turn.len(), 1);
    assert_eq!(queue.next_turn[0].input.message_id, ids[1]);
    assert_eq!(queue.next_turn[0].input.text, "Second queued input");

    h.press(KeyCode::Esc);
    assert_eq!(h.app.composer.text(), OLD_DRAFT);
    h.app.on_action(Action::OpenInbox(InboxTab::All));
    assert_eq!(h.app.composer.text(), "First queued input");
    assert!(h.app.dock.local_inputs.is_empty());
    finish_after_removing_paused_inputs(h, &client, [ids[1].clone()]).await;
}

#[tokio::test]
async fn late_inbox_removal_preserves_new_composer_and_recovers_removed_body_for_original_target() {
    let mut h = Harness::opened().await;
    let a = h.native.target.clone();
    let b = h.another_session().await;
    let ids = open_paused_user_inbox(&mut h, &[EDITED_BODY]).await;
    h.press(KeyCode::Char('e'));
    let removed = take_inbox_removal(&mut h, &ids[0]).await;

    // The Host has removed the input; only delivery of its reducer message is delayed.
    h.open(&b).await;
    let b_draft = "Draft typed in B after navigation";
    h.app.composer.set_text(b_draft);
    h.app.open_inbox(
        InboxTab::Target {
            session: b.clone(),
            label: "B's inbox".into(),
        },
        None,
    );
    let version = h.app.composer.version();
    h.app.on_msg(removed);
    assert_eq!(h.app.current_ref().as_ref(), Some(&b));
    assert_eq!(h.app.composer.text(), b_draft);
    assert_eq!(h.app.composer.version(), version);
    assert!(h.app.dock.inbox_edit.is_none());
    assert!(matches!(
        &h.app.overlay,
        Overlay::Inbox { tab: InboxTab::Target { session, .. }, .. } if session == &b
    ));
    assert!(h.app.dock.local_inputs.is_empty());
    let a_inputs = h
        .native
        .client
        .session(&a.session_id)
        .inputs(tasks::options())
        .await
        .unwrap();
    assert!(a_inputs.next_step.is_empty() && a_inputs.next_turn.is_empty());

    h.press(KeyCode::Esc);
    h.app.on_action(Action::OpenInbox(InboxTab::All));
    let edit = h.app.dock.inbox_edit.as_ref().unwrap();
    assert_eq!(edit.target.session, a);
    assert_eq!(edit.previous_draft.text(), b_draft);
    assert_eq!(h.app.composer.text(), EDITED_BODY);
    h.press(KeyCode::Esc);
    assert_eq!(h.app.composer.text(), b_draft);
    assert!(h.app.dock.local_inputs.is_empty());
    h.open(&a).await;
    assert_eq!(h.app.composer.text(), OLD_DRAFT);
    h.finish().await;
}

#[tokio::test]
async fn reclaimed_nonresident_inbox_edit_retains_body_in_f8_and_restores_old_draft() {
    let mut h = Harness::opened().await;
    let target = edit_nonresident_input(&mut h).await;
    let client = h.native.client.session(&target.session_id);
    client
        .delete(
            minicore_host_protocol::BindingExpectation::Current {},
            tasks::operation_id().unwrap(),
            true,
            tasks::options(),
        )
        .await
        .unwrap();
    real_bounded(async {
        loop {
            match client.info(tasks::options()).await {
                Ok(_) => tokio::task::yield_now().await,
                Err(CallError::Business(fault))
                    if fault.kind() == Some(FaultKind::AgentSessionNotFound) =>
                {
                    break;
                }
                Err(error) => panic!("unexpected Session lookup failure: {error}"),
            }
        }
    })
    .await;

    h.key(KeyCode::Enter, KeyModifiers::ALT);
    assert!(h.app.dock.inbox_edit.is_none());
    assert_eq!(h.app.composer.text(), OLD_DRAFT);
    assert_eq!(h.app.dock.local_inputs[0].status, Status::Sending);
    let restored_version = h.app.composer.version();
    let id = h.app.dock.local_inputs[0].id;
    let result = local_push(&mut h, id).await;
    assert!(matches!(
        &result,
        Err(CallError::Business(fault)) if fault.kind() == Some(FaultKind::AgentSessionNotFound)
    ));
    h.app.on_msg(Msg::LocalPushed(id, result));
    assert_eq!(h.app.dock.local_inputs[0].status, Status::Rejected);
    assert_eq!(h.app.composer.version(), restored_version);
    assert_eq!(h.app.composer.text(), OLD_DRAFT);
    assert!(h.app.resident.find(&target).is_none());

    h.press(KeyCode::F(8));
    let input = h.app.selected_local_input().unwrap();
    assert_eq!(input.target.session, target);
    assert_eq!(input.target.epoch, None);
    assert_eq!(input.entry.text(), EDITED_BODY);
    h.press(KeyCode::Enter);
    assert_eq!(h.app.active_editor().text(), EDITED_BODY);
    assert_eq!(h.app.dock.local_inputs.len(), 1);
    h.app
        .dock
        .unconfirmed_editor
        .set_text("retry rejected edit");
    h.press(KeyCode::Enter);
    let screen = h.render_text(120, 30);
    assert!(
        screen.contains("Rejected before acceptance") && screen.contains("› retry rejected edit"),
        "{screen}"
    );
    h.press(KeyCode::Char('y'));
    h.until(|app| {
        app.dock
            .local_inputs
            .get(1)
            .is_some_and(|retry| retry.status == Status::Rejected)
    })
    .await;
    let retry = &h.app.dock.local_inputs[1];
    assert_eq!(retry.entry.text(), "retry rejected edit");
    assert_eq!(retry.target.session, target);
    assert_eq!(retry.retry_of, Some(id));
    assert_eq!(h.app.dock.local_inputs[0].entry.text(), EDITED_BODY);
    assert_eq!(h.app.composer.text(), OLD_DRAFT);
    h.finish().await;
}

#[tokio::test]
async fn full_local_input_budgets_leave_inbox_edit_and_old_draft_intact() {
    let mut h = Harness::opened().await;
    let target = edit_nonresident_input(&mut h).await;
    let version = h.app.composer.version();
    h.app.composer.place_cursor(2, false);
    h.app.composer.place_cursor(6, true);
    let current_generation = h.app.nav.open_generation;
    for count in [MAX_OPERATIONS, 1] {
        // Pending creation inputs share the same local budget. Reserve it without
        // introducing unrelated Host sends that could race teardown.
        h.app.dock.pending_creations.clear();
        for offset in 1..=count as u64 {
            let text = if count == 1 {
                "x".repeat(MAX_BYTES)
            } else {
                "Budget filler".into()
            };
            h.app.dock.pending_creations.insert(
                current_generation + offset,
                PendingCreation {
                    entry: Some(Entry::new(text)),
                    mode: MessageMode::FollowUp,
                    workspace: None,
                },
            );
        }
        h.key(KeyCode::Enter, KeyModifiers::ALT);
        assert!(h.app.dock.local_inputs.is_empty());
        assert_eq!(h.app.dock.pending_creations.len(), count);
        let edit = h.app.dock.inbox_edit.as_ref().unwrap();
        assert_eq!(edit.target.session, target);
        assert_eq!(edit.previous_draft.text(), OLD_DRAFT);
        assert_eq!(h.app.composer.text(), EDITED_BODY);
        assert_eq!(h.app.composer.version(), version);
        assert_eq!(h.app.composer.selection(), Some(2..6));
        assert!(
            h.notices()
                .iter()
                .any(|notice| notice.contains("budget is full"))
        );
    }
    let queue = h
        .native
        .client
        .session(target.session_id)
        .inputs(tasks::options())
        .await
        .unwrap();
    assert!(queue.next_step.is_empty() && queue.next_turn.is_empty());
    h.finish().await;
}

#[tokio::test]
async fn accepted_nonresident_inbox_edit_clears_local_input_and_refreshes_projection() {
    let mut h = Harness::opened().await;
    let target = edit_nonresident_input(&mut h).await;
    let client = h.native.client.session(&target.session_id);
    let stale_snapshot = client.state(tasks::options()).await.unwrap();
    assert!(stale_snapshot.data.next_turn.is_empty());
    h.key(KeyCode::Enter, KeyModifiers::ALT);
    let id = h.app.dock.local_inputs[0].id;
    let message_id = h.app.dock.local_inputs[0].message_id.clone();
    let receipt = local_push(&mut h, id).await.unwrap();
    let accepted_revision = receipt.result.controller_revision;
    h.app.on_msg(Msg::LocalPushed(id, Ok(receipt)));
    assert!(h.app.dock.local_inputs.is_empty());
    assert!(h.app.dock.inbox_queues[&target].list.next_turn.is_empty());
    h.until(|app| {
        app.dock.inbox_queues[&target]
            .list
            .next_turn
            .first()
            .is_some_and(|record| record.input.message_id == message_id)
    })
    .await;

    assert_eq!(h.app.composer.text(), OLD_DRAFT);
    assert!(h.app.resident.find(&target).is_none());
    assert_eq!(h.app.composer.history_records()[0].text, EDITED_BODY);
    let cached = &h.app.dock.inbox_queues[&target].list;
    assert!(cached.controller_revision >= accepted_revision);
    let native_queue = client.inputs(tasks::options()).await.unwrap();
    assert_eq!(cached.next_turn, native_queue.next_turn);
    assert_eq!(cached.next_turn[0].input.text, EDITED_BODY);
    assert_eq!(
        inbox::session_pending_counts(&h.app, &target, Some(&stale_snapshot)),
        (0, 1),
    );
    let scope = (
        target.clone(),
        "Unopened target".to_owned(),
        h.app.target_revision(&target),
    );
    let items = inbox::collect_items(&h.app, Some(&scope));
    assert_eq!(items.len(), 1);
    assert!(std::ptr::eq(items[0].record, &cached.next_turn[0]));
    finish_after_removing_paused_inputs(h, &client, [message_id]).await;
}

#[tokio::test]
async fn nonresident_inbox_edit_resends_only_after_confirmation_with_a_new_message_id() {
    check_nonresident_resend(None).await;
}

#[tokio::test]
async fn f8_confirms_the_edited_text_and_original_nonresident_target() {
    check_nonresident_resend(Some("revised pending text\nsecond line")).await;
}

async fn check_nonresident_resend(revised: Option<&str>) {
    let mut h = Harness::opened().await;
    let target = edit_nonresident_input(&mut h).await;
    let client = h.native.client.session(&target.session_id);
    h.key(KeyCode::Enter, KeyModifiers::ALT);
    let (id, message_id) = {
        let input = &h.app.dock.local_inputs[0];
        (input.id, input.message_id.clone())
    };
    let receipt = local_push(&mut h, id).await.unwrap();
    assert_eq!(receipt.message_id, message_id);
    // The real Host accepted the first request; simulate loss of its receipt at the TUI.
    h.app.on_msg(Msg::LocalPushed(
        id,
        Err(CallError::WaitTimeout { wait_timeout_ms: 1 }),
    ));
    h.press(KeyCode::F(8));
    h.press(KeyCode::Char('r'));
    assert!(matches!(
        h.app.overlay,
        Overlay::Unconfirmed { mode: ReviewMode::Resend(pending), .. } if pending == id
    ));
    h.press(KeyCode::Enter);
    assert_eq!(h.app.dock.local_inputs.len(), 1);
    assert_eq!(
        client
            .inputs(tasks::options())
            .await
            .unwrap()
            .next_turn
            .len(),
        1
    );

    if let Some(text) = revised {
        h.press(KeyCode::Char('e'));
        h.app.dock.unconfirmed_editor.set_text(text);
        for cancel in [KeyCode::Esc, KeyCode::Char('n'), KeyCode::Enter] {
            h.press(KeyCode::Enter);
            let screen = h.render_text(120, 30);
            assert!(
                screen.contains("› revised pending text second line"),
                "{screen}"
            );
            assert!(screen.contains(target.session_id.as_str()), "{screen}");
            assert!(screen.contains("can duplicate"), "{screen}");
            h.ctrl(KeyCode::Char('y'));
            h.press(cancel);
            assert_eq!(h.app.active_editor().text(), text);
            assert_eq!(h.app.dock.local_inputs.len(), 1);
        }
        h.press(KeyCode::Enter);
    } else {
        h.press(KeyCode::Char('r'));
    }
    h.press(KeyCode::Char('y'));
    assert_eq!(h.app.dock.local_inputs.len(), 2);
    let retry = &h.app.dock.local_inputs[1];
    let retry_message = retry.message_id.clone();
    assert_eq!(retry.retry_of, Some(id));
    assert_eq!(retry.target, h.app.dock.local_inputs[0].target);
    assert_ne!(retry_message, message_id);
    assert!(h.app.resident.find(&target).is_none());
    h.until(|app| {
        app.dock.local_inputs.len() == 1 && app.dock.inbox_queues[&target].list.next_turn.len() == 2
    })
    .await;
    assert_eq!(h.app.dock.local_inputs[0].status, Status::Unconfirmed);
    assert_eq!(h.app.dock.local_inputs[0].message_id, message_id);
    assert_eq!(h.app.dock.local_inputs[0].entry.text(), EDITED_BODY);
    assert_eq!(h.app.composer.text(), OLD_DRAFT);
    let queue = client.inputs(tasks::options()).await.unwrap();
    assert_eq!(queue.next_turn[0].input.message_id, message_id);
    assert_eq!(queue.next_turn[1].input.message_id, retry_message);
    assert_eq!(queue.next_turn[0].input.text, EDITED_BODY);
    assert_eq!(
        queue.next_turn[1].input.text,
        revised.unwrap_or(EDITED_BODY)
    );
    assert_eq!(
        h.app.dock.inbox_queues[&target].list.next_turn,
        queue.next_turn
    );
    finish_after_removing_paused_inputs(h, &client, [message_id, retry_message]).await;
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
        let showing = format!("showing {}/1", usize::from(expect_match));
        assert!(screen.contains(&showing), "query {query:?}:\n{screen}");
        assert_eq!(h.app.task_sidebar_rows().len(), 1);
        assert_eq!(
            h.app.tasks_sidebar().unwrap().hit.list_len,
            usize::from(expect_match),
            "query {query:?}:\n{screen}"
        );
        assert_eq!(h.app.tasks_selected_live_target().is_some(), expect_match);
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
    let summary = screen
        .lines()
        .find(|line| line.contains("Tasks: "))
        .unwrap();
    assert!(summary.contains("1 running"), "{screen}");
    assert!(!summary.contains("ctrl+b"), "{screen}");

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
async fn inbox_keeps_automation_read_only_even_with_a_pending_user_confirmation() {
    let mut h = Harness::opened().await;
    open_paused_user_inbox(&mut h, &["nightly report"]).await;
    h.app.select_inbox_tab(InboxTab::All);
    h.press(KeyCode::Char('d'));
    assert!(matches!(
        h.app.overlay,
        Overlay::Inbox {
            confirm_delete: Some(_),
            ..
        }
    ));

    // Project an Automation record on the same channel and key before y arrives.
    let session = h.app.resident.current_mut().unwrap();
    let queue = session.queue.as_mut().unwrap();
    let mut automation = queue.next_turn[0].clone();
    automation.source = minicore_host_protocol::MessageSource::Automation {
        automation_id: "cron".parse().unwrap(),
    };
    automation.order += 1;
    queue.next_turn.push(automation);
    assert!(inbox::has_ambiguous_user_ids(queue));
    h.press(KeyCode::Char('y'));
    assert_eq!(
        h.notices().last(),
        Some(&"Cannot remove a queued message with a duplicate ID")
    );
    h.press(KeyCode::Char('d'));
    let queue = h
        .app
        .resident
        .current_mut()
        .unwrap()
        .queue
        .as_mut()
        .unwrap();
    queue.next_turn.remove(0);
    let before = queue.clone();
    let items = inbox::collect_items(&h.app, None);
    let item = &items[0];
    let key = item.key();
    assert!(!item.matches_removal(&key));
    assert_eq!(inbox::filter_items(&items, &InboxTab::All, "cron").len(), 1);
    assert!(inbox::filter_items(&items, &InboxTab::User, "").is_empty());
    assert!(inbox::filter_items(&items, &InboxTab::Agent, "").is_empty());
    assert_eq!(
        inbox::tabs_for(&items, None)
            .iter()
            .map(|t| t.2)
            .collect::<Vec<_>>(),
        [1, 0, 0]
    );

    h.press(KeyCode::Char('y'));
    assert_no_inbox_confirmation(&h);
    let screen = h.render_text(120, 24);
    assert!(screen.contains("[auto:cron]"), "{screen}");
    assert!(
        !screen.contains("e edit") && !screen.contains("d remove"),
        "{screen}"
    );
    h.app.feedback.notices.clear();
    h.press(KeyCode::Char('e'));
    assert_eq!(
        h.notices(),
        ["Automation messages cannot be edited; use c to copy"]
    );
    h.press(KeyCode::Char('d'));
    assert_no_inbox_confirmation(&h);
    h.press(KeyCode::Char('y'));
    let message_id = key.message_id.clone();
    // The removal action must enforce the same rule even without the key handler.
    h.app.remove_inbox_item(
        key.target,
        key.message_id,
        Some(inbox::PendingInboxEdit {
            target_label: "current".into(),
            original_mode: MessageMode::FollowUp,
            text: "nightly report".into(),
        }),
    );
    assert_eq!(h.app.composer.text(), OLD_DRAFT);
    assert!(h.app.dock.inbox_edit.is_none() && h.app.dock.inbox_edit_handoff.is_none());
    assert_eq!(h.app.inbox_queue(&h.native.target), Some(&before));
    let client = h.native.client.session(&h.native.target.session_id);
    finish_after_removing_paused_inputs(h, &client, [message_id]).await;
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
            queue.list.agent_next_step.len() == 1 && queue.list.agent_next_turn.len() == 1
        })
    })
    .await;
    let client = h.native.client.session(&child_ref.session_id);
    let before = client.inputs(crate::app::tasks::options()).await.unwrap();
    for _ in 0..2 {
        h.app.feedback.notices.clear();
        h.press(KeyCode::Char('e'));
        assert_eq!(
            h.notices(),
            ["Agent messages cannot be edited; use c to copy"]
        );
        h.press(KeyCode::Char('d'));
        assert_no_inbox_confirmation(&h);
        h.press(KeyCode::Char('y'));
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
    assert!(h.render_text(52, 20).contains("esc save for later"));
    assert!(
        edit_screen.contains("Editing queued steer"),
        "expected 1-line edit banner above composer:\n{edit_screen}"
    );
    assert!(
        edit_screen.contains("Second queued item · click / alt+↑ edit"),
        "removed item must disappear immediately from the user queue bar:\n{edit_screen}"
    );

    h.ctrl(KeyCode::Esc);
    assert!(h.app.dock.inbox_edit.is_some());
    assert_eq!(h.app.composer.text(), "First queued item");

    // Esc saves the edited input outside the composer without sending it.
    h.press(KeyCode::Esc);
    assert!(h.app.dock.inbox_edit.is_none());
    assert!(h.app.composer.is_empty());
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
    h.app.composer.set_text("/inbox");
    h.press(KeyCode::Enter);
    assert_eq!(h.app.composer.text(), "First queued item");
    h.press(KeyCode::Esc);

    // A scoped Inbox can still remove other queued messages while an edit is saved.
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

    let empty = h.render_text(60, 20);
    for label in [
        "0 queued",
        "All (0)",
        "Agent (0)",
        "User (0)",
        "No queued messages",
    ] {
        assert!(empty.contains(label), "{empty}");
    }

    h.finish().await;
}

fn inbox_read(h: &Harness, target: &SessionRef) -> u64 {
    let (_, inbox::InboxRead::Loading(read)) = &h.app.dock.inbox_reads[target] else {
        panic!("expected an in-flight nonresident read");
    };
    *read
}

#[tokio::test(start_paused = true)]
async fn known_inbox_binding_shows_loading_and_failure_until_a_successful_retry() {
    let mut h = Harness::opened().await;
    let target = h.another_session().await;
    h.app.refresh_catalogs();
    h.until(|app| app.session_summary(&target).is_some()).await;
    let revision = h.app.target_revision(&target).unwrap();
    let tab = InboxTab::Target {
        session: target.clone(),
        label: "Unopened".into(),
    };
    h.app.open_inbox(tab.clone(), None);
    let read = inbox_read(&h, &target);
    let loading = h.render_text(110, 24);
    assert!(loading.contains("Loading queued messages"), "{loading}");
    assert!(!loading.contains("No queued messages"), "{loading}");
    assert!(!loading.contains("0 queued"), "{loading}");
    h.app.on_msg(Msg::InboxInputs(
        target.clone(),
        revision,
        read,
        Err("queue read denied".into()),
    ));
    h.app.feedback.notices.clear();
    let failed = h.render_text(110, 24);
    assert!(failed.contains("Unopened: queue read denied"), "{failed}");
    assert!(!failed.contains("No queued messages"), "{failed}");
    assert!(!failed.contains("0 queued"), "{failed}");
    h.app.open_inbox(tab.clone(), None);
    assert_ne!(inbox_read(&h, &target), read);
    h.until(|app| app.dock.inbox_queues.contains_key(&target))
        .await;
    h.app.on_msg(Msg::InboxInputs(
        target.clone(),
        revision,
        read,
        Err("late failure".into()),
    ));
    let ready = h.render_text(110, 24);
    assert!(ready.contains("No queued messages"), "{ready}");
    assert!(ready.contains("0 queued"), "{ready}");

    // A valid row in another Session must not obscure an incomplete read.
    let ids = open_paused_user_inbox(&mut h, &["ready message"]).await;
    let client = h.native.client.session(&h.native.target.session_id);
    h.app.open_inbox(tab, None);
    h.press(KeyCode::Tab);
    let read = inbox_read(&h, &target);
    let loading = h.render_text(110, 24);
    assert!(loading.contains("› ready message"), "{loading}");
    assert!(loading.contains("Loading queued messages"), "{loading}");
    h.app.on_msg(Msg::InboxInputs(
        target,
        revision,
        read,
        Err("partial read".into()),
    ));
    h.app.feedback.notices.clear();
    let partial = h.render_text(110, 24);
    assert!(partial.contains("ready message"), "{partial}");
    assert!(partial.contains("Unopened: partial read"), "{partial}");
    finish_after_removing_paused_inputs(h, &client, ids).await;
}

#[tokio::test(start_paused = true)]
async fn failed_nonresident_refresh_cannot_edit_or_remove_cached_messages() {
    let mut h = Harness::opened().await;
    let target = h.another_session().await;
    let client = h.native.client.session(&target.session_id);
    client
        .pause(
            minicore_host_protocol::BindingExpectation::Current {},
            tasks::operation_id().unwrap(),
            tasks::options(),
        )
        .await
        .unwrap();
    let id = queue_follow_up(&client, "cached input").await;
    h.app.open_inbox(
        InboxTab::Target {
            session: target.clone(),
            label: "Unopened".into(),
        },
        None,
    );
    h.until(|app| app.inbox_queue(&target).is_some()).await;
    let cached = h.app.inbox_queue(&target).unwrap().clone();
    let binding = h.app.target_revision(&target).unwrap();
    h.press(KeyCode::Char('d'));
    assert!(h.render_text(110, 24).contains("Remove queued message"));
    h.app.refresh_inbox_target(target.clone());
    assert_no_inbox_confirmation(&h);
    let read = inbox_read(&h, &target);
    h.app.on_msg(Msg::InboxInputs(
        target.clone(),
        binding,
        read,
        Err("refresh denied".into()),
    ));
    assert_eq!(h.app.dock.inbox_queues[&target].list, cached);
    assert!(h.app.inbox_queue(&target).is_none());
    assert!(!h.render_text(110, 24).contains("cached input"));
    h.press(KeyCode::Char('e'));
    assert!(h.app.dock.inbox_edit_handoff.is_none());
    h.press(KeyCode::Char('d'));
    assert_no_inbox_confirmation(&h);
    assert_eq!(client.inputs(tasks::options()).await.unwrap(), cached);
    finish_after_removing_paused_inputs(h, &client, [id]).await;
}

#[tokio::test(start_paused = true)]
async fn resident_promotion_and_eviction_cannot_resurrect_an_older_inbox() {
    let mut h = Harness::opened().await;
    let target = h.another_session().await;
    let client = h.native.client.session(&target.session_id);
    client
        .pause(
            minicore_host_protocol::BindingExpectation::Current {},
            tasks::operation_id().unwrap(),
            tasks::options(),
        )
        .await
        .unwrap();
    let id = queue_follow_up(&client, "only in the old snapshot").await;
    h.app.refresh_catalogs();
    h.until(|app| app.session_summary(&target).is_some()).await;
    let binding = h.app.target_revision(&target).unwrap();
    let scope = (target.clone(), "Unopened".into(), Some(binding));
    h.app.refresh_inbox_target(target.clone());
    h.until(|app| app.dock.inbox_queues.contains_key(&target))
        .await;
    let old = h.app.dock.inbox_queues[&target].list.clone();
    assert_eq!(inbox::collect_items(&h.app, Some(&scope)).len(), 1);
    h.app.refresh_inbox_target(target.clone());
    let read = inbox_read(&h, &target);
    assert!(inbox::collect_items(&h.app, Some(&scope)).is_empty());
    let opened = tasks::open(
        h.native.client.clone(),
        target.clone(),
        Default::default(),
        None,
    )
    .await
    .unwrap();
    let epoch = h.app.install_opened(*opened, false);
    assert!(!h.app.dock.inbox_queues.contains_key(&target));
    assert!(!h.app.dock.inbox_reads.contains_key(&target));
    client
        .remove_input(
            minicore_host_protocol::BindingExpectation::Current {},
            tasks::operation_id().unwrap(),
            id,
            None,
            tasks::options(),
        )
        .await
        .unwrap();
    let fresh = client.inputs(tasks::options()).await.unwrap();
    assert!(fresh.controller_revision > old.controller_revision);
    h.app.on_msg(Msg::Session(
        epoch,
        Box::new(crate::app::SessionOp::Inputs(binding, Ok(fresh.clone()))),
    ));
    h.app
        .on_inbox_inputs(target.clone(), binding, Ok(old.clone()));
    assert_eq!(
        h.app.resident.get(epoch).unwrap().queue.as_ref(),
        Some(&fresh)
    );
    assert!(!h.app.dock.inbox_queues.contains_key(&target));
    h.app.evict_idle_sessions(&[], 1);
    assert!(h.app.resident.find(&target).is_none());
    h.app.on_msg(Msg::InboxInputs(
        target.clone(),
        binding,
        read,
        Ok(old.clone()),
    ));
    assert!(!h.app.dock.inbox_queues.contains_key(&target));
    let latest = client.state(tasks::options()).await.unwrap();
    h.app.nav.pending_states.insert(target.clone(), latest);
    h.app.on_inbox_inputs(target.clone(), binding, Ok(old));
    assert_eq!(inbox::session_pending_counts(&h.app, &target, None), (0, 0));
    assert!(!h.app.dock.inbox_queues.contains_key(&target));
    assert!(inbox::collect_items(&h.app, Some(&scope)).is_empty());
    h.app.open_inbox(
        InboxTab::Target {
            session: target.clone(),
            label: "Reopened".into(),
        },
        None,
    );
    assert!(h.render_text(110, 24).contains("Loading queued messages"));
    h.until(|app| app.dock.inbox_queues.contains_key(&target))
        .await;
    assert_eq!(h.app.dock.inbox_queues[&target].list, fresh);
    h.finish().await;
}

#[tokio::test(start_paused = true)]
async fn unopened_inbox_waits_for_catalog_and_rejects_a_same_agent_revision_jump() {
    let mut h = Harness::opened().await;
    let target = h.another_session().await;
    let client = h.native.client.session(&target.session_id);
    client
        .pause(
            minicore_host_protocol::BindingExpectation::Current {},
            tasks::operation_id().unwrap(),
            tasks::options(),
        )
        .await
        .unwrap();
    let id = queue_follow_up(&client, "old binding").await;
    let old = client.inputs(tasks::options()).await.unwrap();
    let revision = client
        .info(tasks::options())
        .await
        .unwrap()
        .binding_revision;
    assert!(h.app.capture_target(&target).is_none());
    h.app.open_inbox(
        InboxTab::Target {
            session: target.clone(),
            label: "Unopened".into(),
        },
        None,
    );
    assert!(h.app.dock.inbox_waiting.contains(&target));
    assert!(matches!(
        &h.app.overlay,
        Overlay::Inbox {
            target_scope: Some((_, _, None)),
            ..
        }
    ));
    assert!(h.render_text(110, 24).contains("Loading Session binding"));
    h.app
        .on_inbox_inputs(target.clone(), revision, Ok(old.clone()));
    assert!(!h.app.dock.inbox_queues.contains_key(&target));
    h.until(|app| app.dock.inbox_queues.contains_key(&target))
        .await;
    h.press(KeyCode::Char('d'));
    assert!(
        matches!(&h.app.overlay, Overlay::Inbox { target_scope: Some((_, _, Some(r))), confirm_delete: Some(_), .. } if *r == revision)
    );
    h.app.refresh_inbox_target(target.clone());
    let read = inbox_read(&h, &target);
    let mut refreshed = tasks::catalogs(&h.native.client, None, false)
        .await
        .unwrap();
    let row = refreshed
        .agents
        .iter_mut()
        .flat_map(|a| &mut a.sessions)
        .find(|row| row.id == target.session_id)
        .unwrap();
    row.binding_revision += 2;
    h.app.on_msg(Msg::Catalogs(Ok(refreshed)));
    assert!(h.app.overlay.is_none());
    assert_eq!(h.app.target_revision(&target), Some(revision + 2));
    assert!(!h.app.dock.inbox_reads.contains_key(&target));
    h.app.on_msg(Msg::InboxInputs(
        target.clone(),
        revision,
        read,
        Err("failure from old binding".into()),
    ));
    assert!(!h.app.dock.inbox_reads.contains_key(&target));
    h.app.on_inbox_inputs(target.clone(), revision, Ok(old));
    assert!(!h.app.dock.inbox_queues.contains_key(&target));
    finish_after_removing_paused_inputs(h, &client, [id]).await;
}
