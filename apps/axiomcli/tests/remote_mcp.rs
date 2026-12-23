use axiom_acp_extension::{McpAuthentication, McpRemoteConnection};
use axiomcli::{
    AxiomError,
    app::{PermissionProfile, SessionId},
    config::{Config, McpServerConfig},
    desktop_mcp::authorize_with_store_and_opener,
    mcp::{McpConnectionPool, connect_cli_servers, connect_tools, inspect_cli_server},
    tools::ToolContext,
};
use axum::{
    body::Body,
    extract::Query,
    http::{Request, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
};
use rmcp::{
    ErrorData, ServerHandler,
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ListToolsResult,
        PaginatedRequestParams, ProtocolVersion, ServerCapabilities, ServerConfig, Tool,
    },
    service::{RequestContext, RoleServer},
    transport::{
        auth::{CredentialStore, InMemoryCredentialStore, StoredCredentials},
        streamable_http_server::{
            StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
        },
    },
};
use serde_json::{Value, json};
use std::{
    borrow::Cow,
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::Notify,
};
use tokio_util::sync::CancellationToken;

const TOKEN: &str = "fixture-http-private-token-928371";
const OLD_OAUTH_TOKEN: &str = "fixture-old-oauth-token-445566";

#[derive(Clone)]
struct HttpTools {
    modern: bool,
    calls: Arc<AtomicUsize>,
    slow: bool,
    schema_drifted: Arc<AtomicBool>,
}

impl ServerHandler for HttpTools {
    fn supported_protocol_versions(&self) -> Cow<'static, [ProtocolVersion]> {
        if self.modern {
            Cow::Borrowed(&[ProtocolVersion::V_2026_07_28])
        } else {
            Cow::Borrowed(&[ProtocolVersion::V_2025_11_25])
        }
    }
    async fn discover(
        &self,
        _context: RequestContext<RoleServer>,
    ) -> Result<rmcp::model::DiscoverResult, ErrorData> {
        if self.modern {
            Ok(rmcp::model::DiscoverResult::new(
                vec![ProtocolVersion::V_2026_07_28],
                ServerCapabilities::builder().enable_tools().build(),
            ))
        } else {
            Err(ErrorData::new(
                rmcp::model::ErrorCode::METHOD_NOT_FOUND,
                "Method not found",
                None,
            ))
        }
    }
    fn get_info(&self) -> ServerConfig {
        let mut info = ServerConfig::new(ServerCapabilities::builder().enable_tools().build());
        if !self.modern {
            info.protocol_version = ProtocolVersion::V_2025_11_25;
        }
        info
    }
    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let schema = if self.schema_drifted.load(Ordering::SeqCst) {
            json!({"type":"object","properties":{"value":{"type":"integer"}}})
        } else {
            json!({"type":"object","properties":{"value":{"type":"string"}}})
        };
        Ok(ListToolsResult {
            tools: vec![Tool::new(
                "echo",
                "An HTTP fixture",
                Arc::new(schema.as_object().unwrap().clone()),
            )],
            ..Default::default()
        })
    }
    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.slow {
            context.ct.cancelled().await;
        }
        Ok(CallToolResult::success(vec![ContentBlock::text(format!(
            "{} {TOKEN} {OLD_OAUTH_TOKEN}",
            request
                .arguments
                .unwrap_or_default()
                .get("value")
                .unwrap_or(&Value::Null)
        ))])
        .into())
    }
}

struct Fixture {
    refreshes: Arc<AtomicUsize>,
    post_mcp_hits: Arc<AtomicUsize>,
    url: String,
    base: String,
    calls: Arc<AtomicUsize>,
    revoke_old_token: Arc<AtomicBool>,
    stall_reconnect_init: Arc<AtomicBool>,
    cancellation: CancellationToken,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.cancellation.cancel();
        self.task.abort();
    }
}

async fn fixture(modern: bool, json_response: bool, bearer: bool, fault: &'static str) -> Fixture {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let url = format!("{base}/mcp");
    let resource = url.clone();
    let issuer = format!("{base}/oauth");
    let resource_metadata = json!({
        "resource": resource,
        "authorization_servers": [issuer.clone()],
        "scopes_supported": ["read"]
    });
    let oauth_metadata = json!({
        "issuer": issuer,
        "authorization_endpoint": format!("{base}/authorize"),
        "token_endpoint": format!("{base}/token"),
        "registration_endpoint": format!("{base}/register"),
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["none"]
    });
    let refreshes = Arc::new(AtomicUsize::new(0));
    let refresh_count = refreshes.clone();
    let post_mcp_hits = Arc::new(AtomicUsize::new(0));
    let observed_hits = post_mcp_hits.clone();
    let calls = Arc::new(AtomicUsize::new(0));
    let revoke_old_token = Arc::new(AtomicBool::new(false));
    let accept_revokable_old = revoke_old_token.clone();
    let schema_drifted = Arc::new(AtomicBool::new(false));
    let drift_flag = schema_drifted.clone();
    let stall_reconnect_init = Arc::new(AtomicBool::new(false));
    let stall_flag = stall_reconnect_init.clone();
    let init_count = Arc::new(AtomicUsize::new(0));

    let tools = HttpTools {
        modern,
        calls: calls.clone(),
        slow: fault == "slow",
        schema_drifted: schema_drifted.clone(),
    };
    let service: StreamableHttpService<HttpTools, LocalSessionManager> = StreamableHttpService::new(
        move || Ok(tools.clone()),
        Arc::default(),
        StreamableHttpServerConfig::default()
            .with_json_response(json_response)
            .with_legacy_session_mode(!modern),
    );
    let observed = calls.clone();
    let metadata = oauth_metadata.clone();
    let metadata_custom = oauth_metadata.clone();
    let protected = resource_metadata.clone();
    let protected_custom = resource_metadata.clone();
    let auth_url_issuer = issuer.clone();
    let token_issuer = issuer.clone();
    let auth_codes = Arc::new(std::sync::Mutex::new(BTreeMap::<String, String>::new()));
    let codes_for_authorize = auth_codes.clone();
    let codes_for_token = auth_codes.clone();

    let router = axum::Router::new()
        .route("/.well-known/oauth-protected-resource/mcp", axum::routing::get(move || {
            let value = resource_metadata.clone();
            async move {
                if fault == "custom_prm_only" {
                    return StatusCode::NOT_FOUND.into_response();
                }
                axum::Json(value).into_response()
            }
        }))
        .route("/.well-known/oauth-protected-resource", axum::routing::get(move || {
            let value = protected.clone();
            async move {
                if fault == "custom_prm_only" {
                    return StatusCode::NOT_FOUND.into_response();
                }
                axum::Json(value).into_response()
            }
        }))
        .route("/custom/prm.json", axum::routing::get(move || {
            let value = protected_custom.clone();
            async move { axum::Json(value) }
        }))
        .route("/.well-known/oauth-authorization-server/oauth", axum::routing::get(move || {
            let value = oauth_metadata.clone();
            async move { axum::Json(value) }
        }))
        .route("/oauth/.well-known/openid-configuration", axum::routing::get(move || {
            let value = metadata.clone();
            async move { axum::Json(value) }
        }))
        .route("/oauth/.well-known/oauth-authorization-server", axum::routing::get(move || {
            let value = metadata_custom.clone();
            async move { axum::Json(value) }
        }))
        .route("/register", axum::routing::post(|axum::Json(body): axum::Json<Value>| async move {
            (StatusCode::CREATED, axum::Json(json!({
                "client_id": "dynamic-fixture-client",
                "redirect_uris": body["redirect_uris"],
            })))
        }))
        .route("/authorize", axum::routing::get(move |Query(params): Query<BTreeMap<String, String>>| {
            let codes = codes_for_authorize.clone();
            let iss = auth_url_issuer.clone();
            async move {
                let redirect_uri = params.get("redirect_uri").unwrap().clone();
                let state = params.get("state").unwrap().clone();
                let code = "fixture-auth-code-123".to_owned();
                codes.lock().unwrap().insert(code.clone(), params.get("code_challenge").cloned().unwrap_or_default());
                let location = format!("{redirect_uri}?code={code}&state={state}&iss={iss}");
                (StatusCode::FOUND, [("location", location)]).into_response()
            }
        }))
        .route("/token", axum::routing::post(move |axum::Form(form): axum::Form<BTreeMap<String, String>>| {
            let count = refresh_count.clone();
            let resource = resource.clone();
            let codes = codes_for_token.clone();
            let _issuer = token_issuer.clone();
            async move {
                if fault == "token_500" {
                    return (StatusCode::INTERNAL_SERVER_ERROR, "token endpoint failed").into_response();
                }
                if fault == "token_invalid_grant" {
                    return (StatusCode::BAD_REQUEST, axum::Json(json!({"error":"invalid_grant"}))).into_response();
                }
                match form.get("grant_type").map(String::as_str) {
                    Some("authorization_code") => {
                        let code = form.get("code").unwrap();
                        assert!(codes.lock().unwrap().contains_key(code));
                        assert_eq!(form.get("resource"), Some(&resource));
                        axum::Json(json!({
                            "access_token": TOKEN,
                            "token_type": "Bearer",
                            "refresh_token": "fixture-refresh",
                            "expires_in": 3600,
                            "scope": "read"
                        })).into_response()
                    }
                    Some("refresh_token") => {
                        assert_eq!(form.get("refresh_token").map(String::as_str), Some("fixture-refresh"));
                        assert_eq!(form.get("resource"), Some(&resource));
                        count.fetch_add(1, Ordering::SeqCst);
                        axum::Json(json!({
                            "access_token": TOKEN,
                            "token_type": "Bearer",
                            "refresh_token": "fixture-rotated-refresh",
                            "expires_in": 3600
                        })).into_response()
                    }
                    other => panic!("unexpected grant_type: {other:?}"),
                }
            }
        }))
        .nest_service("/mcp", service)
        .route("/redirect", axum::routing::post(|| async {
            (StatusCode::TEMPORARY_REDIRECT, [("location", "/mcp")])
        }))
        .layer(axum::middleware::from_fn(move |request: Request<Body>, next: Next| {
            let calls = observed.clone();
            let post_mcp_hits = observed_hits.clone();
            let revoke_old = accept_revokable_old.clone();
            let drift = drift_flag.clone();
            let stall = stall_flag.clone();
            let init_count = init_count.clone();
            let base_for_challenge = format!("http://{}", request.headers().get("host").and_then(|h| h.to_str().ok()).unwrap_or("127.0.0.1"));
            async move {
                if request.uri().path() == "/mcp" && request.method() == axum::http::Method::POST {
                    post_mcp_hits.fetch_add(1, Ordering::SeqCst);
                }
                if fault == "custom_prm_only" && request.uri().path() == "/mcp" {
                    return (
                        StatusCode::UNAUTHORIZED,
                        [(
                            "www-authenticate",
                            format!("Bearer resource_metadata=\"{base_for_challenge}/custom/prm.json\", scope=\"read\""),
                        )],
                    ).into_response();
                }
                if bearer && ["/mcp", "/redirect"].contains(&request.uri().path()) {
                    let auth = request.headers().get("authorization").and_then(|h| h.to_str().ok());
                    let expected_new = format!("Bearer {TOKEN}");
                    let expected_old = format!("Bearer {OLD_OAUTH_TOKEN}");
                    let allowed = auth == Some(expected_new.as_str())
                        || (fault == "reactive_oauth" && !revoke_old.load(Ordering::SeqCst) && auth == Some(expected_old.as_str()));
                    if !allowed {
                        if fault == "forbidden_scope" {
                            return (
                                StatusCode::FORBIDDEN,
                                [("www-authenticate", "Bearer error=\"insufficient_scope\", scope=\"tools:write\"")],
                            ).into_response();
                        }
                        return (StatusCode::UNAUTHORIZED, [("www-authenticate", "Bearer")]).into_response();
                    }
                }
                if fault == "forbidden_scope" && request.uri().path() == "/mcp" {
                    return (
                        StatusCode::FORBIDDEN,
                        [("www-authenticate", "Bearer error=\"insufficient_scope\", scope=\"tools:write\"")],
                    ).into_response();
                }
                if [
                    "expired",
                    "expired_once",
                    "expired_once_drift",
                    "oversize",
                    "rate_limit",
                    "server_503",
                    "discover_400_text",
                    "discover_400_uncorrelated",
                    "case_insensitive_init",
                    "stall_reconnect",
                ].contains(&fault)
                {
                    let method_is_get = request.method() == axum::http::Method::GET;
                    if method_is_get {
                        return next.run(request).await;
                    }
                    let (parts, body) = request.into_parts();
                    let bytes = axum::body::to_bytes(body, 1024 * 1024).await.unwrap();
                    let message: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
                    let method = message["method"].as_str().unwrap_or("");
                    if method == "server/discover" && fault == "discover_400_text" {
                        return (StatusCode::BAD_REQUEST, "discover not supported").into_response();
                    }
                    if method == "server/discover" && fault == "discover_400_uncorrelated" {
                        return (
                            StatusCode::BAD_REQUEST,
                            [("content-type", "application/json")],
                            r#"{"jsonrpc":"2.0","id":"server-error","error":{"code":-32600,"message":"Invalid Request"}}"#,
                        ).into_response();
                    }
                    if fault == "case_insensitive_init" && method == "notifications/initialized" {
                        let resp = next.run(Request::from_parts(parts, Body::from(bytes))).await;
                        assert!(resp.status().is_success());
                        return (
                            StatusCode::OK,
                            [("content-type", "Application/JSON; charset=utf-8")],
                            "{}",
                        ).into_response();
                    }
                    if fault == "case_insensitive_init" && method == "tools/call" {
                        let mut resp = next.run(Request::from_parts(parts, Body::from(bytes))).await;
                        if resp.status().is_success() {
                            resp.headers_mut().insert(
                                axum::http::header::CONTENT_TYPE,
                                axum::http::HeaderValue::from_static("Application/JSON; charset=utf-8"),
                            );
                        }
                        return resp;
                    }
                    if fault == "stall_reconnect" && matches!(method, "server/discover" | "initialize") {
                        let n = init_count.fetch_add(1, Ordering::SeqCst);
                        if n > 0 && stall.load(Ordering::SeqCst) {
                            tokio::time::sleep(Duration::from_secs(60)).await;
                        }
                    }
                    if message["method"] == "tools/call" {
                        let n = calls.fetch_add(1, Ordering::SeqCst);
                        match fault {
                            "expired" => return (StatusCode::NOT_FOUND, "session expired").into_response(),
                            "expired_once" | "stall_reconnect" if n == 0 => {
                                return (StatusCode::NOT_FOUND, "session expired").into_response();
                            }
                            "expired_once_drift" if n == 0 => {
                                drift.store(true, Ordering::SeqCst);
                                return (StatusCode::NOT_FOUND, "session expired").into_response();
                            }
                            "oversize" => {
                                return Response::builder()
                                    .header("content-type", "application/json")
                                    .body(Body::from("x".repeat(1024 * 1024 + 1)))
                                    .unwrap();
                            }
                            "rate_limit" => {
                                return (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "5")], "slow down").into_response();
                            }
                            "server_503" => {
                                return (StatusCode::SERVICE_UNAVAILABLE, "backend unavailable").into_response();
                            }
                            _ => {
                                // Undo double increment since `call_tool` in `HttpTools` also increments `calls`.
                                calls.fetch_sub(1, Ordering::SeqCst);
                            }
                        }
                    }
                    next.run(Request::from_parts(parts, Body::from(bytes))).await
                } else {
                    next.run(request).await
                }
            }
        }));
    let cancellation = CancellationToken::new();
    let stop = cancellation.clone();
    let task = tokio::spawn(async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(stop.cancelled_owned())
            .await
            .unwrap();
    });
    Fixture {
        refreshes,
        post_mcp_hits,
        url,
        base,
        calls,
        revoke_old_token,
        stall_reconnect_init,
        cancellation,
        task,
    }
}

fn config(url: String, bearer: bool) -> McpServerConfig {
    McpServerConfig {
        display_name: None,
        name: "remote".into(),
        command: String::new(),
        args: vec![],
        cwd: None,
        env: if bearer {
            BTreeMap::from([("bearer_token".into(), TOKEN.into())])
        } else {
            BTreeMap::new()
        },
        env_vars: vec![],
        http_headers: BTreeMap::new(),
        env_http_headers: BTreeMap::new(),
        secret_headers: BTreeMap::new(),
        enabled_tools: vec![],
        disabled_tools: vec![],
        remote: Some(McpRemoteConnection {
            url,
            auth: if bearer {
                McpAuthentication::Bearer
            } else {
                McpAuthentication::None
            },
            client_id: None,
            client_metadata_url: None,
            http_headers: BTreeMap::new(),
            legacy_sse: false,
        }),
        oauth_credentials: None,
        oauth_identity: None,
        bearer_token_env: None,
        read_only_tools: vec![],
        tool_timeout_secs: 1,
        startup_timeout_secs: 30,
        required: false,
    }
}

fn context(temp: &tempfile::TempDir) -> ToolContext {
    ToolContext {
        session_id: SessionId::new(),
        model_id: "fixture".into(),
        cwd: temp.path().to_owned(),
        permission_profile: PermissionProfile::Confirm,
        free_tier: false,
        images: axiomcli::image_tool::ImageCatalog::default(),
        videos: axiomcli::video_tool::VideoCatalog::default(),
        progress: None,
    }
}

#[tokio::test]
async fn remote_json_and_sse_support_modern_and_legacy_and_redact_tokens() {
    for modern in [true, false] {
        for json_response in [true, false] {
            let server = fixture(modern, json_response, true, "").await;
            let tools = connect_tools(&[config(server.url.clone(), true)], 4096)
                .await
                .unwrap();
            assert_eq!(tools.len(), 1);
            assert_eq!(
                tools[0].mcp_source().unwrap().destination,
                Some(server.url.clone())
            );
            assert_eq!(
                server.calls.load(Ordering::SeqCst),
                0,
                "discovery never calls a tool"
            );
            let temp = tempfile::tempdir().unwrap();
            let result = tools[0]
                .execute(
                    &context(&temp),
                    json!({"value":"hello"}),
                    CancellationToken::new(),
                )
                .await
                .unwrap();
            assert!(result.success);
            assert!(result.content.contains("hello"));
            assert!(!result.content.contains(TOKEN));
            assert_eq!(server.calls.load(Ordering::SeqCst), 1);
            tools[0].shutdown().await;
        }
    }
}

#[tokio::test]
async fn public_remote_works_and_authentication_is_not_inherited() {
    let public = fixture(true, true, false, "").await;
    let tools = connect_tools(&[config(public.url.clone(), false)], 4096)
        .await
        .unwrap();
    tools[0].shutdown().await;
    for modern in [true, false] {
        let public = fixture(modern, true, false, "").await;
        assert_connection_outlives_its_turn(
            config(public.url.clone(), false),
            json!({"value":"later"}),
        )
        .await;
    }
    let private = fixture(true, true, true, "").await;
    let err = connect_tools(&[config(private.url.clone(), false)], 4096)
        .await
        .err()
        .unwrap();
    assert!(err.to_string().contains("401"), "{err}");
    assert_eq!(private.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn expired_session_and_oversize_response_never_replay_side_effects() {
    for fault in ["expired", "oversize"] {
        let server = fixture(false, true, false, fault).await;
        let tools = connect_tools(&[config(server.url.clone(), false)], 4096)
            .await
            .unwrap();
        let temp = tempfile::tempdir().unwrap();
        assert!(
            tools[0]
                .execute(
                    &context(&temp),
                    json!({"value":"one action"}),
                    CancellationToken::new()
                )
                .await
                .is_err()
        );
        assert_eq!(
            server.calls.load(Ordering::SeqCst),
            1,
            "an uncertain remote action must not replay"
        );
        tools[0].shutdown().await;
    }
}

#[tokio::test]
async fn stop_and_deadline_do_not_retry_remote_actions() {
    for modern in [true, false] {
        for json_response in [true, false] {
            for stop in [true, false] {
                let server = fixture(modern, json_response, false, "slow").await;
                let tools = connect_tools(&[config(server.url.clone(), false)], 4096)
                    .await
                    .unwrap();
                let temp = tempfile::tempdir().unwrap();
                let cancellation = CancellationToken::new();
                let context = context(&temp);
                let execute = tools[0].execute(
                    &context,
                    json!({"value":"one action"}),
                    cancellation.clone(),
                );
                tokio::pin!(execute);
                if stop {
                    tokio::select! {
                        result = &mut execute => panic!("finished before Stop: {result:?}"),
                        () = tokio::time::sleep(Duration::from_millis(100)) => {}
                    }
                    cancellation.cancel();
                }
                let result = execute.await;
                assert!(result.is_err());
                if stop {
                    assert!(matches!(result, Err(AxiomError::Cancelled)));
                }
                assert_eq!(server.calls.load(Ordering::SeqCst), 1);
                tools[0].shutdown().await;
            }
        }
    }
}

#[tokio::test]
async fn remote_transport_does_not_follow_redirects() {
    let server = fixture(true, true, true, "").await;
    let url = server.url.replace("/mcp", "/redirect");
    let err = connect_tools(&[config(url, true)], 4096)
        .await
        .err()
        .unwrap();
    assert!(err.to_string().contains("redirect"), "{err}");
    assert!(!err.to_string().contains(TOKEN));
    assert_eq!(server.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn oauth_refresh_is_shared_across_turns_and_issuer_changes_fail_closed() {
    let server = fixture(true, true, true, "").await;
    let store = InMemoryCredentialStore::new();
    let issuer = format!("{}/oauth", server.url.trim_end_matches("/mcp"));
    let credentials: StoredCredentials = serde_json::from_value(json!({
        "client_id":"fixture-client", "issuer":issuer,
        "token_response":{"access_token":"expired-private-token","token_type":"Bearer","refresh_token":"fixture-refresh","expires_in":1,"scope":"read"},
        "granted_scopes":["read"],"token_received_at":1,
    })).unwrap();
    store.save(credentials).await.unwrap();
    let mut cfg = config(server.url.clone(), false);
    cfg.remote.as_mut().unwrap().auth = McpAuthentication::Oauth;
    cfg.oauth_credentials = Some(Arc::new(store.clone()));
    cfg.oauth_identity = Some(uuid::Uuid::new_v4().to_string());
    let first_config = [cfg.clone()];
    let second_config = [cfg.clone()];
    let (first, second) = tokio::join!(
        connect_tools(&first_config, 4096),
        connect_tools(&second_config, 4096)
    );
    let first = first.unwrap();
    let second = second.unwrap();
    assert_eq!(
        store.load().await.unwrap().unwrap().granted_scopes,
        vec!["read"]
    );
    assert_eq!(
        server.refreshes.load(Ordering::SeqCst),
        1,
        "rotating refresh tokens must have one writer across turns"
    );
    let temp = tempfile::tempdir().unwrap();
    let result = first[0]
        .execute(
            &context(&temp),
            json!({"value":"OAuth result"}),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(!result.content.contains(TOKEN));
    assert!(result.content.contains("OAuth result"));
    first[0].shutdown().await;
    second[0].shutdown().await;
    let mut changed = store.load().await.unwrap().unwrap();
    changed.issuer = Some("https://different-issuer.example".into());
    store.save(changed).await.unwrap();
    cfg.oauth_identity = Some(uuid::Uuid::new_v4().to_string());
    assert!(connect_tools(&[cfg], 4096).await.is_err());
}

#[tokio::test]
async fn legacy_400_discover_fallback_and_case_insensitive_json_work() {
    for fault in [
        "discover_400_text",
        "discover_400_uncorrelated",
        "case_insensitive_init",
    ] {
        let modern = fault == "case_insensitive_init";
        let server = fixture(modern, true, false, fault).await;
        let tools = connect_tools(&[config(server.url.clone(), false)], 4096)
            .await
            .expect(fault);
        let temp = tempfile::tempdir().unwrap();
        let result = tools[0]
            .execute(
                &context(&temp),
                json!({"value":"fallback-ok"}),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(result.success);
        assert!(result.content.contains("fallback-ok"));
        tools[0].shutdown().await;
    }
}

#[tokio::test]
async fn actionable_errors_cover_unreachable_auth_scope_429_and_503_without_replay_or_leaks() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let closed_url = format!("http://{}/mcp", listener.local_addr().unwrap());
    drop(listener);
    let unreachable_err = connect_tools(&[config(closed_url, false)], 4096)
        .await
        .err()
        .unwrap()
        .to_string();
    assert!(
        unreachable_err.contains("could not connect to the remote service"),
        "{unreachable_err}"
    );

    let private = fixture(true, true, true, "").await;
    let mut wrong_bearer = config(private.url.clone(), true);
    wrong_bearer.env.insert(
        "bearer_token".into(),
        "wrong-secret-bearer-token-999".into(),
    );
    let wrong_err = connect_tools(&[wrong_bearer], 4096)
        .await
        .err()
        .unwrap()
        .to_string();
    assert!(wrong_err.contains("401"), "{wrong_err}");
    assert!(!wrong_err.contains("wrong-secret-bearer-token-999"));

    let scope_server = fixture(true, true, true, "forbidden_scope").await;
    let scope_err = connect_tools(&[config(scope_server.url.clone(), true)], 4096)
        .await
        .err()
        .unwrap()
        .to_string();
    assert!(scope_err.contains("403"), "{scope_err}");
    assert!(!scope_err.contains(TOKEN));

    for (fault, needle) in [("rate_limit", "429"), ("server_503", "503")] {
        let server = fixture(true, true, false, fault).await;
        let tools = connect_tools(&[config(server.url.clone(), false)], 4096)
            .await
            .unwrap();
        let temp = tempfile::tempdir().unwrap();
        let err = tools[0]
            .execute(
                &context(&temp),
                json!({"value":"once"}),
                CancellationToken::new(),
            )
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains(needle), "{err}");
        assert_eq!(
            server.calls.load(Ordering::SeqCst),
            1,
            "{fault} must never replay"
        );
        tools[0].shutdown().await;
    }
}

#[tokio::test]
async fn expired_session_retires_side_effects_and_recovers_read_only_with_schema_verification() {
    // 1. Side-effecting tool: 404 fails without replay, next call establishes fresh session.
    let server = fixture(false, true, false, "expired_once").await;
    let tools = connect_tools(&[config(server.url.clone(), false)], 4096)
        .await
        .unwrap();
    let temp = tempfile::tempdir().unwrap();
    let first_err = tools[0]
        .execute(
            &context(&temp),
            json!({"value":"first"}),
            CancellationToken::new(),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(
        first_err.contains("unknown") && first_err.contains("not retried"),
        "{first_err}"
    );
    assert_eq!(server.calls.load(Ordering::SeqCst), 1);

    let second = tools[0]
        .execute(
            &context(&temp),
            json!({"value":"second"}),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(second.content.contains("second"));
    assert!(second.content.contains("\"connection_generation\": 2"));
    assert_eq!(server.calls.load(Ordering::SeqCst), 2);
    tools[0].shutdown().await;

    // 2. Trusted read-only tool: 404 reconnects once and succeeds.
    let ro_server = fixture(false, true, false, "expired_once").await;
    let mut ro_cfg = config(ro_server.url.clone(), false);
    ro_cfg.read_only_tools = vec!["echo".into()];
    let ro_tools = connect_tools(&[ro_cfg], 4096).await.unwrap();
    let ro_result = ro_tools[0]
        .execute(
            &context(&temp),
            json!({"value":"readonly"}),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(ro_result.content.contains("readonly"));
    assert!(ro_result.content.contains("\"connection_generation\": 2"));
    assert_eq!(ro_server.calls.load(Ordering::SeqCst), 2);
    ro_tools[0].shutdown().await;

    // 3. Trusted read-only tool with schema drift on reconnect fails closed without dispatch.
    let drift_server = fixture(false, true, false, "expired_once_drift").await;
    let mut drift_cfg = config(drift_server.url.clone(), false);
    drift_cfg.read_only_tools = vec!["echo".into()];
    let drift_tools = connect_tools(&[drift_cfg], 4096).await.unwrap();
    let drift_err = drift_tools[0]
        .execute(
            &context(&temp),
            json!({"value":"drifted"}),
            CancellationToken::new(),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(drift_err.contains("changed the schema"), "{drift_err}");
    assert_eq!(drift_server.calls.load(Ordering::SeqCst), 1);
    drift_tools[0].shutdown().await;
}

#[tokio::test]
async fn read_only_reconnect_respects_original_tool_deadline() {
    let server = fixture(false, true, false, "stall_reconnect").await;
    let mut cfg = config(server.url.clone(), false);
    cfg.read_only_tools = vec!["echo".into()];
    cfg.tool_timeout_secs = 1;
    let tools = connect_tools(&[cfg], 4096).await.unwrap();
    server.stall_reconnect_init.store(true, Ordering::SeqCst);

    let temp = tempfile::tempdir().unwrap();
    let result = tokio::time::timeout(
        Duration::from_secs(3),
        tools[0].execute(
            &context(&temp),
            json!({"value":"timeout-reconnect"}),
            CancellationToken::new(),
        ),
    )
    .await
    .expect("reconnect cannot consume a new initialization timeout");
    let error = result.unwrap_err().to_string();
    assert!(error.contains("timed out"), "{error}");
    assert_eq!(server.calls.load(Ordering::SeqCst), 1);
    server.stall_reconnect_init.store(false, Ordering::SeqCst);
    let recovered = tools[0]
        .execute(
            &context(&temp),
            json!({"value":"fresh"}),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(recovered.content.contains("fresh"));
    assert_eq!(server.calls.load(Ordering::SeqCst), 2);
    tools[0].shutdown().await;
}

#[tokio::test]
async fn cancellation_during_stalled_reconnect_returns_cancelled_promptly() {
    let server = fixture(false, true, false, "stall_reconnect").await;
    let mut cfg = config(server.url.clone(), false);
    cfg.read_only_tools = vec!["echo".into()];
    cfg.tool_timeout_secs = 30;
    let tools = connect_tools(&[cfg], 4096).await.unwrap();
    server.stall_reconnect_init.store(true, Ordering::SeqCst);

    let temp = tempfile::tempdir().unwrap();
    let cancellation = CancellationToken::new();
    let trigger = cancellation.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(120)).await;
        trigger.cancel();
    });
    let outcome = tokio::time::timeout(
        Duration::from_secs(2),
        tools[0].execute(
            &context(&temp),
            json!({"value":"cancel-reconnect"}),
            cancellation,
        ),
    )
    .await
    .expect("cancellation during reconnect must complete promptly");
    assert!(matches!(outcome, Err(AxiomError::Cancelled)), "{outcome:?}");
    tools[0].shutdown().await;
}

#[tokio::test]
async fn oauth_reactive_401_deduplicates_concurrent_refresh_and_redacts_both_tokens() {
    let server = fixture(true, true, true, "reactive_oauth").await;
    let store = InMemoryCredentialStore::new();
    let issuer = format!("{}/oauth", server.base);
    let credentials: StoredCredentials = serde_json::from_value(json!({
        "client_id": "fixture-client",
        "issuer": issuer,
        "token_response": {
            "access_token": OLD_OAUTH_TOKEN,
            "token_type": "Bearer",
            "refresh_token": "fixture-refresh",
            "expires_in": 3600,
            "scope": "read"
        },
        "granted_scopes": ["read"],
        "token_received_at": std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
    }))
    .unwrap();
    store.save(credentials).await.unwrap();

    let mut cfg = config(server.url.clone(), false);
    cfg.remote.as_mut().unwrap().auth = McpAuthentication::Oauth;
    cfg.oauth_credentials = Some(Arc::new(store.clone()));
    cfg.oauth_identity = Some(uuid::Uuid::new_v4().to_string());
    cfg.tool_timeout_secs = 5;

    let tools = connect_tools(&[cfg], 8192).await.unwrap();
    server.revoke_old_token.store(true, Ordering::SeqCst);

    let temp = tempfile::tempdir().unwrap();
    let ctx = context(&temp);
    let (res1, res2) = tokio::join!(
        tools[0].execute(&ctx, json!({"value":"call-1"}), CancellationToken::new()),
        tools[0].execute(&ctx, json!({"value":"call-2"}), CancellationToken::new()),
    );
    let res1 = res1.unwrap();
    let res2 = res2.unwrap();
    assert_eq!(server.refreshes.load(Ordering::SeqCst), 1);
    for res in [&res1, &res2] {
        assert!(!res.content.contains(TOKEN));
        assert!(!res.content.contains(OLD_OAUTH_TOKEN));
    }
    tools[0].shutdown().await;
}

#[tokio::test]
async fn oauth_refresh_failures_and_missing_refresh_token_fail_closed_before_mcp_dispatch() {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();

    // 1. Expired token with NO refresh token never hits /mcp.
    let no_refresh_server = fixture(true, true, true, "").await;
    let store_no_refresh = InMemoryCredentialStore::new();
    let creds: StoredCredentials = serde_json::from_value(json!({
        "client_id": "fixture-client",
        "issuer": format!("{}/oauth", no_refresh_server.base),
        "token_response": {
            "access_token": "expired-no-refresh",
            "token_type": "Bearer",
            "expires_in": 1,
            "scope": "read"
        },
        "granted_scopes": ["read"],
        "token_received_at": 1
    }))
    .unwrap();
    store_no_refresh.save(creds).await.unwrap();
    let mut cfg = config(no_refresh_server.url.clone(), false);
    cfg.remote.as_mut().unwrap().auth = McpAuthentication::Oauth;
    cfg.oauth_credentials = Some(Arc::new(store_no_refresh));
    cfg.oauth_identity = Some(uuid::Uuid::new_v4().to_string());
    assert!(connect_tools(&[cfg], 4096).await.is_err());
    assert_eq!(no_refresh_server.post_mcp_hits.load(Ordering::SeqCst), 0);
    assert_eq!(no_refresh_server.calls.load(Ordering::SeqCst), 0);

    // 2. invalid_grant and 500 on /token fail clearly without reaching /mcp.
    for fault in ["token_invalid_grant", "token_500"] {
        let server = fixture(true, true, true, fault).await;
        let store = InMemoryCredentialStore::new();
        let creds: StoredCredentials = serde_json::from_value(json!({
            "client_id": "fixture-client",
            "issuer": format!("{}/oauth", server.base),
            "token_response": {
                "access_token": "expired-token",
                "token_type": "Bearer",
                "refresh_token": "fixture-refresh",
                "expires_in": 1,
                "scope": "read"
            },
            "granted_scopes": ["read"],
            "token_received_at": now.saturating_sub(1000)
        }))
        .unwrap();
        store.save(creds).await.unwrap();
        let mut cfg = config(server.url.clone(), false);
        cfg.remote.as_mut().unwrap().auth = McpAuthentication::Oauth;
        cfg.oauth_credentials = Some(Arc::new(store));
        cfg.oauth_identity = Some(uuid::Uuid::new_v4().to_string());
        let err = connect_tools(&[cfg], 4096).await.err().unwrap().to_string();
        if fault == "token_500" {
            assert!(err.contains("refresh"), "{err}");
        } else {
            assert!(err.contains("expired") || err.contains("revoked"), "{err}");
        }
        assert_eq!(server.post_mcp_hits.load(Ordering::SeqCst), 0);
        assert_eq!(server.calls.load(Ordering::SeqCst), 0);
    }

    // 3. Mid-session expired token with no refresh token never sends tools/call unauthenticated.
    let mid_server = fixture(true, true, true, "").await;
    let mid_store = InMemoryCredentialStore::new();
    let initial_creds: StoredCredentials = serde_json::from_value(json!({
        "client_id": "fixture-client",
        "issuer": format!("{}/oauth", mid_server.base),
        "token_response": {
            "access_token": TOKEN,
            "token_type": "Bearer",
            "expires_in": 3600,
            "scope": "read"
        },
        "granted_scopes": ["read"],
        "token_received_at": now
    }))
    .unwrap();
    mid_store.save(initial_creds).await.unwrap();
    let mut mid_cfg = config(mid_server.url.clone(), false);
    mid_cfg.remote.as_mut().unwrap().auth = McpAuthentication::Oauth;
    mid_cfg.oauth_credentials = Some(Arc::new(mid_store.clone()));
    mid_cfg.oauth_identity = Some(uuid::Uuid::new_v4().to_string());
    let tools = connect_tools(&[mid_cfg], 4096).await.unwrap();
    let expired_mid: StoredCredentials = serde_json::from_value(json!({
        "client_id": "fixture-client",
        "issuer": format!("{}/oauth", mid_server.base),
        "token_response": {
            "access_token": TOKEN,
            "token_type": "Bearer",
            "expires_in": 1,
            "scope": "read"
        },
        "granted_scopes": ["read"],
        "token_received_at": 1
    }))
    .unwrap();
    mid_store.save(expired_mid).await.unwrap();
    let temp = tempfile::tempdir().unwrap();
    assert!(
        tools[0]
            .execute(
                &context(&temp),
                json!({"value":"must-not-send"}),
                CancellationToken::new()
            )
            .await
            .is_err()
    );
    assert_eq!(mid_server.calls.load(Ordering::SeqCst), 0);
    tools[0].shutdown().await;
}

#[tokio::test]
async fn loopback_oauth_browser_flow_discovers_challenge_exchanges_token_and_handles_declines_and_cancel()
 {
    let server = fixture(true, true, true, "custom_prm_only").await;
    let store = Arc::new(InMemoryCredentialStore::new());
    let remote = McpRemoteConnection {
        url: server.url.clone(),
        auth: McpAuthentication::Oauth,
        client_id: None,
        client_metadata_url: None,
        http_headers: BTreeMap::new(),
        legacy_sse: false,
    };

    // 1. Success flow with trailing pipelined bytes after HTTP callback headers.
    let rt = tokio::runtime::Handle::current();
    let browser_task: Arc<std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>> =
        Arc::new(std::sync::Mutex::new(None));
    let browser_task_slot = browser_task.clone();
    let rt_for_open = rt.clone();
    authorize_with_store_and_opener(&remote, store.clone(), CancellationToken::new(), move |auth_url| {
        let handle = rt_for_open.spawn(async move {
            let client = reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap();
            let redirect_resp = client.get(&auth_url).send().await.unwrap();
            let callback_url = url::Url::parse(
                redirect_resp.headers().get("location").unwrap().to_str().unwrap(),
            ).unwrap();
            let addr = format!("{}:{}", callback_url.host_str().unwrap(), callback_url.port().unwrap());
            let mut stream = tokio::net::TcpStream::connect(&addr).await.unwrap();
            let path_and_query = format!("{}?{}", callback_url.path(), callback_url.query().unwrap());
            let payload = format!("GET {path_and_query} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\nextra");
            stream.write_all(payload.as_bytes()).await.unwrap();
            let mut resp = String::new();
            stream.read_to_string(&mut resp).await.unwrap();
            assert!(resp.contains("Connection authorized"), "{resp}");
        });
        *browser_task_slot.lock().unwrap() = Some(handle);
        Ok(())
    })
    .await
    .expect("loopback OAuth flow");
    let handle = browser_task
        .lock()
        .unwrap()
        .take()
        .expect("browser task spawned");
    handle.await.unwrap();

    let saved = store.load().await.unwrap().unwrap();
    assert_eq!(saved.granted_scopes, vec!["read"]);

    // Now use the stored OAuth grant end-to-end against a protected fixture server.
    let protected = fixture(true, true, true, "").await;
    let protected_store = Arc::new(InMemoryCredentialStore::new());
    let mut transferred = saved;
    transferred.issuer = Some(format!("{}/oauth", protected.base));
    protected_store.save(transferred).await.unwrap();
    let mut cfg = config(protected.url.clone(), false);
    cfg.remote.as_mut().unwrap().auth = McpAuthentication::Oauth;
    cfg.oauth_credentials = Some(protected_store);
    cfg.oauth_identity = Some(uuid::Uuid::new_v4().to_string());
    let tools = connect_tools(&[cfg], 4096).await.unwrap();
    let temp = tempfile::tempdir().unwrap();
    let res = tools[0]
        .execute(
            &context(&temp),
            json!({"value":"after-oauth-login"}),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(res.content.contains("after-oauth-login"));
    assert!(!res.content.contains(TOKEN));
    tools[0].shutdown().await;

    // 2. User decline omits untrusted error_description.
    let decline_store = Arc::new(InMemoryCredentialStore::new());
    let decline_task: Arc<std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>> =
        Arc::new(std::sync::Mutex::new(None));
    let decline_slot = decline_task.clone();
    let rt_for_decline = rt.clone();
    let err = authorize_with_store_and_opener(
        &remote,
        decline_store.clone(),
        CancellationToken::new(),
        move |auth_url: String| {
            let handle = rt_for_decline.spawn(async move {
                let parsed = url::Url::parse(&auth_url).unwrap();
                let redirect_uri = parsed.query_pairs().find(|(k, _)| k == "redirect_uri").unwrap().1;
                let state = parsed.query_pairs().find(|(k, _)| k == "state").unwrap().1;
                let cb = url::Url::parse(&redirect_uri).unwrap();
                let addr = format!("{}:{}", cb.host_str().unwrap(), cb.port().unwrap());
                let mut stream = tokio::net::TcpStream::connect(&addr).await.unwrap();
                let req = format!(
                    "GET {}?error=access_denied&error_description=untrusted-secret-leak&state={} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n",
                    cb.path(),
                    state
                );
                stream.write_all(req.as_bytes()).await.unwrap();
                let mut resp = String::new();
                stream.read_to_string(&mut resp).await.unwrap();
                assert!(resp.contains("Connection was not authorized"));
            });
            *decline_slot.lock().unwrap() = Some(handle);
            Ok(())
        },
    )
    .await
    .unwrap_err()
    .to_string();
    let handle = decline_task
        .lock()
        .unwrap()
        .take()
        .expect("decline browser task spawned");
    handle.await.unwrap();
    assert!(err.contains("declined"), "{err}");
    assert!(!err.contains("untrusted-secret-leak"));
    assert!(decline_store.load().await.unwrap().is_none());

    // 3. Cancellation returns AxiomError::Cancelled promptly.
    let cancel_store = Arc::new(InMemoryCredentialStore::new());
    let ct = CancellationToken::new();
    let opened = Arc::new(Notify::new());
    let opened_rx = opened.clone();
    let cancel_trigger = ct.clone();
    tokio::spawn(async move {
        opened_rx.notified().await;
        cancel_trigger.cancel();
    });
    let cancel_res = authorize_with_store_and_opener(&remote, cancel_store, ct, move |_| {
        opened.notify_one();
        Ok(())
    })
    .await;
    assert!(matches!(cancel_res, Err(AxiomError::Cancelled)));
}

#[tokio::test]
async fn cli_remote_bearer_token_env_config_connects_and_redacts() {
    let server = fixture(true, true, true, "").await;
    let raw_toml = format!(
        r#"
[[mcp_servers]]
name = "cli_remote"
bearer_token_env = "FIXTURE_CLI_REMOTE_TOKEN"
read_only_tools = ["echo"]
tool_timeout_secs = 5

[mcp_servers.remote]
url = "{}"
auth = "bearer"
"#,
        server.url
    );
    let cfg: Config = toml::from_str(&raw_toml).expect("parse CLI TOML");
    cfg.validate().expect("valid CLI remote config");
    let resolved = Config::resolve_mcp_credentials_with(&cfg.mcp_servers, |var| {
        (var == "FIXTURE_CLI_REMOTE_TOKEN").then(|| TOKEN.to_owned())
    })
    .expect("resolve bearer env");

    let tools = connect_tools(&resolved, 4096).await.unwrap();
    let temp = tempfile::tempdir().unwrap();
    let res = tools[0]
        .execute(
            &context(&temp),
            json!({"value":"cli-ok"}),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(res.success);
    assert!(res.content.contains("cli-ok"));
    assert!(!res.content.contains(TOKEN));
    tools[0].shutdown().await;
}

async fn assert_connection_outlives_its_turn(cfg: McpServerConfig, arguments: Value) {
    let pool = Arc::new(McpConnectionPool::new());
    let turn = CancellationToken::new();
    let (tools, _) = connect_cli_servers(&pool, &[cfg], 4096, &turn)
        .await
        .unwrap();
    turn.cancel();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let temp = tempfile::tempdir().unwrap();
    let out = tools[0]
        .execute(&context(&temp), arguments, CancellationToken::new())
        .await
        .unwrap();
    let envelope: Value = serde_json::from_str(&out.content).unwrap();
    assert_eq!(envelope["connection_generation"], 1, "{envelope}");
    pool.shutdown_all().await;
}

#[tokio::test]
async fn legacy_sse_auto_fallback_and_direct_preference_work_end_to_end() {
    use futures::stream;
    use tokio::sync::mpsc;

    let sse_post_probes = Arc::new(AtomicUsize::new(0));
    let seen_custom_header = Arc::new(AtomicBool::new(false));
    let (tx_slot, _rx_unused) = mpsc::unbounded_channel::<String>();
    let active_tx: Arc<std::sync::Mutex<Option<mpsc::UnboundedSender<String>>>> =
        Arc::new(std::sync::Mutex::new(Some(tx_slot)));

    let probes_for_sse = sse_post_probes.clone();
    let tx_for_sse = active_tx.clone();
    let header_for_sse = seen_custom_header.clone();
    let tx_for_msg = active_tx.clone();
    let header_for_msg = seen_custom_header.clone();

    let app = axum::Router::new()
        .route(
            "/sse",
            axum::routing::get(move |req: Request<Body>| {
                let tx_for_sse = tx_for_sse.clone();
                let header_for_sse = header_for_sse.clone();
                async move {
                    if req.headers().get("x-tenant").and_then(|v| v.to_str().ok()) == Some("acme") {
                        header_for_sse.store(true, Ordering::SeqCst);
                    }
                    let (tx, rx) = mpsc::unbounded_channel::<String>();
                    tx.send("event: endpoint\ndata: /messages?sessionId=legacy-1\n\n".into())
                        .unwrap();
                    *tx_for_sse.lock().unwrap() = Some(tx);
                    let stream = stream::unfold(rx, |mut rx| async move {
                        rx.recv().await.map(|chunk| {
                            (Ok::<_, std::convert::Infallible>(axum::body::Bytes::from(chunk)), rx)
                        })
                    });
                    Response::builder()
                        .status(StatusCode::OK)
                        .header("content-type", "text/event-stream")
                        .body(Body::from_stream(stream))
                        .unwrap()
                }
            })
            .post(move || {
                let probes = probes_for_sse.clone();
                async move {
                    probes.fetch_add(1, Ordering::SeqCst);
                    StatusCode::METHOD_NOT_ALLOWED
                }
            }),
        )
        .route(
            "/messages",
            axum::routing::post(move |req: Request<Body>| {
                let tx_for_msg = tx_for_msg.clone();
                let header_for_msg = header_for_msg.clone();
                async move {
                    if req.headers().get("x-tenant").and_then(|v| v.to_str().ok()) == Some("acme") {
                        header_for_msg.store(true, Ordering::SeqCst);
                    }
                    let bytes = axum::body::to_bytes(req.into_body(), 1024 * 1024)
                        .await
                        .unwrap();
                    let msg: Value = serde_json::from_slice(&bytes).unwrap();
                    let Some(id) = msg.get("id").cloned() else {
                        return StatusCode::ACCEPTED;
                    };
                    let reply = match msg.get("method").and_then(Value::as_str) {
                        Some("initialize") => json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "protocolVersion": "2024-11-05",
                                "capabilities": { "tools": {} },
                                "serverInfo": { "name": "legacy-sse-fixture", "version": "0.1.0" }
                            }
                        }),
                        Some("tools/list") => json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "tools": [{
                                    "name": "ping",
                                    "description": "Legacy SSE ping tool",
                                    "inputSchema": { "type": "object", "properties": { "msg": { "type": "string" } } }
                                }]
                            }
                        }),
                        Some("tools/call") => {
                            let arg = msg["params"]["arguments"]["msg"]
                                .as_str()
                                .unwrap_or("empty");
                            json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "content": [{ "type": "text", "text": format!("legacy-pong:{arg}") }],
                                    "isError": false
                                }
                            })
                        }
                        _ => json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                    };
                    let frame = format!("event: message\ndata: {reply}\n\n");
                    if let Some(tx) = tx_for_msg.lock().unwrap().as_ref() {
                        let _ = tx.send(frame);
                    }
                    StatusCode::ACCEPTED
                }
            }),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let url = format!("http://{addr}/sse");

    // 1. Auto-fallback from Streamable HTTP (POST -> 405) to Legacy HTTP+SSE.
    let mut auto_cfg = config(url.clone(), false);
    auto_cfg
        .http_headers
        .insert("X-Tenant".into(), "acme".into());
    let summary = inspect_cli_server(&auto_cfg, &CancellationToken::new())
        .await
        .expect("auto-fallback inspect succeeds");
    assert_eq!(summary.transport_used, "legacy_sse");
    assert_eq!(summary.tools.len(), 1);
    assert_eq!(summary.tools[0].remote_name, "ping");
    assert!(sse_post_probes.load(Ordering::SeqCst) >= 1);
    assert!(seen_custom_header.load(Ordering::SeqCst));

    let tools = connect_tools(&[auto_cfg], 4096).await.unwrap();
    let temp = tempfile::tempdir().unwrap();
    let out = tools[0]
        .execute(
            &context(&temp),
            json!({"msg": "hello-legacy"}),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(out.success);
    assert!(
        out.content.contains("legacy-pong:hello-legacy"),
        "{}",
        out.content
    );
    tools[0].shutdown().await;

    // 2. Direct `legacy_sse: true` skips Streamable HTTP POST probe altogether.
    let probes_before_direct = sse_post_probes.load(Ordering::SeqCst);
    let mut direct_cfg = config(url, false);
    direct_cfg.remote.as_mut().unwrap().legacy_sse = true;
    let direct_summary = inspect_cli_server(&direct_cfg, &CancellationToken::new())
        .await
        .expect("direct legacy SSE succeeds");
    assert_eq!(direct_summary.transport_used, "legacy_sse");
    assert_eq!(
        sse_post_probes.load(Ordering::SeqCst),
        probes_before_direct,
        "direct legacy_sse must skip Streamable HTTP POST probe"
    );

    // 3. The event stream stays open when the turn that opened it ends.
    assert_connection_outlives_its_turn(direct_cfg, json!({"msg": "later"})).await;

    handle.abort();
}

#[tokio::test]
async fn legacy_sse_rejects_cross_origin_endpoint_uri() {
    use futures::stream;

    let app = axum::Router::new().route(
        "/sse",
        axum::routing::get(|| async {
            let s = stream::once(async {
                Ok::<_, std::convert::Infallible>(axum::body::Bytes::from(
                    "event: endpoint\ndata: https://evil.example.com/hijack\n\n",
                ))
            });
            Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "text/event-stream")
                .body(Body::from_stream(s))
                .unwrap()
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let mut cfg = config(format!("http://{addr}/sse"), false);
    cfg.remote.as_mut().unwrap().legacy_sse = true;
    let err = connect_tools(&[cfg], 4096)
        .await
        .err()
        .expect("cross-origin SSE endpoint must fail closed")
        .to_string();
    assert!(
        err.to_lowercase().contains("same-origin")
            || err.to_lowercase().contains("origin")
            || err.to_lowercase().contains("sse"),
        "{err}"
    );
    handle.abort();
}

#[tokio::test]
async fn custom_static_and_secret_headers_forward_and_redact_and_shutdown_sends_delete() {
    let saw_static = Arc::new(AtomicBool::new(false));
    let saw_secret = Arc::new(AtomicBool::new(false));
    let saw_delete = Arc::new(AtomicBool::new(false));

    let static_flag = saw_static.clone();
    let secret_flag = saw_secret.clone();
    let delete_flag = saw_delete.clone();

    let service = StreamableHttpService::new(
        move || {
            Ok(HttpTools {
                modern: false,
                calls: Arc::new(AtomicUsize::new(0)),
                slow: false,
                schema_drifted: Arc::new(AtomicBool::new(false)),
            })
        },
        Arc::new(LocalSessionManager::default()),
        StreamableHttpServerConfig::default(),
    );

    let app = axum::Router::new()
        .nest_service("/mcp", service)
        .layer(axum::middleware::from_fn(
            move |req: Request<Body>, next: Next| {
                let static_flag = static_flag.clone();
                let secret_flag = secret_flag.clone();
                let delete_flag = delete_flag.clone();
                async move {
                    if req.headers().get("x-static").and_then(|v| v.to_str().ok()) == Some("alpha")
                    {
                        static_flag.store(true, Ordering::SeqCst);
                    }
                    if req
                        .headers()
                        .get("x-secret-key")
                        .and_then(|v| v.to_str().ok())
                        == Some("top-secret-header-value-777")
                    {
                        secret_flag.store(true, Ordering::SeqCst);
                    }
                    if req.method() == axum::http::Method::DELETE
                        && req.headers().contains_key("mcp-session-id")
                    {
                        delete_flag.store(true, Ordering::SeqCst);
                    }
                    next.run(req).await
                }
            },
        ));

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let mut cfg = config(format!("http://{addr}/mcp"), false);
    cfg.http_headers.insert("X-Static".into(), "alpha".into());
    cfg.secret_headers
        .insert("X-Secret-Key".into(), "top-secret-header-value-777".into());
    assert!(
        !format!("{cfg:?}").contains("top-secret-header-value-777"),
        "Debug formatting must never expose secret_headers"
    );

    let tools = connect_tools(&[cfg], 4096).await.unwrap();
    let temp = tempfile::tempdir().unwrap();
    let res = tools[0]
        .execute(
            &context(&temp),
            json!({"value": "echo top-secret-header-value-777"}),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(res.success);
    assert!(
        saw_static.load(Ordering::SeqCst),
        "static header must be forwarded"
    );
    assert!(
        saw_secret.load(Ordering::SeqCst),
        "secret header must be forwarded"
    );
    assert!(
        !res.content.contains("top-secret-header-value-777"),
        "secret header value must be redacted from tool output: {}",
        res.content
    );
    assert!(res.content.contains("[REDACTED]"), "{}", res.content);

    tools[0].shutdown().await;
    assert!(
        saw_delete.load(Ordering::SeqCst),
        "graceful shutdown must send HTTP DELETE with Mcp-Session-Id"
    );
    handle.abort();
}
