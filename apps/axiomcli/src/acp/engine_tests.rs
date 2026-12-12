use super::*;
use crate::agent::{AgentEngine, TurnRunner};
use crate::auth::AuthManager;
use crate::config::Config;
use crate::policy::{Effect, ToolAccess};
use crate::provider::{InferenceProvider, ProviderSecurityVerification};
use crate::session::model_for_resume;
use crate::tools::{Tool, ToolContext, ToolRegistry, ToolResult};
use async_trait::async_trait;
use axiom_inference::{
    AssistantTurn, ChatRole, FinishReason, FunctionCall, InferenceRequest, InvocationState,
    ModelInfo, ProviderEvent, ProviderSecurityState, RequestUsage, ThinkingMode, ToolCall,
};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::sync::{Mutex as AsyncMutex, Notify};

#[derive(Clone)]
enum ScriptedStep {
    Text(String),
    Error(String),
    DeltaThenWaitCancel {
        delta: String,
        started: Arc<Notify>,
    },
    ToolCall {
        call_id: String,
        tool_name: String,
        arguments: Value,
    },
    DropEventsEarlyThenReply(String),
}

struct MockProvider {
    models: AsyncMutex<Vec<ModelInfo>>,
    inference_models: AsyncMutex<Option<Vec<ModelInfo>>>,
    steps: AsyncMutex<VecDeque<ScriptedStep>>,
    requests: AsyncMutex<Vec<InferenceRequest>>,
    models_barrier: AsyncMutex<Option<Arc<Notify>>>,
    accounting_barrier: AsyncMutex<Option<(Arc<Notify>, Arc<Notify>)>>,
}

impl MockProvider {
    fn with_steps(models: Vec<ModelInfo>, steps: Vec<ScriptedStep>) -> Self {
        Self {
            models: AsyncMutex::new(models),
            inference_models: AsyncMutex::new(None),
            steps: AsyncMutex::new(steps.into_iter().collect()),
            requests: AsyncMutex::new(Vec::new()),
            models_barrier: AsyncMutex::new(None),
            accounting_barrier: AsyncMutex::new(None),
        }
    }
}

#[async_trait]
impl InferenceProvider for MockProvider {
    async fn verify_security(
        &self,
        _model: &str,
        cancellation: CancellationToken,
    ) -> crate::Result<ProviderSecurityVerification> {
        if cancellation.is_cancelled() {
            return Err(crate::AxiomError::Cancelled);
        }
        Ok(ProviderSecurityVerification {
            state: ProviderSecurityState::UnattestedDevelopment,
            evidence: None,
        })
    }

    async fn models(&self, cancellation: CancellationToken) -> crate::Result<Vec<ModelInfo>> {
        if let Some(barrier) = self.models_barrier.lock().await.clone() {
            barrier.notify_one();
            cancellation.cancelled().await;
            return Err(crate::AxiomError::Cancelled);
        }
        if cancellation.is_cancelled() {
            return Err(crate::AxiomError::Cancelled);
        }
        Ok(self.models.lock().await.clone())
    }

    async fn models_for_inference(
        &self,
        cancellation: CancellationToken,
    ) -> crate::Result<Vec<ModelInfo>> {
        if cancellation.is_cancelled() {
            return Err(crate::AxiomError::Cancelled);
        }
        if let Some(override_models) = self.inference_models.lock().await.clone() {
            return Ok(override_models);
        }
        Ok(self.models.lock().await.clone())
    }

    async fn request_accounting(
        &self,
        _ids: &[String],
        cancellation: CancellationToken,
    ) -> crate::Result<Vec<RequestUsage>> {
        if let Some((started, release)) = self.accounting_barrier.lock().await.clone() {
            started.notify_one();
            tokio::select! {
                () = cancellation.cancelled() => return Err(crate::AxiomError::Cancelled),
                () = release.notified() => {}
            }
        }
        Ok(Vec::new())
    }

    async fn stream(
        &self,
        request: InferenceRequest,
        events: mpsc::Sender<ProviderEvent>,
        cancellation: CancellationToken,
    ) -> crate::Result<AssistantTurn> {
        if request.messages.first().is_some_and(|m| {
            m.content
                .contains("Write a concise, descriptive 3-8 word title")
        }) {
            return Ok(AssistantTurn {
                text: "Generated test title".into(),
                reasoning: None,
                tool_calls: Vec::new(),
            });
        }
        self.requests.lock().await.push(request);
        let step = self
            .steps
            .lock()
            .await
            .pop_front()
            .unwrap_or_else(|| ScriptedStep::Text("default reply".into()));
        match step {
            ScriptedStep::Text(text) => {
                let _ = events.send(ProviderEvent::TextDelta(text.clone())).await;
                let _ = events.send(ProviderEvent::ResponseVerified).await;
                let _ = events
                    .send(ProviderEvent::Finished(FinishReason::Stop))
                    .await;
                Ok(AssistantTurn {
                    text,
                    reasoning: None,
                    tool_calls: Vec::new(),
                })
            }
            ScriptedStep::Error(message) => Err(crate::AxiomError::Provider(message)),
            ScriptedStep::DeltaThenWaitCancel { delta, started } => {
                let _ = events.send(ProviderEvent::TextDelta(delta)).await;
                started.notify_one();
                cancellation.cancelled().await;
                Err(crate::AxiomError::Cancelled)
            }
            ScriptedStep::ToolCall {
                call_id,
                tool_name,
                arguments,
            } => Ok(AssistantTurn {
                text: String::new(),
                reasoning: None,
                tool_calls: vec![ToolCall {
                    id: call_id,
                    kind: "function".into(),
                    function: FunctionCall {
                        name: tool_name,
                        arguments: serde_json::to_string(&arguments).expect("serialize args"),
                    },
                }],
            }),
            ScriptedStep::DropEventsEarlyThenReply(text) => {
                drop(events);
                tokio::time::sleep(Duration::from_millis(30)).await;
                Ok(AssistantTurn {
                    text,
                    reasoning: None,
                    tool_calls: Vec::new(),
                })
            }
        }
    }
}

struct BlockingReadTool {
    started: Arc<Notify>,
    release: Arc<Notify>,
    fail_on_cancel: AtomicBool,
}

#[async_trait]
impl Tool for BlockingReadTool {
    fn name(&self) -> &'static str {
        "blocking_read"
    }

    fn description(&self) -> &'static str {
        "Blocking test tool"
    }

    fn parameters(&self) -> Value {
        json!({ "type": "object", "properties": {} })
    }

    fn access(&self) -> ToolAccess {
        ToolAccess::Read
    }

    fn effects(&self, context: &ToolContext, _arguments: &Value) -> crate::Result<Vec<Effect>> {
        Ok(vec![Effect::FileRead {
            path: context.cwd.join("fixture.txt"),
        }])
    }

    async fn execute(
        &self,
        _context: &ToolContext,
        _arguments: Value,
        cancellation: CancellationToken,
    ) -> crate::Result<ToolResult> {
        self.started.notify_one();
        tokio::select! {
            () = self.release.notified() => Ok(ToolResult::success("tool finished")),
            () = cancellation.cancelled() => {
                self.fail_on_cancel.store(true, AtomicOrdering::Release);
                Err(crate::AxiomError::Cancelled)
            }
        }
    }
}

struct WriteNoteTool;

#[async_trait]
impl Tool for WriteNoteTool {
    fn name(&self) -> &'static str {
        "write_note"
    }

    fn description(&self) -> &'static str {
        "Write a note inside workspace"
    }

    fn parameters(&self) -> Value {
        json!({ "type": "object", "properties": {} })
    }

    fn access(&self) -> ToolAccess {
        ToolAccess::Write
    }

    fn effects(&self, context: &ToolContext, _arguments: &Value) -> crate::Result<Vec<Effect>> {
        Ok(vec![Effect::FileWrite {
            path: context.cwd.join("note.txt"),
        }])
    }

    async fn execute(
        &self,
        _context: &ToolContext,
        _arguments: Value,
        _cancellation: CancellationToken,
    ) -> crate::Result<ToolResult> {
        Ok(ToolResult::success("wrote note"))
    }
}

struct StreamClient {
    writer: tokio::io::WriteHalf<tokio::io::DuplexStream>,
    lines: tokio::io::Lines<BufReader<tokio::io::ReadHalf<tokio::io::DuplexStream>>>,
    server: tokio::task::JoinHandle<agent_client_protocol::Result<()>>,
    _auth_harness: crate::auth::TestSignedInAuth,
}

impl StreamClient {
    async fn start(engine: Arc<AgentEngine>, config: Config, store: Option<SessionStore>) -> Self {
        let auth_harness = AuthManager::test_signed_in().await;
        let auth = auth_harness.auth.clone();
        let (client_to_server, server_read) = tokio::io::duplex(128 * 1024);
        let (server_write, server_to_client) = tokio::io::duplex(128 * 1024);
        let (_, writer) = tokio::io::split(client_to_server);
        let (reader, _) = tokio::io::split(server_to_client);
        let server = tokio::spawn(async move {
            serve_streams(
                engine,
                config,
                store,
                auth,
                FrontendKind::Cli,
                server_read,
                server_write,
            )
            .await
        });
        Self {
            writer,
            lines: BufReader::new(reader).lines(),
            server,
            _auth_harness: auth_harness,
        }
    }

    async fn send(&mut self, value: &Value) {
        self.writer
            .write_all(format!("{value}\n").as_bytes())
            .await
            .expect("write frame");
        self.writer.flush().await.expect("flush frame");
    }

    async fn read(&mut self) -> Value {
        let line = tokio::time::timeout(Duration::from_secs(5), self.lines.next_line())
            .await
            .expect("timed out reading ACP message")
            .expect("stream read")
            .expect("unexpected ACP EOF");
        serde_json::from_str(&line).expect("valid JSON-RPC frame")
    }

    async fn initialize(&mut self, features: Value) {
        self.send(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": 1,
                "clientCapabilities": {
                    "_meta": {
                        "axiom": {
                            "protocolVersion": "0.2",
                            "features": features
                        }
                    }
                }
            }
        }))
        .await;
        let init = self.read_until_id(1).await.0;
        assert!(init.get("result").is_some(), "{init}");
    }

    async fn read_until_id(&mut self, id: i64) -> (Value, Vec<Value>) {
        let mut messages = Vec::new();
        loop {
            let msg = self.read().await;
            if msg.get("id").and_then(Value::as_i64) == Some(id) {
                return (msg, messages);
            }
            messages.push(msg);
        }
    }

    async fn new_session(&mut self, id: i64, cwd: &Path) -> String {
        self.send(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "session/new",
            "params": { "cwd": cwd, "mcpServers": [] }
        }))
        .await;
        let (response, _) = self.read_until_id(id).await;
        response["result"]["sessionId"]
            .as_str()
            .expect("sessionId")
            .to_owned()
    }

    async fn close(mut self) {
        let _ = self.writer.shutdown().await;
        drop(self.writer);
        let result = tokio::time::timeout(Duration::from_secs(5), self.server)
            .await
            .expect("server join timeout")
            .expect("server task");
        assert!(result.is_ok(), "serve_streams failed: {result:?}");
    }
}

fn fixture_model(id: &str) -> ModelInfo {
    ModelInfo {
        id: id.into(),
        label: id.into(),
        short_label: id.into(),
        provider_id: "test".into(),
        provider_label: "Test".into(),
        upstream_model: id.into(),
        context_window_tokens: 64_000,
        max_output_tokens: 8_192,
        supports_streaming: true,
        supports_images: true,
        supported_thinking_modes: vec![ThinkingMode::Enabled, ThinkingMode::Disabled],
        ..ModelInfo::default()
    }
}

fn fixture_store(dir: &Path) -> SessionStore {
    SessionStore::open_fixture(dir.join("threads.sqlite3")).expect("open fixture store")
}

fn has_active_turn_cleared(messages: &[Value]) -> bool {
    messages.iter().any(|msg| {
        msg["method"] == "_axiom/event"
            && msg["params"]["event"]["kind"] == "active_turn_changed"
            && msg["params"]["event"]["turnId"].is_null()
    })
}

#[tokio::test]
async fn in_process_mid_stream_cancel_emits_terminal_activity_and_reuses_session() {
    let state = tempfile::tempdir().expect("state");
    let workspace = tempfile::tempdir().expect("workspace");
    let started = Arc::new(Notify::new());
    let provider = Arc::new(MockProvider::with_steps(
        vec![fixture_model("model-a")],
        vec![
            ScriptedStep::DeltaThenWaitCancel {
                delta: "partial chunk".into(),
                started: Arc::clone(&started),
            },
            ScriptedStep::Text("clean second reply".into()),
        ],
    ));
    let engine = Arc::new(AgentEngine::new(
        provider.clone(),
        Arc::new(ToolRegistry::new()),
        "model-a",
        8,
    ));
    let mut client = StreamClient::start(
        engine,
        Config {
            model: "model-a".into(),
            ..Config::default()
        },
        Some(fixture_store(state.path())),
    )
    .await;
    client.initialize(json!({ "activity": 2 })).await;
    let session = client.new_session(2, workspace.path()).await;

    client
        .send(&json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "session/prompt",
            "params": {
                "sessionId": session,
                "prompt": [{ "type": "text", "text": "first prompt" }]
            }
        }))
        .await;
    started.notified().await;
    client
        .send(&json!({
            "jsonrpc": "2.0",
            "method": "session/cancel",
            "params": { "sessionId": session }
        }))
        .await;

    let (first_resp, first_notes) = client.read_until_id(3).await;
    assert_eq!(
        first_resp["result"]["stopReason"], "cancelled",
        "{first_resp}"
    );
    assert!(
        has_active_turn_cleared(&first_notes),
        "expected active_turn_changed {{ turnId: null }}, got {first_notes:?}"
    );

    client
        .send(&json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "session/prompt",
            "params": {
                "sessionId": session,
                "prompt": [{ "type": "text", "text": "second prompt" }]
            }
        }))
        .await;
    let (second_resp, second_notes) = client.read_until_id(4).await;
    assert_eq!(
        second_resp["result"]["stopReason"], "end_turn",
        "{second_resp}"
    );
    assert!(has_active_turn_cleared(&second_notes), "{second_notes:?}");
    let requests = provider.requests.lock().await;
    let prompt_texts: Vec<String> = requests
        .iter()
        .map(|r| {
            r.messages
                .iter()
                .map(|m| format!("{:?}:{}", m.role, m.content))
                .collect::<Vec<_>>()
                .join(" | ")
        })
        .collect();
    assert_eq!(requests.len(), 2, "unexpected requests: {prompt_texts:?}");
    assert!(
        requests[1]
            .messages
            .iter()
            .any(|m| m.role == ChatRole::User && m.content.contains("second prompt"))
    );
    assert!(
        requests[1]
            .messages
            .iter()
            .any(|m| m.content.contains("ended with an error before completion"))
    );
    drop(requests);
    client.close().await;
}

#[tokio::test]
async fn in_process_mid_tool_cancel_marks_wire_tool_failed_clears_active_tools_and_reuses() {
    let state = tempfile::tempdir().expect("state");
    let workspace = tempfile::tempdir().expect("workspace");
    let store = fixture_store(state.path());
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let mut tools = ToolRegistry::new();
    tools
        .register(Arc::new(BlockingReadTool {
            started: Arc::clone(&started),
            release: Arc::clone(&release),
            fail_on_cancel: AtomicBool::new(false),
        }))
        .expect("register blocking tool");
    let provider = Arc::new(MockProvider::with_steps(
        vec![fixture_model("model-a")],
        vec![
            ScriptedStep::ToolCall {
                call_id: "call_blocking_1".into(),
                tool_name: "blocking_read".into(),
                arguments: json!({}),
            },
            ScriptedStep::Text("recovered after tool cancel".into()),
        ],
    ));
    let engine = Arc::new(AgentEngine::new(
        provider.clone(),
        Arc::new(tools),
        "model-a",
        8,
    ));
    let mut client = StreamClient::start(
        engine.clone(),
        Config {
            model: "model-a".into(),
            permission_profile: PermissionProfile::Observe,
            ..Config::default()
        },
        Some(store.clone()),
    )
    .await;
    client.initialize(json!({ "activity": 2 })).await;
    let session = client.new_session(2, workspace.path()).await;

    client
        .send(&json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "session/prompt",
            "params": {
                "sessionId": session,
                "prompt": [{ "type": "text", "text": "run blocking tool" }]
            }
        }))
        .await;
    tokio::select! {
        () = started.notified() => {}
        () = tokio::time::sleep(Duration::from_secs(3)) => {
            let (resp, notes) = client.read_until_id(3).await;
            panic!("blocking tool never started; resp={resp}, notes={notes:?}");
        }
    }
    client
        .send(&json!({
            "jsonrpc": "2.0",
            "method": "session/cancel",
            "params": { "sessionId": session }
        }))
        .await;

    let (first_resp, first_notes) = client.read_until_id(3).await;
    assert_eq!(
        first_resp["result"]["stopReason"], "cancelled",
        "{first_resp}"
    );
    assert!(
        first_notes.iter().any(|note| {
            note["method"] == "session/update"
                && note["params"]["update"]["sessionUpdate"] == "tool_call_update"
                && note["params"]["update"]["toolCallId"] == "call_blocking_1"
                && note["params"]["update"]["status"] == "failed"
        }),
        "expected wire failed tool_call_update on cancel, got {first_notes:?}"
    );
    assert!(has_active_turn_cleared(&first_notes));

    // Confirm restore_session clears active_tools cleanly on TurnCancelled (no crash poison).
    let internal_id = SessionId::from_str(&session).expect("session id");
    let history = store.load(&internal_id).expect("load journal");
    engine
        .restore_session(&internal_id, &history)
        .await
        .expect("restore session");

    client
        .send(&json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "session/prompt",
            "params": {
                "sessionId": session,
                "prompt": [{ "type": "text", "text": "continue cleanly" }]
            }
        }))
        .await;
    let (second_resp, _) = client.read_until_id(4).await;
    assert_eq!(
        second_resp["result"]["stopReason"], "end_turn",
        "{second_resp}"
    );

    let requests = provider.requests.lock().await;
    let second_msgs = &requests[1].messages;
    assert!(
        !second_msgs.iter().any(|m| m
            .content
            .contains("previous process ended during active work")),
        "active_tools poisoned restored history: {second_msgs:?}"
    );
    assert!(
        second_msgs.iter().any(|m| {
            m.role == ChatRole::Tool && m.tool_call_id.as_deref() == Some("call_blocking_1")
        }),
        "missing repaired tool reply: {second_msgs:?}"
    );
    drop(requests);
    client.close().await;
}

#[tokio::test]
async fn in_process_permission_cancel_emits_cancel_request_and_reuses_session() {
    let state = tempfile::tempdir().expect("state");
    let workspace = tempfile::tempdir().expect("workspace");
    let mut tools = ToolRegistry::new();
    tools
        .register(Arc::new(WriteNoteTool))
        .expect("register write tool");
    let provider = Arc::new(MockProvider::with_steps(
        vec![fixture_model("model-a")],
        vec![
            ScriptedStep::ToolCall {
                call_id: "call_write_1".into(),
                tool_name: "write_note".into(),
                arguments: json!({}),
            },
            ScriptedStep::ToolCall {
                call_id: "call_write_2".into(),
                tool_name: "write_note".into(),
                arguments: json!({}),
            },
            ScriptedStep::Text("second write allowed".into()),
        ],
    ));
    let engine = Arc::new(AgentEngine::new(provider, Arc::new(tools), "model-a", 8));
    let mut client = StreamClient::start(
        engine,
        Config {
            model: "model-a".into(),
            permission_profile: PermissionProfile::Confirm,
            ..Config::default()
        },
        Some(fixture_store(state.path())),
    )
    .await;
    client.initialize(json!({ "activity": 2 })).await;
    let session = client.new_session(2, workspace.path()).await;

    client
        .send(&json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "session/prompt",
            "params": {
                "sessionId": session,
                "prompt": [{ "type": "text", "text": "write once" }]
            }
        }))
        .await;

    let permission_id = loop {
        let msg = client.read().await;
        if msg["method"] == "session/request_permission" {
            break msg["id"].clone();
        }
    };
    client
        .send(&json!({
            "jsonrpc": "2.0",
            "method": "session/cancel",
            "params": { "sessionId": session }
        }))
        .await;
    let (cancel_resp, notes) = client.read_until_id(3).await;
    assert_eq!(
        cancel_resp["result"]["stopReason"], "cancelled",
        "{cancel_resp}"
    );
    assert!(
        notes.iter().any(|note| {
            note["method"] == "$/cancel_request" && note["params"]["requestId"] == permission_id
        }),
        "expected $/cancel_request for {permission_id}, got {notes:?}"
    );

    client
        .send(&json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "session/prompt",
            "params": {
                "sessionId": session,
                "prompt": [{ "type": "text", "text": "write twice" }]
            }
        }))
        .await;
    loop {
        let msg = client.read().await;
        if msg["method"] == "session/request_permission" {
            client
                .send(&json!({
                    "jsonrpc": "2.0",
                    "id": msg["id"],
                    "result": { "outcome": { "outcome": "selected", "optionId": "allow_once" } }
                }))
                .await;
        } else if msg.get("id").and_then(Value::as_i64) == Some(4) {
            assert_eq!(msg["result"]["stopReason"], "end_turn", "{msg}");
            break;
        }
    }
    client.close().await;
}

#[tokio::test]
async fn in_process_auto_model_preserves_catalog_and_reused_settings_and_resume() {
    let state = tempfile::tempdir().expect("state");
    let workspace = tempfile::tempdir().expect("workspace");
    let store = fixture_store(state.path());
    let started = Arc::new(Notify::new());
    let provider = Arc::new(MockProvider::with_steps(
        vec![fixture_model("model-fast"), fixture_model("model-smart")],
        vec![
            ScriptedStep::DeltaThenWaitCancel {
                delta: "resolving auto".into(),
                started: Arc::clone(&started),
            },
            ScriptedStep::Text("reused resolved model".into()),
        ],
    ));
    let engine = Arc::new(AgentEngine::new(
        provider.clone(),
        Arc::new(ToolRegistry::new()),
        "model-fast",
        8,
    ));
    let mut client = StreamClient::start(
        engine.clone(),
        Config {
            model: "model-fast".into(),
            ..Config::default()
        },
        Some(store.clone()),
    )
    .await;
    client.initialize(json!({ "activity": 2 })).await;
    let session = client.new_session(2, workspace.path()).await;
    let internal_id = SessionId::from_str(&session).expect("session id");
    engine
        .restore_model_settings(
            &internal_id,
            &crate::agent::ModelSettings {
                model: "auto".into(),
                thinking: crate::app::ThinkingLevel::Enabled,
                supports_reasoning: true,
            },
        )
        .await
        .expect("seed legacy auto");

    client
        .send(&json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "session/prompt",
            "params": {
                "sessionId": session,
                "prompt": [{ "type": "text", "text": "turn with auto" }]
            }
        }))
        .await;
    started.notified().await;
    client
        .send(&json!({
            "jsonrpc": "2.0",
            "method": "session/cancel",
            "params": { "sessionId": session }
        }))
        .await;

    let (first_resp, first_notes) = client.read_until_id(3).await;
    assert_eq!(
        first_resp["result"]["stopReason"], "cancelled",
        "{first_resp}"
    );
    let config_update = first_notes
        .iter()
        .find(|note| {
            note["method"] == "session/update"
                && note["params"]["update"]["sessionUpdate"] == "config_option_update"
        })
        .unwrap_or_else(|| panic!("ConfigOptionUpdate for ModelChanged; notes={first_notes:?}"));
    let options = config_update["params"]["update"]["configOptions"]
        .as_array()
        .expect("configOptions array");
    let model_opt = options
        .iter()
        .find(|opt| opt["id"] == "model")
        .expect("model option");
    assert_eq!(model_opt["currentValue"], "model-fast");
    let option_values: Vec<&str> = model_opt["options"]
        .as_array()
        .expect("model choices")
        .iter()
        .filter_map(|choice| choice["value"].as_str())
        .collect();
    assert!(option_values.contains(&"model-fast"), "{option_values:?}");
    assert!(option_values.contains(&"model-smart"), "{option_values:?}");
    assert!(
        options.iter().any(|opt| opt["id"] == "thinking"),
        "ModelChanged must not strip thinking option: {options:?}"
    );

    let saved = store.load(&internal_id).expect("load history");
    assert_eq!(model_for_resume(&saved, "auto"), "model-fast");

    // Verify legacy [ModelChanged("auto"), PromptAccepted, ModelChanged("model-fast"), TurnCancelled]
    // also promotes "auto" in model_for_resume and AgentEngine::restore_session.
    let legacy_turn = crate::app::TurnId::new();
    let make_env = |sequence, turn_id, event| crate::app::EventEnvelope {
        schema_version: 1,
        turn_id,
        sequence,
        occurred_at: chrono::Utc::now(),
        correlation_id: crate::app::CorrelationId::new(),
        origin: crate::app::Origin::Acp,
        session_id: internal_id.clone(),
        event,
    };
    let legacy_events = [
        make_env(
            1,
            Some(legacy_turn.clone()),
            AppEvent::SessionCreated {
                cwd: workspace.path().to_path_buf(),
                origin: crate::app::Origin::Acp,
                profile: PermissionProfile::Confirm,
            },
        ),
        make_env(
            2,
            None,
            AppEvent::ModelChanged {
                model: "auto".into(),
            },
        ),
        make_env(
            3,
            Some(legacy_turn.clone()),
            AppEvent::PromptAccepted {
                attachments: Vec::new(),
                turn_id: legacy_turn.clone(),
                text: "legacy auto prompt".into(),
            },
        ),
        make_env(
            4,
            Some(legacy_turn.clone()),
            AppEvent::ModelChanged {
                model: "model-fast".into(),
            },
        ),
        make_env(
            5,
            Some(legacy_turn),
            AppEvent::TurnCancelled {
                turn_id: crate::app::TurnId::new(),
            },
        ),
    ];
    assert_eq!(model_for_resume(&legacy_events, "auto"), "model-fast");

    client
        .send(&json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "session/prompt",
            "params": {
                "sessionId": session,
                "prompt": [{ "type": "text", "text": "reuse after auto cancel" }]
            }
        }))
        .await;
    let (second_resp, _) = client.read_until_id(4).await;
    assert_eq!(
        second_resp["result"]["stopReason"], "end_turn",
        "{second_resp}"
    );
    let requests = provider.requests.lock().await;
    assert_eq!(requests[1].model, "model-fast");
    drop(requests);
    client.close().await;
}

#[tokio::test]
async fn in_process_failed_prompt_emits_terminal_activity_and_reuses_session() {
    let state = tempfile::tempdir().expect("state");
    let workspace = tempfile::tempdir().expect("workspace");
    let provider = Arc::new(MockProvider::with_steps(
        vec![fixture_model("model-a")],
        vec![
            ScriptedStep::Error("upstream provider failed".into()),
            ScriptedStep::Text("recovered after error".into()),
        ],
    ));
    let engine = Arc::new(AgentEngine::new(
        provider,
        Arc::new(ToolRegistry::new()),
        "model-a",
        8,
    ));
    let mut client = StreamClient::start(
        engine,
        Config {
            model: "model-a".into(),
            ..Config::default()
        },
        Some(fixture_store(state.path())),
    )
    .await;
    client.initialize(json!({ "activity": 2 })).await;
    let session = client.new_session(2, workspace.path()).await;

    client
        .send(&json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "session/prompt",
            "params": {
                "sessionId": session,
                "prompt": [{ "type": "text", "text": "fail once" }]
            }
        }))
        .await;
    let (fail_resp, fail_notes) = client.read_until_id(3).await;
    assert!(fail_resp.get("error").is_some(), "{fail_resp}");
    assert!(fail_resp.get("result").is_none(), "{fail_resp}");
    assert!(
        has_active_turn_cleared(&fail_notes),
        "expected active_turn_changed {{ turnId: null }} on failed prompt, got {fail_notes:?}"
    );
    assert!(
        !fail_notes.iter().any(|note| {
            note["method"] == "session/update"
                && note["params"]["update"]["sessionUpdate"] == "agent_message_chunk"
                && note["params"]["update"]["content"]["text"]
                    .as_str()
                    .is_some_and(|text| text.contains("upstream provider failed"))
        }),
        "failed prompt must not emit an uncorrelated error notice before RPC error: {fail_notes:?}"
    );

    client
        .send(&json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "session/prompt",
            "params": {
                "sessionId": session,
                "prompt": [{ "type": "text", "text": "succeed after fail" }]
            }
        }))
        .await;
    let (ok_resp, ok_notes) = client.read_until_id(4).await;
    assert_eq!(ok_resp["result"]["stopReason"], "end_turn", "{ok_resp}");
    assert!(has_active_turn_cleared(&ok_notes), "{ok_notes:?}");
    client.close().await;
}

#[tokio::test]
async fn in_process_pre_submit_cancel_rolls_back_has_prompt_and_skips_phantom_turn() {
    let state = tempfile::tempdir().expect("state");
    let workspace = tempfile::tempdir().expect("workspace");
    let store = fixture_store(state.path());
    let models_waiting = Arc::new(Notify::new());
    let provider = Arc::new(MockProvider::with_steps(
        vec![fixture_model("model-a")],
        vec![ScriptedStep::Text("second real turn".into())],
    ));
    let engine = Arc::new(AgentEngine::new(
        provider.clone(),
        Arc::new(ToolRegistry::new()),
        "model-a",
        8,
    ));
    let mut client = StreamClient::start(
        engine,
        Config {
            model: "model-a".into(),
            ..Config::default()
        },
        Some(store.clone()),
    )
    .await;
    client
        .initialize(json!({ "attachments": 1, "activity": 2 }))
        .await;
    let session = client.new_session(2, workspace.path()).await;

    *provider.models_barrier.lock().await = Some(Arc::clone(&models_waiting));
    client
        .send(&json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "session/prompt",
            "params": {
                "sessionId": session,
                "prompt": [
                    { "type": "text", "text": "cancelled before submit" },
                    { "type": "image", "data": "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=", "mimeType": "image/png" }
                ]
            }
        }))
        .await;
    models_waiting.notified().await;
    client
        .send(&json!({
            "jsonrpc": "2.0",
            "method": "session/cancel",
            "params": { "sessionId": session }
        }))
        .await;
    let (cancel_resp, _) = client.read_until_id(3).await;
    assert_eq!(
        cancel_resp["result"]["stopReason"], "cancelled",
        "{cancel_resp}"
    );

    *provider.models_barrier.lock().await = None;
    let internal_id = SessionId::from_str(&session).expect("session id");
    assert!(
        !store
            .load(&internal_id)
            .expect("load store")
            .iter()
            .any(|env| matches!(env.event, AppEvent::PromptAccepted { .. })),
        "pre-submit cancel must not record PromptAccepted"
    );

    client
        .send(&json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "session/prompt",
            "params": {
                "sessionId": session,
                "prompt": [{ "type": "text", "text": "first real turn" }]
            }
        }))
        .await;
    let (ok_resp, notes) = client.read_until_id(4).await;
    assert_eq!(ok_resp["result"]["stopReason"], "end_turn", "{ok_resp}");
    assert!(
        notes.iter().any(|note| {
            note["method"] == "session/update"
                && note["params"]["update"]["sessionUpdate"] == "session_info_update"
        }),
        "has_prompt rollback should allow title generation on first real turn: {notes:?}"
    );
    client.close().await;
}

#[tokio::test]
async fn in_process_slow_timeline_accounting_does_not_block_concurrent_rpc() {
    let state = tempfile::tempdir().expect("state");
    let workspace = tempfile::tempdir().expect("workspace");
    let store = fixture_store(state.path());
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let provider = Arc::new(MockProvider::with_steps(
        vec![fixture_model("model-a")],
        vec![],
    ));
    *provider.accounting_barrier.lock().await = Some((Arc::clone(&started), Arc::clone(&release)));
    let engine = Arc::new(AgentEngine::new(
        provider,
        Arc::new(ToolRegistry::new()),
        "model-a",
        8,
    ));
    let mut client = StreamClient::start(
        engine,
        Config {
            model: "model-a".into(),
            ..Config::default()
        },
        Some(store.clone()),
    )
    .await;
    client
        .initialize(json!({ "timeline": 2, "modelCatalog": 1 }))
        .await;
    let session = client.new_session(2, workspace.path()).await;
    let internal_id = SessionId::from_str(&session).expect("session id");
    store
        .record_request_usage(
            &internal_id,
            &RequestUsage {
                request_id: "pending-req-1".into(),
                model_id: "model-a".into(),
                provider_id: "test".into(),
                state: InvocationState::Failed,
                settled: false,
                started_at_ms: "1".into(),
                ..RequestUsage::default()
            },
        )
        .expect("record pending accounting");

    client
        .send(&json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "_axiom/thread/timeline",
            "params": { "threadId": session }
        }))
        .await;
    started.notified().await;

    client
        .send(&json!({
            "jsonrpc": "2.0",
            "id": 11,
            "method": "_axiom/models/list",
            "params": {}
        }))
        .await;
    let (models_resp, _) = client.read_until_id(11).await;
    assert!(models_resp.get("result").is_some(), "{models_resp}");

    client
        .send(&json!({
            "jsonrpc": "2.0",
            "method": "$/cancel_request",
            "params": { "requestId": 10 }
        }))
        .await;
    let (timeline_resp, _) = client.read_until_id(10).await;
    assert_eq!(timeline_resp["error"]["code"], -32800, "{timeline_resp}");
    release.notify_waiters();
    client.close().await;
}

#[tokio::test]
async fn in_process_early_provider_channel_drop_finishes_cleanly() {
    let state = tempfile::tempdir().expect("state");
    let workspace = tempfile::tempdir().expect("workspace");
    let provider = Arc::new(MockProvider::with_steps(
        vec![fixture_model("model-a")],
        vec![ScriptedStep::DropEventsEarlyThenReply("completed".into())],
    ));
    let engine = Arc::new(AgentEngine::new(
        provider,
        Arc::new(ToolRegistry::new()),
        "model-a",
        8,
    ));
    let mut client = StreamClient::start(
        engine,
        Config {
            model: "model-a".into(),
            ..Config::default()
        },
        Some(fixture_store(state.path())),
    )
    .await;
    client.initialize(json!({})).await;
    let session = client.new_session(2, workspace.path()).await;

    client
        .send(&json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "session/prompt",
            "params": {
                "sessionId": session,
                "prompt": [{ "type": "text", "text": "drop events early" }]
            }
        }))
        .await;
    let (resp, _) = client.read_until_id(3).await;
    assert_eq!(resp["result"]["stopReason"], "end_turn", "{resp}");
    client.close().await;
}

#[tokio::test]
async fn in_process_ephemeral_store_none_preserves_repaired_history_across_cancel() {
    let workspace = tempfile::tempdir().expect("workspace");
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let mut tools = ToolRegistry::new();
    tools
        .register(Arc::new(BlockingReadTool {
            started: Arc::clone(&started),
            release,
            fail_on_cancel: AtomicBool::new(false),
        }))
        .expect("register blocking tool");
    let provider = Arc::new(MockProvider::with_steps(
        vec![fixture_model("model-a")],
        vec![
            ScriptedStep::ToolCall {
                call_id: "call_ephem_1".into(),
                tool_name: "blocking_read".into(),
                arguments: json!({}),
            },
            ScriptedStep::Text("ephemeral resumed".into()),
        ],
    ));
    let engine = Arc::new(AgentEngine::new(
        provider.clone(),
        Arc::new(tools),
        "model-a",
        8,
    ));
    let mut client = StreamClient::start(
        engine,
        Config {
            model: "model-a".into(),
            permission_profile: PermissionProfile::Observe,
            ..Config::default()
        },
        None,
    )
    .await;
    client.initialize(json!({ "activity": 2 })).await;
    let session = client.new_session(2, workspace.path()).await;

    client
        .send(&json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "session/prompt",
            "params": {
                "sessionId": session,
                "prompt": [{ "type": "text", "text": "ephemeral first" }]
            }
        }))
        .await;
    tokio::select! {
        () = started.notified() => {}
        () = tokio::time::sleep(Duration::from_secs(3)) => {
            let (resp, notes) = client.read_until_id(3).await;
            panic!("ephemeral blocking tool never started; resp={resp}, notes={notes:?}");
        }
    }
    client
        .send(&json!({
            "jsonrpc": "2.0",
            "method": "session/cancel",
            "params": { "sessionId": session }
        }))
        .await;
    let (cancel_resp, cancel_notes) = client.read_until_id(3).await;
    assert_eq!(
        cancel_resp["result"]["stopReason"], "cancelled",
        "{cancel_resp}"
    );
    assert!(cancel_notes.iter().any(|note| {
        note["method"] == "session/update"
            && note["params"]["update"]["sessionUpdate"] == "tool_call_update"
            && note["params"]["update"]["toolCallId"] == "call_ephem_1"
            && note["params"]["update"]["status"] == "failed"
    }));

    client
        .send(&json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "session/prompt",
            "params": {
                "sessionId": session,
                "prompt": [{ "type": "text", "text": "ephemeral second" }]
            }
        }))
        .await;
    let (ok_resp, _) = client.read_until_id(4).await;
    assert_eq!(ok_resp["result"]["stopReason"], "end_turn", "{ok_resp}");
    let requests = provider.requests.lock().await;
    let prompt_texts: Vec<String> = requests
        .iter()
        .map(|r| {
            r.messages
                .iter()
                .map(|m| format!("{:?}:{}", m.role, m.content))
                .collect::<Vec<_>>()
                .join(" | ")
        })
        .collect();
    assert_eq!(requests.len(), 2, "unexpected requests: {prompt_texts:?}");
    assert!(
        requests[1]
            .messages
            .iter()
            .any(|m| { m.role == ChatRole::User && m.content.contains("ephemeral first") }),
        "first prompt lost in ephemeral history: {:?}",
        requests[1].messages
    );
    assert!(
        requests[1].messages.iter().any(|m| {
            m.role == ChatRole::Tool && m.tool_call_id.as_deref() == Some("call_ephem_1")
        }),
        "missing repaired tool result in ephemeral history: {:?}",
        requests[1].messages
    );
    drop(requests);
    client.close().await;
}
