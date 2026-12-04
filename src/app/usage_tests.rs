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
    call.usage(Usage::new(100, 20, 0).with_cache_read_tokens(Some(40)));
    call.finish();
    real_bounded(client.wait_turn(turn, CallOptions::default()))
        .await
        .unwrap();
}

fn assert_same_usage(actual: &SessionRollup, expected: &SessionRollup) {
    assert_eq!(actual.covered_through, expected.covered_through);
    assert_eq!(actual.messages, expected.messages);
    assert_eq!(actual.llm_ok, expected.llm_ok);
    assert_eq!(actual.llm_failed, expected.llm_failed);
    assert_eq!(actual.tools, expected.tools);
    let mut actual = actual.requests.clone();
    let mut expected = expected.requests.clone();
    actual.sort_by_key(|request| request.position);
    expected.sort_by_key(|request| request.position);
    assert_eq!(actual, expected);
}

#[tokio::test]
async fn shared_usage_reader_skips_covered_history_and_merges_a_sparse_live_tail() {
    let mut native = NativeHost::new().await;
    for _ in 0..70 {
        complete_turn(&mut native).await;
    }
    let target = native.target.clone();
    let client = native.client.session(target.clone());
    let info = client.info(CallOptions::default()).await.unwrap();
    let state = client.state(CallOptions::default()).await.unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::channel(128);
    let mut app = App::new(native.client.clone(), tx, std::env::temp_dir());
    app.resident
        .insert(crate::app::Session::new(info, state, 1, client.clone()));
    app.resident.select(Some(1));

    let mut pages = 0;
    app.load_usage_history(target.clone());
    app.load_usage_history(target.clone()); // Tasks and /usage can ask for the same read.
    while app.usage_reading(&target) {
        let msg = real_bounded(rx.recv()).await.unwrap();
        pages += usize::from(matches!(msg, Msg::UsagePage(..)));
        app.on_msg(msg);
    }
    assert_eq!(pages, 2);
    let completed = &app.usage_cache.rollups[&target];
    assert_eq!(completed.requests.len(), 70);
    let source = completed.source.clone().unwrap();
    let end = completed.covered_through;
    app.resident.current_mut().unwrap().history_upper_bound = end;
    app.load_usage_history(target.clone());
    assert!(!app.usage_reading(&target)); // No new page for unchanged history.

    complete_turn(&mut native).await;
    let tail = HistoryWindow::tail(&client, 1).await.unwrap();
    let live = tail.items.last().unwrap().clone();
    assert!(live.position > end);
    app.resident.current_mut().unwrap().history_upper_bound = tail.upper_bound;
    app.load_usage_history(target.clone());
    let read = app.usage_cache.history_task.as_ref().unwrap().1;
    let revision = app.usage_cache.revision;
    let mut previous = source.clone();
    previous.host_incarnation = minicore_host_protocol::HostIncarnation::new().unwrap();
    app.on_usage_page(read + 1, source.clone(), std::slice::from_ref(&live));
    app.on_usage_page(read, previous, std::slice::from_ref(&live));
    assert_eq!(app.usage_cache.revision, revision);
    app.ingest_usage_records(1, &[live]); // Live tail arrives before the missing records.
    let mut pages = 0;
    while app.usage_reading(&target) {
        let msg = real_bounded(rx.recv()).await.unwrap();
        pages += usize::from(matches!(msg, Msg::UsagePage(..)));
        app.on_msg(msg);
    }
    assert_eq!(pages, 1);
    let mut authoritative = SessionRollup::default();
    read_usage_history(&client, None, |source, page| {
        authoritative.bind_source(&source);
        authoritative.ingest(&page, Some("fixture/gated"));
        std::future::ready(())
    })
    .await
    .unwrap();
    assert_same_usage(&app.usage_cache.rollups[&target], &authoritative);
    assert_eq!(
        app.usage_cache.rollups[&target].tokens.counts(),
        authoritative.tokens.counts()
    );
    // An obsolete completion must not change the current incarnation or total.
    app.resident.current_mut().unwrap().state.host_incarnation =
        minicore_host_protocol::HostIncarnation::new().unwrap();
    app.on_usage_page(read, source, &[]);
    assert!(!app.usage_complete(&target));
    assert_same_usage(&app.usage_cache.rollups[&target], &authoritative);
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
