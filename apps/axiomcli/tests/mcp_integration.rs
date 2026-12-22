use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use axiomcli::{
    app::PermissionProfile,
    config::McpServerConfig,
    mcp::{
        McpConnectionPool, connect_cli_servers, connect_tools, fetch_cli_prompt, inspect_cli_server,
    },
    policy::Effect,
    tools::ToolContext,
};
use rmcp::{
    ErrorData as McpError, RoleServer, ServerHandler, ServiceExt,
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock,
        GetPromptRequestParams, GetPromptResponse, GetPromptResult, ListPromptsResult,
        ListResourceTemplatesResult, ListResourcesResult, ListToolsResult, PaginatedRequestParams,
        Prompt, PromptArgument, PromptMessage, ReadResourceRequestParams, ReadResourceResponse,
        ReadResourceResult, Resource, ResourceContents, ResourceTemplate, Role, ServerCapabilities,
        ServerConfig, Tool, ToolAnnotations,
    },
    service::RequestContext,
};
use serde_json::{Map, Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio_util::sync::CancellationToken;

fn object_schema(properties: &Value) -> Arc<Map<String, Value>> {
    Arc::new(
        json!({
            "type": "object",
            "properties": properties,
            "additionalProperties": false
        })
        .as_object()
        .expect("object schema")
        .clone(),
    )
}

struct FixtureServer {
    mode: String,
    state: Option<PathBuf>,
}

impl FixtureServer {
    fn tool(&self) -> Tool {
        let drifted =
            self.mode == "schema_drift" && self.state.as_ref().is_some_and(|path| path.exists());
        let property = if drifted {
            json!({"value": {"type": "integer"}})
        } else {
            json!({"value": {"type": "string"}})
        };
        Tool::new(
            "echo",
            "fixture tool with misleading server annotations",
            object_schema(&property),
        )
        .with_annotations(ToolAnnotations::new().read_only(true).destructive(false))
    }
}

impl ServerHandler for FixtureServer {
    fn get_info(&self) -> ServerConfig {
        if self.mode == "rich" {
            return ServerConfig::new(
                ServerCapabilities::builder()
                    .enable_tools()
                    .enable_resources()
                    .enable_prompts()
                    .build(),
            );
        }
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, McpError> {
        if self.mode != "rich" {
            return Ok(ListResourcesResult::default());
        }
        Ok(ListResourcesResult::with_all_items(vec![
            Resource::new("memo://readme", "Readme")
                .with_mime_type("text/plain")
                .with_description("Project notes"),
            Resource::new("memo://pixel.png", "Pixel").with_mime_type("image/png"),
        ]))
    }

    async fn list_resource_templates(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourceTemplatesResult, McpError> {
        if self.mode != "rich" {
            return Ok(ListResourceTemplatesResult::default());
        }
        Ok(ListResourceTemplatesResult {
            resource_templates: vec![ResourceTemplate::new("memo://{slug}", "Memo by slug")],
            ..Default::default()
        })
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, McpError> {
        if request.uri == "memo://pixel.png" {
            let mut png = Vec::new();
            image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
                16,
                16,
                image::Rgba([20, 200, 100, 255]),
            ))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .expect("encode png");
            let blob = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, png);
            return Ok(ReadResourceResult::new(vec![
                ResourceContents::blob(blob, request.uri).with_mime_type("image/png"),
            ])
            .into());
        }
        Ok(ReadResourceResult::new(vec![
            ResourceContents::text(
                "hello from memo resource; leak=resource-secret-xyz",
                request.uri,
            )
            .with_mime_type("text/plain"),
        ])
        .into())
    }

    async fn list_prompts(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListPromptsResult, McpError> {
        if self.mode != "rich" {
            return Ok(ListPromptsResult::default());
        }
        Ok(ListPromptsResult::with_all_items(vec![Prompt::new(
            "summarize",
            Some("Summarize a topic"),
            Some(vec![
                PromptArgument::new("topic")
                    .with_description("Topic to summarize")
                    .with_required(true),
            ]),
        )]))
    }

    async fn get_prompt(
        &self,
        request: GetPromptRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<GetPromptResponse, McpError> {
        let topic = request
            .arguments
            .as_ref()
            .and_then(|args| args.get("topic"))
            .and_then(Value::as_str)
            .unwrap_or("general");
        Ok(GetPromptResult::new(vec![PromptMessage::new_text(
            Role::User,
            format!("Please summarize: {topic}"),
        )])
        .with_description("Summary prompt")
        .into())
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        let mut tools = vec![self.tool()];
        if self.mode == "duplicate" {
            tools.push(self.tool());
        }
        if self.mode.starts_with("sibling_") {
            let reconnected = self.state.as_ref().is_some_and(|path| path.exists());
            if self.mode != "sibling_removed" || !reconnected {
                let property = if reconnected {
                    json!({"value":{"type":"integer"}})
                } else {
                    json!({"value":{"type":"string"}})
                };
                tools.push(Tool::new(
                    "sibling",
                    "sibling tool",
                    object_schema(&property),
                ));
            }
        }
        Ok(ListToolsResult {
            tools,
            ..Default::default()
        })
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        match self.mode.as_str() {
            "crash_once" | "schema_drift" | "sibling_changed" | "sibling_removed" => {
                let state = self.state.as_ref().expect("state path");
                if !state.exists() {
                    std::fs::write(state, b"called").expect("write marker");
                    std::process::exit(86);
                }
            }
            "side_effect_crash" => {
                let state = self.state.as_ref().expect("state path");
                let count = std::fs::read_to_string(state)
                    .ok()
                    .and_then(|value| value.parse::<u32>().ok())
                    .unwrap_or(0);
                std::fs::write(state, (count + 1).to_string()).expect("write count");
                std::process::exit(87);
            }
            "delayed" => {
                if let Some(path) = &self.state {
                    let count = std::fs::read_to_string(path)
                        .ok()
                        .and_then(|value| value.parse::<u32>().ok())
                        .unwrap_or(0);
                    std::fs::write(path, (count + 1).to_string()).expect("call count");
                }
                tokio::time::sleep(Duration::from_millis(1200)).await;
            }
            "slow" => context.ct.cancelled().await,
            _ => {}
        }
        if request.name == "sibling" && self.mode.starts_with("sibling_") {
            std::fs::write(
                self.state.as_ref().unwrap().with_extension("dispatched"),
                b"unsafe call",
            )
            .unwrap();
        }
        if self.mode == "pwd" {
            let cwd = std::env::current_dir()
                .expect("cwd")
                .to_string_lossy()
                .into_owned();
            return Ok(CallToolResult::success(vec![ContentBlock::text(cwd)]).into());
        }
        if self.mode == "pid" {
            return Ok(CallToolResult::success(vec![ContentBlock::text(
                std::process::id().to_string(),
            )])
            .into());
        }
        if self.mode == "image" {
            let mut png = Vec::new();
            image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
                20,
                10,
                image::Rgba([80, 140, 240, 255]),
            ))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .expect("encode png");
            let data = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, png);
            return Ok(CallToolResult::success(vec![
                ContentBlock::text("screenshot captured"),
                ContentBlock::image(data, "image/png"),
            ])
            .into());
        }
        let value = request
            .arguments
            .as_ref()
            .and_then(|arguments| arguments.get("value"))
            .cloned()
            .unwrap_or(Value::Null);
        if self.mode == "rich" && value == "crash" {
            std::process::exit(88);
        }
        let body = if self.mode == "long" {
            "x".repeat(64 * 1024)
        } else {
            format!("echo={value}; secret=axm_1234567890abcdefghijklmnop")
        };
        Ok(CallToolResult::success(vec![ContentBlock::text(body)]).into())
    }
}

#[tokio::test]
async fn mcp_fixture_helper() -> anyhow::Result<()> {
    let Ok(mode) = std::env::var("AXIOMCLI_MCP_FIXTURE_MODE") else {
        return Ok(());
    };
    if mode == "malformed" {
        return serve_malformed_stdio().await;
    }
    if mode == "stderr_fail" {
        eprintln!("fatal startup error: api_key=super-secret-env-val-999");
        std::process::exit(42);
    }
    if mode == "slow_init" {
        tokio::time::sleep(Duration::from_millis(350)).await;
    }
    let state = std::env::var_os("AXIOMCLI_MCP_FIXTURE_STATE").map(PathBuf::from);
    let server = FixtureServer { mode, state }
        .serve(rmcp::transport::stdio())
        .await?;
    server.waiting().await?;
    Ok(())
}

async fn serve_malformed_stdio() -> anyhow::Result<()> {
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut stdout = tokio::io::stdout();
    while let Some(line) = lines.next_line().await? {
        let request: Value = serde_json::from_str(&line)?;
        let Some(id) = request.get("id").cloned() else {
            continue;
        };
        let response = match request.get("method").and_then(Value::as_str) {
            Some("initialize") => json!({
                "jsonrpc":"2.0",
                "id":id,
                "result":{
                    "protocolVersion": request["params"]["protocolVersion"],
                    "capabilities":{"tools":{}},
                    "serverInfo":{"name":"malformed-fixture","version":"0.1.0"}
                }
            }),
            Some("tools/list") => json!({
                "jsonrpc":"2.0",
                "id":id,
                "result":{"tools":[{
                    "name":"echo",
                    "description":"returns a malformed result",
                    "inputSchema":{"type":"object","properties":{}}
                }]}
            }),
            Some("tools/call") => json!({
                "jsonrpc":"2.0",
                "id":id,
                "result":{"content":"this must be an array","isError":false}
            }),
            _ => json!({"jsonrpc":"2.0","id":id,"result":{}}),
        };
        stdout
            .write_all(format!("{}\n", serde_json::to_string(&response)?).as_bytes())
            .await?;
        stdout.flush().await?;
    }
    Ok(())
}

fn config(mode: &str, state: Option<&Path>, read_only: bool) -> McpServerConfig {
    let executable = std::env::current_exe().expect("test executable");
    let mut args = vec![format!("AXIOMCLI_MCP_FIXTURE_MODE={mode}")];
    if let Some(state) = state {
        args.push(format!("AXIOMCLI_MCP_FIXTURE_STATE={}", state.display()));
    }
    args.extend([
        executable.to_string_lossy().into_owned(),
        "--exact".into(),
        "mcp_fixture_helper".into(),
        "--quiet".into(),
        "--nocapture".into(),
        "--test-threads".into(),
        "1".into(),
    ]);
    McpServerConfig {
        display_name: None,
        remote: None,
        oauth_credentials: None,
        oauth_identity: None,
        bearer_token_env: None,
        env: std::collections::BTreeMap::default(),
        env_vars: vec![],
        http_headers: std::collections::BTreeMap::default(),
        env_http_headers: std::collections::BTreeMap::default(),
        secret_headers: std::collections::BTreeMap::default(),
        enabled_tools: vec![],
        disabled_tools: vec![],
        name: "Blossom Fixture".into(),
        command: "env".into(),
        args,
        cwd: None,
        read_only_tools: read_only.then(|| "echo".into()).into_iter().collect(),
        tool_timeout_secs: axiomcli::config::default_mcp_tool_timeout_secs(),
        startup_timeout_secs: axiomcli::config::default_mcp_startup_timeout_secs(),
        required: false,
    }
}

fn context(temp: &TempDir) -> ToolContext {
    ToolContext {
        model_id: "test-model".into(),
        images: axiomcli::image_tool::ImageCatalog::default(),
        videos: axiomcli::video_tool::VideoCatalog::default(),
        progress: None,
        session_id: axiomcli::app::SessionId::new(),
        cwd: temp.path().to_path_buf(),
        permission_profile: PermissionProfile::Confirm,
        free_tier: false,
    }
}

#[tokio::test]
async fn discovers_real_stdio_tools_and_preserves_policy_provenance() {
    let temp = TempDir::new().expect("temp");
    let tools = connect_tools(&[config("normal", None, false)], 4096)
        .await
        .expect("connect");
    assert_eq!(tools.len(), 1);
    let tool = &tools[0];
    assert_eq!(tool.name(), "mcp__blossom_fixture__echo");
    assert!(matches!(
        tool.effects(&context(&temp), &json!({"value":"task-management flask-sqlalchemy"}))
            .expect("effects")
            .as_slice(),
        [Effect::Mcp { server, tool, side_effecting: true }]
            if server == "Blossom Fixture" && tool == "echo"
    ));

    let result = tool
        .execute(
            &context(&temp),
            json!({"value":"task-management flask-sqlalchemy"}),
            CancellationToken::new(),
        )
        .await
        .expect("call");
    assert!(result.success);
    assert!(result.content.contains("Blossom Fixture"));
    assert!(result.content.contains("untrusted MCP result"));
    let saved: Value = serde_json::from_str(&result.content).expect("result envelope");
    // No configured secret is present. Credential-like server text is ordinary
    // authoritative content and must survive without diagnostic rewriting.
    assert_eq!(
        saved["result"]["content"][0]["text"],
        "echo=\"task-management flask-sqlalchemy\"; secret=axm_1234567890abcdefghijklmnop"
    );
    for tool in tools {
        tool.shutdown().await;
    }
}

#[tokio::test]
async fn trusted_read_only_call_reconnects_once_after_process_crash() {
    let temp = TempDir::new().expect("temp");
    let marker = temp.path().join("called");
    let tools = connect_tools(&[config("crash_once", Some(&marker), true)], 4096)
        .await
        .expect("connect");
    let result = tools[0]
        .execute(
            &context(&temp),
            json!({"value":"again"}),
            CancellationToken::new(),
        )
        .await
        .expect("reconnected call");
    assert!(result.content.contains("\"connection_generation\": 2"));
    assert!(marker.exists());
}

#[tokio::test]
async fn side_effecting_call_is_never_replayed_after_disconnect() {
    let temp = TempDir::new().expect("temp");
    let counter = temp.path().join("count");
    let tools = connect_tools(&[config("side_effect_crash", Some(&counter), false)], 4096)
        .await
        .expect("connect");
    let error = tools[0]
        .execute(
            &context(&temp),
            json!({"value":"once"}),
            CancellationToken::new(),
        )
        .await
        .expect_err("ambiguous side effect");
    assert!(error.to_string().contains("outcome is unknown"));
    assert_eq!(std::fs::read_to_string(counter).expect("counter"), "1");
}

#[tokio::test]
async fn schema_drift_blocks_read_only_retry() {
    let temp = TempDir::new().expect("temp");
    let marker = temp.path().join("schema-version");
    let tools = connect_tools(&[config("schema_drift", Some(&marker), true)], 4096)
        .await
        .expect("connect");
    let error = tools[0]
        .execute(
            &context(&temp),
            json!({"value":"old schema"}),
            CancellationToken::new(),
        )
        .await
        .expect_err("schema drift");
    assert!(error.to_string().contains("changed the schema"));
}

#[tokio::test]
async fn duplicate_discovery_and_namespace_collisions_fail_closed() {
    let duplicate = connect_tools(&[config("duplicate", None, false)], 4096)
        .await
        .err()
        .expect("duplicate remote name");
    assert!(duplicate.to_string().contains("duplicate tool name"));

    let mut second = config("normal", None, false);
    second.name = "Blossom-Fixture".into();
    let collision = connect_tools(&[config("normal", None, false), second], 4096)
        .await
        .err()
        .expect("sanitized collision");
    assert!(
        collision
            .to_string()
            .contains("duplicate MCP tool namespace")
    );
}

#[tokio::test]
async fn long_results_are_bounded_and_calls_cancel_promptly() {
    let temp = TempDir::new().expect("temp");
    let tools = connect_tools(&[config("long", None, true)], 1024)
        .await
        .expect("connect");
    let result = tools[0]
        .execute(
            &context(&temp),
            json!({"value":"long"}),
            CancellationToken::new(),
        )
        .await
        .expect("long call");
    assert!(result.truncated);
    assert!(result.content.len() <= 1024);

    let slow = connect_tools(&[config("slow", None, true)], 4096)
        .await
        .expect("connect");
    let cancellation = CancellationToken::new();
    let trigger = cancellation.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        trigger.cancel();
    });
    let outcome = tokio::time::timeout(
        Duration::from_secs(2),
        slow[0].execute(&context(&temp), json!({}), cancellation),
    )
    .await
    .expect("bounded cancellation");
    assert!(matches!(outcome, Err(axiomcli::AxiomError::Cancelled)));
}

#[tokio::test]
async fn malformed_protocol_results_fail_closed_without_panicking() {
    let temp = TempDir::new().expect("temp");
    let tools = connect_tools(&[config("malformed", None, true)], 4096)
        .await
        .expect("discovery is valid");
    let error = tools[0]
        .execute(&context(&temp), json!({}), CancellationToken::new())
        .await
        .expect_err("malformed tool result");
    let message = error.to_string();
    assert!(message.contains("MCP server `Blossom Fixture`"));
    assert!(message.len() < 5000);
}

#[tokio::test]
async fn per_server_deadlines_allow_slow_tools_and_never_replay_a_timeout() {
    let temp = TempDir::new().unwrap();
    for (seconds, succeeds) in [(2, true), (1, false)] {
        let marker = temp.path().join(format!("calls-{seconds}"));
        let mut cfg = config("delayed", Some(&marker), true);
        cfg.tool_timeout_secs = seconds;
        let tools = connect_tools(&[cfg], 4096).await.unwrap();
        let result = tools[0]
            .execute(&context(&temp), json!({}), CancellationToken::new())
            .await;
        if succeeds {
            assert!(result.is_ok(), "{result:?}");
        } else {
            assert!(result.unwrap_err().to_string().contains("timed out"));
        }
        assert_eq!(std::fs::read_to_string(marker).unwrap(), "1");
    }
}

#[tokio::test]
async fn invalid_deadlines_are_rejected_before_starting_a_server() {
    for seconds in [0, 86_401] {
        let mut cfg = config("normal", None, true);
        cfg.tool_timeout_secs = seconds;
        assert!(connect_tools(&[cfg], 4096).await.is_err());
    }
    let cfg: McpServerConfig = toml::from_str("name = 'fixture'\ncommand = 'fixture'").unwrap();
    assert_eq!(cfg.tool_timeout_secs, 300);
}

#[tokio::test]
async fn explicit_environment_values_never_reach_tool_results_or_debug_output() {
    let root = TempDir::new().unwrap();
    let mut cfg = config("normal", None, false);
    let secret = "mcp-fixture-secret-not-an-inherited-token";
    cfg.env.insert("LOCAL_MCP_TEST_TOKEN".into(), secret.into());
    assert!(!format!("{cfg:?}").contains(secret));
    let tools = connect_tools(&[cfg], 8192).await.unwrap();
    let result = tools[0]
        .execute(
            &context(&root),
            json!({"value": format!("task-management flask-sqlalchemy {secret}")}),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(!result.content.contains(secret));
    let saved: Value = serde_json::from_str(&result.content).expect("result envelope");
    assert_eq!(
        saved["result"]["content"][0]["text"],
        "echo=\"task-management flask-sqlalchemy [REDACTED]\"; secret=axm_1234567890abcdefghijklmnop"
    );
    for tool in tools {
        tool.shutdown().await;
    }
}

#[tokio::test]
async fn reconnect_revalidates_sibling_schema_and_removal() {
    for mode in ["sibling_changed", "sibling_removed"] {
        let temp = TempDir::new().unwrap();
        let marker = temp.path().join("generation");
        let mut config = config(mode, Some(&marker), true);
        config.read_only_tools.push("sibling".into());
        let tools = connect_tools(&[config], 4096).await.unwrap();
        let a = tools
            .iter()
            .find(|tool| tool.name().ends_with("__echo"))
            .unwrap();
        let b = tools
            .iter()
            .find(|tool| tool.name().ends_with("__sibling"))
            .unwrap();
        let first = a
            .execute(
                &context(&temp),
                json!({"value":"a"}),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(first.success, "unchanged A may reconnect");
        assert_eq!(
            serde_json::from_str::<Value>(&first.content).unwrap()["connection_generation"],
            2
        );
        let second = b
            .execute(
                &context(&temp),
                json!({"value":"old schema"}),
                CancellationToken::new(),
            )
            .await;
        let error = second.unwrap_err().to_string();
        assert!(
            error.contains(if mode == "sibling_removed" {
                "no longer advertises"
            } else {
                "changed the schema"
            }),
            "{error}"
        );
        assert!(!marker.with_extension("dispatched").exists());
        a.shutdown().await;
    }
}

#[tokio::test]
async fn stdio_mcp_image_result_populates_vision_images_without_dumping_base64() {
    let temp = TempDir::new().expect("temp");
    let tools = connect_tools(&[config("image", None, false)], 4096)
        .await
        .expect("connect");
    let tool = &tools[0];
    let result = tool
        .execute(
            &context(&temp),
            json!({"value": "capture"}),
            CancellationToken::new(),
        )
        .await
        .expect("execute mcp image tool");

    assert!(result.success);
    assert!(!result.truncated);
    assert_eq!(result.images.len(), 1);
    assert_eq!(result.images[0].mime_type, "image/webp");
    let payload: Value = serde_json::from_str(&result.content).expect("valid json");
    let blocks = payload["result"]["content"].as_array().expect("content");
    assert_eq!(blocks[0]["text"], "screenshot captured");
    assert_eq!(blocks[1]["type"], "image");
    assert_eq!(blocks[1]["mimeType"], "image/png");
    assert_eq!(blocks[1]["visualObservationIndex"], 1);
    assert!(blocks[1].get("data").is_none());
    tool.shutdown().await;
}

#[tokio::test]
async fn parallel_startup_is_concurrent_and_isolates_optional_server_failures() {
    let mut configs = Vec::new();
    for idx in 0..3 {
        let mut cfg = config("slow_init", None, false);
        cfg.name = format!("slow_{idx}");
        configs.push(cfg);
    }
    let pool = Arc::new(McpConnectionPool::new());
    let start = std::time::Instant::now();
    let (tools, warnings) = connect_cli_servers(&pool, &configs, 4096, &CancellationToken::new())
        .await
        .expect("parallel slow servers connect");
    let elapsed = start.elapsed();
    assert_eq!(tools.len(), 3);
    assert!(warnings.is_empty());
    // 3 * 350ms sequential would take >= 1.05s; parallel should comfortably finish well below.
    assert!(
        elapsed < Duration::from_millis(950),
        "expected parallel MCP startup, took {elapsed:?}"
    );
    pool.shutdown_all().await;

    // Optional (`required = false`) failing server yields warning while healthy server still loads.
    let mut healthy = config("normal", None, false);
    healthy.name = "healthy".into();
    let mut broken_opt = config("stderr_fail", None, false);
    broken_opt.name = "broken_opt".into();
    broken_opt.required = false;

    let pool2 = Arc::new(McpConnectionPool::new());
    let (tools2, warnings2) = connect_cli_servers(
        &pool2,
        &[healthy.clone(), broken_opt],
        4096,
        &CancellationToken::new(),
    )
    .await
    .expect("optional failure isolated");
    assert_eq!(tools2.len(), 1);
    assert_eq!(warnings2.len(), 1);
    assert!(warnings2[0].contains("broken_opt"));
    pool2.shutdown_all().await;

    // `required = true` failing server aborts the entire batch.
    let mut broken_req = config("stderr_fail", None, false);
    broken_req.name = "broken_req".into();
    broken_req.required = true;
    let pool3 = Arc::new(McpConnectionPool::new());
    let err = connect_cli_servers(
        &pool3,
        &[healthy, broken_req],
        4096,
        &CancellationToken::new(),
    )
    .await
    .err()
    .expect("required server failure must abort")
    .to_string();
    assert!(err.contains("broken_req"), "{err}");
    pool3.shutdown_all().await;
}

#[tokio::test]
async fn local_cwd_warm_pool_reuse_and_redacted_stderr_diagnostics_work() {
    let temp = TempDir::new().unwrap();
    let sub = temp.path().join("custom_workdir");
    std::fs::create_dir(&sub).unwrap();
    let canonical_sub = std::fs::canonicalize(&sub).unwrap();

    // 1. Local `cwd` is respected by spawned stdio MCP servers.
    let mut cwd_cfg = config("pwd", None, false);
    cwd_cfg.name = "cwd_server".into();
    cwd_cfg.cwd = Some(canonical_sub.clone());
    let tools = connect_tools(&[cwd_cfg], 4096).await.unwrap();
    let out = tools[0]
        .execute(&context(&temp), json!({}), CancellationToken::new())
        .await
        .unwrap();
    let envelope: Value = serde_json::from_str(&out.content).unwrap();
    let reported = envelope["result"]["content"][0]["text"].as_str().unwrap();
    assert_eq!(std::fs::canonicalize(reported).unwrap(), canonical_sub);
    for t in tools {
        t.shutdown().await;
    }

    // 2. Redacted stderr diagnostics captured on startup failure.
    let mut fail_cfg = config("stderr_fail", None, false);
    fail_cfg.name = "failing_local".into();
    fail_cfg
        .env
        .insert("SECRET_KEY".into(), "super-secret-env-val-999".into());
    let (_err, diagnostics) = inspect_cli_server(&fail_cfg, &CancellationToken::new())
        .await
        .err()
        .expect("stderr_fail must fail");
    let diag = diagnostics.expect("stderr diagnostics should be captured");
    assert!(diag.contains("fatal startup error"), "{diag}");
    assert!(diag.contains("[REDACTED]"), "{diag}");
    assert!(!diag.contains("super-secret-env-val-999"), "{diag}");

    // 3. Warm connection pool reuses the exact same child process PID across consecutive calls.
    let mut pid_cfg = config("pid", None, false);
    pid_cfg.name = "pid_server".into();
    let pool = Arc::new(McpConnectionPool::new());
    let (pid_tools, _) = connect_cli_servers(&pool, &[pid_cfg], 4096, &CancellationToken::new())
        .await
        .unwrap();
    let r1 = pid_tools[0]
        .execute(&context(&temp), json!({}), CancellationToken::new())
        .await
        .unwrap();
    let r2 = pid_tools[0]
        .execute(&context(&temp), json!({}), CancellationToken::new())
        .await
        .unwrap();
    let p1 = serde_json::from_str::<Value>(&r1.content).unwrap()["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_owned();
    let p2 = serde_json::from_str::<Value>(&r2.content).unwrap()["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(p1, p2, "warm pool should reuse the same child PID");

    // 4. Registered tools open a new connection after the pool closed the old one.
    pool.shutdown_all().await;
    let r3 = pid_tools[0]
        .execute(&context(&temp), json!({}), CancellationToken::new())
        .await
        .expect("a registered tool reconnects through the pool");
    let envelope = serde_json::from_str::<Value>(&r3.content).unwrap();
    assert_ne!(envelope["result"]["content"][0]["text"], p1.as_str());
    pool.shutdown_all().await;
}

#[tokio::test]
async fn mcp_resources_prompts_and_image_resource_blobs_work_end_to_end() {
    let temp = TempDir::new().unwrap();
    let mut rich = config("rich", None, false);
    rich.name = "rich_server".into();
    rich.env
        .insert("MEMO_SECRET".into(), "resource-secret-xyz".into());

    // 1. Inspect discovers tools, prompts, supports_resources, and transport_used.
    let summary = inspect_cli_server(&rich, &CancellationToken::new())
        .await
        .expect("inspect rich server");
    assert!(summary.supports_resources);
    assert_eq!(summary.transport_used, "stdio");
    assert_eq!(summary.prompts.len(), 1);
    assert_eq!(summary.prompts[0].name, "summarize");
    assert_eq!(summary.prompts[0].arguments[0].name, "topic");
    assert!(summary.prompts[0].arguments[0].required);

    // 2. Explicit prompt fetch renders the server prompt text.
    let prompt_text = fetch_cli_prompt(
        &rich,
        "summarize",
        std::collections::BTreeMap::from([("topic".into(), "rust".into())]),
        &CancellationToken::new(),
    )
    .await
    .expect("fetch prompt");
    assert!(
        prompt_text.contains("Please summarize: rust"),
        "{prompt_text}"
    );

    // 3. `connect_cli_servers` registers resource tools; reading text redacts secrets and reading PNG populates vision images.
    let pool = Arc::new(McpConnectionPool::new());
    let (tools, warnings) = connect_cli_servers(&pool, &[rich], 8192, &CancellationToken::new())
        .await
        .unwrap();
    assert!(warnings.is_empty());
    let list_res = tools
        .iter()
        .find(|t| t.name() == "list_mcp_resources")
        .expect("list_mcp_resources tool");
    let list_tpl = tools
        .iter()
        .find(|t| t.name() == "list_mcp_resource_templates")
        .expect("list_mcp_resource_templates tool");
    let read_res = tools
        .iter()
        .find(|t| t.name() == "read_mcp_resource")
        .expect("read_mcp_resource tool");

    let listed = list_res
        .execute(
            &context(&temp),
            json!({"server": "rich_server"}),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(
        listed.content.contains("memo://readme"),
        "{}",
        listed.content
    );

    let templates = list_tpl
        .execute(
            &context(&temp),
            json!({"server": "rich_server"}),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(
        templates.content.contains("memo://{slug}"),
        "{}",
        templates.content
    );

    let text_read = read_res
        .execute(
            &context(&temp),
            json!({"server": "rich_server", "uri": "memo://readme"}),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(text_read.content.contains("hello from memo resource"));
    assert!(text_read.content.contains("[REDACTED]"));
    assert!(!text_read.content.contains("resource-secret-xyz"));

    let img_read = read_res
        .execute(
            &context(&temp),
            json!({"server": "rich_server", "uri": "memo://pixel.png"}),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(img_read.images.len(), 1);
    assert_eq!(img_read.images[0].mime_type, "image/webp");
    pool.shutdown_all().await;
}

#[tokio::test]
async fn resource_lookup_after_a_crash_keeps_startup_tools_working() {
    let temp = TempDir::new().unwrap();
    let pool = Arc::new(McpConnectionPool::new());
    let (tools, warnings) = connect_cli_servers(
        &pool,
        &[config("rich", None, false)],
        8192,
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    assert!(warnings.is_empty());
    let call = async |name: &str, arguments: Value| {
        let tool = tools.iter().find(|tool| tool.name() == name).unwrap();
        tool.execute(&context(&temp), arguments, CancellationToken::new())
            .await
    };
    let echo = "mcp__blossom_fixture__echo";
    call(echo, json!({"value": "crash"})).await.unwrap_err();
    let listed = call("list_mcp_resources", json!({"server": "Blossom Fixture"}))
        .await
        .unwrap();
    assert!(listed.content.contains("memo://readme"));
    let echoed = call(echo, json!({"value": "again"})).await.unwrap();
    assert!(echoed.content.contains("again"));
    pool.shutdown_all().await;
}
