//! Real embedded Host/Runtime/provider tests with an explicitly scripted loopback server.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::Duration,
};

use minicore_host::{ClientSubscription, OutputBuffer, SessionClient};
use minicore_host_core::{
    ActivityEvent, HistoryItemData, HostConfig, LogOutput, LogSettings, ModelSettings,
    ObservationEvent, ObservationNotification, ProviderApi, ProviderSettings, StateEvent,
    TurnResultSnapshot,
};
use minicore_host_protocol::{
    AgentConfig, AgentRef, CallOptions, EventCategory, HistoryDirection, HistoryReadRequest,
    HostLifecycle, HostShutdownStrategy, MessageId, MessageInput, MessageMode, OutputSource,
    SessionRef, SubscribeRequest, SubscriptionScope, TurnId, TurnState,
};
use minicore_host_runtime::model::AssistantPart;
use minicore_tui::{
    config::{self, ConfigDirectory, Launch, Prepared},
    host::Hosted,
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    process::Command,
    sync::oneshot,
};

const KEY_NAME: &str = "MINICORE_TUI_EMBED_FIXTURE_KEY";
const HOST_PROMPT: &str = "# Shared Host fixture";
const ANSWER: &str = "Native in-process answer 🐈";
const REASONING: &str =
    "**Preparing project inspection**\n**Preparing project inspection**\n检查 🐈";

#[tokio::test]
async fn embedded_chat_completion_survives_directory_reopen_with_stable_agent_identity() {
    let temp = tempfile::tempdir().unwrap();
    probe("chat", temp.path()).await;
    probe("reopen", temp.path()).await;
}

#[tokio::test]
async fn embedded_responses_preserves_reasoning_boundaries_after_directory_reopen() {
    let temp = tempfile::tempdir().unwrap();
    probe("responses", temp.path()).await;
    probe("reopen", temp.path()).await;
}

#[tokio::test]
async fn embedded_shutdown_waits_for_accepted_work_and_actual_persistent_cleanup() {
    let temp = tempfile::tempdir().unwrap();
    probe("drain", temp.path()).await;
    probe("reopen", temp.path()).await;
}

#[tokio::test]
async fn frontend_reload_follows_native_application_restart_and_failure_outcomes() {
    let temp = tempfile::tempdir().unwrap();
    probe("reload", temp.path()).await;
}

async fn probe(case: &str, root: &Path) {
    // Each child owns one process-global production diagnostics subscriber.
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--ignored", "--exact", "embedded_host_probe", "--nocapture"])
        .env("MINICORE_TUI_EMBED_CASE", case)
        .env("MINICORE_TUI_EMBED_ROOT", root)
        .env(KEY_NAME, "explicit-unused-fixture-credential")
        .kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(30), command.output())
        .await
        .expect("bounded real Host integration probe")
        .unwrap();
    assert!(
        output.status.success(),
        "{case}:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "isolated production diagnostics; invoked by the integration cases"]
async fn embedded_host_probe() {
    let root = PathBuf::from(std::env::var_os("MINICORE_TUI_EMBED_ROOT").unwrap());
    let case = std::env::var("MINICORE_TUI_EMBED_CASE").unwrap();
    if case == "reload" {
        reload_frontend(&root).await;
        return;
    }
    if case == "reopen" {
        reopen(&root).await;
        return;
    }
    let api = if case == "responses" {
        ProviderApi::Responses
    } else {
        ProviderApi::ChatCompletions
    };
    let server = ScriptedServer::start(api.clone()).await;
    let home = fixture(&root, &server.endpoint, api.clone());
    if case == "chat" {
        std::fs::create_dir(home.dir().join("prompt")).unwrap();
        std::fs::write(home.dir().join("prompt/host.md"), HOST_PROMPT).unwrap();
        let host_path = home.dir().join("host.json");
        let mut host: Value = serde_json::from_slice(&std::fs::read(&host_path).unwrap()).unwrap();
        host["prompts"] = json!({"host": "prompt/host.md"});
        std::fs::write(host_path, serde_json::to_vec(&host).unwrap()).unwrap();
        for (declaration, relative, text) in [
            (
                "roles/fixture.json",
                "prompt/role.md",
                "Native Role fixture",
            ),
            (
                "agents/fixture.json",
                "prompt/agent.md",
                "Native Agent fixture",
            ),
        ] {
            let path = home.dir().join(declaration);
            std::fs::write(home.dir().join(relative), text).unwrap();
            let mut settings: Value =
                serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            settings.as_object_mut().unwrap().remove("instructions");
            settings["instructions_file"] = json!(relative);
            std::fs::write(path, serde_json::to_vec(&settings).unwrap()).unwrap();
        }
    }
    let launch = launch(&home);
    let mut hosted = Hosted::open(&launch).await.unwrap();
    let client = hosted.client();
    let initial = client.initial_info().clone();
    let effective = client.config(CallOptions::default()).await.unwrap();
    let loaded = minicore_host_core::config::load_config_directory(home.dir()).unwrap();
    assert_eq!(
        client.info(CallOptions::default()).await.unwrap().name,
        loaded.host.name
    );
    assert_eq!(effective.models.len(), loaded.host.models.len());
    assert_eq!(effective.models[0].model, loaded.host.models[0].model);
    assert_eq!(effective.providers.len(), loaded.host.providers.len());
    assert!(
        Hosted::open(&launch).await.is_err(),
        "a second owner must not acquire the same persistent root"
    );
    let agents = client
        .list_agents(
            minicore_host_core::AgentListRequest::default(),
            CallOptions::default(),
        )
        .await
        .unwrap()
        .items;
    assert_eq!(agents.len(), 1);
    assert_eq!(agents[0].sessions.len(), 1);
    let target = SessionRef {
        agent_id: agents[0].id.clone(),
        session_id: agents[0].sessions[0].id.clone(),
    };
    let native_agent = client
        .agent(
            AgentRef {
                host_id: initial.host_id.clone(),
                agent_id: target.agent_id.clone(),
            },
            CallOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(
        native_agent.info.configuration_source.as_ref().unwrap().key,
        "fixture"
    );
    let saved_host: Value =
        serde_json::from_slice(&std::fs::read(home.data_root().join("host.json")).unwrap())
            .unwrap();
    assert_eq!(saved_host["schema_version"], 3);
    assert_eq!(saved_host["data"]["configuration"]["source"], "file");
    assert!(saved_host["data"]["configuration"].get("config").is_none());
    let saved_agent: Value = serde_json::from_slice(
        &std::fs::read(
            home.data_root()
                .join("agents")
                .join(format!("{}.json", target.agent_id)),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(saved_agent["data"]["configuration"]["key"], "fixture");
    assert!(saved_agent["data"]["configuration"].get("config").is_none());
    assert!(
        home.data_root()
            .join("sessions")
            .join(target.session_id.as_str())
            .join("session.json")
            .is_file()
    );
    let session = client.session(&target.session_id);
    let info = session.info(CallOptions::default()).await.unwrap();
    assert_eq!(info.agent_id, target.agent_id);
    assert_eq!(
        info.binding_revision,
        agents[0].sessions[0].binding_revision
    );
    assert_eq!(
        info.external_continuity,
        minicore_host_protocol::ExternalContinuity::None {}
    );
    assert_eq!(info.config.role, loaded.agents[0].config.role);
    assert_eq!(info.config.instructions, "Native Agent fixture");
    let accepted = session
        .send(
            minicore_host_protocol::BindingExpectation::Revision {
                binding_revision: info.binding_revision,
            },
            MessageInput {
                message_id: MessageId::new().unwrap(),
                mode: MessageMode::FollowUp,
                text: "fixture input".into(),
                in_reply_to: None,
            },
            CallOptions::default(),
        )
        .await
        .unwrap();
    let request = server.reached.await.unwrap();
    assert_eq!(request["model"], "fixture-provider-model");
    assert_eq!(request["stream"], true);
    if case == "chat" {
        let system: Vec<_> = request["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|message| message["role"] == "system")
            .collect();
        assert!(system[0]["content"].as_str().is_some_and(|s| {
            s.starts_with(&format!("<host_instructions>\n{HOST_PROMPT}\n"))
                && s.ends_with("\n</host_instructions>")
        }));
        assert_eq!(
            system[1]["content"],
            "<role_instructions>\nNative Role fixture\n</role_instructions>\n\n<agent_instructions>\nNative Agent fixture\n</agent_instructions>"
        );
    }
    if api == ProviderApi::Responses {
        assert_eq!(request["store"], false);
        assert!(request.get("input").is_some());
        assert!(request.get("messages").is_none());
    } else {
        assert!(request.get("messages").is_some());
        assert!(request.get("input").is_none());
    }
    let state = session.state(CallOptions::default()).await.unwrap();
    let turn = state
        .data
        .active_turn_id
        .expect("the gated provider owns a real active Turn");
    let mut reasoning = None;
    if case == "drain" {
        hosted
            .request_shutdown(HostShutdownStrategy::Graceful)
            .unwrap();
        assert_eq!(
            hosted.snapshot().unwrap().lifecycle,
            HostLifecycle::Draining
        );
        let stopped = hosted.wait_stopped();
        tokio::pin!(stopped);
        assert!(
            futures_util::poll!(stopped.as_mut()).is_pending(),
            "acceptance is not cleanup completion"
        );
        server.release.send(()).unwrap();
        stopped.await.unwrap();
        server.task.await.unwrap();
    } else {
        let mut observation = client
            .subscribe(
                SubscribeRequest {
                    scope: SubscriptionScope::Session {
                        session_id: target.session_id.clone(),
                    },
                    categories: [
                        EventCategory::State,
                        EventCategory::Output,
                        EventCategory::Completion,
                    ]
                    .into(),
                },
                CallOptions::default(),
            )
            .await
            .unwrap();
        server.release.send(()).unwrap();
        // Reasoning completes at ModelFinished, before the Session publishes last_result.
        if api == ProviderApi::Responses {
            reasoning = Some(read_reasoning(&mut observation, &turn).await);
        }
        let result = wait_turn(&session, &turn, &mut observation).await;
        let info = result.info().unwrap();
        assert_eq!(info.state, TurnState::Finished);
        assert!(
            info.fault.is_none(),
            "scripted provider response must complete successfully: {info:?}"
        );
        assert!(
            result
                .history()
                .iter()
                .any(|entry| assistant_answer(&entry.item))
        );
        if let Some(observed) = reasoning.as_deref() {
            assert_eq!(observed, REASONING);
            assert!(
                result
                    .history()
                    .iter()
                    .any(|entry| assistant_reasoning(&entry.item) == Some(observed))
            );
        }
        server.task.await.unwrap();
    }
    std::fs::write(
        root.join("observed.json"),
        serde_json::to_vec(&json!({
            "host_id": initial.host_id,
            "incarnation": initial.host_incarnation,
            "target": target,
            "turn": turn,
            "message": accepted.message_id,
            "reasoning": reasoning,
        }))
        .unwrap(),
    )
    .unwrap();
    hosted
        .shutdown(HostShutdownStrategy::Graceful)
        .await
        .unwrap();
    assert_eq!(hosted.snapshot().unwrap().lifecycle, HostLifecycle::Stopped);
    let log = std::fs::read_to_string(root.join("diagnostics.jsonl")).unwrap();
    assert!(!log.contains("explicit-unused-fixture-credential"));
    assert!(!log.contains("fixture input"));
    assert!(
        log.lines()
            .all(|line| serde_json::from_str::<Value>(line).is_ok())
    );
    assert_eq!(
        std::fs::read_to_string(root.join("session/old-agent.data")).unwrap(),
        "not migrated"
    );
}

async fn reopen(root: &Path) {
    let home = ConfigDirectory::resolve(Some(root), Some(&root.join("data"))).unwrap();
    let saved: Value =
        serde_json::from_slice(&std::fs::read(root.join("observed.json")).unwrap()).unwrap();
    let mut loaded = minicore_host_core::config::load_config_directory(home.dir()).unwrap();
    std::fs::write(
        home.dir().join("host.json"),
        "{ invalid directory configuration",
    )
    .unwrap();
    assert!(Hosted::open(&launch(&home)).await.is_err());
    loaded.host.name = "Directory configuration on reopen".into();
    std::fs::write(
        home.dir().join("host.json"),
        serde_json::to_vec(&host_file(home.dir(), &loaded.host)).unwrap(),
    )
    .unwrap();
    let source = home.dir().join("agents").join("fixture.json");
    let renamed = home.dir().join("agents").join("renamed.json");
    let mut declaration: Value = serde_json::from_slice(&std::fs::read(&source).unwrap()).unwrap();
    declaration["name"] = "Renamed declared Agent".into();
    declaration
        .as_object_mut()
        .unwrap()
        .remove("instructions_file");
    declaration["instructions"] = "Instructions for future Sessions".into();
    std::fs::rename(source, &renamed).unwrap();
    std::fs::write(renamed, serde_json::to_vec(&declaration).unwrap()).unwrap();
    let mut hosted = Hosted::open(&launch(&home)).await.unwrap();
    let client = hosted.client();
    assert_eq!(
        serde_json::to_value(&client.initial_info().host_id).unwrap(),
        saved["host_id"]
    );
    assert_ne!(
        serde_json::to_value(&client.initial_info().host_incarnation).unwrap(),
        saved["incarnation"]
    );
    assert_eq!(
        client.info(CallOptions::default()).await.unwrap().name,
        loaded.host.name
    );
    let reopened = client.config(CallOptions::default()).await.unwrap();
    assert_eq!(reopened.models.len(), loaded.host.models.len());
    assert_eq!(reopened.models[0].model, loaded.host.models[0].model);
    let target: SessionRef = serde_json::from_value(saved["target"].clone()).unwrap();
    let agents = client
        .list_agents(
            minicore_host_core::AgentListRequest::default(),
            CallOptions::default(),
        )
        .await
        .unwrap()
        .items;
    assert_eq!(agents.len(), 1);
    assert_eq!(agents[0].id, target.agent_id);
    assert_eq!(agents[0].name, "Renamed declared Agent");
    assert_eq!(agents[0].sessions.len(), 1);
    assert_eq!(agents[0].sessions[0].id, target.session_id);
    let session = client.session(target.session_id);
    assert_eq!(
        session
            .info(CallOptions::default())
            .await
            .unwrap()
            .config
            .instructions,
        "Native Agent fixture"
    );
    let state = session.state(CallOptions::default()).await.unwrap();
    assert!(
        state.data.active_turn_id.is_none(),
        "reopen must not reconstruct execution"
    );
    assert_eq!(
        state.data.binding_revision,
        agents[0].sessions[0].binding_revision
    );
    assert_eq!(
        state.data.external_continuity,
        minicore_host_protocol::ExternalContinuity::None {}
    );
    assert!(state.data.next_turn.is_empty() && state.data.next_step.is_empty());
    let history = session
        .history(
            HistoryReadRequest {
                direction: HistoryDirection::Forward,
                cursor: None,
                limit: 100,
            },
            CallOptions::default(),
        )
        .await
        .unwrap();
    assert!(history.data.items.iter().any(|entry| {
        assistant_answer(&entry.item)
            && entry.execution.as_ref().is_some_and(|origin| {
                origin.agent_id == target.agent_id
                    && origin.source == minicore_host_protocol::AgentSource::Native
            })
    }));
    assert!(history.data.items.iter().any(|entry| matches!(
        &entry.item,
        HistoryItemData::TurnFinished {
            remote_delivery: None,
            ..
        }
    )));
    if let Some(expected) = saved["reasoning"].as_str() {
        assert_eq!(expected, REASONING);
        assert!(
            history
                .data
                .items
                .iter()
                .any(|entry| { assistant_reasoning(&entry.item) == Some(expected) })
        );
    }
    assert!(history.data.items.iter().any(|entry| matches!(&entry.item, HistoryItemData::User { message_id: Some(message_id), text, .. } if text == "fixture input" && serde_json::to_value(message_id).unwrap() == saved["message"])));
    let turn = serde_json::from_value(saved["turn"].clone()).unwrap();
    let result = session
        .turn_result(turn, CallOptions::default())
        .await
        .unwrap();
    assert!(result.info().is_none());
    assert!(result.saved_terminal().is_some());
    hosted
        .shutdown(HostShutdownStrategy::Graceful)
        .await
        .unwrap();
}

fn assistant_answer(item: &HistoryItemData) -> bool {
    matches!(item, HistoryItemData::Assistant { response } if response.content.iter().any(|part| matches!(part, AssistantPart::Text(text) if text.as_ref() == ANSWER)))
}

fn assistant_reasoning(item: &HistoryItemData) -> Option<&str> {
    let HistoryItemData::Assistant { response } = item else {
        return None;
    };
    response.content.iter().find_map(|part| match part {
        AssistantPart::Reasoning(reasoning) => reasoning.text(),
        _ => None,
    })
}

async fn wait_turn(
    session: &SessionClient,
    turn: &TurnId,
    observation: &mut ClientSubscription,
) -> TurnResultSnapshot {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let ObservationNotification::Event(push) = observation.recv().await.unwrap().unwrap()
            else {
                panic!("the bounded fixture must retain its Session state events");
            };
            if let ObservationEvent::State(StateEvent::Session { data, .. }) = &push.event
                && data.last_result.as_ref().map(|result| &result.turn_id) == Some(turn)
            {
                break;
            }
        }
        session
            .turn_result(turn.clone(), CallOptions::default())
            .await
            .unwrap()
    })
    .await
    .expect("bounded native turn completion")
}

async fn read_reasoning(subscription: &mut ClientSubscription, turn: &TurnId) -> String {
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut buffer: Option<OutputBuffer> = None;
        loop {
            let ObservationNotification::Event(push) = subscription.recv().await.unwrap().unwrap()
            else {
                panic!("the bounded fixture must retain its actual output events");
            };
            if let ObservationEvent::Activity(ActivityEvent::ModelOutput { source, data }) =
                &push.event
                && data.channel == "reasoning"
            {
                assert_eq!(&source.turn.turn_id, turn);
                assert_eq!(source.response_index, 0);
                buffer.get_or_insert_with(|| {
                    OutputBuffer::new(
                        OutputSource::Model {
                            source: source.clone(),
                        },
                        "reasoning".into(),
                    )
                });
            }
            if let Some(buffer) = &mut buffer {
                buffer.event(&push.event).unwrap();
                if buffer.is_complete() {
                    return buffer.text().to_owned();
                }
            }
        }
    })
    .await
    .expect("bounded native reasoning observation")
}

fn launch(home: &ConfigDirectory) -> Box<Launch> {
    let Prepared::Launch(launch) = config::prepare(home, None).unwrap() else {
        panic!("configured fixture must launch");
    };
    launch
}

fn fixture(root: &Path, endpoint: &str, api: ProviderApi) -> ConfigDirectory {
    let home = ConfigDirectory::resolve(Some(root), Some(&root.join("data"))).unwrap();
    let model = "fixture/native".parse().unwrap();
    let suffix = match api {
        ProviderApi::ChatCompletions => "/chat/completions",
        ProviderApi::Responses => "/responses",
        ProviderApi::Extension(_) | ProviderApi::External(_) => "",
    };
    let baseurl = endpoint.strip_suffix(suffix).unwrap().to_owned();
    let config = HostConfig {
        name: "Embedded integration fixture".into(),
        model_retries: 0,
        default_model: None,
        providers: BTreeMap::from([(
            "fixture".into(),
            ProviderSettings {
                baseurl,
                api,
                api_key_env: KEY_NAME.into(),
                request_timeout_ms: None,
                stream: None,
                network: None,
                headers: Vec::new(),
            },
        )]),
        models: vec![ModelSettings {
            model,
            provider: "fixture".into(),
            provider_model: "fixture-provider-model".into(),
            context_window: 128_000,
            supported_reasoning: vec![Default::default()],
            default_reasoning: None,
            supports_tools: true,
            web_search: None,
            stream: None,
        }],
        logging: LogSettings {
            output: LogOutput::File {
                path: root.join("diagnostics.jsonl").to_string_lossy().into(),
            },
            ..LogSettings::default()
        },
        ..HostConfig::default()
    };
    let mut agent = AgentConfig::default();
    agent.role.instructions = "Native Role fixture".into();
    agent.instructions = "Native Agent fixture".into();
    agent.session_defaults.model = config.models[0].model.clone();
    agent.session_defaults.execution.compaction.enabled = false;
    std::fs::write(home.ui_file(), r#"{"ui":{"bell":false}}"#).unwrap();
    std::fs::write(
        home.dir().join("host.json"),
        serde_json::to_vec_pretty(&host_file(home.dir(), &config)).unwrap(),
    )
    .unwrap();
    write_agent(&home, &agent);
    std::fs::create_dir_all(root.join("session")).unwrap();
    std::fs::write(root.join("session/old-agent.data"), "not migrated").unwrap();
    home
}

// File declarations are provider-based; native HostConfig remains an effective runtime value.
fn host_file(directory: &Path, config: &HostConfig) -> Value {
    let [model] = config.models.as_slice() else {
        panic!("embedded fixture has exactly one model");
    };
    let provider = config.provider_for(model).unwrap();
    let mut file = serde_json::to_value(config).unwrap();
    file.as_object_mut().unwrap().remove("prompts");
    file.as_object_mut().unwrap().remove("extensions");
    let mut prompts = serde_json::Map::new();
    let mut write_prompt = |key: &str, filename: &str, text: &str| {
        let dir = directory.join("prompt");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(filename), text).unwrap();
        prompts.insert(key.into(), json!(format!("prompt/{filename}")));
    };
    if !config.prompts.host.is_empty() {
        write_prompt("host", "host.md", &config.prompts.host);
    }
    if let Some(subagent) = &config.prompts.subagent {
        write_prompt("subagent", "subagent.md", subagent);
    }
    if let Some(compaction) = &config.prompts.compaction {
        write_prompt("compaction", "compaction.md", compaction);
    }
    if let Some(continuation) = &config.prompts.compaction_continuation {
        write_prompt(
            "compaction_continuation",
            "compaction-continuation.md",
            continuation,
        );
    }
    if !prompts.is_empty() {
        file["prompts"] = Value::Object(prompts);
    }
    file["providers"] = json!({model.provider.as_str(): {
        "baseurl": provider.baseurl,
        "api": provider.api,
        "api_key": format!("${}", provider.api_key_env),
        "stream": provider.stream,
        "request_timeout_ms": provider.request_timeout_ms,
    }});
    file["models"] = json!([{
        "name": model.model,
        "provider": model.provider,
        "model": model.provider_model,
        "reasoning": model.supported_reasoning,
        "context_window": model.context_window,
        "supports_tools": model.supports_tools,
        "web_search": model.web_search,
        "stream": model.stream,
    }]);
    file
}

fn write_agent(directory: &ConfigDirectory, config: &AgentConfig) {
    std::fs::create_dir_all(directory.dir().join("roles")).unwrap();
    std::fs::create_dir_all(directory.dir().join("agents")).unwrap();
    std::fs::write(
        directory.dir().join("roles").join("fixture.json"),
        serde_json::to_vec_pretty(&config.role).unwrap(),
    )
    .unwrap();
    std::fs::write(
        directory.dir().join("agents").join("fixture.json"),
        serde_json::to_vec_pretty(&json!({
            "key": "fixture",
            "name": "Native integration",
            "role": "fixture",
            "instructions": config.instructions,
            "session_defaults": config.session_defaults,
        }))
        .unwrap(),
    )
    .unwrap();
}

async fn reload_frontend(root: &Path) {
    use minicore_host_core::LogLevel;
    use minicore_host_protocol::HostReloadResult;
    use minicore_tui::app::{App, MESSAGE_CAPACITY, Msg};

    let home = fixture(
        root,
        "http://127.0.0.1:1/v1/chat/completions",
        ProviderApi::ChatCompletions,
    );
    let launch = launch(&home);
    let mut hosted = Hosted::open(&launch).await.unwrap();
    let client = hosted.client();
    let (tx, mut messages) = tokio::sync::mpsc::channel(MESSAGE_CAPACITY);
    let mut app = App::new(client.clone(), tx, root.into());
    app.host.config_directory = Some(home.clone());
    std::fs::write(home.ui_file(), "{ UI settings are not Host reload input").unwrap();

    let loaded = minicore_host_core::config::load_config_directory(home.dir()).unwrap();
    let mut candidate = loaded.host;
    let agents = client
        .list_agents(
            minicore_host_core::AgentListRequest::default(),
            CallOptions::default(),
        )
        .await
        .unwrap()
        .items;
    let agent_id = agents[0].id.clone();
    assert_eq!(agents[0].sessions.len(), 1);
    let session = client.session(&agents[0].sessions[0].id);
    let existing_session = session.info(CallOptions::default()).await.unwrap().config;
    candidate.name = "Applied through the real frontend".into();
    candidate.model_retries = 2;
    candidate.models[0].model = "fixture/reloaded".parse().unwrap();
    let mut defaults = loaded.agents[0].config.clone();
    defaults.session_defaults.model = candidate.models[0].model.clone();
    defaults.role.instructions = "Reloaded Role instructions".into();
    defaults.instructions = "Reloaded Agent instructions".into();
    std::fs::write(
        home.dir().join("host.json"),
        serde_json::to_vec(&host_file(home.dir(), &candidate)).unwrap(),
    )
    .unwrap();
    write_agent(&home, &defaults);
    std::fs::create_dir_all(home.commands_dir()).unwrap();
    std::fs::write(home.commands_dir().join("review-fixture.md"), "Review $1").unwrap();
    assert!(matches!(
        run_reload(&mut app, &mut messages).await.unwrap(),
        HostReloadResult::Applied { .. }
    ));
    assert_eq!(
        client
            .agent(
                AgentRef {
                    host_id: client.initial_info().host_id.clone(),
                    agent_id: agent_id.clone(),
                },
                CallOptions::default()
            )
            .await
            .unwrap()
            .info
            .config,
        defaults
    );
    let reloaded_session = session.info(CallOptions::default()).await.unwrap().config;
    // Declared role/agent instructions never rewrite existing Sessions, and
    // removing a model from host.json preserves the Session's recorded model.
    assert_eq!(reloaded_session, existing_session);
    assert_eq!(app.catalog.templates[0].name, "review-fixture");
    while app.catalog.models.is_empty() {
        app.on_msg(messages.recv().await.unwrap());
    }
    assert_eq!(app.catalog.models[0].model.as_str(), "fixture/reloaded");
    let applied = client.config(CallOptions::default()).await.unwrap();
    assert_eq!(
        client.info(CallOptions::default()).await.unwrap().name,
        candidate.name
    );
    assert_eq!(applied.models.len(), candidate.models.len());
    assert_eq!(applied.models[0].model, candidate.models[0].model);

    app.catalog.selected_agent = Some(agent_id.clone());
    app.on_action(minicore_tui::app::Action::CreateAgent(
        "Dynamic copy".into(),
    ));
    let copied = loop {
        let message = messages.recv().await.unwrap();
        if let Msg::AgentCreated(_, result) = &message {
            let target = result.clone().unwrap();
            app.on_msg(message);
            break target;
        }
        app.on_msg(message);
    };
    let copied_agent = client
        .agent(
            AgentRef {
                host_id: client.initial_info().host_id.clone(),
                agent_id: copied.agent_id,
            },
            CallOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(copied_agent.info.config, defaults);
    assert!(copied_agent.info.configuration_source.is_none());

    let mut restart = candidate.clone();
    restart.logging.level = LogLevel::Debug;
    let mut restart_defaults = defaults.clone();
    restart_defaults.instructions = "Must wait for restart".into();
    write_agent(&home, &restart_defaults);
    std::fs::write(
        home.dir().join("host.json"),
        serde_json::to_vec(&host_file(home.dir(), &restart)).unwrap(),
    )
    .unwrap();
    assert!(matches!(
        run_reload(&mut app, &mut messages).await.unwrap(),
        HostReloadResult::RestartRequired { .. }
    ));
    assert!(
        app.feedback
            .notices
            .iter()
            .any(|notice| notice.text.contains("requires a restart"))
    );
    assert_eq!(
        client.config(CallOptions::default()).await.unwrap(),
        applied
    );

    assert_eq!(
        client
            .agent(
                AgentRef {
                    host_id: client.initial_info().host_id.clone(),
                    agent_id: agent_id.clone(),
                },
                CallOptions::default()
            )
            .await
            .unwrap()
            .info
            .config,
        defaults
    );

    let mut failing = host_file(home.dir(), &candidate);
    failing["providers"]["fixture"]["baseurl"] = "not a provider URL".into();
    std::fs::write(
        home.dir().join("host.json"),
        serde_json::to_vec(&failing).unwrap(),
    )
    .unwrap();
    assert!(run_reload(&mut app, &mut messages).await.is_err());
    assert_eq!(
        client.config(CallOptions::default()).await.unwrap(),
        applied
    );
    assert_eq!(
        client
            .agent(
                AgentRef {
                    host_id: client.initial_info().host_id.clone(),
                    agent_id: agent_id.clone(),
                },
                CallOptions::default()
            )
            .await
            .unwrap()
            .info
            .config,
        defaults
    );
    let reloaded_session = session.info(CallOptions::default()).await.unwrap().config;
    // Declared role/agent instructions never rewrite existing Sessions, and
    // removing a model from host.json preserves the Session's recorded model.
    assert_eq!(reloaded_session, existing_session);
    assert!(
        app.feedback
            .notices
            .iter()
            .any(|notice| notice.level == minicore_tui::app::NoticeLevel::Error)
    );
    assert!(
        !app.feedback
            .notices
            .iter()
            .any(|notice| notice.text.contains("not a provider URL"))
    );

    messages.close();
    while let Ok(message) = messages.try_recv() {
        if let Msg::Catalogs(result) = message {
            result.unwrap();
        }
    }
    drop(app);
    hosted
        .shutdown(HostShutdownStrategy::Graceful)
        .await
        .unwrap();
    assert_eq!(hosted.snapshot().unwrap().lifecycle, HostLifecycle::Stopped);
}

async fn run_reload(
    app: &mut minicore_tui::app::App,
    messages: &mut tokio::sync::mpsc::Receiver<minicore_tui::app::Msg>,
) -> Result<minicore_host_protocol::HostReloadResult, String> {
    use minicore_tui::app::{Action, Msg};
    app.on_action(Action::ReloadHost);
    loop {
        let message = messages.recv().await.unwrap();
        if let Msg::Reloaded(result) = message {
            let outcome = result
                .as_ref()
                .map(|reloaded| reloaded.result.clone())
                .map_err(Clone::clone);
            app.on_msg(Msg::Reloaded(result));
            return outcome;
        }
        app.on_msg(message);
    }
}

struct ScriptedServer {
    endpoint: String,
    reached: oneshot::Receiver<Value>,
    release: oneshot::Sender<()>,
    task: tokio::task::JoinHandle<()>,
}

impl ScriptedServer {
    async fn start(api: ProviderApi) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let path = if api == ProviderApi::Responses {
            "/v1/responses"
        } else {
            "/v1/chat/completions"
        };
        let endpoint = format!("http://{}{path}", listener.local_addr().unwrap());
        let (request_tx, reached) = oneshot::channel();
        let (release, response_rx) = oneshot::channel();
        let task = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let (actual_path, request) = read_request(&mut socket).await;
            assert_eq!(actual_path, path);
            request_tx.send(request).unwrap();
            response_rx.await.unwrap();
            let body = response(api);
            let headers = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            socket.write_all(headers.as_bytes()).await.unwrap();
            socket.write_all(body.as_bytes()).await.unwrap();
            socket.shutdown().await.unwrap();
        });
        Self {
            endpoint,
            reached,
            release,
            task,
        }
    }
}

async fn read_request(socket: &mut TcpStream) -> (String, Value) {
    let mut bytes = Vec::new();
    let boundary = loop {
        if let Some(at) = bytes.windows(4).position(|part| part == b"\r\n\r\n") {
            break at + 4;
        }
        let mut chunk = [0; 4096];
        let count = socket.read(&mut chunk).await.unwrap();
        assert_ne!(count, 0);
        bytes.extend_from_slice(&chunk[..count]);
    };
    let head = std::str::from_utf8(&bytes[..boundary]).unwrap();
    let path = head
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .to_owned();
    let length: usize = head
        .lines()
        .find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse().unwrap())
        })
        .unwrap();
    while bytes.len() < boundary + length {
        let mut chunk = [0; 4096];
        let count = socket.read(&mut chunk).await.unwrap();
        assert_ne!(count, 0);
        bytes.extend_from_slice(&chunk[..count]);
    }
    (
        path,
        serde_json::from_slice(&bytes[boundary..boundary + length]).unwrap(),
    )
}

fn response(api: ProviderApi) -> String {
    if api == ProviderApi::ChatCompletions {
        return format!(
            "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
            json!({"choices":[{"index":0,"delta":{"content":ANSWER},"finish_reason":null}]}),
            json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]})
        );
    }
    let part = json!({"type":"output_text","text":ANSWER});
    let item = json!({"type":"message","id":"msg_fixture","role":"assistant","status":"completed","content":[part]});
    let summary = json!({"type":"summary_text","text":"**Preparing project inspection**"});
    let reasoning = json!({"type":"reasoning","id":"rs_fixture","status":"completed","summary":[summary,summary],"encrypted_content":"fixture-cipher"});
    let completed_reasoning = json!({"type":"reasoning","id":"rs_completed","status":"completed","summary":[{"type":"summary_text","text":"检查 🐈"}],"encrypted_content":"completed-fixture-cipher"});
    let mut events = vec![
        json!({"type":"response.created","response":{"id":"resp_fixture","status":"in_progress","output":[]}}),
        json!({"type":"response.output_item.added","output_index":0,"item":{"type":"reasoning","id":"rs_fixture","summary":[]}}),
    ];
    for index in 0..2 {
        events.push(json!({"type":"response.reasoning_summary_part.added","output_index":0,"item_id":"rs_fixture","summary_index":index,"part":{"type":"summary_text","text":""}}));
        for delta in ["**Preparing ", "", "project inspection**"] {
            events.push(json!({"type":"response.reasoning_summary_text.delta","output_index":0,"item_id":"rs_fixture","summary_index":index,"delta":delta}));
        }
        events.push(json!({"type":"response.reasoning_summary_text.done","output_index":0,"item_id":"rs_fixture","summary_index":index,"text":summary["text"]}));
        events.push(json!({"type":"response.reasoning_summary_part.done","output_index":0,"item_id":"rs_fixture","summary_index":index,"part":summary}));
    }
    events.extend([
        json!({"type":"response.output_item.done","output_index":0,"item":reasoning}),
        json!({"type":"response.output_item.added","output_index":1,"item":{"type":"reasoning","id":"rs_completed","summary":[]}}),
        json!({"type":"response.output_item.done","output_index":1,"item":completed_reasoning}),
        json!({"type":"response.output_item.added","output_index":2,"item":{"type":"message","id":"msg_fixture","role":"assistant","status":"in_progress","content":[]}}),
        json!({"type":"response.content_part.added","output_index":2,"item_id":"msg_fixture","content_index":0,"part":{"type":"output_text","text":""}}),
        json!({"type":"response.output_text.delta","output_index":2,"item_id":"msg_fixture","content_index":0,"delta":ANSWER}),
        json!({"type":"response.output_text.done","output_index":2,"item_id":"msg_fixture","content_index":0,"text":ANSWER}),
        json!({"type":"response.content_part.done","output_index":2,"item_id":"msg_fixture","content_index":0,"part":part}),
        json!({"type":"response.output_item.done","output_index":2,"item":item}),
        json!({"type":"response.completed","response":{"id":"resp_fixture","status":"completed","output":[reasoning,completed_reasoning,item]}}),
    ]);
    events
        .into_iter()
        .enumerate()
        .map(|(sequence, mut event)| {
            event["sequence_number"] = json!(sequence);
            format!(
                "event: {}\ndata: {event}\n\n",
                event["type"].as_str().unwrap()
            )
        })
        .collect()
}
