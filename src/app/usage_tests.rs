use super::*;
use crate::testing::{NativeHost, real_bounded};
use minicore_host_protocol::{MessageId, MessageInput, MessageMode};
use minicore_host_runtime::model::Usage;

async fn complete_turn(native: &mut NativeHost) {
    let client = native.client.session(native.target.clone());
    client
        .send(
            MessageInput {
                message_id: MessageId::new().unwrap(),
                mode: MessageMode::Steer,
                text: "measure usage".into(),
                in_reply_to: None,
            },
            CallOptions::default(),
        )
        .await
        .unwrap();
    let call = real_bounded(native.calls.recv()).await.unwrap();
    let turn = client
        .state(CallOptions::default())
        .await
        .unwrap()
        .data
        .active_turn_id
        .unwrap();
    call.text("measured");
    call.usage(
        Usage::new(100, 20, 0)
            .with_cache_read_tokens(Some(40))
            .with_provider_token_parts(Some(140), Some(20)),
    );
    call.finish();
    real_bounded(client.wait_turn(turn, CallOptions::default()))
        .await
        .unwrap();
}

#[tokio::test]
async fn scoped_usage_query_reuses_reads_without_loading_transcript_history() {
    let mut native = NativeHost::new().await;
    for _ in 0..3 {
        complete_turn(&mut native).await;
    }
    let target = native.target.clone();
    let client = native.client.session(target.clone());
    let info = client.info(CallOptions::default()).await.unwrap();
    let state = client.state(CallOptions::default()).await.unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::channel(128);
    let mut app = App::new(native.client.clone(), tx, std::env::temp_dir());
    app.resident
        .insert(crate::app::Session::new(info, state, 1, client));
    app.resident.select(Some(1));
    app.load_session_usage(target.clone(), false);
    let read = app.usage_cache.session_task.as_ref().unwrap().1;
    app.load_session_usage(target.clone(), false);
    assert_eq!(app.usage_cache.session_task.as_ref().unwrap().1, read);
    while app.usage_reading(&target) {
        app.on_msg(real_bounded(rx.recv()).await.unwrap());
    }
    assert_eq!(app.session_usage_result(&target).unwrap().requests_total, 3);
    assert!(
        app.resident
            .current()
            .unwrap()
            .transcript
            .blocks()
            .is_empty()
    );
    app.load_session_usage(target.clone(), false);
    assert!(!app.usage_reading(&target));
    app.overlay = Overlay::Usage(UsageOverlay::new(UsageTab::Session));
    app.refresh_usage_for(&SessionRef {
        agent_id: target.agent_id.clone(),
        session_id: "00000000000000000099".parse().unwrap(),
    });
    assert!(
        app.usage_cache.scan_task.is_none(),
        "unrelated Session cannot invalidate the visible tree"
    );
    app.overlay = Overlay::None;

    // A burst coalesces into one follow-up; its older result cannot overwrite it.
    app.load_session_usage(target.clone(), true);
    let old = app.usage_cache.session_task.as_ref().unwrap().1;
    for _ in 0..10 {
        app.load_session_usage(target.clone(), true);
    }
    assert_eq!(app.usage_cache.session_task.as_ref().unwrap().1, old);
    let mut replies = 0;
    while app.usage_reading(&target) {
        let message = real_bounded(rx.recv()).await.unwrap();
        replies += usize::from(matches!(message, Msg::UsageSessionLoaded { .. }));
        app.on_msg(message);
    }
    assert_eq!(replies, 2);
    app.on_usage_session_loaded(old, target.clone(), Err("stale".to_owned()), None, None);
    assert_eq!(app.session_usage_result(&target).unwrap().requests_total, 3);
    app.load_session_usage(target.clone(), true);
    let failing = app.usage_cache.session_task.as_ref().unwrap().1;
    app.on_usage_session_loaded(
        failing,
        target.clone(),
        Err("fixture failure".into()),
        None,
        None,
    );
    assert!(!app.usage_complete(&target));
    assert!(matches!(
        app.usage_cache.sessions[&target].state,
        UsageQueryState::Failed
    ));
    app.load_session_usage(target.clone(), true);
    while app.usage_reading(&target) {
        app.on_msg(real_bounded(rx.recv()).await.unwrap());
    }
    assert_eq!(app.session_usage_result(&target).unwrap().requests_total, 3);
    drop(app);
    native.finish().await;
}

#[test]
fn usage_target_selection_follows_session_identity_not_task_order_or_label() {
    let a = SessionRef {
        agent_id: "00000000000000000001".parse().unwrap(),
        session_id: "00000000000000000002".parse().unwrap(),
    };
    let b = SessionRef {
        agent_id: a.agent_id.clone(),
        session_id: "00000000000000000003".parse().unwrap(),
    };
    let child = |target, label: &str| UsageSessionTarget::Subagent {
        target,
        label: label.into(),
        ephemeral: false,
    };
    let mut targets = vec![
        UsageSessionTarget::Main,
        child(a.clone(), "A"),
        child(b.clone(), "B"),
        UsageSessionTarget::Combined { subagents: 2 },
    ];
    let selected = targets[1].key();
    targets.swap(1, 2); // Status ordering changed while A finished and B started.
    targets[2] = child(a, "A renamed");
    assert_eq!(selected.index(&targets), 2);
    assert_eq!(targets[selected.index(&targets)].key(), selected);
    targets.remove(1);
    assert_eq!(selected.index(&targets), 1);
    assert_eq!(UsageTargetKey::Combined.index(&targets), 2);
    targets.remove(1);
    assert_eq!(
        selected.index(&targets),
        0,
        "missing target falls back to Main, not its old row occupant"
    );
}
