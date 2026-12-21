use std::sync::{Arc, Mutex};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use minicore_host::HostClient;
use minicore_host_core::{
    BoundExternalAgentResources, BoundResources, DIRECT_NETWORK, ExternalAgentResourceFuture,
    ExternalAgentRunner, ExternalAgentTurnRequest, ExternalTurnSettlement, Host, ModelDescription,
    PreparedTurnBinding, ProviderApi, ProviderDescription, RemoteContinuityEvidence,
    ResourceFuture, ResourceResolver,
    team::{AgentTool, TeamManager},
};
use minicore_host_protocol::{
    AgentConfig, AgentCreate, AgentId, AgentSource, CallOptions, Fault, HostLifecycle,
    HostShutdownRequest, HostShutdownStrategy, OperationId, ReasoningPreference,
    RemoteDeliveryState, SessionConfig, SessionRef, StorageMode, ToolBinding, TurnOutcome,
};
use minicore_host_runtime::{
    ExecutionConfig, ExecutionOptions,
    model::{
        Model, ModelCallContext, ModelDescriptor, ModelEvent, ModelFinishReason, ModelRequest,
        ModelStartFuture, ModelStream, ModelUsageSource,
    },
    prompt::DefaultPromptProvider,
    tools::ToolSet,
};
use serde_json::json;
use tokio::sync::mpsc;

use super::harness::Harness;
use crate::app::{Action, App, Msg, Panel, TaskFocus, overlay::async_tasks_for, tasks};
use crate::testing::real_bounded;
use crate::ui::{panel::Sheet, sheets};

fn install_mixed_catalog(app: &mut App) {
    // Supply catalog rows at the TUI boundary; the Host fixtures control execution.
    app.catalog.providers = [
        ("fixture", ProviderApi::Responses),
        ("agy", ProviderApi::External("agy".parse().unwrap())),
    ]
    .into_iter()
    .map(|(name, api)| ProviderDescription {
        name: name.into(),
        default_network: api.uses_http().then(|| DIRECT_NETWORK.into()),
        api,
        stream: None,
        request_timeout_ms: None,
        active_network: None,
        custom_header_count: 0,
    })
    .collect();
    app.catalog.models = [
        ("fixture", "fast-mini"),
        ("agy", "fast"),
        ("fixture", "gated"),
        ("fixture", "fast"),
        ("agy", "fast-alt"),
        ("fixture", "fast-max"),
    ]
    .into_iter()
    .map(|(provider, name)| ModelDescription {
        model: format!("{provider}/{name}").parse().unwrap(),
        provider: provider.into(),
        context_window: 128_000,
        supported_reasoning: vec![ReasoningPreference::Auto],
        default_reasoning: None,
        supports_tools: true,
        supports_web_search: false,
        web_search: None,
        stream: None,
    })
    .collect();
}

fn rows(sheet: &Sheet) -> Vec<(&str, Option<bool>)> {
    sheet
        .rows
        .iter()
        .map(|row| (row.label.as_str(), row.mark))
        .collect()
}

#[tokio::test]
async fn model_sheet_selects_the_current_compatible_row_and_accepts_the_displayed_fallback() {
    let mut h = Harness::opened().await;
    install_mixed_catalog(&mut h.app);
    h.ctrl(KeyCode::Char('l'));
    let sheet = sheets::sheet(&h.app, h.app.view.styles, 80, 22).unwrap();
    assert_eq!(sheet.status.as_deref(), Some("4 models"));
    assert_eq!(sheet.selected, Some(1));
    assert_eq!(
        rows(&sheet),
        [
            ("fixture/fast-mini", Some(false)),
            ("fixture/gated", Some(true)),
            ("fixture/fast", Some(false)),
            ("fixture/fast-max", Some(false)),
        ]
    );

    h.type_text("FST");
    let sheet = sheets::sheet(&h.app, h.app.view.styles, 80, 22).unwrap();
    assert_eq!(sheet.status.as_deref(), Some("3 of 4"));
    assert_eq!(sheet.selected, Some(0));
    h.press(KeyCode::Up);
    let sheet = sheets::sheet(&h.app, h.app.view.styles, 80, 22).unwrap();
    assert_eq!(sheet.selected, Some(2));
    h.press(KeyCode::Down);
    h.screen(100, 24);
    let hit = &h.app.hits.sheet_hit;
    assert_eq!(hit.total, 3);
    assert_eq!(hit.list_rows, 3);
    let click = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: hit.area.x + 2,
        row: hit.list_y + 2,
        modifiers: KeyModifiers::NONE,
    };
    assert!(h.app.on_mouse(click));
    let sheet = sheets::sheet(&h.app, h.app.view.styles, 80, 22).unwrap();
    assert_eq!(sheet.selected, Some(2));

    // A catalog refresh may remove a matching row without a filter edit to reset selection.
    h.app
        .catalog
        .models
        .retain(|model| model.model.as_str() != "fixture/fast-mini");
    let sheet = sheets::sheet(&h.app, h.app.view.styles, 80, 22).unwrap();
    assert_eq!(sheet.status.as_deref(), Some("2 of 3"));
    assert_eq!(sheet.selected, Some(1));
    assert_eq!(sheet.rows[1].label, "fixture/fast-max");
    h.press(KeyCode::Enter);
    h.until(|app| app.model_id() == Some("fixture/fast-max"))
        .await;
    assert!(h.app.overlay.is_none());
    h.finish().await;
}

struct DelegatingModel {
    descriptor: ModelDescriptor,
    worker: Mutex<Option<AgentId>>,
}

impl Model for DelegatingModel {
    fn descriptor(&self) -> &ModelDescriptor {
        &self.descriptor
    }

    fn start<'a>(&'a self, _: ModelRequest, _: ModelCallContext) -> ModelStartFuture<'a> {
        let events = if let Some(worker) = self.worker.lock().unwrap().take() {
            let tool_call_id: minicore_host_runtime::ToolCallId = "delegate".parse().unwrap();
            let arguments = json!({
                "action": "create",
                "agent": worker,
                "member": "external-worker",
                "text": "Review model choices",
            });
            vec![
                ModelEvent::ToolCallStart {
                    tool_call_id: tool_call_id.clone(),
                    tool_name: "agent".parse().unwrap(),
                },
                ModelEvent::tool_call_arguments_delta(tool_call_id.clone(), arguments.to_string()),
                ModelEvent::ToolCallEnd { tool_call_id },
                ModelEvent::Finish {
                    reason: ModelFinishReason::ToolCalls,
                },
            ]
        } else {
            vec![
                ModelEvent::text_delta("Delegated model review"),
                ModelEvent::Finish {
                    reason: ModelFinishReason::Stop,
                },
            ]
        };
        let stream = futures_util::stream::iter(events.into_iter().map(Ok));
        Box::pin(async move { Ok(Box::pin(stream) as ModelStream) })
    }
}

struct LocalExternalAgent(ModelDescriptor);

impl ExternalAgentRunner for LocalExternalAgent {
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
        // Consume the delegated input without launching AGY or calling a provider.
        Box::pin(async move {
            assert!(request.prompt_text.contains("Review model choices"));
            request.sink.mark_business_input_dispatched();
            let result = request.sink.try_complete_turn().await.map(|_| ());
            ExternalTurnSettlement {
                delivery: if result.is_ok() {
                    RemoteDeliveryState::Delivered
                } else {
                    RemoteDeliveryState::UncertainOrInterrupted
                },
                result,
                continuity: RemoteContinuityEvidence::None,
            }
        })
    }
}

struct DelegationResources {
    model: Arc<DelegatingModel>,
    external_agent: Arc<LocalExternalAgent>,
    scopes: Arc<TeamManager>,
}

impl DelegationResources {
    fn native(&self, tools: ToolSet) -> BoundResources {
        BoundResources {
            replay_origin: None,
            execution: ExecutionConfig::new(
                self.model.clone(),
                ReasoningPreference::Auto,
                tools,
                None,
                Arc::new(DefaultPromptProvider::new(None)),
            )
            .unwrap(),
            options: ExecutionOptions::default(),
        }
    }
}

impl ResourceResolver for DelegationResources {
    fn ensure_driver(&self, _: &AgentSource) -> Result<(), Fault> {
        Ok(())
    }

    fn validate(&self, _: &SessionConfig) -> Result<(), Fault> {
        Ok(())
    }

    fn resolve<'a>(&'a self, _: &'a SessionConfig) -> ResourceFuture<'a> {
        Box::pin(async { Ok(self.native(ToolSet::default())) })
    }

    fn resolve_for_turn<'a>(
        &'a self,
        _: &'a SessionConfig,
        binding: PreparedTurnBinding,
    ) -> ResourceFuture<'a> {
        Box::pin(async move {
            let mut tools = ToolSet::builder();
            tools.register(AgentTool::new(binding.capability(), self.scopes.clone()));
            Ok(self.native(tools.build().unwrap()))
        })
    }

    fn resolve_for_external_agent<'a>(
        &'a self,
        _: &'a SessionConfig,
        _: PreparedTurnBinding,
    ) -> ExternalAgentResourceFuture<'a> {
        Box::pin(async {
            Ok(Some(BoundExternalAgentResources {
                runner: self.external_agent.clone(),
                tools: None,
                options: ExecutionOptions::default(),
                capabilities: Default::default(),
                resume_domain: minicore_host_core::extensions::ExternalResumeDomain::Unscoped,
            }))
        })
    }
}

async fn create_session(client: &HostClient, name: &str, config: AgentConfig) -> SessionRef {
    let receipt = real_bounded(client.create_agent(
        AgentCreate {
            operation_id: OperationId::new().unwrap(),
            name: name.into(),
            mode: StorageMode::Memory,
            config,
            initial_message: None,
        },
        CallOptions::default(),
    ))
    .await
    .unwrap();
    SessionRef {
        agent_id: receipt.agent_id.unwrap(),
        session_id: receipt.session_id.unwrap(),
    }
}

async fn until(app: &mut App, messages: &mut mpsc::Receiver<Msg>, ready: impl Fn(&App) -> bool) {
    real_bounded(async {
        while !ready(app) {
            app.on_msg(messages.recv().await.expect("App message stream ended"));
            assert!(app.feedback.fatal.is_none(), "{:?}", app.feedback.fatal);
        }
    })
    .await;
}

#[tokio::test]
async fn tasks_model_sheet_and_completion_use_the_child_backend() {
    let descriptor = |model: &str, tools| {
        ModelDescriptor::new(
            model.parse().unwrap(),
            128_000,
            [ReasoningPreference::Auto].into(),
            tools,
        )
        .unwrap()
    };
    let model = Arc::new(DelegatingModel {
        descriptor: descriptor("fixture/gated", true),
        worker: Mutex::new(None),
    });
    let host = Host::memory(Arc::new(DelegationResources {
        model: model.clone(),
        external_agent: Arc::new(LocalExternalAgent(descriptor("agy/fast", false))),
        scopes: TeamManager::new(),
    }))
    .unwrap();
    let client = HostClient::in_process(host.clone()).unwrap();
    let mut config = AgentConfig::default();
    config.session_defaults.model = "fixture/gated".parse().unwrap();
    config.session_defaults.tools.push(ToolBinding {
        name: "agent".into(),
    });
    let root = create_session(&client, "Native model fixture", config).await;
    let mut config = AgentConfig {
        source: AgentSource::External("agy".parse().unwrap()),
        ..AgentConfig::default()
    };
    config.session_defaults.model = "agy/fast".parse().unwrap();
    let worker = create_session(&client, "External model fixture", config).await;
    *model.worker.lock().unwrap() = Some(worker.agent_id.clone());

    let (tx, mut messages) = mpsc::channel(tasks::MESSAGE_CAPACITY);
    let mut app = App::new(client.clone(), tx.clone(), std::env::temp_dir());
    tasks::bootstrap(client.clone(), tx, Some(root.agent_id.clone())).await;
    until(&mut app, &mut messages, |app| app.feedback.ready).await;
    app.open_session(root.clone());
    until(&mut app, &mut messages, |app| {
        !app.nav.loading_session && app.resident.current().is_some_and(|s| s.address() == root)
    })
    .await;
    app.composer.set_text("Delegate backend selection");
    app.on_action(Action::Submit { follow: false });
    until(&mut app, &mut messages, |app| {
        async_tasks_for(app, &root).iter().any(|item| {
            item.open_target().is_some_and(|(target, unavailable)| {
                !unavailable && target.agent_id == worker.agent_id
            })
        })
    })
    .await;
    app.open_panel(Panel::Delegations);
    until(&mut app, &mut messages, |app| {
        !app.tasks_fallback_active()
            && app.resident.current().is_some_and(|s| {
                s.info.agent_id == worker.agent_id
                    && s.last_outcome() == Some(TurnOutcome::Completed)
            })
    })
    .await;
    let child = app.resident.current().unwrap();
    assert_ne!(child.address(), worker);
    // An AGY Turn with no Host continuity evidence does not establish a binding.
    assert!(!app.resident.remote_bound(&child.address()));
    assert_eq!(child.info.delegated_by.as_ref(), Some(&root));
    assert_eq!(
        app.active_agent_source(),
        Some(&AgentSource::External("agy".parse().unwrap()))
    );
    assert_eq!(
        app.resident.find(&root).unwrap().info.config.source,
        AgentSource::Native
    );

    let press = |app: &mut App, code| {
        if let Some(action) = app.on_key(KeyEvent::new(code, KeyModifiers::NONE)) {
            app.on_action(action);
        }
    };
    press(&mut app, KeyCode::Enter);
    assert_eq!(app.active_split_focus(), Some(TaskFocus::Composer));
    install_mixed_catalog(&mut app);

    for ch in "/model".chars() {
        press(&mut app, KeyCode::Char(ch));
    }
    press(&mut app, KeyCode::Enter);
    let sheet = sheets::sheet(&app, app.view.styles, 80, 22).unwrap();
    let choices = [("agy/fast", Some(true)), ("agy/fast-alt", Some(false))];
    assert_eq!(sheet.title, "Models");
    assert_eq!(sheet.selected, Some(0));
    assert_eq!(sheet.status.as_deref(), Some("2 models"));
    assert_eq!(rows(&sheet), choices);
    press(&mut app, KeyCode::Esc);

    for ch in "/model FST".chars() {
        press(&mut app, KeyCode::Char(ch));
    }
    let completion = sheets::completion_sheet(&app, app.view.styles).unwrap();
    assert_eq!(rows(&completion), choices);
    press(&mut app, KeyCode::Down);
    let action = app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(action, Some(Action::SwitchModel(id)) if id == "agy/fast-alt"));

    messages.close();
    app.host.local_files.finish().await;
    drop(app);
    let control = host.process_control();
    control
        .shutdown(HostShutdownRequest {
            operation_id: OperationId::new().unwrap(),
            strategy: HostShutdownStrategy::Graceful,
        })
        .unwrap();
    real_bounded(async {
        let mut snapshot = control.snapshot().unwrap();
        while snapshot.lifecycle != HostLifecycle::Stopped {
            assert!(
                snapshot.shutdown_fault.is_none(),
                "{:?}",
                snapshot.shutdown_fault
            );
            snapshot = control.changed(&snapshot).await.unwrap();
        }
    })
    .await;
    client.close();
}
