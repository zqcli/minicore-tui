use std::sync::Arc;

use crossterm::event::KeyCode;
use minicore_host::HostClient;
use minicore_host_core::{Host, HostSettings, ResourceFuture, ResourceResolver};
use minicore_host_protocol::*;
use tokio::sync::{Notify, Semaphore, mpsc};

use super::harness::Harness;
use crate::app::{Action, App, Msg, SessionOp, tasks};
use crate::testing::real_bounded;

#[tokio::test(start_paused = true)]
async fn membership_change_cancels_destructive_session_confirmations() {
    use crate::app::Overlay;
    use minicore_host_core::StateEvent;
    for delete in [true, false] {
        let mut h = Harness::opened().await;
        let captured = h.app.resident.current().unwrap().target();
        if delete {
            h.ctrl(KeyCode::Char('r'));
            h.ctrl(KeyCode::Char('d'));
        } else {
            h.app.on_action(Action::ConfirmClose);
        }
        let Overlay::Confirm { action, .. } = &h.app.overlay else {
            panic!("expected confirmation")
        };
        assert!(
            matches!(action, Action::DeleteSession(target) | Action::CloseSession(target) if *target == captured)
        );
        let original = action.clone();
        h.app
            .on_host_state(StateEvent::Membership(SessionMembershipChanged {
                host_id: captured.host_id.clone(),
                host_incarnation: captured.incarnation.clone(),
                session_id: captured.session.session_id.clone(),
                agent_id: captured.session.agent_id.clone(),
                binding_revision: captured.binding_revision + 1,
                change: SessionMembershipChangeKind::Left {
                    to_agent_id: AgentId::new().unwrap(),
                },
            }));
        assert!(h.app.overlay.is_none());
        assert!(!h.app.target_matches(&captured));
        h.press(KeyCode::Char('y'));
        h.app.on_action(original);
        assert!(
            h.app
                .feedback
                .last_error
                .as_deref()
                .unwrap()
                .contains("action cancelled")
        );
        let state = h
            .native
            .client
            .session(&captured.session.session_id)
            .state(tasks::options())
            .await
            .unwrap();
        assert_eq!(state.data.lifecycle, SessionLifecycle::Open);
        h.finish().await;
    }
}

#[tokio::test(start_paused = true)]
async fn only_authoritative_reconcile_ids_survive_late_replies() {
    let mut h = Harness::opened().await;
    let session = h.app.resident.current().unwrap();
    let epoch = session.epoch;
    let mut snapshot = session.state.clone();
    let operation = OperationId::new().unwrap();
    snapshot.data.controller_revision += 1;
    snapshot.data.pending_reconcile_operation_id = Some(operation.clone());
    h.app.apply_snapshot(epoch, snapshot.clone());
    h.app.on_rebound(
        epoch,
        Err(CallError::Business(Fault::new(
            FaultKind::SessionReconcileRequired,
            "Existing operation pending",
        ))),
    );
    let session = h.app.resident.current().unwrap();
    assert_eq!(
        session.pending_reconcile,
        Some((snapshot.host_incarnation.clone(), operation))
    );
    let stale = session.info.clone();
    let generation = session.info_generation;
    let old_controller = snapshot.data.controller_revision;
    snapshot.data.controller_revision += 1;
    snapshot.data.pending_reconcile_operation_id = None;
    h.app.apply_snapshot(epoch, snapshot);
    h.app.install_info(epoch, generation, old_controller, stale);
    assert!(
        h.app
            .resident
            .current()
            .unwrap()
            .pending_reconcile
            .is_none()
    );
    h.finish().await;
}

fn assert_info_eq(
    actual: &minicore_host_core::SessionInfo,
    expected: &minicore_host_core::SessionInfo,
) {
    assert_eq!(
        serde_json::to_value(actual).unwrap(),
        serde_json::to_value(expected).unwrap()
    );
}

#[tokio::test(start_paused = true)]
async fn opening_from_subscription_baseline_preserves_newer_state_and_buffered_events() {
    use minicore_host_core::{ObservationEvent, StateEvent};

    for observed_before_install in [false, true] {
        let native = crate::testing::NativeHost::new().await;
        let target = native.target.clone();
        let client = native.client.session(&target.session_id);
        client
            .pause(
                minicore_host_protocol::BindingExpectation::Current {},
                OperationId::new().unwrap(),
                tasks::options(),
            )
            .await
            .unwrap();
        let opened = tasks::open(
            native.client.clone(),
            target.clone(),
            Default::default(),
            None,
        )
        .await
        .unwrap();
        assert_eq!(opened.state.data.scheduling, Scheduling::Paused);
        assert!(
            opened
                .subscription
                .result()
                .initial_states
                .iter()
                .any(|state| {
                    matches!(state, StateEvent::Session { source, data }
                if source.session_id == target.session_id
                    && data.controller_revision == opened.state.data.controller_revision)
                })
        );

        client
            .resume(
                minicore_host_protocol::BindingExpectation::Current {},
                OperationId::new().unwrap(),
                tasks::options(),
            )
            .await
            .unwrap();
        let latest = client.state(tasks::options()).await.unwrap();
        assert!(latest.data.controller_revision > opened.state.data.controller_revision);
        let (tx, messages) = mpsc::channel(tasks::MESSAGE_CAPACITY);
        let mut app = App::new(native.client.clone(), tx, std::env::temp_dir());
        if observed_before_install {
            app.on_msg(Msg::HostObserved(Box::new(ObservationEvent::State(
                StateEvent::Session {
                    source: SessionIdentity {
                        host_id: latest.host_id.clone(),
                        host_incarnation: latest.host_incarnation.clone(),
                        agent_id: target.agent_id.clone(),
                        session_id: target.session_id.clone(),
                    },
                    data: Box::new(latest.data.clone()),
                },
            ))));
        }
        let epoch = app.install_opened(*opened, true);
        if observed_before_install {
            assert!(
                !app.session_mut(epoch).paused(),
                "the older baseline cannot roll back Host state"
            );
        }
        let mut h = Harness {
            app,
            native,
            messages,
        };
        h.until(|app| {
            let session = app.resident.current().unwrap();
            !session.paused()
                && session.state.data.controller_revision == latest.data.controller_revision
        })
        .await;
        h.finish().await;
    }
}

#[tokio::test]
async fn inline_rename_keeps_the_visible_target_until_save_or_cancel() {
    use crate::app::{TaskFocus, overlay::SessionScope};
    use crossterm::event::{KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};

    let mut h = Harness::opened().await;
    let original = h.native.target.clone();
    let other = h.another_session().await;
    h.app.refresh_catalogs();
    h.until(|app| app.session_summary(&other).is_some()).await;
    h.ctrl(KeyCode::Char('r'));
    h.press(KeyCode::Right);
    h.ctrl(KeyCode::Char('n'));
    h.ctrl(KeyCode::Char('u'));
    h.type_text("Keep A");
    h.screen(120, 24);
    let sb = h.app.sessions_sidebar().unwrap();
    assert_eq!(sb.focus, TaskFocus::List);
    let list = sb.hit.list_area;
    let tab = sb
        .tab_hits
        .iter()
        .find(|(_, scope)| *scope == SessionScope::Active)
        .unwrap()
        .0;
    let composer = h.app.hits.composer_area;
    for (column, row) in [
        (
            list.x + 1,
            list.y + sb.hit.list_header_rows + sb.hit.item_height as u16,
        ),
        (tab.x, tab.y),
        (composer.x, composer.y),
    ] {
        for kind in [
            MouseEventKind::Down(MouseButton::Left),
            MouseEventKind::Up(MouseButton::Left),
        ] {
            h.app.on_mouse(MouseEvent {
                kind,
                column,
                row,
                modifiers: KeyModifiers::NONE,
            });
        }
    }
    h.press(KeyCode::Down);
    h.key(KeyCode::BackTab, KeyModifiers::SHIFT);
    let sb = h.app.sessions_sidebar().unwrap();
    assert_eq!(sb.scope, SessionScope::All);
    assert_eq!(sb.focus, TaskFocus::List);
    assert_eq!(sb.selected_target.as_ref(), Some(&original));
    assert_eq!(h.app.resident.current().unwrap().address(), original);
    assert!(
        matches!(h.app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        Some(Action::RenameSession { target, title }) if target.session == original && title == "Keep A")
    );

    h.ctrl(KeyCode::Char('n'));
    h.app.sessions_sidebar_mut().unwrap().rows.reverse();
    h.app.reconcile_sessions_sidebar();
    assert!(h.app.sessions_sidebar().unwrap().renaming.is_some());
    h.app
        .sessions_sidebar_mut()
        .unwrap()
        .rows
        .retain(|row| row != &original);
    h.app.reconcile_sessions_sidebar();
    assert!(h.app.sessions_sidebar().unwrap().renaming.is_none());
    h.finish().await;
}

async fn rename_refreshes_metadata(navigate: bool) {
    let mut h = Harness::opened().await;
    let original = h.native.target.clone();
    let other = h.another_session().await;
    h.open(&other).await;
    let other_info = h.app.resident.current().unwrap().info.clone();
    h.open(&original).await;
    let old_info = h.app.resident.current().unwrap().info.clone();
    h.app.composer.set_text("/rename Updated title");
    h.press(KeyCode::Enter);
    // Hold the actual completion so navigation deterministically precedes it.
    let completion = real_bounded(async {
        loop {
            let message = h.messages.recv().await.unwrap();
            match message {
                Msg::SessionRenamed(_, Ok(())) | Msg::RefreshCatalogs(Ok(())) => break message,
                Msg::SessionRenamed(_, Err(error)) | Msg::RefreshCatalogs(Err(error)) => {
                    panic!("rename failed: {error}")
                }
                _ => {
                    h.app.on_msg(message);
                }
            }
        }
    })
    .await;
    if navigate {
        h.open(&other).await;
    }
    assert_eq!(
        h.app.resident.find(&original).unwrap().info.title,
        old_info.title
    );
    h.app.on_msg(completion);
    // A receipt requests a read; it must not synthesize metadata or control state.
    assert_eq!(
        h.app.resident.find(&original).unwrap().info.title,
        old_info.title
    );
    h.until(|app| {
        app.sessions().any(|session| {
            session.id == original.session_id && session.title.as_deref() == Some("Updated title")
        }) && app.resident.find(&original).unwrap().info.title.as_deref() == Some("Updated title")
    })
    .await;
    let native = h
        .native
        .client
        .session(&original.session_id)
        .info(tasks::options())
        .await
        .unwrap();
    assert_info_eq(&h.app.resident.find(&original).unwrap().info, &native);
    assert_info_eq(&h.app.resident.find(&other).unwrap().info, &other_info);
    let expected = if navigate { &other } else { &original };
    assert_eq!(&h.app.resident.current().unwrap().address(), expected);
    h.open(&original).await;
    h.app.composer.set_text("/session");
    h.press(KeyCode::Enter);
    assert!(matches!(
        h.app.overlay,
        crate::app::Overlay::SessionInfo { .. }
    ));
    assert_eq!(
        h.app.resident.current().unwrap().info.title.as_deref(),
        Some("Updated title")
    );
    h.finish().await;
}

#[tokio::test(start_paused = true)]
async fn rename_refreshes_resident_metadata_and_reselection() {
    rename_refreshes_metadata(false).await;
}

#[tokio::test(start_paused = true)]
async fn rename_refreshes_original_metadata_after_navigation() {
    rename_refreshes_metadata(true).await;
}

#[tokio::test(start_paused = true)]
async fn failed_rename_preserves_resident_metadata() {
    let mut h = Harness::opened().await;
    let before = h.app.resident.current().unwrap().info.clone();
    h.app.on_action(Action::RenameSession {
        target: crate::app::resident::Target {
            session: SessionRef {
                agent_id: before.agent_id.clone(),
                session_id: SessionId::new().unwrap(),
            },
            ..h.app.resident.current().unwrap().target()
        },
        title: "Must not leak".into(),
    });
    h.until(|app| {
        app.feedback
            .notices
            .iter()
            .any(|notice| notice.level == crate::app::NoticeLevel::Error)
    })
    .await;
    assert_info_eq(&h.app.resident.current().unwrap().info, &before);
    assert_info_eq(
        &h.native
            .client
            .session(&h.native.target.session_id)
            .info(tasks::options())
            .await
            .unwrap(),
        &before,
    );
    h.finish().await;
}

#[tokio::test(start_paused = true)]
async fn reasoning_arguments_distinguish_picker_valid_and_invalid_values() {
    let mut h = Harness::opened().await;
    let before = h.app.resident.current().unwrap().info.clone();
    h.app.composer.set_text("/reasoning");
    h.press(KeyCode::Enter);
    assert!(matches!(
        h.app.overlay,
        crate::app::Overlay::Reasoning { .. }
    ));
    h.press(KeyCode::Esc);
    for (command, expected) in [
        (
            "/reasoning invalid-not-a-level",
            "auto|disabled|low|medium|high|xhigh|max|ultra",
        ),
        ("/theme invalid-not-a-theme", "dark|light"),
        ("/approval invalid-not-a-mode", "ask|auto"),
    ] {
        let theme = h.app.view.theme;
        h.app.composer.set_text(command);
        h.press(KeyCode::Enter);
        assert!(matches!(h.app.overlay, crate::app::Overlay::None));
        let notice = h
            .app
            .feedback
            .notices
            .back()
            .expect("invalid argument needs a usage notice");
        // A usage mistake keeps the draft and is not an operation error.
        assert_eq!(notice.level, crate::app::NoticeLevel::Usage);
        assert_eq!(h.app.composer.text(), command);
        assert!(notice.text.contains(expected), "{}", notice.text);
        assert_eq!(h.app.view.theme, theme);
        assert_info_eq(&h.app.resident.current().unwrap().info, &before);
        assert_info_eq(
            &h.native
                .client
                .session(&h.native.target.session_id)
                .info(tasks::options())
                .await
                .unwrap(),
            &before,
        );
    }
    h.app.composer.set_text("/reasoning auto");
    h.press(KeyCode::Enter);
    h.until(|app| app.resident.current().unwrap().info.config_revision > before.config_revision)
        .await;
    assert_eq!(h.app.reasoning(), Some(ReasoningPreference::Auto));
    assert_info_eq(
        &h.native
            .client
            .session(&h.native.target.session_id)
            .info(tasks::options())
            .await
            .unwrap(),
        &h.app.resident.current().unwrap().info,
    );
    h.finish().await;
}

fn agent_ref(client: &HostClient, agent_id: AgentId) -> AgentRef {
    AgentRef {
        host_id: client.initial_info().host_id.clone(),
        agent_id,
    }
}

async fn memory_agent(client: &HostClient, name: &str, config: AgentConfig) -> SessionRef {
    let receipt = client
        .create_agent(
            AgentCreate {
                operation_id: OperationId::new().unwrap(),
                name: name.into(),
                mode: StorageMode::Memory,
                config,
                initial_message: None,
            },
            tasks::options(),
        )
        .await
        .unwrap();
    SessionRef {
        agent_id: receipt.agent_id.unwrap(),
        session_id: receipt.session_id.unwrap(),
    }
}

struct GatedPreparationDouble {
    entered: Notify,
    release: Semaphore,
}

impl ResourceResolver for GatedPreparationDouble {
    fn validate(&self, _: &SessionConfig) -> Result<(), Fault> {
        Ok(())
    }

    fn resolve<'a>(&'a self, _: &'a SessionConfig) -> ResourceFuture<'a> {
        Box::pin(async move {
            self.entered.notify_one();
            self.release.acquire().await.unwrap().forget();
            Err(Fault::new(
                FaultKind::SessionResourceMissing,
                "fixture preparation released without a model",
            ))
        })
    }
}

pub(super) async fn until(
    app: &mut App,
    messages: &mut mpsc::Receiver<Msg>,
    ready: impl Fn(&App) -> bool,
) {
    real_bounded(async {
        while !ready(app) {
            app.on_msg(messages.recv().await.expect("App message stream ended"));
            assert!(app.feedback.fatal.is_none(), "{:?}", app.feedback.fatal);
        }
    })
    .await;
}

async fn take_agent_created(
    app: &mut App,
    messages: &mut mpsc::Receiver<Msg>,
) -> (Msg, SessionRef) {
    real_bounded(async {
        loop {
            let message = messages.recv().await.expect("Agent creation result");
            match &message {
                Msg::AgentCreated(_, Ok(target)) => {
                    let target = target.clone();
                    return (message, target);
                }
                Msg::AgentCreated(_, Err(error)) => panic!("Agent creation failed: {error}"),
                _ => {
                    app.on_msg(message);
                }
            }
        }
    })
    .await
}

pub(super) async fn finish_host(
    mut app: App,
    mut messages: mpsc::Receiver<Msg>,
    host: Arc<Host>,
    client: HostClient,
) {
    messages.close();
    app.host.local_files.finish().await;
    drop(app);
    crate::testing::finish_host(&host, &client).await;
}

#[tokio::test(start_paused = true)]
async fn stopping_agent_stays_stopping_until_its_owned_preparation_settles() {
    let resources = Arc::new(GatedPreparationDouble {
        entered: Notify::new(),
        release: Semaphore::new(0),
    });
    let host = Host::memory(resources.clone()).unwrap();
    let client = HostClient::in_process(host.clone()).unwrap();
    let target = memory_agent(&client, "Preparing Agent", AgentConfig::default()).await;
    let owner = agent_ref(&client, target.agent_id.clone());
    let (tx, mut messages) = mpsc::channel(tasks::MESSAGE_CAPACITY);
    let mut app = App::new(client.clone(), tx, std::env::temp_dir());
    app.on_msg(Msg::Ready(
        tasks::catalogs(&client, Some(target.agent_id.clone()), true).await,
    ));
    let message_id = MessageId::new().unwrap();
    client
        .session(&target.session_id)
        .send(
            minicore_host_protocol::BindingExpectation::Current {},
            MessageInput {
                message_id: message_id.clone(),
                mode: MessageMode::FollowUp,
                text: "wait for the selected resources".into(),
                in_reply_to: None,
            },
            tasks::options(),
        )
        .await
        .unwrap();
    real_bounded(resources.entered.notified()).await;

    app.on_action(Action::StopAgent);
    until(&mut app, &mut messages, |app| {
        app.catalog
            .agents
            .iter()
            .any(|agent| agent.id == target.agent_id && agent.lifecycle == AgentLifecycle::Stopping)
    })
    .await;
    let native = client.agent(owner.clone(), tasks::options()).await.unwrap();
    assert_eq!(native.info.lifecycle, AgentLifecycle::Stopping);
    assert!(native.sessions[0].owned_work.preparing);
    assert_eq!(native.sessions[0].next_turn, 1);
    assert!(
        app.catalog
            .agents
            .iter()
            .all(|agent| agent.lifecycle != AgentLifecycle::Stopped)
    );

    resources.release.add_permits(1);
    until(&mut app, &mut messages, |app| {
        app.catalog
            .agents
            .iter()
            .any(|agent| agent.id == target.agent_id && agent.lifecycle == AgentLifecycle::Stopped)
    })
    .await;
    let native = client.agent(owner, tasks::options()).await.unwrap();
    assert_eq!(native.info.lifecycle, AgentLifecycle::Stopped);
    assert!(!native.sessions[0].owned_work.preparing);
    assert_eq!(native.sessions[0].next_turn, 1);

    // The preserved input cannot drain while this Agent is stopped.
    client
        .session(target.session_id)
        .remove_input(
            minicore_host_protocol::BindingExpectation::Current {},
            OperationId::new().unwrap(),
            message_id,
            None,
            tasks::options(),
        )
        .await
        .unwrap();
    finish_host(app, messages, host, client).await;
}

#[tokio::test(start_paused = true)]
async fn config_refresh_after_reload_or_resubscribe_survives_an_active_agent_catalog_read() {
    use minicore_host_core::ModelDescription;

    for resubscribe in [false, true] {
        let mut h = Harness::opened().await;
        h.until(|app| !app.catalog.loading).await;
        let cached = ModelDescription {
            model: "fixture/cached".parse().unwrap(),
            provider: "fixture".into(),
            context_window: 8192,
            supported_reasoning: Vec::new(),
            default_reasoning: None,
            supports_tools: true,
            supports_web_search: false,
            web_search: None,
            stream: None,
        };
        h.app.catalog.models = vec![cached.clone()];
        h.app.catalog.networks.clear();
        h.app.refresh_catalogs();
        let ordinary = real_bounded(async {
            loop {
                let message = h.messages.recv().await.unwrap();
                if let Msg::Catalogs(result) = &message {
                    assert!(result.as_ref().unwrap().config.is_none());
                    break message;
                }
                h.app.on_msg(message);
            }
        })
        .await;
        if resubscribe {
            let subscription = h
                .native
                .client
                .subscribe(
                    SubscribeRequest {
                        scope: SubscriptionScope::Host {
                            host_id: h.native.client.initial_info().host_id.clone(),
                        },
                        categories: [EventCategory::State].into(),
                    },
                    tasks::options(),
                )
                .await
                .unwrap();
            h.app
                .on_msg(Msg::HostBaseline(subscription.result().clone()));
        } else {
            h.app
                .on_msg(Msg::Reloaded(Ok(Box::new(crate::app::Reloaded {
                    result: HostReloadResult::Applied {
                        config_revision: ConfigRevision::default(),
                        agents: Vec::new(),
                    },
                    templates: None,
                }))));
        }
        h.app.on_msg(ordinary);
        assert_eq!(
            h.app.catalog.models,
            [cached],
            "Agent-only reads retain models"
        );
        assert!(h.app.catalog.networks.is_empty());
        h.until(|app| !app.catalog.loading).await;
        let config = h.native.client.config(tasks::options()).await.unwrap();
        assert_eq!(h.app.catalog.models, config.models);
        assert_eq!(h.app.catalog.providers, config.providers);
        assert_eq!(h.app.catalog.networks, config.networks);
        h.finish().await;
    }
}

#[tokio::test(start_paused = true)]
async fn network_selection_preserves_the_last_snapshot_when_its_refresh_fails() {
    use minicore_host_core::{
        HostConfig, ModelSettings, NetworkProfile, PreparedHostConfiguration, ProviderApi,
        ProviderSettings,
    };
    use std::collections::BTreeMap;

    let model: ModelRef = "fixture/network".parse().unwrap();
    let config = HostConfig {
        default_network: Some("edge".into()),
        network: BTreeMap::from([("edge".into(), NetworkProfile::default())]),
        providers: BTreeMap::from([(
            "fixture".into(),
            ProviderSettings {
                baseurl: "http://127.0.0.1".into(),
                api: ProviderApi::ChatCompletions,
                api_key_env: "MINICORE_UNUSED_FIXTURE_KEY".into(),
                request_timeout_ms: None,
                stream: None,
                network: Some("direct".into()),
                headers: Vec::new(),
            },
        )]),
        models: vec![ModelSettings {
            model: model.clone(),
            provider: "fixture".into(),
            provider_model: "network".into(),
            context_window: 8192,
            supported_reasoning: vec![ReasoningPreference::Auto],
            default_reasoning: None,
            supports_tools: false,
            web_search: None,
            stream: None,
        }],
        ..HostConfig::default()
    };
    let resources = Arc::new(GatedPreparationDouble {
        entered: Notify::new(),
        release: Semaphore::new(0),
    });
    let prepared = PreparedHostConfiguration::new(config, resources, Vec::new(), None).unwrap();
    let host = Host::memory_configured(prepared).unwrap();
    let client = HostClient::in_process(host.clone()).unwrap();
    let (tx, mut messages) = mpsc::channel(tasks::MESSAGE_CAPACITY);
    let mut app = App::new(client.clone(), tx.clone(), std::env::temp_dir());
    tasks::bootstrap(client.clone(), tx, None).await;
    until(&mut app, &mut messages, |app| app.feedback.ready).await;
    assert_eq!(app.effective_network(), None, "no selected model");
    app.on_action(Action::SetNetwork(Some("edge".into())));
    let notice = app.feedback.notices.back().unwrap();
    assert!(notice.text.contains("Select a model"));
    app.catalog.launch.model = Some(model);
    assert_eq!(app.effective_network(), Some("direct"));
    assert!(!app.has_network_override());
    app.on_action(Action::SetNetwork(Some("direct".into())));
    until(&mut app, &mut messages, |app| app.has_network_override()).await;
    assert_eq!(app.effective_network(), Some("direct"));
    app.on_action(Action::SetNetwork(Some("edge".into())));
    until(&mut app, &mut messages, |app| {
        app.effective_network() == Some("edge")
    })
    .await;
    let known = client.config(tasks::options()).await.unwrap();
    assert_eq!(known.selected_network, "edge");
    assert_eq!(app.model_default_network(), Some("direct"));
    assert_eq!(app.effective_network(), Some("edge"));

    // Close the connection between a confirmed native mutation and its read.
    let result = client
        .select_network(
            NetworkSelectRequest {
                provider: Some("fixture".into()),
                network: None,
            },
            tasks::options(),
        )
        .await
        .unwrap();
    assert_eq!(result.effective_network, "direct");
    client.close();
    let error = client.config(tasks::options()).await.unwrap_err();
    let details = crate::fault::call_error_details(&error);
    app.feedback.flash = None;
    let updated = crate::app::NetworkSelected {
        result,
        config: Err(details.clone()),
    };
    app.on_msg(Msg::NetworkSelected(Ok(Box::new(updated))));
    assert_eq!(app.catalog.models, known.models);
    assert_eq!(app.catalog.providers, known.providers);
    assert_eq!(app.catalog.networks, known.networks);
    assert!(app.feedback.flash.is_none());
    let error = app.feedback.last_error.as_deref().unwrap();
    assert!(error.contains("Network updated; config refresh failed"));
    assert!(error.contains("Network (fixture): direct (default)"));
    assert!(error.contains(&details));
    finish_host(app, messages, host, client).await;
}

#[tokio::test(start_paused = true)]
async fn catalog_mutations_share_one_reader_and_final_metadata_cannot_roll_back() {
    let mut h = Harness::opened().await;
    let target = h.another_session().await;
    h.open(&target).await;
    h.until(|app| !app.catalog.loading).await;
    h.app.refresh_catalogs();
    let old = real_bounded(async {
        loop {
            let message = h.messages.recv().await.unwrap();
            if matches!(message, Msg::Catalogs(_)) {
                break message;
            }
            h.app.on_msg(message);
        }
    })
    .await;
    assert!(h.app.catalog.loading);
    h.app.on_action(Action::RenameSession {
        target: h.app.capture_target(&target).unwrap(),
        title: "Final Session title".into(),
    });
    h.app.on_action(Action::RenameSession {
        target: h.app.capture_target(&h.native.target).unwrap(),
        title: "Original Session title".into(),
    });
    real_bounded(async {
        let mut requests = 0;
        while requests < 2 {
            let message = h.messages.recv().await.unwrap();
            match &message {
                Msg::SessionRenamed(_, Ok(())) => requests += 1,
                Msg::RefreshCatalogs(Err(error)) | Msg::SessionRenamed(_, Err(error)) => {
                    panic!("mutation failed: {error}")
                }
                Msg::Catalogs(_) => panic!("mutation bypassed the active catalog reader"),
                _ => {}
            }
            h.app.on_msg(message);
        }
    })
    .await;
    let native = h
        .native
        .client
        .agent(
            agent_ref(&h.native.client, target.agent_id.clone()),
            tasks::options(),
        )
        .await
        .unwrap();
    assert_eq!(
        native
            .sessions
            .iter()
            .find(|row| row.id == h.native.target.session_id)
            .unwrap()
            .title
            .as_deref(),
        Some("Original Session title")
    );
    assert_eq!(
        native
            .sessions
            .iter()
            .find(|row| row.id == target.session_id)
            .unwrap()
            .title
            .as_deref(),
        Some("Final Session title")
    );
    assert!(h.app.catalog.due);
    h.app.on_msg(old);
    assert!(h.app.catalog.loading);
    assert!(!h.app.catalog.due);

    real_bounded(async {
        let mut reads = 0;
        while h.app.catalog.loading {
            let message = h.messages.recv().await.unwrap();
            if let Msg::Catalogs(result) = &message {
                reads += 1;
                let catalog = result.as_ref().unwrap();
                assert_eq!(
                    catalog
                        .agents
                        .iter()
                        .flat_map(|agent| &agent.sessions)
                        .find(|row| row.id == h.native.target.session_id)
                        .unwrap()
                        .title
                        .as_deref(),
                    Some("Original Session title")
                );
                assert_eq!(
                    catalog
                        .agents
                        .iter()
                        .flat_map(|agent| &agent.sessions)
                        .find(|row| row.id == target.session_id && row.agent_id == target.agent_id)
                        .unwrap()
                        .title
                        .as_deref(),
                    Some("Final Session title")
                );
            }
            h.app.on_msg(message);
        }
        assert_eq!(
            reads, 1,
            "requests during one read need only one trailing read"
        );
    })
    .await;
    assert_eq!(
        h.app
            .sessions()
            .find(|row| row.id == target.session_id && row.agent_id == target.agent_id)
            .unwrap()
            .title
            .as_deref(),
        Some("Final Session title")
    );
    h.finish().await;
}

async fn take_workspace(h: &mut Harness) -> Msg {
    real_bounded(async {
        loop {
            let message = h.messages.recv().await.unwrap();
            if matches!(&message, Msg::Session(_, op) if matches!(op.as_ref(), SessionOp::Workspace { .. })) {
                return message;
            }
            h.app.on_msg(message);
        }
    })
    .await
}

#[tokio::test]
async fn workspace_reads_coalesce_and_follow_only_the_current_workspace_config() {
    let mut h = Harness::opened().await;
    let epoch = h.app.resident.current().unwrap().epoch;
    assert!(
        h.app
            .resident
            .current()
            .unwrap()
            .info
            .config
            .workspace
            .is_none()
    );
    h.app.refresh_workspace_for(epoch);
    assert!(!h.app.resident.current().unwrap().workspace_gate.loading);

    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    for (directory, branch) in [(&first, "first"), (&second, "second")] {
        let output = std::process::Command::new("git")
            .args(["init", "--quiet", "--initial-branch", branch])
            .arg(directory.path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    h.app.update_session(SessionConfigPatch {
        workspace: NullablePatch::Set(WorkspaceRef {
            path: first.path().to_str().unwrap().into(),
        }),
        ..SessionConfigPatch::default()
    });
    let old = take_workspace(&mut h).await;
    assert!(h.app.resident.current().unwrap().workspace_gate.loading);
    h.app.update_session(SessionConfigPatch {
        model: Some("fixture/during-read".parse().unwrap()),
        ..SessionConfigPatch::default()
    });
    h.until(|app| {
        app.resident.current().unwrap().info.config.model.as_str() == "fixture/during-read"
    })
    .await;
    assert!(!h.app.resident.current().unwrap().workspace_gate.due);
    h.app.on_msg(old);
    assert!(h.app.resident.current().unwrap().branch.is_none());
    assert!(h.app.resident.current().unwrap().workspace_gate.due);
    assert!(!h.app.resident.current().unwrap().workspace_gate.loading);
    let refreshed = take_workspace(&mut h).await;
    h.app.on_msg(refreshed);
    assert_eq!(
        h.app.resident.current().unwrap().branch.as_deref(),
        Some("first")
    );

    h.app.refresh_workspace_for(epoch);
    let old = take_workspace(&mut h).await;
    for _ in 0..4 {
        h.app.refresh_workspace_for(epoch);
    }
    assert!(h.app.resident.current().unwrap().workspace_gate.due);

    h.app.update_session(SessionConfigPatch {
        workspace: NullablePatch::Set(WorkspaceRef {
            path: second.path().to_str().unwrap().into(),
        }),
        ..SessionConfigPatch::default()
    });
    h.until(|app| {
        app.resident
            .current()
            .unwrap()
            .info
            .config
            .workspace
            .as_ref()
            .unwrap()
            .path
            == second.path().to_str().unwrap()
    })
    .await;
    h.app.on_msg(old);
    assert!(h.app.resident.current().unwrap().branch.is_none());
    assert!(!h.app.resident.current().unwrap().workspace_gate.loading);
    assert!(h.app.resident.current().unwrap().workspace_gate.due);
    let current = take_workspace(&mut h).await;
    h.app.on_msg(current);
    assert_eq!(
        h.app.resident.current().unwrap().branch.as_deref(),
        Some("second")
    );
    assert!(!h.app.resident.current().unwrap().workspace_gate.loading);

    h.app.update_session(SessionConfigPatch {
        model: Some("fixture/changed".parse().unwrap()),
        ..SessionConfigPatch::default()
    });
    h.until(|app| app.resident.current().unwrap().info.config.model.as_str() == "fixture/changed")
        .await;
    assert_eq!(
        h.app.resident.current().unwrap().branch.as_deref(),
        Some("second")
    );
    assert!(!h.app.resident.current().unwrap().workspace_gate.loading);

    h.app.update_session(SessionConfigPatch {
        workspace: NullablePatch::Clear,
        ..SessionConfigPatch::default()
    });
    h.until(|app| {
        app.resident
            .current()
            .unwrap()
            .info
            .config
            .workspace
            .is_none()
    })
    .await;
    h.app.refresh_workspace_for(epoch);
    assert!(h.app.resident.current().unwrap().branch.is_none());
    assert!(!h.app.resident.current().unwrap().workspace_gate.loading);
    assert!(!h.app.resident.current().unwrap().workspace_gate.due);
    h.finish().await;
}

#[tokio::test(start_paused = true)]
async fn deletion_refuses_a_changed_child_scope_without_deleting_new_sessions() {
    let mut h = Harness::opened().await;
    let original = h.native.target.clone();
    h.app.confirm_agent_delete(original.agent_id.clone());
    let added = h.another_session().await;
    h.press(KeyCode::Char('y'));
    h.until(|app| {
        app.feedback.notices.iter().any(|notice| {
            notice
                .text
                .contains("cascade scope must match retained Sessions")
        })
    })
    .await;
    let native = h
        .native
        .client
        .agent(
            agent_ref(&h.native.client, original.agent_id),
            tasks::options(),
        )
        .await
        .unwrap();
    assert_eq!(native.info.lifecycle, AgentLifecycle::Active);
    assert!(native.info.deletion.is_none());
    let mut actual: Vec<_> = native
        .sessions
        .into_iter()
        .map(|session| session.id)
        .collect();
    actual.sort();
    let mut expected = vec![original.session_id, added.session_id];
    expected.sort();
    assert_eq!(actual, expected);
    h.finish().await;
}

#[tokio::test(start_paused = true)]
async fn accepted_agent_deletion_reaches_actual_removal_without_manual_refresh() {
    let mut h = Harness::opened().await;
    let target = h.native.target.clone();
    h.app
        .composer
        .set_text("keep a model request active during deletion");
    h.app.on_action(Action::Submit { follow: false });
    let call = h.next_call().await;
    h.app.confirm_agent_delete(target.agent_id.clone());
    h.press(KeyCode::Char('y'));
    h.until(|app| {
        !app.catalog
            .agents
            .iter()
            .any(|agent| agent.id == target.agent_id)
    })
    .await;
    assert!(matches!(
        h.native.client.agent(agent_ref(&h.native.client, target.agent_id), tasks::options()).await,
        Err(CallError::Business(fault)) if fault.kind() == Some(FaultKind::HostAgentNotFound)
    ));
    assert!(call.context.cancellation.is_cancelled());
    assert!(h.app.resident.current().is_none());
    drop(call);
    h.finish().await;
}

#[tokio::test]
async fn agent_creation_opens_its_initial_session_and_late_results_preserve_navigation() {
    let directory = tempfile::tempdir().unwrap();
    let resources = Arc::new(GatedPreparationDouble {
        entered: Notify::new(),
        release: Semaphore::new(0),
    });
    let host = Host::open_persistent(
        directory.path(),
        HostSettings {
            name: "Agent creation fixture".into(),
        },
        resources,
    )
    .await
    .unwrap();
    let client = HostClient::in_process(host.clone()).unwrap();
    let (tx, mut messages) = mpsc::channel(tasks::MESSAGE_CAPACITY);
    let mut app = App::new(client.clone(), tx, directory.path().to_path_buf());
    tasks::bootstrap(client.clone(), app.host.tx.clone(), None).await;
    until(&mut app, &mut messages, |app| app.feedback.ready).await;
    app.on_action(Action::CreateAgent("No source".into()));
    assert!(
        app.feedback
            .notices
            .back()
            .unwrap()
            .text
            .contains("Select an Agent to copy")
    );
    assert!(
        tasks::catalogs(&client, None, false)
            .await
            .unwrap()
            .agents
            .is_empty()
    );

    let mut source_config = AgentConfig::default();
    source_config.role.instructions = "Source Role instructions".into();
    source_config.instructions = "Source Agent instructions".into();
    let source = tasks::create_agent(
        &client,
        "Source Agent".into(),
        source_config.clone(),
        SessionOverrides(SessionConfigPatch {
            instructions: Some("Session-only instructions".into()),
            ..Default::default()
        }),
    )
    .await
    .unwrap();
    app.on_msg(Msg::Catalogs(
        tasks::catalogs(&client, Some(source.agent_id), false).await,
    ));

    app.on_action(Action::CreateAgent("First Agent".into()));
    let (created, first) = take_agent_created(&mut app, &mut messages).await;
    app.on_msg(created);
    until(&mut app, &mut messages, |app| {
        !app.nav.loading_session
            && app
                .resident
                .current()
                .is_some_and(|session| session.address() == first)
    })
    .await;
    let native = client
        .agent(agent_ref(&client, first.agent_id.clone()), tasks::options())
        .await
        .unwrap();
    assert_eq!(native.sessions.len(), 1);
    assert_eq!(native.sessions[0].id, first.session_id);
    assert_eq!(native.info.config, source_config);
    assert!(native.info.configuration_source.is_none());
    let copied_session = client
        .session(&first.session_id)
        .info(tasks::options())
        .await
        .unwrap();
    assert_eq!(
        copied_session.config.instructions,
        "Source Agent instructions"
    );

    app.on_action(Action::CreateAgent("Late Agent".into()));
    let (created, late) = take_agent_created(&mut app, &mut messages).await;
    app.open_session(first.clone());
    app.composer
        .set_text("keep this draft with the first Agent");
    app.on_msg(created);
    until(&mut app, &mut messages, |app| {
        app.catalog
            .agents
            .iter()
            .any(|agent| agent.id == late.agent_id)
    })
    .await;
    assert_eq!(app.resident.current().unwrap().address(), first);
    assert_eq!(app.composer.text(), "keep this draft with the first Agent");
    assert!(!app.nav.loading_session);
    assert!(app.nav.opening_target.is_none());
    let native = client
        .agent(agent_ref(&client, late.agent_id.clone()), tasks::options())
        .await
        .unwrap();
    assert_eq!(native.sessions[0].id, late.session_id);
    assert_eq!(native.sessions.len(), 1);
    finish_host(app, messages, host, client).await;
}

#[tokio::test(start_paused = true)]
async fn partial_reload_result_projection_refreshes_native_state_and_preserves_the_session() {
    for (agent_failed, session_failed) in [(true, false), (false, true), (true, true)] {
        let mut h = Harness::opened().await;
        let target = h.app.resident.current().unwrap().address();
        h.app.catalog.templates = vec![crate::app::templates::Template::parse("old".into(), "old")];
        h.app.host.reloading = true;
        let agents = if agent_failed {
            vec![AgentConfigurationResult::Failed {
                key: "coding".into(),
                agent_id: Some(target.agent_id.clone()),
                error: Fault::new(
                    FaultKind::HostStorageUnavailable,
                    "explicit reload-result fixture",
                ),
            }]
        } else {
            Vec::new()
        };
        h.app
            .on_msg(Msg::Reloaded(Ok(Box::new(crate::app::Reloaded {
                result: HostReloadResult::PartiallyApplied {
                    config_revision: ConfigRevision::default(),
                    agents,
                    session_error: session_failed.then(|| {
                        Fault::new(
                            FaultKind::SessionHistoryWriteFailed,
                            "explicit Session save fixture",
                        )
                    }),
                },
                templates: Some(vec![crate::app::templates::Template::parse(
                    "new".into(),
                    "new",
                )]),
            }))));
        assert!(!h.app.host.reloading);
        assert!(h.app.catalog.loading);
        assert_eq!(h.app.catalog.templates[0].name, "new");
        assert!(h.app.feedback.notices.iter().any(|notice| {
            notice.level == crate::app::NoticeLevel::Error
                && notice.text.contains("partially applied")
                && (!agent_failed || notice.text.contains("coding: HOST_STORAGE_UNAVAILABLE"))
                && (!session_failed
                    || notice
                        .text
                        .contains("Session model update: SESSION_HISTORY_WRITE_FAILED"))
        }));
        h.until(|app| !app.catalog.loading).await;
        assert_eq!(h.app.resident.current().unwrap().address(), target);
        h.finish().await;
    }
}

#[tokio::test(start_paused = true)]
async fn accepted_prompt_recall_uses_the_overridden_data_root() {
    let mut h = Harness::opened().await;
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("config");
    let data = temp.path().join("runtime");
    let directory = crate::config::ConfigDirectory::resolve(Some(&config), Some(&data)).unwrap();
    h.app.host.config_directory = Some(directory.clone());
    h.app
        .composer
        .set_text("Remember only after native acceptance");
    h.app.on_action(Action::Submit { follow: false });
    let call = h.next_call().await;
    call.finish();
    h.until(|app| app.dock.local_inputs.is_empty()).await;
    h.app.host.local_files.finish().await;
    assert_eq!(
        crate::prompt_history::load(&directory.history_file())[0].text,
        "Remember only after native acceptance"
    );
    assert!(data.join("tui").join("history.jsonl").is_file());
    assert!(!config.join("history.jsonl").exists());
    assert!(!config.join("data").exists());
    h.finish().await;
}

#[tokio::test(start_paused = true)]
async fn search_slash_command_updates_only_the_selected_session_and_footer() {
    use minicore_host_protocol::WebSearchMode;
    let mut h = Harness::opened().await;
    h.type_text("/search cached");
    h.press(KeyCode::Enter);
    h.until(|app| app.web_search() == Some(WebSearchMode::Cached))
        .await;
    assert!(h.render_text(100, 12).contains(" · web · "));
    let first = h.native.target.clone();
    let second = h.another_session().await;
    h.open(&second).await;
    assert!(!h.render_text(100, 12).contains(" · web · "));
    h.open(&first).await;
    assert!(h.render_text(100, 12).contains(" · web · "));
    h.type_text("/search");
    h.press(KeyCode::Enter);
    h.until(|app| app.web_search() == Some(WebSearchMode::Off))
        .await;
    assert!(!h.render_text(100, 12).contains(" · web · "));
    h.finish().await;
}
