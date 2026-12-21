use super::*;
use minicore_host::HostClient;
use minicore_host_runtime::model::{AssistantPart, ModelFinishReason};
use std::sync::Arc;

struct NoExecutionResources;
impl ResourceResolver for NoExecutionResources {
    fn validate(&self, _: &SessionConfig) -> Result<(), Fault> {
        Ok(())
    }
    fn resolve<'a>(&'a self, _: &'a SessionConfig) -> ResourceFuture<'a> {
        Box::pin(async {
            Err(Fault::new(
                FaultKind::SessionResourceMissing,
                "test fixture does not execute models",
            ))
        })
    }
}

async fn app() -> App {
    let host = Host::memory(Arc::new(NoExecutionResources)).unwrap();
    let client = HostClient::in_process(host).unwrap();
    let created = client
        .create_agent(
            AgentCreate {
                operation_id: OperationId::new().unwrap(),
                name: "projection fixture".into(),
                mode: StorageMode::Memory,
                config: AgentConfig::default(),
                initial_message: None,
            },
            CallOptions::default(),
        )
        .await
        .unwrap();
    let session = client.session(created.session_id.unwrap());
    let info = session.info(CallOptions::default()).await.unwrap();
    let state = session.state(CallOptions::default()).await.unwrap();
    let (tx, _) = tokio::sync::mpsc::channel(crate::app::tasks::MESSAGE_CAPACITY);
    let mut app = App::new(client, tx, std::path::PathBuf::from("."));
    let history = crate::history::HistoryWindow::tail(&session, 60)
        .await
        .unwrap();
    app.resident
        .insert(super::super::Session::new(info, state, 1, session, history));
    app.resident.select(Some(1));
    app
}

#[tokio::test]
async fn reclaimed_memory_only_suppresses_typed_lookup_failures() {
    let mut app = app().await;
    let session = app.session_mut(1);
    let missing = CallError::Business(Fault::new(FaultKind::AgentSessionNotFound, "gone"));
    assert!(session.read_error(&missing).is_some());
    session.state.data.lifecycle = SessionLifecycle::Closed;
    assert!(session.read_error(&missing).is_none());
    let unrelated = CallError::Business(
        Fault::new(FaultKind::SessionResourceMissing, "AGENT_SESSION_NOT_FOUND")
            .with_diagnostic_id("d_read"),
    );
    assert!(session.read_error(&unrelated).unwrap().contains("d_read"));
    assert!(
        session
            .history_error(&crate::history::HistoryError::Invalid(
                "HOST_AGENT_NOT_FOUND".into()
            ))
            .is_some()
    );
}

fn source(app: &App) -> ModelOutputIdentity {
    let session = app.resident.current().unwrap();
    ModelOutputIdentity {
        turn: TurnIdentity {
            session: SessionIdentity {
                host_id: session.state.host_id.clone(),
                host_incarnation: session.state.host_incarnation.clone(),
                agent_id: session.info.agent_id.clone(),
                session_id: session.info.id.clone(),
            },
            turn_id: "00000000000000000001".parse().unwrap(),
            load_id: None,
        },
        response_index: 0,
    }
}

fn stamp() -> Timestamp {
    Timestamp::from_unix_milliseconds(42).unwrap()
}

fn delta(source: &ModelOutputIdentity, start: u64, end: u64, text: &str) -> ObservationEvent {
    ObservationEvent::Activity(ActivityEvent::ModelOutput {
        source: source.clone(),
        data: OutputDelta {
            channel: "text".into(),
            start,
            end,
            text: text.into(),
        },
    })
}

#[tokio::test(start_paused = true)]
async fn live_tail_updates_working_without_rebuilding_its_group() {
    use crate::transcript::{Grouping, StepKind, ToolCall};

    let mut app = app().await;
    let source = source(&app);
    app.session_mut(1)
        .transcript
        .push(Block::Tool(Box::new(ToolCall::new(
            ToolCallRef {
                turn_id: source.turn.turn_id.clone(),
                tool_call_id: "read".parse().unwrap(),
            },
            "read",
        ))));
    app.on_session_event(
        1,
        ObservationEvent::Activity(ActivityEvent::ModelOutput {
            source: source.clone(),
            data: OutputDelta {
                channel: "reasoning".into(),
                start: 0,
                end: 5,
                text: "think".into(),
            },
        }),
    );
    let Grouping::Head { summary, .. } = app.session_mut(1).transcript.grouping(0) else {
        panic!("expected a live Working group");
    };
    assert!(summary.thinking);
    assert!(app.session_mut(1).transcript.toggle_group(0));

    app.on_session_event(1, delta(&source, 0, 5, "first"));
    app.on_session_event(1, delta(&source, 5, 12, "\nsecond"));
    let transcript = &app.session_mut(1).transcript;
    let Grouping::Head { summary, open, .. } = transcript.grouping(0) else {
        panic!("expected the same Working head");
    };
    assert!(*open);
    assert!(!summary.thinking);
    assert_eq!(
        summary.latest.as_ref(),
        Some(&(StepKind::Note, "second".into()))
    );
    assert!(
        matches!(&transcript.blocks()[1], Block::Assistant { text, reasoning, .. }
        if text == "first\nsecond" && reasoning == "think")
    );

    let mut full = transcript.clone();
    full.regroup(&source.turn.turn_id);
    assert_eq!(full.grouping(0), transcript.grouping(0));
    assert_eq!(full.grouping(1), transcript.grouping(1));
}

#[tokio::test(start_paused = true)]
async fn canonical_completion_closes_streams_after_unicode_gap_recovery() {
    let mut app = app().await;
    let source = source(&app);
    let data = &mut app.session_mut(1).state.data;
    data.active_turn_id = Some(source.turn.turn_id.clone());
    data.status = SessionStatus::Running;
    app.on_session_event(
        1,
        ObservationEvent::State(StateEvent::Turn {
            source: source.turn.clone(),
            data: serde_json::from_value(serde_json::json!({
                "state":"running", "runner_revision":1, "config_revision":0,
                "outcome":null, "requests":1,
                "tool_rounds":0, "phase":"model", "model_retry":null,
                "model_attempts":[1], "fault":null
            }))
            .unwrap(),
        }),
    );
    app.on_session_event(1, delta(&source, 4, 8, "🙂"));
    assert!(app.session_mut(1).transcript.last_answer().is_none());
    let request_id = app.session_mut(1).outputs[0].request_id.unwrap();
    app.output_read_result(
        1,
        OutputSource::Model {
            source: source.clone(),
        },
        "text".into(),
        request_id,
        Ok(OutputRead::Model(ModelTextSnapshot {
            source: source.clone(),
            data: TextRangeData {
                channel: "text".into(),
                start: 0,
                end: 4,
                text: "αβ".into(),
                has_more: false,
            },
        })),
    );
    assert_eq!(app.session_mut(1).transcript.last_answer(), Some("αβ🙂"));
    assert!(
        matches!(
            app.session_mut(1).transcript.grouping(0),
            crate::transcript::Grouping::Head { summary, .. } if summary.live
        ),
        "a recovered stream must fold into Working without waiting for another live event"
    );
    app.on_session_event(
        1,
        ObservationEvent::Activity(ActivityEvent::ModelFinished {
            source: source.clone(),
            data: Box::new(ModelFinishedData {
                history_position: 0,
                recorded_at: stamp(),
                result: ModelResponseData {
                    model: None,
                    content: vec![AssistantPart::Text("αβ🙂".into())],
                    finish_reason: ModelFinishReason::Stop,
                    usage: Usage::default(),
                    usage_scope: minicore_host_core::UsageScope::SingleRequest,
                    prompt_tokens: None,
                    generated_tokens: None,
                    timing: None,
                },
                output_positions: vec![ChannelPosition {
                    channel: "text".into(),
                    end: 8,
                }],
            }),
        }),
    );
    assert!(app.session_mut(1).outputs.is_empty());
    app.on_session_event(1, delta(&source, 0, 8, "αβ🙂"));
    assert_eq!(app.session_mut(1).transcript.last_answer(), Some("αβ🙂"));
    assert_eq!(app.session_mut(1).transcript.len(), 1);
    assert!(app.session_mut(1).outputs.is_empty());
}

#[tokio::test(start_paused = true)]
async fn foreign_session_output_does_not_create_a_block_or_read() {
    let mut app = app().await;
    let mut source = source(&app);
    source.turn.session.host_incarnation = "00000000000000000009".parse().unwrap();
    app.on_session_event(1, delta(&source, 0, 4, "text"));
    assert!(app.session_mut(1).transcript.is_empty());
    assert!(app.session_mut(1).outputs.is_empty());
}

#[tokio::test(start_paused = true)]
async fn active_turn_output_requires_its_authoritative_load_before_a_turn_event_arrives() {
    let mut app = app().await;
    let mut source = source(&app);
    let data = &mut app.session_mut(1).state.data;
    data.active_turn_id = Some(source.turn.turn_id.clone());
    data.status = SessionStatus::Running;
    app.session_mut(1).state.data.load_id = Some("00000000000000000005".parse().unwrap());
    source.turn.load_id = Some("00000000000000000006".parse().unwrap());
    app.on_session_event(1, delta(&source, 0, 4, "text"));
    assert!(app.session_mut(1).transcript.is_empty());
    assert!(app.session_mut(1).outputs.is_empty());
}

#[tokio::test(start_paused = true)]
async fn late_turn_completion_does_not_replace_the_successor() {
    let mut app = app().await;
    let source = source(&app).turn;
    let successor: TurnId = "00000000000000000002".parse().unwrap();
    let data = &mut app.session_mut(1).state.data;
    data.active_turn_id = Some(successor.clone());
    data.status = SessionStatus::Running;
    let data: TurnStateData = serde_json::from_value(serde_json::json!({
        "history_position":0,"recorded_at":"2026-11-13T00:00:00Z","finished_at":"2026-11-13T00:00:00Z",
        "state":"finished","runner_revision":5,"config_revision":0,"outcome":"completed",
        "requests":1,"tool_rounds":0,"phase":null,"model_retry":null,"model_attempts":[1],"fault":null
    })).unwrap();
    app.on_session_event(
        1,
        ObservationEvent::Activity(ActivityEvent::TurnFinished {
            source: source.clone(),
            data: Box::new(data),
        }),
    );
    assert_eq!(
        app.session_mut(1).state.data.active_turn_id.as_ref(),
        Some(&successor)
    );
    assert!(app.session_mut(1).transcript.blocks().iter().any(|block| matches!(block, Block::TurnEnd { turn_id, outcome: TurnOutcome::Completed, .. } if turn_id == &source.turn_id)));
}

#[tokio::test(start_paused = true)]
async fn repeated_bound_messages_are_identified_by_record_position() {
    let mut app = app().await;
    let source = source(&app).turn;
    let session = app.session_mut(1);
    session.state.data.active_turn_id = Some(source.turn_id.clone());
    session.state.data.status = SessionStatus::Running;
    let running = serde_json::from_value(serde_json::json!({
        "state":"running", "runner_revision":1, "config_revision":0,
        "requests":1, "tool_rounds":0, "model_attempts":[1]
    }))
    .unwrap();
    app.apply_turn_state(1, source.clone(), running);
    let start = Timestamp::from_unix_milliseconds(10_000).unwrap();
    let event = |position| {
        ObservationEvent::Activity(ActivityEvent::MessageBound {
            source: source.clone(),
            message_id: "00000000000000000003".parse().unwrap(),
            data: Box::new(MessageEventData {
                delegations: Vec::new(),
                received_at: stamp(),
                history_position: Some(position),
                recorded_at: Some(if position == 0 { start } else { stamp() }),
                text: "identical".into(),
                mode: MessageMode::Steer,
                source: MessageSource::User {},
                queue: InputQueue::NextStep,
                order: position,
                in_reply_to: None,
                controller_revision: 1,
            }),
        })
    };
    app.on_session_event(1, event(1));
    assert_eq!(app.session_mut(1).live.as_ref().unwrap().bound_at, None);
    app.on_session_event(1, event(0));
    app.on_session_event(1, event(1));
    app.on_session_event(1, event(0));
    let session = app.session_mut(1);
    assert_eq!(session.transcript.len(), 2);
    assert_eq!(session.live.as_ref().unwrap().bound_at, Some(start));
}

#[tokio::test(start_paused = true)]
async fn finished_tool_output_is_not_appended_again_after_buffer_release() {
    let mut app = app().await;
    let model = source(&app);
    let source = ToolCallIdentity {
        turn: model.turn,
        tool_call_id: "call".parse().unwrap(),
    };
    let key = tool_ref(&source);
    app.on_session_event(
        1,
        ObservationEvent::Activity(ActivityEvent::ToolStarted {
            source: source.clone(),
            data: ToolInvocationData {
                name: "bash".into(),
                arguments: serde_json::json!({"command":"echo hello","timeout_seconds":5}),
            },
        }),
    );
    let output = || {
        ObservationEvent::Activity(ActivityEvent::ToolOutput {
            source: source.clone(),
            data: OutputDelta {
                channel: "stdout".into(),
                start: 0,
                end: 6,
                text: "hello\n".into(),
            },
        })
    };
    app.on_session_event(1, output());
    app.on_session_event(
        1,
        ObservationEvent::Activity(ActivityEvent::ToolFinished {
            source: source.clone(),
            data: Box::new(ToolFinishedData {
                history_position: 0,
                recorded_at: stamp(),
                result: ToolResultData {
                    outcome: minicore_host_runtime::tools::ToolResultOutcome::Success,
                    output: minicore_host_runtime::tools::ToolOutput::new("model result").unwrap(),
                },
                output_positions: vec![ChannelPosition {
                    channel: "stdout".into(),
                    end: 6,
                }],
            }),
        }),
    );
    assert!(app.session_mut(1).outputs.is_empty());
    app.on_session_event(1, output());
    let call = app.session_mut(1).transcript.find_tool(&key).unwrap();
    assert_eq!(call.output_content(), ["hello"]);
    assert_eq!(call.arguments.as_ref().unwrap()["timeout_seconds"], 5);
    assert_eq!(call.state, crate::transcript::ToolState::Succeeded);
    assert!(app.session_mut(1).outputs.is_empty());
}

#[tokio::test(start_paused = true)]
async fn reading_a_retained_partial_does_not_claim_persistence_or_load_the_session() {
    let mut app = app().await;
    let source = source(&app).turn;
    let info: TurnStateData = serde_json::from_value(serde_json::json!({
        "history_position":1,"recorded_at":"2026-11-13T00:00:00Z","finished_at":"2026-11-13T00:00:00Z",
        "state":"finished","runner_revision":5,"config_revision":0,"outcome":"cancelled",
        "requests":1,"tool_rounds":0,"phase":null,"model_retry":null,"model_attempts":[1],"fault":null
    })).unwrap();
    let result = TurnResultSnapshot {
        session: source.session,
        turn_id: source.turn_id.clone(),
        origin: TurnResultOrigin::Retained {
            load_id: "00000000000000000005".parse().unwrap(),
            info: Box::new(info),
            config: Box::new(app.session_mut(1).info.config.clone()),
            records: vec![TurnRecordData::Partial(TurnPartialData {
                position: 0,
                recorded_at: stamp(),
                response_index: 0,
                partial: ModelPartialData {
                    content: vec![AssistantPart::Text("unfinished actual text".into())],
                    incomplete_tool_calls: Vec::new(),
                    usage: None,
                },
            })],
        },
    };
    app.install_turn(1, &source.turn_id, result);
    assert!(app.session_mut(1).state.data.load_id.is_none());
    assert!(
        matches!(&app.session_mut(1).transcript.blocks()[0], Block::Assistant { partial: true, text, .. } if text == "unfinished actual text")
    );
    assert!(matches!(
        &app.session_mut(1).transcript.blocks()[1],
        Block::TurnEnd {
            outcome: TurnOutcome::Cancelled,
            ..
        }
    ));
}

#[tokio::test(start_paused = true)]
async fn one_snapshot_refreshes_context_once_and_a_later_snapshot_still_catches_up() {
    let mut app = app().await;
    let mut snapshot = app.session_mut(1).state.clone();
    snapshot.data.controller_revision += 1;
    snapshot.data.status = SessionStatus::Compacting;
    snapshot.data.owned_work.compaction = Some(OwnedCompactionWork {
        source: CompactionSource::Manual {
            operation_id: OperationId::new().unwrap(),
        },
        state: CompactionState::Summarizing {},
        cancellation_requested: false,
    });

    app.apply_snapshot(1, snapshot.clone());
    assert!(app.session_mut(1).context_gate.loading);
    assert!(!app.session_mut(1).context_gate.due);

    snapshot.data.controller_revision += 1;
    app.apply_snapshot(1, snapshot);
    assert!(app.session_mut(1).context_gate.due);
}

#[tokio::test(start_paused = true)]
async fn catalog_status_follows_the_latest_session_snapshot() {
    let mut app = app().await;
    let target = app.session_mut(1).address();
    app.catalog.agents = app
        .host
        .client
        .list_agents(AgentListRequest::default(), CallOptions::default())
        .await
        .unwrap()
        .items;
    let mut snapshot = app.session_mut(1).state.clone();

    snapshot.data.controller_revision += 1;
    snapshot.data.runner_revision += 1;
    snapshot.data.active_turn_id = Some(TurnId::new().unwrap());
    snapshot.data.status = SessionStatus::Running;
    app.apply_snapshot(1, snapshot.clone());
    assert_eq!(
        app.session_summary(&target).unwrap().status,
        SessionStatus::Running
    );

    snapshot.data.controller_revision += 1;
    snapshot.data.runner_revision += 1;
    snapshot.data.active_turn_id = None;
    snapshot.data.status = SessionStatus::Idle;
    snapshot.data.last_outcome = Some(TurnOutcome::Completed);
    app.apply_snapshot(1, snapshot);
    let row = app.session_summary(&target).unwrap();
    assert_eq!(row.status, SessionStatus::Idle);
    assert_eq!(row.last_outcome, Some(TurnOutcome::Completed));
}

#[tokio::test(start_paused = true)]
async fn a_new_load_discards_context_from_the_previous_residency() {
    let mut app = app().await;
    let client = app.session_mut(1).client.clone();
    let context = client.context(CallOptions::default()).await.unwrap();
    app.session_mut(1).context = Some(context);
    let mut state = app.session_mut(1).state.clone();
    state.data.controller_revision += 1;
    state.data.load_id = Some("00000000000000000005".parse().unwrap());
    state.data.residency = Residency::Loaded;
    app.apply_snapshot(1, state);
    assert!(app.session_mut(1).context.is_none());
}

#[tokio::test(start_paused = true)]
async fn native_removed_session_releases_its_view_and_keeps_uncertain_input_target() {
    let mut app = app().await;
    let target = app.session_mut(1).address();
    let original = app.session_mut(1).target();
    let client = app.session_mut(1).client.clone();
    let stale_catalog =
        super::super::tasks::catalogs(&app.host.client, Some(target.agent_id.clone()), false)
            .await
            .unwrap();
    let mut events = super::super::tasks::subscribe_session(&app.host.client, target.clone())
        .await
        .unwrap();
    assert!(app.push_local_input(
        original.clone(),
        super::super::composer::Entry::new("unconfirmed original input".into()),
        MessageMode::Steer,
        None,
    ));
    let id = app.dock.local_inputs[0].id;
    // This is an acknowledgement-loss fixture; deletion and all state
    // observations below come from the actual in-process Host.
    app.on_local_pushed(id, Err(CallError::WaitTimeout { wait_timeout_ms: 1 }));
    app.composer.set_text("an unsent draft");
    client
        .delete(
            minicore_host_protocol::BindingExpectation::Current {},
            OperationId::new().unwrap(),
            true,
            CallOptions::default(),
        )
        .await
        .unwrap();
    crate::testing::real_bounded(async {
        while app.resident.get(1).is_some() {
            let notification = events.recv().await.unwrap().expect("native removal fact");
            if let ObservationNotification::Event(push) = notification {
                app.on_msg(super::super::Msg::Session(
                    1,
                    Box::new(super::super::SessionOp::Observed {
                        generation: 0,
                        event: Box::new(push.event),
                    }),
                ));
            }
        }
    })
    .await;
    assert!(app.resident.current().is_none());
    assert_eq!(app.composer.text(), "an unsent draft");
    assert_eq!(app.dock.local_inputs.len(), 1);
    assert_eq!(app.dock.local_inputs[0].target, original);
    assert_eq!(
        app.dock.local_inputs[0].status,
        super::super::unconfirmed::Status::Unconfirmed
    );
    app.on_msg(super::super::Msg::Catalogs(Ok(stale_catalog)));
    assert!(
        !app.catalog
            .agents
            .iter()
            .flat_map(|agent| &agent.sessions)
            .any(|row| row.id == target.session_id)
    );
    assert!(
        app.nav.pending_states[&target]
            .data
            .deletion
            .as_ref()
            .unwrap()
            .data
            .removed()
    );
}

#[tokio::test(start_paused = true)]
async fn explicit_recovery_retries_a_failed_read_of_an_already_finished_native_turn() {
    use crate::testing::{NativeHost, real_bounded};
    let mut fixture = NativeHost::new().await;
    let client = fixture.client.session(&fixture.target.session_id);
    let mut events =
        super::super::tasks::subscribe_session(&fixture.client, fixture.target.clone())
            .await
            .unwrap();
    client
        .send(
            minicore_host_protocol::BindingExpectation::Current {},
            MessageInput {
                message_id: MessageId::new().unwrap(),
                mode: MessageMode::Steer,
                text: "recover this actual result".into(),
                in_reply_to: None,
            },
            CallOptions::default(),
        )
        .await
        .unwrap();
    let call = real_bounded(fixture.calls.recv()).await.unwrap();
    call.text("retained complete result");
    call.finish();
    let event = real_bounded(async {
        loop {
            let notification = events.recv().await.unwrap().unwrap();
            if let ObservationNotification::Event(push) = notification
                && matches!(
                    push.event,
                    ObservationEvent::Activity(ActivityEvent::TurnFinished { .. })
                )
            {
                break push.event;
            }
        }
    })
    .await;
    let turn = event_turn(&event).unwrap().turn_id.clone();
    let info = client.info(CallOptions::default()).await.unwrap();
    let state = client.state(CallOptions::default()).await.unwrap();
    let (tx, mut messages) = tokio::sync::mpsc::channel(super::super::tasks::MESSAGE_CAPACITY);
    let mut app = App::new(fixture.client.clone(), tx, std::path::PathBuf::from("."));
    let history = crate::history::HistoryWindow::tail(&client, 60)
        .await
        .unwrap();
    app.resident
        .insert(super::super::Session::new(info, state, 1, client, history));
    app.resident.select(Some(1));
    app.on_session_event(1, event);
    real_bounded(async {
        loop {
            let message = messages.recv().await.unwrap();
            if let super::super::Msg::Session(1, op) = message {
                match *op {
                    super::super::SessionOp::Turn(known, Ok(result)) if known == turn => {
                        assert_eq!(result.turn_id, turn);
                        // Replace only this read's delivered result to
                        // model a failed read; the Turn itself is real.
                        app.on_op(
                            1,
                            super::super::SessionOp::Turn(
                                known,
                                Err(CallError::Connection {
                                    message: "injected read failure".into(),
                                }),
                            ),
                        );
                        break;
                    }
                    other => app.on_op(1, other),
                }
            }
        }
    })
    .await;
    assert!(app.session_mut(1).completed.contains(&turn));
    assert!(app.session_mut(1).failed_turn_reads.contains_key(&turn));
    assert!(app.session_mut(1).turn_reads.is_empty());
    app.on_action(super::super::Action::RetryRecovery);
    assert!(app.session_mut(1).turn_reads.contains(&turn));
    real_bounded(async {
        while app.session_mut(1).failed_turn_reads.contains_key(&turn) {
            app.on_msg(messages.recv().await.unwrap());
        }
    })
    .await;
    assert!(app.session_mut(1).completed.contains(&turn));
    assert_eq!(
        app.session_mut(1).transcript.last_answer(),
        Some("retained complete result")
    );
    assert!(app.session_mut(1).observation_error.is_none());
    messages.close();
    drop(app);
    drop(events);
    fixture.finish().await;
}

#[test]
fn tool_revision_finished_is_monotonic_per_load_and_resets_on_new_load() {
    let mut revisions = HashMap::new();
    let completed = HashSet::new();
    let tool = ToolCallRef {
        turn_id: "00000000000000000001".parse().unwrap(),
        tool_call_id: "call".parse().unwrap(),
    };
    let load_a: LoadId = "00000000000000000005".parse().unwrap();
    let load_b: LoadId = "00000000000000000006".parse().unwrap();

    assert!(record_tool_revision(
        &mut revisions,
        &tool,
        Some(load_a.clone()),
        2,
        false
    ));
    assert!(!tool_known_finished(&completed, &revisions, &tool));

    mark_tool_finished(&mut revisions, &tool, Some(&load_a));
    assert!(tool_known_finished(&completed, &revisions, &tool));

    assert!(record_tool_revision(
        &mut revisions,
        &tool,
        Some(load_a.clone()),
        3,
        false
    ));
    assert!(tool_known_finished(&completed, &revisions, &tool));

    assert!(!record_tool_revision(
        &mut revisions,
        &tool,
        Some(load_a),
        1,
        false
    ));
    assert!(tool_known_finished(&completed, &revisions, &tool));

    assert!(record_tool_revision(
        &mut revisions,
        &tool,
        Some(load_b),
        1,
        false
    ));
    assert!(!tool_known_finished(&completed, &revisions, &tool));
}

#[tokio::test(start_paused = true)]
async fn failed_hosted_tool_output_keeps_offset_and_never_enters_closed_outputs() {
    let mut app = app().await;
    let model = source(&app);
    let tool_source = ToolCallIdentity {
        turn: model.turn,
        tool_call_id: "call".parse().unwrap(),
    };
    let output_source = OutputSource::Toolcall {
        source: tool_source.clone(),
    };
    let key = tool_ref(&tool_source);
    app.on_session_event(
        1,
        ObservationEvent::Activity(ActivityEvent::ToolStarted {
            source: tool_source.clone(),
            data: ToolInvocationData {
                name: "bash".into(),
                arguments: serde_json::json!({"command": "printf abcdef"}),
            },
        }),
    );
    app.on_session_event(
        1,
        ObservationEvent::Activity(ActivityEvent::ToolOutput {
            source: tool_source.clone(),
            data: OutputDelta {
                channel: "stdout".into(),
                start: 0,
                end: 3,
                text: "abc".into(),
            },
        }),
    );
    app.on_session_event(
        1,
        ObservationEvent::Activity(ActivityEvent::ToolFinished {
            source: tool_source.clone(),
            data: Box::new(ToolFinishedData {
                history_position: 0,
                recorded_at: stamp(),
                result: ToolResultData {
                    outcome: minicore_host_runtime::tools::ToolResultOutcome::Success,
                    output: minicore_host_runtime::tools::ToolOutput::new("ok").unwrap(),
                },
                output_positions: vec![ChannelPosition {
                    channel: "stdout".into(),
                    end: 6,
                }],
            }),
        }),
    );
    let request_id = app.session_mut(1).outputs[0].request_id.unwrap();
    app.output_read_result(
        1,
        output_source.clone(),
        "stdout".into(),
        request_id,
        Err(CallError::Connection {
            message: "boom".into(),
        }),
    );
    {
        let session = app.session_mut(1);
        assert!(session.closed_outputs.is_empty());
        assert_eq!(session.outputs.len(), 1);
        let channel = &session.outputs[0];
        assert!(channel.failed);
        assert!(channel.fixed_final);
        assert_eq!(channel.rendered, 3);
        assert_eq!(channel.buffer.end(), 3);
        assert!(channel.buffer.text().is_empty());
    }
    app.retry_failed_reads(1);
    let retry_id = app.session_mut(1).outputs[0].request_id.unwrap();
    assert_ne!(retry_id, request_id);
    // A late failure for the same source and channel must not consume the retry.
    app.output_read_result(
        1,
        output_source.clone(),
        "stdout".into(),
        request_id,
        Err(CallError::Connection {
            message: "late failure".into(),
        }),
    );
    let channel = &app.session_mut(1).outputs[0];
    assert_eq!(channel.request_id, Some(retry_id));
    assert!(!channel.failed);
    app.output_read_result(
        1,
        output_source,
        "stdout".into(),
        retry_id,
        Ok(OutputRead::Tool(ToolTextSnapshot {
            source: tool_source,
            data: TextRangeData {
                channel: "stdout".into(),
                start: 3,
                end: 6,
                text: "def".into(),
                has_more: false,
            },
        })),
    );
    let session = app.session_mut(1);
    assert!(session.outputs.is_empty());
    assert_eq!(session.closed_outputs.len(), 1);
    let call = session.transcript.find_tool(&key).unwrap();
    assert_eq!(call.output_content(), ["abcdef"]);
}

#[test]
fn merge_delegation_origin_fills_missing_without_overwriting_or_fabricating_root() {
    let parent = SessionRef {
        agent_id: "00000000000000000001".parse().unwrap(),
        session_id: "00000000000000000010".parse().unwrap(),
    };
    let other_parent = SessionRef {
        agent_id: "00000000000000000001".parse().unwrap(),
        session_id: "00000000000000000011".parse().unwrap(),
    };
    let root = SessionRef {
        agent_id: "00000000000000000001".parse().unwrap(),
        session_id: "00000000000000000012".parse().unwrap(),
    };
    let other_root = SessionRef {
        agent_id: "00000000000000000001".parse().unwrap(),
        session_id: "00000000000000000013".parse().unwrap(),
    };
    let mut delegated_by = None;
    let mut delegation_root = None;

    assert!(super::super::state::merge_delegation_origin(
        &mut delegated_by,
        &mut delegation_root,
        Some(&parent),
        None,
    ));
    assert_eq!(delegated_by.as_ref(), Some(&parent));
    assert_eq!(delegation_root, None);

    assert!(super::super::state::merge_delegation_origin(
        &mut delegated_by,
        &mut delegation_root,
        Some(&other_parent),
        Some(&root),
    ));
    assert_eq!(delegated_by.as_ref(), Some(&parent));
    assert_eq!(delegation_root.as_ref(), Some(&root));

    assert!(!super::super::state::merge_delegation_origin(
        &mut delegated_by,
        &mut delegation_root,
        Some(&other_parent),
        Some(&other_root),
    ));
    assert_eq!(delegated_by.as_ref(), Some(&parent));
    assert_eq!(delegation_root.as_ref(), Some(&root));
}

#[tokio::test(start_paused = true)]
async fn observe_delegation_origin_survives_stale_catalog_read() {
    let mut app = app().await;
    let target = app.session_mut(1).address();
    app.catalog.agents = app
        .host
        .client
        .list_agents(AgentListRequest::default(), CallOptions::default())
        .await
        .unwrap()
        .items;
    app.catalog.loading = true;
    let stale = super::super::Ready {
        agents: app.catalog.agents.clone(),
        config: None,
        selected_agent: None,
    };
    let parent = SessionRef {
        agent_id: target.agent_id.clone(),
        session_id: "00000000000000000099".parse().unwrap(),
    };

    assert!(app.observe_delegation_origin(&target, Some(&parent), None, false));
    assert_eq!(
        app.session_summary(&target).unwrap().delegated_by.as_ref(),
        Some(&parent)
    );
    assert_eq!(app.session_summary(&target).unwrap().delegation_root, None);
    assert_eq!(
        app.resident
            .find_exact(&target)
            .unwrap()
            .info
            .delegated_by
            .as_ref(),
        Some(&parent)
    );

    app.on_msg(super::super::Msg::Catalogs(Ok(stale)));
    let row = app.session_summary(&target).unwrap();
    assert_eq!(row.delegated_by.as_ref(), Some(&parent));
    assert_eq!(row.delegation_root, None);
    assert!(app.catalog.pending_updates.is_empty());
}
