use minicore_host_core::{ActivityEvent, ObservationEvent};
use minicore_host_protocol::{
    ModelOutputIdentity, NullablePatch, OutputDelta, SessionIdentity, SessionUpdateChanges,
    TurnIdentity,
};
use tokio::sync::mpsc;

use crate::app::{App, LaunchSettings, Msg, SessionOp, tasks};
use crate::testing::{NativeHost, real_bounded};

#[tokio::test]
async fn cold_open_reuses_current_context_and_refreshes_only_a_stale_snapshot() {
    let native = real_bounded(NativeHost::new()).await;
    let (tx, _messages) = mpsc::channel(tasks::MESSAGE_CAPACITY);
    let mut app = App::new(native.client.clone(), tx, std::env::temp_dir());
    let opened = real_bounded(tasks::open(
        native.client.clone(),
        native.target.clone(),
        LaunchSettings::default(),
        None,
    ))
    .await
    .unwrap();
    let context_revision = opened.context.data.controller_revision;
    let epoch = app.install_opened(*opened, false);
    let session = app.resident.get(epoch).unwrap();
    assert_eq!(
        session.context.as_ref().unwrap().data.controller_revision,
        context_revision
    );
    assert!(
        !session.context_gate.loading,
        "current open snapshot needs no second query"
    );
    drop(app);

    // Info and context can straddle a committed configuration update.
    let (tx, mut messages) = mpsc::channel(tasks::MESSAGE_CAPACITY);
    let mut app = App::new(native.client.clone(), tx, std::env::temp_dir());
    let mut opened = real_bounded(tasks::open(
        native.client.clone(),
        native.target.clone(),
        LaunchSettings::default(),
        None,
    ))
    .await
    .unwrap();
    let client = native.client.session(&native.target.session_id);
    real_bounded(tasks::update(
        &client,
        minicore_host_protocol::BindingExpectation::Current {},
        opened.info.config_revision,
        SessionUpdateChanges {
            title: NullablePatch::Set("renamed while opening".into()),
            ..Default::default()
        },
    ))
    .await
    .unwrap();
    opened.context = client.context(tasks::options()).await.unwrap();
    let epoch = app.install_opened(*opened, false);
    real_bounded(async {
        while app.resident.get(epoch).unwrap().info.title.as_deref()
            != Some("renamed while opening")
        {
            app.on_msg(messages.recv().await.unwrap());
        }
    })
    .await;
    drop(app);

    // A global state update can arrive between the open read and installation.
    let (tx, _messages) = mpsc::channel(tasks::MESSAGE_CAPACITY);
    let mut app = App::new(native.client.clone(), tx, std::env::temp_dir());
    let opened = real_bounded(tasks::open(
        native.client.clone(),
        native.target.clone(),
        LaunchSettings::default(),
        None,
    ))
    .await
    .unwrap();
    let mut newer = opened.state.clone();
    newer.data.controller_revision += 1;
    app.nav.pending_states.insert(native.target.clone(), newer);
    let epoch = app.install_opened(*opened, false);
    assert!(
        app.resident.get(epoch).unwrap().context_gate.loading,
        "newer state still triggers catch-up"
    );
    drop(app);
    native.finish().await;
}

#[tokio::test]
async fn unrelated_global_outputs_do_not_request_frames_but_session_events_still_do() {
    let mut h = super::harness::Harness::opened().await;
    let session = h.app.resident.current().unwrap();
    let epoch = session.epoch;
    let source = ModelOutputIdentity {
        turn: TurnIdentity {
            session: SessionIdentity {
                host_id: session.state.host_id.clone(),
                host_incarnation: session.state.host_incarnation.clone(),
                agent_id: session.info.agent_id.clone(),
                session_id: session.info.id.clone(),
            },
            turn_id: "00000000000000000001".parse().unwrap(),
            load_id: session.state.data.load_id.clone(),
        },
        response_index: 0,
    };
    let event = ObservationEvent::Activity(ActivityEvent::ModelOutput {
        source,
        data: OutputDelta {
            channel: "text".into(),
            start: 0,
            end: 1,
            text: "x".into(),
        },
    });
    let before = h.app.resident.current().unwrap().transcript.len();
    h.app.terminal_bytes();
    h.app.feedback.ring = true;
    for _ in 0..10_000 {
        assert!(!h.app.on_msg(Msg::HostObserved(Box::new(event.clone()))));
    }
    assert_eq!(h.app.resident.current().unwrap().transcript.len(), before);
    // Deferring title/bell output until a frame (or quit) must not eat a bell.
    assert!(h.app.feedback.ring);
    h.app.feedback.quit = true;
    assert_eq!(h.app.terminal_bytes(), "\x07");
    assert_eq!(h.app.terminal_bytes(), "");
    h.app.feedback.quit = false;
    let generation = h.app.resident.current().unwrap().subscription_generation;
    assert!(h.app.on_msg(Msg::Session(
        epoch,
        Box::new(SessionOp::Observed {
            generation,
            event: Box::new(event),
        })
    )));
    h.finish().await;
}

#[tokio::test]
async fn catalog_batch_preserves_running_selection_and_draft_with_stale_list_facts() {
    use minicore_host_protocol::SessionStatus;

    let mut h = super::harness::Harness::opened().await;
    let target = h.another_session().await;
    let other = h.another_session().await;
    h.until(|app| app.session_summary(&target).is_some() && app.session_summary(&other).is_some())
        .await;

    h.app.open_sessions_sidebar();
    let sidebar = h.app.sessions_sidebar_mut().unwrap();
    sidebar.scope = crate::app::overlay::SessionScope::Active;
    sidebar.selected_target = Some(target.clone());
    sidebar.focus = crate::app::TaskFocus::Composer;
    h.app.composer.set_text("keep the pending draft");

    // List arrives out of date; the two observations put the rows into their
    // final Running scope. Do not navigate through the intermediate list.
    let mut agents = h.app.catalog.agents.clone();
    for row in agents.iter_mut().flat_map(|agent| &mut agent.sessions) {
        if row.id == other.session_id {
            row.status = SessionStatus::Running;
        }
    }
    for (reference, status) in [
        (target.clone(), SessionStatus::Running),
        (other.clone(), SessionStatus::Idle),
    ] {
        let mut snapshot = h
            .native
            .client
            .session(&reference.session_id)
            .state(tasks::options())
            .await
            .unwrap();
        snapshot.data.status = status;
        h.app.nav.pending_states.insert(reference, snapshot);
    }

    let generation = h.app.nav.open_generation;
    h.app.on_msg(Msg::Catalogs(Ok(crate::app::Ready {
        agents,
        config: None,
        selected_agent: None,
    })));
    assert_eq!(h.app.nav.open_generation, generation);
    assert_eq!(h.app.composer.text(), "keep the pending draft");
    assert_eq!(
        h.app.session_summary(&target).unwrap().status,
        SessionStatus::Running
    );
    assert_eq!(
        h.app.session_summary(&other).unwrap().status,
        SessionStatus::Idle
    );
    let sidebar = h.app.sessions_sidebar().unwrap();
    assert_eq!(sidebar.selected_target.as_ref(), Some(&target));
    assert_eq!(sidebar.focus, crate::app::TaskFocus::Composer);
    h.finish().await;
}

#[tokio::test]
async fn catalog_batch_does_not_restore_a_confirmed_removal_from_resident_facts() {
    use minicore_host_protocol::{DataDeletion, SessionDeletionState};

    let mut h = super::harness::Harness::opened().await;
    let target = h.native.target.clone();
    let mut removed = h.app.resident.current().unwrap().state.clone();
    removed.data.deletion = Some(SessionDeletionState {
        close: true,
        data: DataDeletion::Deleted {},
    });
    h.app.nav.pending_states.insert(target.clone(), removed);
    let agents = h.app.catalog.agents.clone();
    assert!(h.app.session_summary(&target).is_some());
    h.app.on_msg(Msg::Catalogs(Ok(crate::app::Ready {
        agents,
        config: None,
        selected_agent: None,
    })));
    assert!(h.app.session_summary(&target).is_none());
    h.finish().await;
}
