//! A loopback provider around production resource policy and built-in tools.

use std::collections::BTreeMap;
use std::path::PathBuf;

use minicore_host::HostClient;
use minicore_host_core::{
    Host, HostConfig, ModelSettings, ProviderApi, ProviderSettings,
    runtime_resources::HostCredentials,
};
use minicore_host_protocol::{
    AgentConfig, AgentCreate, ApprovalMode, CallOptions, OperationId, ReasoningPreference,
    SessionRef, StorageMode, ToolBinding, WorkspaceRef,
};
use minicore_host_provider::SecretApiKey;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::mpsc,
};

use super::{NativeHost, real_bounded};

pub struct ToolProvider {
    requests: mpsc::Receiver<Value>,
    task: Option<tokio::task::JoinHandle<()>>,
    _workspace: Option<tempfile::TempDir>,
    marker: Option<PathBuf>,
}
impl ToolProvider {
    pub fn executions(&self) -> usize {
        usize::from(self.marker.as_ref().is_some_and(|path| path.exists()))
    }
    pub async fn request(&mut self) -> Value {
        real_bounded(self.requests.recv())
            .await
            .expect("provider received a real request")
    }
    pub async fn finish(mut self) {
        real_bounded(self.task.take().unwrap()).await.unwrap();
    }
}
impl Drop for ToolProvider {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

pub async fn with_approval_tool() -> (NativeHost, ToolProvider) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/chat/completions", listener.local_addr().unwrap());
    let (requests, incoming) = mpsc::channel(2);
    let task = tokio::spawn(async move {
        for body in [tool_response(), final_response()] {
            let (mut socket, _) = listener.accept().await.unwrap();
            let request = read_request(&mut socket).await;
            requests.send(request).await.unwrap();
            let head = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            socket.write_all(head.as_bytes()).await.unwrap();
            socket.write_all(body.as_bytes()).await.unwrap();
            socket.shutdown().await.unwrap();
        }
    });
    let workspace = tempfile::tempdir().unwrap();
    let workspace_path = workspace.path().to_string_lossy().into_owned();
    let marker = workspace.path().join("approved.marker");
    let selection = vec![ToolBinding {
        name: "bash".into(),
    }];
    let native = configured_host(endpoint, Some(workspace_path), selection).await;
    (
        native,
        ToolProvider {
            requests: incoming,
            task: Some(task),
            _workspace: Some(workspace),
            marker: Some(marker),
        },
    )
}

pub async fn with_provider_error(message: &str, streaming: bool) -> (NativeHost, ToolProvider) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/chat/completions", listener.local_addr().unwrap());
    let (requests, incoming) = mpsc::channel(1);
    let error = json!({"error":{"type":"invalid_request_error","code":"invalid_request","message":message}});
    let (status, content_type, body) = if streaming {
        ("200 OK", "text/event-stream", format!("data: {error}\n\n"))
    } else {
        ("400 Bad Request", "application/json", error.to_string())
    };
    let task = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        requests
            .send(read_request(&mut socket).await)
            .await
            .unwrap();
        let head = format!(
            "HTTP/1.1 {status}\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
            body.len()
        );
        socket.write_all(head.as_bytes()).await.unwrap();
        socket.write_all(body.as_bytes()).await.unwrap();
        socket.shutdown().await.unwrap();
    });
    let native = configured_host(endpoint, None, Vec::new()).await;
    (
        native,
        ToolProvider {
            requests: incoming,
            task: Some(task),
            _workspace: None,
            marker: None,
        },
    )
}

async fn configured_host(
    endpoint: String,
    workspace: Option<String>,
    selection: Vec<ToolBinding>,
) -> NativeHost {
    let model = "fixture/interaction".parse().unwrap();
    let baseurl = endpoint
        .strip_suffix("/chat/completions")
        .unwrap_or(&endpoint)
        .to_owned();
    let config = HostConfig {
        default_model: None,
        providers: BTreeMap::from([(
            "fixture".into(),
            ProviderSettings {
                baseurl,
                api: ProviderApi::ChatCompletions,
                api_key_env: "MINICORE_UNUSED_FIXTURE_KEY".into(),
                request_timeout_ms: None,
                stream: None,
                network: None,
                headers: Vec::new(),
            },
        )]),
        models: vec![ModelSettings {
            model,
            provider: "fixture".into(),
            provider_model: "interaction-fixture".into(),
            context_window: 128_000,
            supported_reasoning: vec![ReasoningPreference::Auto],
            default_reasoning: None,
            supports_tools: true,
            web_search: None,
            stream: None,
        }],
        tools: selection.clone(),
        ..HostConfig::default()
    };
    let credentials = HostCredentials {
        provider_keys: BTreeMap::from([(
            "fixture".into(),
            SecretApiKey::new("loopback-fixture-value").unwrap(),
        )]),
        remote_access_key: None,
    };
    let prepared = minicore_host::default_host_builder()
        .unwrap()
        .prepare_with_credentials(config, credentials)
        .await
        .unwrap();
    let host = Host::memory_configured(prepared).unwrap();
    let client = HostClient::in_process(host.clone()).unwrap();
    let mut config = AgentConfig::default();
    config.session_defaults.model = "fixture/interaction".parse().unwrap();
    config.session_defaults.tools = selection;
    config.session_defaults.workspace = workspace.map(|path| WorkspaceRef { path });
    config.session_defaults.execution.approval = ApprovalMode::Ask;
    config.session_defaults.execution.compaction.enabled = false;
    let receipt = client
        .create_agent(
            AgentCreate {
                operation_id: OperationId::new().unwrap(),
                name: "Native interaction fixture".into(),
                mode: StorageMode::Memory,
                config,
                default_session: None,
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
    let (_, unused_calls) = mpsc::unbounded_channel();
    NativeHost {
        host,
        client,
        target,
        calls: unused_calls,
    }
}

async fn read_request(socket: &mut TcpStream) -> Value {
    let mut bytes = Vec::new();
    let boundary = loop {
        if let Some(at) = bytes.windows(4).position(|part| part == b"\r\n\r\n") {
            break at + 4;
        }
        let mut chunk = [0; 4096];
        let count = socket.read(&mut chunk).await.unwrap();
        assert_ne!(count, 0);
        bytes.extend_from_slice(&chunk[..count]);
        assert!(
            bytes.len() < 1_000_000,
            "fixture request header exceeded its bound"
        );
    };
    let head = std::str::from_utf8(&bytes[..boundary]).unwrap();
    assert!(head.starts_with("POST /chat/completions HTTP/1.1\r\n"));
    let length: usize = head
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse().unwrap())
        })
        .unwrap();
    assert!(length < 1_000_000, "fixture request exceeded its bound");
    while bytes.len() < boundary + length {
        let mut chunk = [0; 4096];
        let count = socket.read(&mut chunk).await.unwrap();
        assert_ne!(count, 0);
        bytes.extend_from_slice(&chunk[..count]);
    }
    serde_json::from_slice(&bytes[boundary..boundary + length]).unwrap()
}

fn tool_response() -> String {
    let args = json!({
        "command": "printf 'approved fixture output' > approved.marker && printf 'approved fixture output'"
    })
    .to_string();
    format!(
        "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
        json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_fixture","type":"function","function":{"name":"bash","arguments":args}}]},"finish_reason":null}]}),
        json!({"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]})
    )
}
fn final_response() -> String {
    format!(
        "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
        json!({"choices":[{"index":0,"delta":{"content":"interaction completed"},"finish_reason":null}]}),
        json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]})
    )
}
