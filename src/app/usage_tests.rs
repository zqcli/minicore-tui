use super::*;
use crate::testing::{NativeHost, real_bounded};
use minicore_host_core::{ObservationNotification, StateEvent};
use minicore_host_protocol::{
    AgentSource, EventCategory, MessageId, MessageInput, MessageMode, SubscribeRequest,
    SubscriptionScope, TurnIdentity,
};
use minicore_host_runtime::model::Usage;

async fn complete_turn(native: &mut NativeHost) {
    let client = native.client.session(&native.target.session_id);
    client
        .send(
            minicore_host_protocol::BindingExpectation::Current {},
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
    // The model gate keeps the active Turn stable until the subscription is ready.
    let mut observation = native
        .client
        .subscribe(
            SubscribeRequest {
                scope: SubscriptionScope::Session {
                    session_id: native.target.session_id.clone(),
                },
                categories: [EventCategory::State].into(),
            },
            CallOptions::default(),
        )
        .await
        .unwrap();
    let turn = observation
        .result()
        .initial_states
        .iter()
        .find_map(|state| match state {
            StateEvent::Session { data, .. } => data.active_turn_id.clone(),
            _ => None,
        })
        .expect("the gated model owns an active Turn");
    call.text("measured");
    call.usage(
        Usage::new(100, 20, 0)
            .with_cache_read_tokens(Some(40))
            .with_provider_token_parts(Some(140), Some(20)),
    );
    call.finish();
    real_bounded(async {
        loop {
            let ObservationNotification::Event(push) = observation.recv().await.unwrap().unwrap()
            else {
                panic!("the bounded fixture must retain its Session state events");
            };
            if let ObservationEvent::State(StateEvent::Session { data, .. }) = &push.event
                && data.last_result.as_ref().map(|result| &result.turn_id) == Some(&turn)
            {
                break;
            }
        }
    })
    .await;
}

async fn usage_session(native: &NativeHost) -> crate::app::Session {
    let client = native.client.session(&native.target.session_id);
    let info = client.info(CallOptions::default()).await.unwrap();
    let state = client.state(CallOptions::default()).await.unwrap();
    let history = crate::history::HistoryWindow::tail(&client, 60)
        .await
        .unwrap();
    crate::app::Session::new(info, state, 1, client, history)
}

#[tokio::test]
async fn scoped_usage_query_reuses_reads_without_loading_transcript_history() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    let mut native = NativeHost::new().await;
    for _ in 0..3 {
        complete_turn(&mut native).await;
    }
    let target = native.target.clone();
    let (tx, mut rx) = tokio::sync::mpsc::channel(128);
    let mut app = App::new(native.client.clone(), tx, std::env::temp_dir());
    app.resident.insert(usage_session(&native).await);
    app.resident.select(Some(1));
    // A header retains just the three token fields; a full read must not reuse it.
    app.query_session_usage(target.clone(), false, true);
    assert_eq!(
        app.session_usage_summary(&target),
        SessionUsageSummaryState::Loading
    );
    while app.usage_reading(&target) {
        app.on_msg(real_bounded(rx.recv()).await.unwrap());
    }
    let summary = app.session_usage_summary(&target);
    assert!(matches!(summary, SessionUsageSummaryState::Ready { .. }));
    assert!(!app.usage_complete(&target));
    app.load_session_usage(target.clone(), false);
    app.abort_session_usage();
    assert_eq!(
        app.session_usage_summary(&target),
        SessionUsageSummaryState::None
    );
    // Invalidating a header entry must not let its old handle swallow the next full read.
    app.query_session_usage(target.clone(), false, true);
    let invalidated = app.usage_cache.session_task.as_ref().unwrap().1;
    app.usage_cache.sessions.remove(&target);
    assert!(!app.usage_reading(&target));
    app.load_session_usage(target.clone(), false);
    let read = app.usage_cache.session_task.as_ref().unwrap().1;
    assert_ne!(read, invalidated);
    app.on_usage_session_loaded(invalidated, target.clone(), Err("stale header".into()));
    assert!(app.usage_reading(&target));
    app.load_session_usage(target.clone(), false);
    assert_eq!(app.usage_cache.session_task.as_ref().unwrap().1, read);
    while app.usage_reading(&target) {
        app.on_msg(real_bounded(rx.recv()).await.unwrap());
    }
    assert_eq!(app.session_usage_result(&target).unwrap().requests_total, 3);
    assert_eq!(app.session_usage_summary(&target), summary);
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
    let unrelated = SessionRef {
        agent_id: target.agent_id.clone(),
        session_id: "00000000000000000099".parse().unwrap(),
    };
    app.refresh_usage_for(&unrelated);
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
    app.on_usage_session_loaded(old, target.clone(), Err("stale".to_owned()));
    assert_eq!(app.session_usage_result(&target).unwrap().requests_total, 3);
    app.load_session_usage(target.clone(), true);
    let failing = app.usage_cache.session_task.as_ref().unwrap().1;
    app.on_usage_session_loaded(failing, target.clone(), Err("fixture failure".into()));
    assert!(!app.usage_complete(&target));
    assert!(matches!(
        app.usage_cache.sessions[&target].state,
        UsageQueryState::Failed
    ));
    assert!(app.feedback.notices.is_empty());
    let detail = app.feedback.last_error.clone().unwrap();
    assert!(detail.contains(target.session_id.as_str()));
    assert!(detail.contains("fixture failure"));

    app.open_usage(UsageTab::Session);
    let active = app.usage_cache.session_task.as_ref().unwrap().1;
    app.on_usage_session_loaded(failing, target.clone(), Err("late".into()));
    app.on_usage_session_loaded(active, unrelated, Err("wrong session".into()));
    assert!(app.usage_reading(&target));
    assert!(app.feedback.notices.is_empty());
    assert_eq!(app.feedback.last_error.as_ref(), Some(&detail));
    app.on_usage_session_loaded(active, target.clone(), Err("foreground".into()));
    let notice = app.feedback.notices.back().unwrap();
    assert_eq!(notice.level, crate::app::NoticeLevel::Error);
    assert_eq!(notice.text, "Usage query failed: foreground");
    assert_eq!(app.feedback.last_error.as_ref(), Some(&notice.text));

    app.on_usage_scan_loaded(
        app.usage_cache.generation,
        super::ScanScope::Tree(target.clone()),
        Err("child discovery".into()),
    );
    assert_eq!(app.feedback.notices.len(), 1);
    assert_eq!(
        app.feedback.last_error.as_deref(),
        Some("Usage query failed: foreground")
    );

    app.on_usage_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE));
    assert!(app.usage_reading(&target));
    while app.usage_reading(&target) {
        app.on_msg(real_bounded(rx.recv()).await.unwrap());
    }
    assert_eq!(app.session_usage_result(&target).unwrap().requests_total, 3);
    app.overlay = Overlay::Error {
        text: "Reading the foreground error".into(),
        scroll: 5,
        visible_rows: 1,
    };
    app.load_session_usage(target.clone(), true);
    let pending = app.usage_cache.session_task.as_ref().unwrap().1;
    app.on_usage_session_loaded(pending, target, Err("background".into()));
    assert!(
        matches!(&app.overlay, Overlay::Error { text, scroll: 5, .. }
        if text == "Reading the foreground error")
    );
    assert_eq!(
        app.feedback.last_error.as_deref(),
        Some("Usage query failed: foreground")
    );
    drop(app);
    native.finish().await;
}

#[tokio::test]
async fn resident_usage_uses_live_context_without_parallel_configuration() {
    let mut native = NativeHost::new().await;
    let target = native.target.clone();
    let client = native.client.session(&target.session_id);
    client
        .send(
            minicore_host_protocol::BindingExpectation::Current {},
            MessageInput {
                message_id: MessageId::new().unwrap(),
                mode: MessageMode::Steer,
                text: "live context fixture".into(),
                in_reply_to: None,
            },
            CallOptions::default(),
        )
        .await
        .unwrap();
    let call = real_bounded(native.calls.recv()).await.unwrap();
    let mut info = client.info(CallOptions::default()).await.unwrap();
    info.config.source = AgentSource::External("agy".parse().unwrap());
    info.config.execution.compaction.enabled = true;
    let state = client.state(CallOptions::default()).await.unwrap();
    let mut context = client.context(CallOptions::default()).await.unwrap();
    let turn = TurnIdentity {
        session: context.source.clone(),
        turn_id: state.data.active_turn_id.clone().unwrap(),
        load_id: state.data.load_id.clone(),
    };
    context.data.source = AgentSource::External("agy".parse().unwrap());
    let history = crate::history::HistoryWindow::tail(&client, 60)
        .await
        .unwrap();
    let mut session = crate::app::Session::new(info, state, 1, client, history);
    session.context = Some(context);

    let (tx, _rx) = tokio::sync::mpsc::channel(8);
    let mut app = App::new(native.client.clone(), tx, std::env::temp_dir());
    app.resident.insert(session);
    app.resident.select(Some(1));
    app.usage_cache.sessions.insert(
        target,
        SessionUsage {
            source: Some(turn.session.clone()),
            state: UsageQueryState::Ready(Box::default()),
        },
    );
    app.on_session_event(
        1,
        ObservationEvent::State(StateEvent::Turn {
            source: turn,
            data: serde_json::from_value(serde_json::json!({
                "state": "running", "runner_revision": 1, "config_revision": 0,
                "outcome": null, "requests": 1,
                "tool_rounds": 0, "phase": "model", "model_retry": null,
                "model_attempts": [1], "fault": null,
                "context_used_tokens": 0, "context_window_tokens": 32000,
            }))
            .unwrap(),
        }),
    );

    let context = app.resident.current_mut().unwrap().context.take().unwrap();
    let active = context.data.active_turn.unwrap();
    assert_eq!(active.context_used_tokens, Some(0));
    assert_eq!(active.context_window_tokens, Some(32_000));
    let occupancy = context.data.occupancy.unwrap();
    assert_eq!(occupancy.used_tokens, Some(0));
    assert_eq!(occupancy.window_tokens, Some(32_000));
    assert_eq!(occupancy.source, ContextOccupancySource::ExternalReported);

    // /usage still reflects the current LiveTurn while its context read is absent.
    let stats = app
        .compute_session_target_stats(&UsageSessionTarget::Main)
        .unwrap();
    assert_eq!(
        stats.context.source,
        ContextOccupancySource::ExternalReported
    );
    assert_eq!(stats.context.used, Some(0));
    assert_eq!(stats.context.limit, Some(32_000));
    assert_eq!(stats.context.pct, Some(0.0));
    assert!(!crate::usage::format_session_summary_text(&stats).contains("Features:"));

    call.text("done");
    call.finish();
    drop(app);
    native.finish().await;
}

mod external_compaction {
    use std::{
        collections::VecDeque,
        sync::{Arc, Mutex},
    };

    use minicore_host::{ClientSubscription, HostClient, SessionClient};
    use minicore_host_core::{
        ActivityEvent, BoundExternalAgentResources, CompactionSource, ExternalAgentCapabilities,
        ExternalAgentCompactionFuture, ExternalAgentCompactionResult, ExternalAgentResourceFuture,
        ExternalAgentRunner, ExternalAgentTurnRequest, ExternalTurnSettlement, HistoryItemData,
        Host, PreparedExternalCompaction, PreparedTurnBinding, RemoteContinuityEvidence,
        ResourceFuture, ResourceResolver,
    };
    use minicore_host_protocol::{
        AgentConfig, AgentCreate, CompactionOutcome, CompactionState, ExtensionHealthState,
        ExtensionKind, ExtensionPackageDescription, ExternalAgentCapabilityDescription,
        ExternalCompaction, ExternalResumeCapability, ExternalSessionRef, Fault, FaultKind,
        HostLifecycle, HostShutdownRequest, HostShutdownStrategy, OperationId, RemoteDeliveryState,
        Scheduling, SessionConfig, StorageMode, TurnOutcome,
    };
    use minicore_host_runtime::{
        AssistantHistory, ExecutionOptions, HistoryItem,
        model::{
            AssistantPart, ModelDescriptor, ModelFinishReason, ModelUsageSource,
            ReasoningPreference,
        },
    };
    use tokio::sync::{mpsc, oneshot};

    use super::*;
    use crate::app::{Action, LaunchSettings, SessionOp, tasks};
    use crate::history::HistoryWindow;
    use crate::transcript::Block;
    use crate::transcript::block::CompactionScope;

    const MARKER: &str = "fixture-external-checkpoint";
    const PROMPT: &str = "retain the original history\nincluding this line";
    const RESPONSE_TOKENS: u64 = 100;
    const COMPACTION_TOKENS: u64 = 73;
    const COMPACTION_FAILURE: &str = "fixture compaction failed after billing";

    struct AgyTurn(ModelDescriptor);

    struct AgyFixture {
        turn: Arc<AgyTurn>,
        compactions: Mutex<VecDeque<(CompactionOutcome, oneshot::Receiver<()>)>>,
    }

    fn external_session() -> ExternalSessionRef {
        ExternalSessionRef {
            external_agent: AgentSource::External("agy".parse().unwrap()),
            session_id: "fixture-agy-session".into(),
            resume_domain: None,
        }
    }

    impl ExternalAgentRunner for AgyTurn {
        fn descriptor(&self) -> &ModelDescriptor {
            &self.0
        }

        fn usage_source(&self) -> Option<&ModelUsageSource> {
            None
        }

        fn run_turn(
            &self,
            request: ExternalAgentTurnRequest,
        ) -> futures_util::future::BoxFuture<'_, ExternalTurnSettlement> {
            Box::pin(async move {
                let sink = request.sink;
                sink.register_provisional_remote(external_session());
                sink.mark_business_input_dispatched();
                let result = async {
                    let request_index = sink.begin_model_step();
                    sink.commit_history_items(vec![HistoryItem::Assistant(AssistantHistory {
                        loop_id: request.loop_id,
                        request_index,
                        model: self.0.model_ref.clone(),
                        reasoning: ReasoningPreference::Auto,
                        content: vec![AssistantPart::Text(Arc::from("retained answer"))],
                        provider_replay: None,
                        finish_reason: ModelFinishReason::Stop,
                        usage: Usage::default().with_provider_total_tokens(Some(RESPONSE_TOKENS)),
                        timing: None,
                    })])
                    .await?;
                    let _ = sink.try_complete_turn().await?;
                    Ok(())
                }
                .await;
                let delivered = result.is_ok();
                ExternalTurnSettlement {
                    result,
                    delivery: if delivered {
                        RemoteDeliveryState::Delivered
                    } else {
                        RemoteDeliveryState::UncertainOrInterrupted
                    },
                    continuity: if delivered {
                        RemoteContinuityEvidence::Confirmed {
                            reference: external_session(),
                            capability: ExternalResumeCapability::Durable,
                        }
                    } else {
                        RemoteContinuityEvidence::None
                    },
                }
            })
        }
    }

    impl ResourceResolver for AgyFixture {
        fn extension_packages(&self) -> Vec<ExtensionPackageDescription> {
            vec![ExtensionPackageDescription {
                id: "agy".parse().unwrap(),
                kind: ExtensionKind::Builtin,
                enabled: true,
                health: ExtensionHealthState::Ready,
                tools: vec![],
                hook_points: vec![],
                commands: vec![],
                model_provider: false,
                external_agent: Some(ExternalAgentCapabilityDescription {
                    id: "agy".parse().unwrap(),
                    supports_compaction: true,
                    resume_capability: ExternalResumeCapability::Durable,
                    structured_history_replay: false,
                    chunked_history_import: false,
                    separate_session_prepare: false,
                }),
            }]
        }

        fn ensure_driver(&self, _: &AgentSource) -> Result<(), Fault> {
            Ok(())
        }

        fn external_resume_binding(
            &self,
            source: &AgentSource,
        ) -> Option<(ExternalAgentCapabilities, Option<u64>)> {
            source.is_external().then_some((
                ExternalAgentCapabilities {
                    resume_capability: ExternalResumeCapability::Durable,
                    compaction: true,
                    ..Default::default()
                },
                None,
            ))
        }

        fn validate(&self, _: &SessionConfig) -> Result<(), Fault> {
            Ok(())
        }

        fn resolve<'a>(&'a self, _: &'a SessionConfig) -> ResourceFuture<'a> {
            Box::pin(async {
                Err(Fault::new(
                    FaultKind::SessionResourceMissing,
                    "AGY fixture has no native model",
                ))
            })
        }

        fn resolve_for_external_agent<'a>(
            &'a self,
            _: &'a SessionConfig,
            _: PreparedTurnBinding,
        ) -> ExternalAgentResourceFuture<'a> {
            Box::pin(async {
                Ok(Some(BoundExternalAgentResources {
                    runner: self.turn.clone(),
                    tools: None,
                    options: ExecutionOptions::default(),
                    capabilities: ExternalAgentCapabilities {
                        resume_capability: ExternalResumeCapability::Durable,
                        compaction: true,
                        ..Default::default()
                    },
                    resume_domain: minicore_host_core::extensions::ExternalResumeDomain::Unscoped,
                }))
            })
        }

        fn compact_external_session(
            self: Arc<Self>,
            prepared: PreparedExternalCompaction,
        ) -> ExternalAgentCompactionFuture {
            Box::pin(async move {
                let request = prepared.into_request();
                assert_eq!(request.external_session, external_session());
                let (outcome, gate) = self.compactions.lock().unwrap().pop_front().unwrap();
                gate.await.map_err(|_| {
                    Fault::new(FaultKind::SessionCompactionFailed, "fixture gate closed")
                })?;
                Ok(ExternalAgentCompactionResult {
                    outcome,
                    context: None,
                    usage: Some(
                        Usage::default().with_provider_total_tokens(Some(COMPACTION_TOKENS)),
                    ),
                    usage_source: None,
                })
            })
        }
    }

    async fn until(app: &mut App, rx: &mut mpsc::Receiver<Msg>, ready: impl Fn(&App) -> bool) {
        real_bounded(async {
            while !ready(app) {
                let msg = rx.recv().await.expect("App message stream ended");
                let event = match &msg {
                    Msg::HostObserved(event) => Some(event.as_ref()),
                    Msg::Session(_, op) => match op.as_ref() {
                        SessionOp::Observed { event, .. } => Some(event.as_ref()),
                        _ => None,
                    },
                    _ => None,
                };
                assert!(
                    !matches!(
                        event,
                        Some(ObservationEvent::Activity(
                            ActivityEvent::ModelFinished { .. }
                                | ActivityEvent::TurnFinished { .. }
                        ))
                    ),
                    "unexpected Turn activity in the manual compaction fixture"
                );
                app.on_msg(msg);
                assert!(app.feedback.fatal.is_none(), "{:?}", app.feedback.fatal);
            }
        })
        .await;
    }

    struct Fixture {
        host: Arc<Host>,
        client: HostClient,
        target: SessionRef,
        releases: VecDeque<oneshot::Sender<()>>,
    }

    impl Fixture {
        async fn seeded(outcomes: impl IntoIterator<Item = CompactionOutcome>) -> Self {
            let mut config = AgentConfig {
                source: AgentSource::External("agy".parse().unwrap()),
                ..AgentConfig::default()
            };
            config.session_defaults.model = "agy/fast".parse().unwrap();
            let descriptor = ModelDescriptor::new(
                config.session_defaults.model.clone(),
                128_000,
                [ReasoningPreference::Auto].into(),
                false,
            )
            .unwrap();
            let (releases, compactions) = outcomes
                .into_iter()
                .map(|outcome| {
                    let (release, gate) = oneshot::channel();
                    (release, (outcome, gate))
                })
                .unzip();
            let host = Host::memory(Arc::new(AgyFixture {
                turn: Arc::new(AgyTurn(descriptor)),
                compactions: Mutex::new(compactions),
            }))
            .unwrap();
            let client = HostClient::in_process(host.clone()).unwrap();
            let receipt = client
                .create_agent(
                    AgentCreate {
                        operation_id: OperationId::new().unwrap(),
                        name: "AGY compaction fixture".into(),
                        mode: StorageMode::Memory,
                        config,
                        initial_message: None,
                    },
                    CallOptions::default(),
                )
                .await
                .unwrap();
            let target = SessionRef {
                agent_id: receipt.agent_id.unwrap(),
                session_id: receipt.session_id.unwrap(),
            };
            let mut seed = tasks::subscribe_session(&client, target.clone())
                .await
                .unwrap();
            client
                .session(&target.session_id)
                .send(
                    minicore_host_protocol::BindingExpectation::Current {},
                    MessageInput {
                        message_id: MessageId::new().unwrap(),
                        mode: MessageMode::FollowUp,
                        text: PROMPT.into(),
                        in_reply_to: None,
                    },
                    CallOptions::default(),
                )
                .await
                .unwrap();
            real_bounded(async {
                loop {
                    let ObservationNotification::Event(push) = seed.recv().await.unwrap().unwrap()
                    else {
                        panic!("seed Session observation lost events");
                    };
                    if let ObservationEvent::State(StateEvent::Session { data, .. }) = &push.event
                        && data.last_result.is_some()
                    {
                        assert_eq!(data.last_outcome, Some(TurnOutcome::Completed));
                        break;
                    }
                }
            })
            .await;
            Self {
                host,
                client,
                target,
                releases,
            }
        }

        fn app(&self) -> (App, mpsc::Receiver<Msg>) {
            let (tx, rx) = mpsc::channel(tasks::MESSAGE_CAPACITY);
            (App::new(self.client.clone(), tx, std::env::temp_dir()), rx)
        }

        fn release_compaction(&mut self) {
            self.releases.pop_front().unwrap().send(()).unwrap();
        }

        async fn finish(self, mut app: App, mut rx: mpsc::Receiver<Msg>) {
            rx.close();
            app.host.local_files.finish().await;
            drop(app);
            let control = self.host.process_control();
            control
                .shutdown(HostShutdownRequest {
                    operation_id: OperationId::new().unwrap(),
                    strategy: HostShutdownStrategy::Graceful,
                })
                .unwrap();
            real_bounded(async {
                let mut state = control.snapshot().unwrap();
                while state.lifecycle != HostLifecycle::Stopped {
                    assert!(state.shutdown_fault.is_none(), "{:?}", state.shutdown_fault);
                    state = control.changed(&state).await.unwrap();
                }
            })
            .await;
            self.client.close();
        }
    }

    async fn start_compaction(session: &SessionClient) -> OperationId {
        let operation = OperationId::new().unwrap();
        session
            .compact(
                minicore_host_protocol::BindingExpectation::Current {},
                operation.clone(),
                CallOptions::default(),
            )
            .await
            .unwrap();
        operation
    }

    // Subscribe while the utility gate is held, then observe the Host independently of App.
    async fn wait_for_settlement(mut observation: ClientSubscription) {
        real_bounded(async {
            loop {
                let notification = observation.recv().await.unwrap().unwrap();
                let ObservationNotification::Event(push) = notification else {
                    panic!("compaction observation lost events");
                };
                if let ObservationEvent::State(StateEvent::Session { data, .. }) = &push.event
                    && data.owned_work.compaction.is_none()
                {
                    break;
                }
            }
        })
        .await;
    }

    fn external_checkpoint() -> CompactionOutcome {
        CompactionOutcome::ExternalCompacted {
            compaction: ExternalCompaction {
                compaction_id: MARKER.into(),
                summary: Some("confirmed fixture summary".into()),
                context_tokens: None,
            },
        }
    }

    fn usage(result: &minicore_host_core::UsageQueryResult) -> (u64, Option<u64>, Option<u64>) {
        (
            result.requests_total,
            result.tokens.total,
            result.compaction_usage.and_then(|amount| amount.total),
        )
    }

    fn assert_refreshed(observed: (u64, Option<u64>, Option<u64>)) {
        assert_eq!(
            observed,
            (
                1,
                Some(RESPONSE_TOKENS + COMPACTION_TOKENS),
                Some(COMPACTION_TOKENS),
            ),
            "manual external compaction must refresh the open Usage cache"
        );
    }

    #[tokio::test]
    async fn bound_agy_keeps_its_route_and_restores_the_original_prompt() {
        use crate::app::tree::TreeMode;
        use crossterm::event::{KeyCode, KeyEvent, KeyEventKind};

        let fixture = Fixture::seeded([]).await;
        let opened = tasks::open(
            fixture.client.clone(),
            fixture.target.clone(),
            LaunchSettings::default(),
            None,
        )
        .await
        .unwrap();
        let (mut app, mut rx) = fixture.app();
        app.adopt(*opened);
        let epoch = app.resident.current().unwrap().epoch;
        app.on_action(Action::OpenTree(TreeMode::Browse));
        until(
            &mut app,
            &mut rx,
            |app| matches!(&app.overlay, Overlay::Tree(tree) if !tree.loading),
        )
        .await;
        assert!(app.on_key(KeyCode::Enter.into()).is_none());
        assert!(app.feedback.notices.back().unwrap().text.contains("/fork"));
        let mut repeat = KeyEvent::from(KeyCode::Up);
        repeat.kind = KeyEventKind::Repeat;
        assert!(app.on_key(repeat).is_none());
        assert!(app.on_key(KeyCode::Enter.into()).is_none());
        until(&mut app, &mut rx, |app| app.overlay.is_none()).await;
        repeat.code = KeyCode::Enter;
        assert!(app.on_key(repeat).is_none());
        assert_eq!(app.composer.text(), PROMPT);
        assert!(app.resident.is_current(epoch));
        assert!(app.resident.remote_bound(&fixture.target));

        // The Host retains the remote binding even if the current Agent no longer
        // reports AGY. The Host response still marks prompt restoration as read-only.
        app.composer.clear();
        app.on_action(Action::OpenTree(TreeMode::Browse));
        until(
            &mut app,
            &mut rx,
            |app| matches!(&app.overlay, Overlay::Tree(t) if !t.loading),
        )
        .await;
        let session = app.resident.current_mut().unwrap();
        session.info.config.source = AgentSource::Native;
        let confirmed = std::mem::replace(
            &mut session.state.data.external_continuity,
            minicore_host_protocol::ExternalContinuity::None {},
        );
        assert!(app.on_key(KeyCode::Up.into()).is_none());
        assert!(app.on_key(KeyCode::Enter.into()).is_none());
        until(&mut app, &mut rx, |app| app.overlay.is_none()).await;
        assert_eq!(app.composer.text(), PROMPT);
        assert!(app.resident.is_current(epoch));
        // Route protection follows the confirmed remote, regardless of adapter.
        let session = app.resident.current_mut().unwrap();
        session.state.data.external_continuity = confirmed;
        let minicore_host_protocol::ExternalContinuity::Confirmed { reference, .. } =
            &mut session.state.data.external_continuity
        else {
            panic!("expected a confirmed remote binding");
        };
        reference.external_agent = AgentSource::External("other".parse().unwrap());
        assert!(app.resident.remote_bound(&fixture.target));
        fixture.finish(app, rx).await;
    }

    async fn resident_compaction(outcome: CompactionOutcome) {
        let succeeded = matches!(outcome, CompactionOutcome::ExternalCompacted { .. });
        let mut fixture = Fixture::seeded([outcome]).await;
        let target = fixture.target.clone();
        let session = fixture.client.session(&target.session_id);
        // Subscribe only after the seed Turn settles, to isolate utility work.
        let opened = tasks::open(
            fixture.client.clone(),
            target.clone(),
            LaunchSettings::default(),
            None,
        )
        .await
        .unwrap();
        let original = serde_json::to_value(&opened.history.items).unwrap();
        let (mut app, mut rx) = fixture.app();
        app.adopt(*opened);
        app.on_action(Action::OpenUsage(UsageTab::Session));
        until(&mut app, &mut rx, |app| app.usage_complete(&target)).await;
        assert_eq!(
            usage(app.session_usage_result(&target).unwrap()),
            (1, Some(RESPONSE_TOKENS), None)
        );

        app.on_action(Action::Compact);
        until(&mut app, &mut rx, |app| {
            app.compacting() && !app.resident.current().unwrap().context_gate.loading
        })
        .await;
        let observation = tasks::subscribe_session(&fixture.client, target.clone())
            .await
            .unwrap();
        fixture.release_compaction();
        wait_for_settlement(observation).await;
        // A Context read can reach the App before the corresponding state event.
        // Exercise that refresh path without reducing the queued state events yet.
        let epoch = app.resident.current().unwrap().epoch;
        let context = session.context(CallOptions::default()).await.unwrap();
        app.on_msg(Msg::Session(
            epoch,
            Box::new(SessionOp::Context(Ok(Box::new(context)))),
        ));
        let context = app.resident.current().unwrap().context.as_ref().unwrap();
        let activity = context.data.compaction.as_ref().unwrap();
        assert!(matches!(activity.source, CompactionSource::Manual { .. }));
        assert!(context.data.active_turn.is_none());
        match (&activity.state, succeeded) {
            (
                CompactionState::Finished {
                    result: CompactionOutcome::ExternalCompacted { .. },
                },
                true,
            ) => assert!(app.feedback.last_error.is_none()),
            (
                CompactionState::Finished {
                    result: CompactionOutcome::Failed { .. },
                },
                false,
            ) => assert!(
                app.feedback
                    .last_error
                    .as_deref()
                    .is_some_and(|error| error.contains(COMPACTION_FAILURE))
            ),
            (state, _) => panic!("unexpected compaction state: {state:?}"),
        }
        let refresh_started = app.usage_reading(&target);

        until(&mut app, &mut rx, |app| {
            !app.usage_reading(&target)
                && (!succeeded
                    || matches!(
                        app.resident.current().unwrap().transcript.blocks().last(),
                        Some(Block::Compaction {
                            turn_id: None,
                            scope: CompactionScope::External { compaction_id },
                            ..
                        }) if compaction_id == MARKER
                    ))
        })
        .await;
        let refreshed = usage(app.session_usage_result(&target).unwrap());
        let history = HistoryWindow::forward(&session, 16).await.unwrap();
        if succeeded {
            let (marker, prefix) = history.items.split_last().unwrap();
            assert_eq!(serde_json::to_value(prefix).unwrap(), original);
            assert!(marker.turn_id.is_none());
            assert!(matches!(
                &marker.item,
                HistoryItemData::ExternalCompaction { compaction }
                    if compaction.compaction_id == MARKER
            ));
        } else {
            assert_eq!(serde_json::to_value(history.items).unwrap(), original);
        }

        fixture.finish(app, rx).await;
        assert_refreshed(refreshed);
        assert!(
            refresh_started,
            "the finished Context must start that refresh"
        );
    }

    #[tokio::test]
    async fn manual_external_compaction_refreshes_open_session_usage() {
        resident_compaction(external_checkpoint()).await;
    }

    #[tokio::test]
    async fn failed_external_compaction_refreshes_billed_session_usage() {
        resident_compaction(CompactionOutcome::Failed {
            fault: Fault::new(FaultKind::SessionCompactionFailed, COMPACTION_FAILURE),
        })
        .await;
    }

    #[tokio::test]
    async fn resident_usage_refreshes_when_context_already_shows_the_next_compaction() {
        let mut fixture =
            Fixture::seeded([external_checkpoint(), CompactionOutcome::Unchanged {}]).await;
        let target = fixture.target.clone();
        let session = fixture.client.session(&target.session_id);
        let opened = tasks::open(
            fixture.client.clone(),
            target.clone(),
            LaunchSettings::default(),
            None,
        )
        .await
        .unwrap();
        let (mut app, mut rx) = fixture.app();
        app.adopt(*opened);
        app.on_action(Action::OpenUsage(UsageTab::Session));
        until(&mut app, &mut rx, |app| app.usage_complete(&target)).await;
        assert_eq!(
            usage(app.session_usage_result(&target).unwrap()),
            (1, Some(RESPONSE_TOKENS), None)
        );

        let _ = start_compaction(&session).await;
        until(&mut app, &mut rx, |app| {
            app.compacting() && !app.resident.current().unwrap().context_gate.loading
        })
        .await;
        let observation = tasks::subscribe_session(&fixture.client, target.clone())
            .await
            .unwrap();
        fixture.release_compaction();
        wait_for_settlement(observation).await;
        let next = start_compaction(&session).await;

        // A state read can overtake queued events. Keep the second utility gated so
        // every subsequent Context read sees the second, never the first terminal.
        let epoch = app.resident.current().unwrap().epoch;
        let newest = session.state(CallOptions::default()).await.unwrap();
        app.on_msg(Msg::Session(epoch, Box::new(SessionOp::State(Ok(newest)))));
        until(&mut app, &mut rx, |app| {
            !app.usage_reading(&target)
                && app
                    .resident
                    .current()
                    .and_then(|session| session.context.as_ref())
                    .and_then(|context| context.data.compaction.as_ref())
                    .is_some_and(|activity| {
                        matches!(activity.state, CompactionState::Summarizing {})
                            && matches!(&activity.source, CompactionSource::Manual { operation_id }
                                if operation_id == &next)
                    })
        })
        .await;
        assert!(app.compacting());
        let refreshed = usage(app.session_usage_result(&target).unwrap());

        fixture.release_compaction();
        until(&mut app, &mut rx, |app| !app.compacting()).await;
        fixture.finish(app, rx).await;
        assert_refreshed(refreshed);
    }

    #[tokio::test]
    async fn resident_eviction_waits_for_compaction_and_overall_usage_refreshes() {
        let mut fixture = Fixture::seeded([external_checkpoint()]).await;
        let target = fixture.target.clone();
        let session = fixture.client.session(&target.session_id);
        let opened = tasks::open(
            fixture.client.clone(),
            target.clone(),
            LaunchSettings::default(),
            None,
        )
        .await
        .unwrap();
        let (mut app, mut rx) = fixture.app();
        app.adopt(*opened);
        app.on_action(Action::OpenUsage(UsageTab::Overall));
        until(&mut app, &mut rx, |app| {
            app.overall_usage_result().is_some()
        })
        .await;
        assert_eq!(
            usage(app.overall_usage_result().unwrap()),
            (1, Some(RESPONSE_TOKENS), None)
        );

        let _ = start_compaction(&session).await;
        until(&mut app, &mut rx, App::compacting).await;
        assert!(!app.is_busy(), "the utility has no active Turn");
        app.resident.select(None);
        app.resident.evict_idle_except(&[], 0);
        assert!(app.resident.find(&target).is_some(), "keep compacting view");

        fixture.release_compaction();
        until(&mut app, &mut rx, |app| {
            app.resident
                .find(&target)
                .is_some_and(|session| !session.compacting())
        })
        .await;
        // Evict before the finished Context can be reduced. The accepted state
        // boundary must already have scheduled the Overall query.
        app.resident.evict_idle_except(&[], 0);
        assert!(app.resident.find(&target).is_none(), "evict settled view");
        until(&mut app, &mut rx, |app| app.usage_cache.scan_task.is_none()).await;
        let refreshed = usage(app.overall_usage_result().unwrap());
        fixture.finish(app, rx).await;
        assert_refreshed(refreshed);
    }

    #[tokio::test]
    async fn compaction_of_never_opened_session_refreshes_overall_usage() {
        let mut fixture = Fixture::seeded([external_checkpoint()]).await;
        let target = fixture.target.clone();
        let (mut app, mut rx) = fixture.app();
        app.start_host_observation();
        until(&mut app, &mut rx, |app| app.feedback.ready).await;
        app.on_action(Action::OpenUsage(UsageTab::Overall));
        until(&mut app, &mut rx, |app| {
            app.overall_usage_result().is_some()
        })
        .await;
        assert_eq!(
            usage(app.overall_usage_result().unwrap()),
            (1, Some(RESPONSE_TOKENS), None)
        );
        let generation = app.usage_cache.generation;

        // The TUI stays subscribed but another connection owns operator control.
        fixture.client.release_operator().unwrap();
        let controller = HostClient::in_process(fixture.host.clone()).unwrap();
        controller.reclaim_operator().unwrap();
        let session = controller.session(&target.session_id);
        let operation = start_compaction(&session).await;
        until(&mut app, &mut rx, |app| {
            app.nav
                .pending_states
                .get(&target)
                .and_then(|snapshot| snapshot.data.owned_work.compaction.as_ref())
                .is_some_and(|work| {
                    matches!(&work.source, CompactionSource::Manual { operation_id }
                        if operation_id == &operation)
                })
        })
        .await;
        assert_eq!(
            app.usage_cache.generation, generation,
            "active compaction must not refresh Usage"
        );

        fixture.release_compaction();
        until(&mut app, &mut rx, |app| {
            app.nav.pending_states[&target]
                .data
                .owned_work
                .compaction
                .is_none()
        })
        .await;
        let refresh_started = app.usage_cache.scan_task.is_some();
        until(&mut app, &mut rx, |app| app.usage_cache.scan_task.is_none()).await;
        let refreshed = usage(app.overall_usage_result().unwrap());
        let generation = app.usage_cache.generation;
        session
            .pause(
                minicore_host_protocol::BindingExpectation::Current {},
                OperationId::new().unwrap(),
                CallOptions::default(),
            )
            .await
            .unwrap();
        until(&mut app, &mut rx, |app| {
            app.nav.pending_states[&target].data.scheduling == Scheduling::Paused
        })
        .await;
        assert_eq!(
            app.usage_cache.generation, generation,
            "an unrelated Session revision must not refresh Usage"
        );
        assert!(
            app.resident.iter().next().is_none(),
            "the target must never be opened in the TUI"
        );
        controller.close();
        fixture.finish(app, rx).await;

        assert_refreshed(refreshed);
        assert!(
            refresh_started,
            "the settled Session state must start that refresh"
        );
    }
}

#[tokio::test]
async fn usage_target_discovery_skips_card_output_but_keeps_baselines() {
    use crate::app::{agent_cards::Read, control::OutputChannel};
    use crate::transcript::agent_card::DelegationKey;
    use minicore_host_core::ActivityEvent;
    use minicore_host_protocol::{
        CallError, ModelOutputIdentity, OutputDelta, OutputSource, TurnId,
    };

    let mut h = crate::app::tests::harness::Harness::opened().await;
    h.app.open_usage(UsageTab::Session);
    let session = h.app.resident.current().unwrap();
    let key = DelegationKey {
        incarnation: session.state.host_incarnation.clone(),
        child: session.address(),
        task_message_id: MessageId::new().unwrap(),
    };
    let model = ModelOutputIdentity {
        turn: TurnIdentity {
            session: session.identity(),
            turn_id: TurnId::new().unwrap(),
            load_id: None,
        },
        response_index: 0,
    };
    let source = OutputSource::Model {
        source: model.clone(),
    };
    let mut outputs = Vec::new();
    let at = OutputChannel::get_or_insert(&mut outputs, &source, "text");
    outputs[at]
        .apply_event(&ObservationEvent::Activity(ActivityEvent::ModelOutput {
            source: model,
            data: OutputDelta {
                channel: "text".into(),
                start: 1,
                end: 2,
                text: "b".into(),
            },
        }))
        .unwrap();
    let (request_id, request) = outputs[at].next_read(1).unwrap();
    let output = Read::Output {
        observer_id: 1,
        request_id,
        source,
        channel: request.channel,
        result: Box::new(Err(CallError::WaitTimeout { wait_timeout_ms: 1 })),
    };
    let baseline = Read::Baseline {
        observer_id: 1,
        epoch: session.epoch,
        generation: 0,
        result: Err(CallError::WaitTimeout { wait_timeout_ms: 1 }),
    };
    let affects = |read| {
        h.app
            .usage_targets_affected(&Msg::AgentCardRead(key.clone(), Box::new(read)))
    };
    assert!(!affects(output));
    assert!(affects(baseline));
    h.finish().await;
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
        UsageSessionTarget::Combined,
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

#[tokio::test]
async fn leaving_usage_via_global_key_cancels_inflight_and_blocks_late_snapshots() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    let mut native = NativeHost::new().await;
    complete_turn(&mut native).await;
    let target = native.target.clone();
    let (tx, _rx) = tokio::sync::mpsc::channel(128);
    let mut app = App::new(native.client.clone(), tx, std::env::temp_dir());
    app.resident.insert(usage_session(&native).await);
    app.resident.select(Some(1));

    for key in [
        KeyEvent::new(KeyCode::F(8), KeyModifiers::NONE),
        KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL),
        KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL),
    ] {
        app.sidebar = None;
        app.open_usage(UsageTab::Session);
        let old_gen = app.usage_cache.generation;
        let old_read = app.usage_cache.session_task.as_ref().unwrap().1;
        assert!(app.usage_cache.scan_task.is_some());
        app.on_key(key);
        assert!(!matches!(app.overlay, Overlay::Usage(_)));
        assert!(app.usage_cache.scan_task.is_none());
        assert!(app.usage_cache.session_task.is_none());
        assert!(app.usage_cache.session_tree.is_none());
        assert_ne!(app.usage_cache.generation, old_gen);

        let current_gen = app.usage_cache.generation;
        app.on_msg(Msg::UsageScanLoaded {
            generation: old_gen,
            scope: ScanScope::Tree(target.clone()),
            result: Ok(Box::new(minicore_host_core::UsageQueryResult::default())),
        });
        app.on_msg(Msg::UsageScanLoaded {
            generation: current_gen,
            scope: ScanScope::Tree(target.clone()),
            result: Ok(Box::new(minicore_host_core::UsageQueryResult::default())),
        });
        app.on_msg(Msg::UsageSessionLoaded {
            read: old_read,
            target: target.clone(),
            result: Ok(Box::new(minicore_host_core::UsageQueryResult::default())),
        });
        assert!(app.usage_cache.session_tree.is_none());
        assert!(app.session_usage_result(&target).is_none());
    }
}

#[tokio::test]
async fn remote_started_leaving_usage_cancels_inflight_and_blocks_late_snapshots() {
    let mut native = NativeHost::new().await;
    complete_turn(&mut native).await;
    let target = native.target.clone();
    let (tx, mut rx) = tokio::sync::mpsc::channel(128);
    let mut app = App::new(native.client.clone(), tx, std::env::temp_dir());
    app.resident.insert(usage_session(&native).await);
    app.resident.select(Some(1));

    app.on_action(crate::app::Action::RemoteStart(Some(
        "ws://127.0.0.1:0".into(),
    )));
    app.open_usage(UsageTab::Session);
    let old_gen = app.usage_cache.generation;
    let old_read = app.usage_cache.session_task.as_ref().unwrap().1;
    assert!(app.usage_cache.scan_task.is_some());

    while !matches!(app.overlay, Overlay::Remote { .. }) {
        let message = real_bounded(rx.recv()).await.unwrap();
        if matches!(
            message,
            Msg::UsageScanLoaded { .. } | Msg::UsageSessionLoaded { .. }
        ) {
            continue;
        }
        app.on_msg(message);
    }
    assert!(app.usage_cache.scan_task.is_none());
    assert!(app.usage_cache.session_task.is_none());
    assert!(app.usage_cache.session_tree.is_none());
    assert_ne!(app.usage_cache.generation, old_gen);

    let current_gen = app.usage_cache.generation;
    app.on_msg(Msg::UsageScanLoaded {
        generation: old_gen,
        scope: ScanScope::Tree(target.clone()),
        result: Ok(Box::new(minicore_host_core::UsageQueryResult::default())),
    });
    app.on_msg(Msg::UsageScanLoaded {
        generation: current_gen,
        scope: ScanScope::Tree(target.clone()),
        result: Ok(Box::new(minicore_host_core::UsageQueryResult::default())),
    });
    app.on_msg(Msg::UsageSessionLoaded {
        read: old_read,
        target: target.clone(),
        result: Ok(Box::new(minicore_host_core::UsageQueryResult::default())),
    });
    assert!(app.usage_cache.session_tree.is_none());
    assert!(app.session_usage_result(&target).is_none());
    if let Some(remote) = app.host.remote.take() {
        remote.stop();
    }
}
