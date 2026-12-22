pub(crate) mod handler;
pub(crate) mod http;
pub(crate) mod pool;
pub(crate) mod resources;
pub(crate) mod search;
mod sse;

pub(crate) use http::validate_custom_headers;
pub(crate) use pool::LazyMcpTool;
pub use pool::{McpConnectionPool, ServerTestSummary};
pub(crate) use search::{
    DeferredMcpEntry, SEARCH_MCP_TOOLS_NAME, SearchMcpTools, extract_param_names,
};

use std::{
    collections::{BTreeMap, HashSet, VecDeque},
    process::Stdio,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

#[cfg(any(windows, test))]
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use axiom_acp_extension::{DesktopMcpPrompt, McpAuthentication};
use rmcp::{
    RoleClient, ServiceExt as _,
    model::{
        CallToolRequestParams, ContentBlock, JsonObject, ResourceContents, Tool as RemoteTool,
    },
    service::{
        ClientInitializeError, Peer, RunningService, ServiceError, serve_client_with_lifecycle,
    },
    transport::TokioChildProcess,
};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use tokio::io::AsyncReadExt as _;
use tokio::sync::{Mutex, RwLock};
use tokio_util::sync::CancellationToken;

use crate::{
    AxiomError, Result,
    audit::redact_text,
    config::McpServerConfig,
    desktop_mcp::CatalogToolEntry,
    policy::{Effect, ToolAccess},
    tools::{Tool, ToolContext, ToolResult},
};

pub(crate) const MAX_MCP_TOOLS_PER_SERVER: usize = 2_048;
const MAX_STDERR_RING_BYTES: usize = 8 * 1024;
const MAX_DIAGNOSTICS_BYTES: usize = 2 * 1024;

type McpService = RunningService<RoleClient, handler::AxiomMcpClientHandler>;
type OAuthManager = tokio::sync::Mutex<rmcp::transport::auth::AuthorizationManager>;
type OAuthManagerSlot = Arc<tokio::sync::Mutex<std::sync::Weak<OAuthManager>>>;
type OAuthManagers = std::sync::Mutex<BTreeMap<String, OAuthManagerSlot>>;
static OAUTH_MANAGERS: std::sync::OnceLock<OAuthManagers> = std::sync::OnceLock::new();

/// Fixed-capacity UTF-8-safe rolling stderr buffer for local stdio MCP servers.
#[derive(Default)]
pub(crate) struct StderrRingBuffer {
    bytes: std::sync::Mutex<VecDeque<u8>>,
}

impl StderrRingBuffer {
    fn push_bytes(&self, chunk: &[u8]) {
        let mut guard = self
            .bytes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for &b in chunk {
            if guard.len() >= MAX_STDERR_RING_BYTES {
                guard.pop_front();
            }
            guard.push_back(b);
        }
    }

    pub(crate) fn redacted_snapshot(&self, secrets: &BTreeMap<String, String>) -> Option<String> {
        let raw: Vec<u8> = {
            let guard = self
                .bytes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard.is_empty() {
                return None;
            }
            guard.iter().copied().collect()
        };
        let lossy = String::from_utf8_lossy(&raw);
        let redacted = redact_environment_text(&lossy, secrets);
        let cleaned = clean_and_truncate(redacted.trim(), MAX_DIAGNOSTICS_BYTES);
        (!cleaned.is_empty()).then_some(cleaned)
    }
}

fn spawn_stderr_collector(
    mut stderr: tokio::process::ChildStderr,
) -> (Arc<StderrRingBuffer>, tokio::task::JoinHandle<()>) {
    let buffer = Arc::new(StderrRingBuffer::default());
    let writer = Arc::clone(&buffer);
    let task = tokio::spawn(async move {
        let mut chunk = [0u8; 2048];
        while let Ok(count) = stderr.read(&mut chunk).await {
            if count == 0 {
                break;
            }
            writer.push_bytes(&chunk[..count]);
        }
    });
    (buffer, task)
}

#[derive(Clone)]
struct SharedOAuthStore(Arc<dyn rmcp::transport::auth::CredentialStore>);

#[async_trait]
impl rmcp::transport::auth::CredentialStore for SharedOAuthStore {
    async fn load(
        &self,
    ) -> std::result::Result<
        Option<rmcp::transport::auth::StoredCredentials>,
        rmcp::transport::auth::AuthError,
    > {
        self.0.load().await
    }
    async fn save(
        &self,
        mut value: rmcp::transport::auth::StoredCredentials,
    ) -> std::result::Result<(), rmcp::transport::auth::AuthError> {
        // RFC 6749: an omitted scope on refresh preserves the existing grant.
        // rmcp's restored manager may have no in-memory scope set yet.
        if let Some(token) = &value.token_response {
            let token = serde_json::to_value(token).map_err(|_| {
                rmcp::transport::auth::AuthError::InternalError(
                    "could not inspect refreshed MCP credentials".into(),
                )
            })?;
            if token.get("scope").is_none_or(Value::is_null)
                && let Some(previous) = self.0.load().await?
                && previous.client_id == value.client_id
                && previous.issuer == value.issuer
            {
                value.granted_scopes = previous.granted_scopes;
            }
        }
        self.0.save(value).await
    }
    async fn clear(&self) -> std::result::Result<(), rmcp::transport::auth::AuthError> {
        self.0.clear().await
    }
}

fn oauth_manager_slot(identity: &str) -> OAuthManagerSlot {
    let mut managers = OAUTH_MANAGERS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    managers.retain(|_, slot| slot.try_lock().map_or(true, |weak| weak.strong_count() > 0));
    managers
        .entry(identity.to_owned())
        .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(std::sync::Weak::new())))
        .clone()
}

async fn init_oauth_manager(
    server_name: &str,
    remote: &axiom_acp_extension::McpRemoteConnection,
    credentials: &Arc<dyn rmcp::transport::auth::CredentialStore>,
) -> Result<OAuthManager> {
    let (mut manager, _) = crate::desktop_mcp::remote::auth_manager_with_challenge(remote).await?;
    manager.set_credential_store(SharedOAuthStore(credentials.clone()));
    match manager.initialize_from_store().await {
        Ok(true) => Ok(tokio::sync::Mutex::new(manager)),
        Ok(false) => Err(bounded_mcp_error(
            server_name,
            "MCP sign-in expired or changed; reconnect in Settings",
        )),
        Err(error) => Err(classify_auth_error(server_name, &error)),
    }
}

async fn shared_oauth_manager(
    config: &McpServerConfig,
    remote: &axiom_acp_extension::McpRemoteConnection,
) -> Result<Arc<OAuthManager>> {
    let credentials = config
        .oauth_credentials
        .as_ref()
        .ok_or_else(|| bounded_mcp_error(&config.name, "sign in to this service in Settings"))?;
    let Some(identity) = &config.oauth_identity else {
        return Ok(Arc::new(
            init_oauth_manager(&config.name, remote, credentials).await?,
        ));
    };
    let slot = oauth_manager_slot(identity);
    let mut guard = slot.lock().await;
    if let Some(shared) = guard.upgrade() {
        return Ok(shared);
    }
    let shared = Arc::new(init_oauth_manager(&config.name, remote, credentials).await?);
    *guard = Arc::downgrade(&shared);
    Ok(shared)
}

fn should_fallback_to_legacy_sse(error: &ClientInitializeError) -> bool {
    use rmcp::transport::streamable_http_client::{
        AuthRequiredError, InsufficientScopeError, StreamableHttpError,
    };
    match error {
        ClientInitializeError::LegacyFallbackFailed { discover, fallback } => {
            !discover.is_authorization_required() && should_fallback_to_legacy_sse(fallback)
        }
        ClientInitializeError::TransportError { error, .. } => {
            let root: &(dyn std::error::Error + 'static) = error.error.as_ref();
            if find_error_source::<AuthRequiredError>(root).is_some()
                || find_error_source::<InsufficientScopeError>(root).is_some()
                || find_error_source::<rmcp::transport::auth::AuthError>(root).is_some()
            {
                return false;
            }
            if let Some(http_err) = find_error_source::<StreamableHttpError<reqwest::Error>>(root) {
                return match http_err {
                    StreamableHttpError::UnexpectedContentType(_)
                    | StreamableHttpError::SessionExpired
                    | StreamableHttpError::ServerDoesNotSupportSse => true,
                    StreamableHttpError::UnexpectedServerResponse(detail) => {
                        let text = detail.as_ref();
                        !text.contains("redirect")
                            && !text.contains("403")
                            && (text.contains("400")
                                || text.contains("404")
                                || text.contains("405")
                                || text.contains("406")
                                || text.contains("415"))
                    }
                    _ => false,
                };
            }
            false
        }
        _ => false,
    }
}

async fn connect_legacy_sse(
    config: &McpServerConfig,
    remote: &axiom_acp_extension::McpRemoteConnection,
    handler: handler::AxiomMcpClientHandler,
    custom_headers: std::collections::HashMap<
        reqwest::header::HeaderName,
        reqwest::header::HeaderValue,
    >,
    startup_timeout: Duration,
    cancellation: &CancellationToken,
) -> Result<ConnectedMcp> {
    let base_url = crate::desktop_mcp::remote::validate_endpoint(&remote.url)?;
    let http = http::BoundedHttpClient(crate::desktop_mcp::remote::http_client()?);
    let auth = match remote.auth {
        McpAuthentication::None => sse::LegacySseAuth::None,
        McpAuthentication::Bearer => {
            let token = config
                .env
                .get(crate::desktop_mcp::remote::BEARER_KEY)
                .ok_or_else(|| bounded_mcp_error(&config.name, "MCP API token is missing"))?;
            sse::LegacySseAuth::Bearer(token.clone())
        }
        McpAuthentication::Oauth => {
            let manager = shared_oauth_manager(config, remote).await?;
            sse::LegacySseAuth::OAuth(http::SafeOAuthHttpClient::new(
                http.clone(),
                manager,
                config.oauth_identity.clone(),
            ))
        }
    };
    let transport = sse::LegacySseTransport::connect(
        &base_url,
        http,
        auth,
        custom_headers,
        startup_timeout,
        cancellation,
    )
    .await
    .map_err(|error| classify_streamable_http_error(&config.name, remote.auth, &error))?;
    let stale_flags = handler.stale_flags();
    let service = handler.serve(transport).await.map_err(|error| {
        let mapped = classify_initialize_error(&config.name, remote.auth, &error);
        redact_axiom_error(mapped, config)
    })?;
    Ok(ConnectedMcp {
        service,
        process_group: None,
        stale_flags,
        transport_used: "legacy_sse",
        stderr: None,
        stderr_task: None,
    })
}

fn redact_axiom_error(mapped: AxiomError, config: &McpServerConfig) -> AxiomError {
    let mut secrets = config.env.clone();
    for (k, v) in &config.secret_headers {
        secrets.insert(format!("sh_{k}"), v.clone());
    }
    match mapped {
        AxiomError::Protocol(msg) => AxiomError::Protocol(redact_environment_text(&msg, &secrets)),
        AxiomError::Config(msg) => AxiomError::Config(redact_environment_text(&msg, &secrets)),
        AxiomError::Tool(msg) => AxiomError::Tool(redact_environment_text(&msg, &secrets)),
        other => other,
    }
}

async fn connect_remote(
    config: &McpServerConfig,
    handler: handler::AxiomMcpClientHandler,
    startup_timeout: Duration,
    cancellation: &CancellationToken,
) -> Result<ConnectedMcp> {
    use rmcp::{
        ClientLifecycleMode,
        model::ProtocolVersion,
        transport::{
            StreamableHttpClientTransport,
            streamable_http_client::StreamableHttpClientTransportConfig,
        },
    };
    let remote = config.remote.as_ref().expect("remote connection");
    crate::desktop_mcp::remote::validate_connection(remote)?;
    let custom_headers =
        http::build_custom_header_map(&config.merged_public_headers(), &config.secret_headers)?;

    if remote.legacy_sse {
        return connect_legacy_sse(
            config,
            remote,
            handler,
            custom_headers,
            startup_timeout,
            cancellation,
        )
        .await;
    }

    let mut transport_config = StreamableHttpClientTransportConfig::with_uri(remote.url.clone())
        .max_sse_event_size(1024 * 1024)
        .reinit_on_expired_session(false);
    transport_config.custom_headers = custom_headers.clone();
    let lifecycle = ClientLifecycleMode::Auto {
        preferred_versions: vec![ProtocolVersion::V_2026_07_28, ProtocolVersion::V_2025_11_25],
        legacy_version: Some(ProtocolVersion::V_2025_11_25),
    };
    let http = http::BoundedHttpClient(crate::desktop_mcp::remote::http_client()?);
    let stale_flags = handler.stale_flags();
    let fallback_handler = handler.clone();
    let attempt = if remote.auth == McpAuthentication::Oauth {
        let manager = shared_oauth_manager(config, remote).await?;
        let client = http::SafeOAuthHttpClient::new(http, manager, config.oauth_identity.clone());
        let transport = StreamableHttpClientTransport::with_client(client, transport_config);
        serve_client_with_lifecycle(handler, transport, lifecycle).await
    } else {
        if remote.auth == McpAuthentication::Bearer {
            let token = config
                .env
                .get(crate::desktop_mcp::remote::BEARER_KEY)
                .ok_or_else(|| bounded_mcp_error(&config.name, "MCP API token is missing"))?;
            transport_config = transport_config.auth_header(token);
        }
        let transport = StreamableHttpClientTransport::with_client(http, transport_config);
        serve_client_with_lifecycle(handler, transport, lifecycle).await
    };

    match attempt {
        Ok(service) => Ok(ConnectedMcp {
            service,
            process_group: None,
            stale_flags,
            transport_used: "streamable_http",
            stderr: None,
            stderr_task: None,
        }),
        Err(error) if should_fallback_to_legacy_sse(&error) => {
            tracing::debug!(
                server = %config.name,
                "Streamable HTTP handshake rejected; attempting legacy HTTP+SSE fallback"
            );
            match connect_legacy_sse(
                config,
                remote,
                fallback_handler,
                custom_headers,
                startup_timeout,
                cancellation,
            )
            .await
            {
                Ok(connected) => Ok(connected),
                Err(_) => Err(redact_axiom_error(
                    classify_initialize_error(&config.name, remote.auth, &error),
                    config,
                )),
            }
        }
        Err(error) => Err(redact_axiom_error(
            classify_initialize_error(&config.name, remote.auth, &error),
            config,
        )),
    }
}

fn classify_auth_error(server_name: &str, error: &rmcp::transport::auth::AuthError) -> AxiomError {
    use rmcp::transport::auth::AuthError;
    match error {
        AuthError::AuthorizationRequired | AuthError::TokenRefreshRejected(_) => bounded_mcp_error(
            server_name,
            "MCP sign-in expired or was revoked; reconnect in Settings",
        ),
        AuthError::InsufficientScope { required_scope, .. } => {
            if required_scope.is_empty() {
                bounded_mcp_error(
                    server_name,
                    "rejected access due to insufficient permissions (HTTP 403); reconnect in Settings",
                )
            } else {
                bounded_mcp_error(
                    server_name,
                    format!(
                        "rejected access due to insufficient permissions (HTTP 403, scope `{}`); reconnect in Settings",
                        clean_and_truncate(required_scope, 128)
                    ),
                )
            }
        }
        AuthError::TokenRefreshFailed(_) => bounded_mcp_error(
            server_name,
            "could not refresh MCP sign-in with the authorization server; check availability and retry",
        ),
        AuthError::CredentialStoreError(_) => AxiomError::Storage(
            "MCP system credentials are unavailable or locked; unlock them or reconnect in Settings"
                .into(),
        ),
        AuthError::AuthorizationServerMismatch { .. }
        | AuthError::AuthorizationServerMissingIssuer { .. } => bounded_mcp_error(
            server_name,
            "MCP sign-in expired or changed; reconnect in Settings",
        ),
        AuthError::DiscoveryRequestFailed { .. } | AuthError::HttpError(_) => bounded_mcp_error(
            server_name,
            "could not reach the MCP authorization server; check availability and retry",
        ),
        AuthError::ProtectedResourceMetadataInvalid { .. }
        | AuthError::AuthorizationServersUnavailable { .. }
        | AuthError::MetadataError(_)
        | AuthError::NoAuthorizationSupport => bounded_mcp_error(
            server_name,
            "could not validate the MCP service's OAuth metadata",
        ),
        _ => bounded_mcp_error(
            server_name,
            "MCP sign-in could not be validated; reconnect in Settings",
        ),
    }
}

fn auth_required_message(auth: McpAuthentication) -> &'static str {
    match auth {
        McpAuthentication::None => {
            "requires authentication (HTTP 401); choose API token or browser sign-in in Settings"
        }
        McpAuthentication::Bearer => {
            "rejected the API token (HTTP 401); update the API token in Settings"
        }
        McpAuthentication::Oauth => "rejected the OAuth sign-in (HTTP 401); reconnect in Settings",
    }
}

fn insufficient_scope_message(auth: McpAuthentication, scope: Option<&str>) -> String {
    match auth {
        McpAuthentication::Oauth => match scope.filter(|s| !s.is_empty()) {
            Some(scope) => format!(
                "rejected access due to insufficient permissions (HTTP 403, scope `{}`); reconnect in Settings",
                clean_and_truncate(scope, 128)
            ),
            None => {
                "rejected access due to insufficient permissions (HTTP 403); reconnect in Settings"
                    .into()
            }
        },
        McpAuthentication::Bearer => {
            "denied access (HTTP 403); check that the API token has the required permissions".into()
        }
        McpAuthentication::None => {
            "requires authorization (HTTP 403); configure authentication in Settings".into()
        }
    }
}

fn classify_reqwest_error(server_name: &str, error: &reqwest::Error) -> AxiomError {
    if error.is_timeout() {
        bounded_mcp_error(
            server_name,
            "request to the remote service timed out; check service availability",
        )
    } else if error.is_connect() {
        bounded_mcp_error(
            server_name,
            "could not connect to the remote service; check its URL and network availability",
        )
    } else if error.is_redirect() {
        bounded_mcp_error(
            server_name,
            "redirect responses are not followed for remote MCP services",
        )
    } else {
        bounded_mcp_error(
            server_name,
            "could not communicate with the remote service; check its URL and TLS configuration",
        )
    }
}

fn classify_streamable_http_error(
    server_name: &str,
    auth: McpAuthentication,
    error: &rmcp::transport::streamable_http_client::StreamableHttpError<reqwest::Error>,
) -> AxiomError {
    use rmcp::transport::streamable_http_client::StreamableHttpError;
    match error {
        StreamableHttpError::AuthRequired(_) => {
            bounded_mcp_error(server_name, auth_required_message(auth))
        }
        StreamableHttpError::InsufficientScope(scope) => bounded_mcp_error(
            server_name,
            insufficient_scope_message(auth, scope.required_scope.as_deref()),
        ),
        StreamableHttpError::Auth(auth_error) => classify_auth_error(server_name, auth_error),
        StreamableHttpError::SessionExpired => bounded_mcp_error(
            server_name,
            "remote MCP session expired (HTTP 404); reconnect to start a new session",
        ),
        StreamableHttpError::HttpStatus(status) => {
            if status.status == 429 {
                bounded_mcp_error(
                    server_name,
                    "remote service returned HTTP 429 (rate limited); retry shortly",
                )
            } else {
                bounded_mcp_error(
                    server_name,
                    format!(
                        "remote service returned HTTP {}; check service availability",
                        status.status
                    ),
                )
            }
        }
        StreamableHttpError::ResponseBodyTooLarge { max_size } => bounded_mcp_error(
            server_name,
            format!("remote MCP response exceeded the {max_size}-byte limit"),
        ),
        StreamableHttpError::UnexpectedContentType(_) => bounded_mcp_error(
            server_name,
            "unexpected HTTP response content type; verify that this URL is a Streamable HTTP MCP endpoint",
        ),
        StreamableHttpError::ServerDoesNotSupportSse => bounded_mcp_error(
            server_name,
            "remote service does not support SSE streams on this endpoint",
        ),
        StreamableHttpError::UnexpectedServerResponse(detail) => {
            let detail = detail.as_ref();
            if detail.contains("redirect") {
                bounded_mcp_error(
                    server_name,
                    "redirect responses are not followed for remote MCP services; configure the final endpoint URL",
                )
            } else if detail.contains("403") {
                bounded_mcp_error(server_name, insufficient_scope_message(auth, None))
            } else if detail.contains("legacy SSE") || detail.contains("same origin") {
                bounded_mcp_error(server_name, clean_and_truncate(detail, 256))
            } else if detail.contains("HTTP ") {
                bounded_mcp_error(
                    server_name,
                    format!(
                        "remote service rejected the request ({}); verify the endpoint URL and protocol",
                        clean_and_truncate(detail, 128)
                    ),
                )
            } else {
                bounded_mcp_error(
                    server_name,
                    "unexpected response from the remote MCP service; verify that the URL is a Streamable HTTP endpoint",
                )
            }
        }
        StreamableHttpError::Deserialize(_) => bounded_mcp_error(
            server_name,
            "remote service returned malformed JSON-RPC data",
        ),
        StreamableHttpError::Sse(_) => bounded_mcp_error(
            server_name,
            "remote service sent an invalid or oversized SSE event",
        ),
        StreamableHttpError::Client(reqwest_error) => {
            classify_reqwest_error(server_name, reqwest_error)
        }
        StreamableHttpError::Io(io_error) => bounded_mcp_error(server_name, io_error),
        StreamableHttpError::MissingSessionIdInResponse => bounded_mcp_error(
            server_name,
            "remote service did not return a required MCP session ID",
        ),
        StreamableHttpError::TransportChannelClosed => bounded_mcp_error(
            server_name,
            "remote MCP connection closed before a response arrived",
        ),
        StreamableHttpError::ReinitializationFailed(err) => bounded_mcp_error(
            server_name,
            format!(
                "remote session re-initialization failed: {}",
                clean_and_truncate(&err.message, 256)
            ),
        ),
        StreamableHttpError::SessionRecoveryTimeout => {
            bounded_mcp_error(server_name, "remote session recovery timed out")
        }
        StreamableHttpError::ControlRequestTimeout => {
            bounded_mcp_error(server_name, "remote cancellation request timed out")
        }
        _ => bounded_mcp_error(server_name, error),
    }
}

fn find_error_source<'a, T: std::error::Error + 'static>(
    root: &'a (dyn std::error::Error + 'static),
) -> Option<&'a T> {
    let mut current: Option<&(dyn std::error::Error + 'static)> = Some(root);
    while let Some(err) = current {
        if let Some(typed) = err.downcast_ref::<T>() {
            return Some(typed);
        }
        current = err.source();
    }
    None
}

fn classify_dynamic_transport_error(
    server_name: &str,
    auth: McpAuthentication,
    error: &rmcp::transport::DynamicTransportError,
) -> AxiomError {
    use rmcp::transport::auth::AuthError;
    use rmcp::transport::streamable_http_client::{
        AuthRequiredError, HttpStatusError, InsufficientScopeError, StreamableHttpError,
    };
    let root: &(dyn std::error::Error + 'static) = error.error.as_ref();
    if let Some(http_err) = find_error_source::<StreamableHttpError<reqwest::Error>>(root) {
        return classify_streamable_http_error(server_name, auth, http_err);
    }
    if find_error_source::<AuthRequiredError>(root).is_some() {
        return bounded_mcp_error(server_name, auth_required_message(auth));
    }
    if let Some(scope) = find_error_source::<InsufficientScopeError>(root) {
        return bounded_mcp_error(
            server_name,
            insufficient_scope_message(auth, scope.required_scope.as_deref()),
        );
    }
    if let Some(auth_err) = find_error_source::<AuthError>(root) {
        return classify_auth_error(server_name, auth_err);
    }
    if let Some(status) = find_error_source::<HttpStatusError>(root) {
        return bounded_mcp_error(
            server_name,
            if status.status == 429 {
                "remote service returned HTTP 429 (rate limited); retry shortly".to_owned()
            } else {
                format!(
                    "remote service returned HTTP {}; check service availability",
                    status.status
                )
            },
        );
    }
    if let Some(reqwest_err) = find_error_source::<reqwest::Error>(root) {
        return classify_reqwest_error(server_name, reqwest_err);
    }
    bounded_mcp_error(
        server_name,
        "cannot initialize the remote service; check its URL and availability",
    )
}

fn classify_initialize_error(
    server_name: &str,
    auth: McpAuthentication,
    error: &ClientInitializeError,
) -> AxiomError {
    match error {
        ClientInitializeError::Cancelled => AxiomError::Cancelled,
        ClientInitializeError::TransportError { error, .. } => {
            classify_dynamic_transport_error(server_name, auth, error)
        }
        ClientInitializeError::LegacyFallbackFailed { discover, fallback } => {
            if discover.is_authorization_required() {
                classify_initialize_error(server_name, auth, discover)
            } else {
                classify_initialize_error(server_name, auth, fallback)
            }
        }
        ClientInitializeError::NoCompatibleProtocolVersion { .. } => bounded_mcp_error(
            server_name,
            "remote service did not advertise a compatible MCP protocol version",
        ),
        ClientInitializeError::JsonRpcError(data) => bounded_mcp_error(
            server_name,
            format!(
                "remote service rejected MCP initialization: {}",
                clean_and_truncate(&data.message, 256)
            ),
        ),
        ClientInitializeError::ConnectionClosed(_) => bounded_mcp_error(
            server_name,
            "remote connection closed before MCP initialization completed",
        ),
        _ => bounded_mcp_error(
            server_name,
            "cannot initialize the remote service; check its URL and sign-in in Settings",
        ),
    }
}

enum CallFailure {
    Cancelled,
    Timeout(AxiomError),
    SessionExpired,
    TransportClosed(AxiomError),
    Other(AxiomError),
}

impl CallFailure {
    fn into_axiom_error(self) -> AxiomError {
        match self {
            Self::Cancelled => AxiomError::Cancelled,
            Self::Timeout(err) | Self::TransportClosed(err) | Self::Other(err) => err,
            Self::SessionExpired => {
                AxiomError::Protocol("remote MCP session expired (HTTP 404)".into())
            }
        }
    }
}

fn classify_service_error(
    server_name: &str,
    remote_auth: Option<McpAuthentication>,
    error: &ServiceError,
) -> CallFailure {
    use rmcp::transport::streamable_http_client::StreamableHttpError;
    match error {
        ServiceError::Cancelled { .. } => CallFailure::Cancelled,
        ServiceError::Timeout { timeout } => {
            CallFailure::Timeout(tool_timeout_error(server_name, *timeout))
        }
        ServiceError::TransportClosed => {
            CallFailure::TransportClosed(bounded_mcp_error(server_name, "tool connection closed"))
        }
        ServiceError::TransportSend(dynamic) => {
            if let Some(http_err) =
                find_error_source::<StreamableHttpError<reqwest::Error>>(dynamic.error.as_ref())
            {
                if matches!(http_err, StreamableHttpError::SessionExpired) {
                    return CallFailure::SessionExpired;
                }
                if matches!(http_err, StreamableHttpError::TransportChannelClosed) {
                    return CallFailure::TransportClosed(classify_streamable_http_error(
                        server_name,
                        remote_auth.unwrap_or(McpAuthentication::None),
                        http_err,
                    ));
                }
                if let Some(auth) = remote_auth {
                    return CallFailure::Other(classify_streamable_http_error(
                        server_name,
                        auth,
                        http_err,
                    ));
                }
            }
            if let Some(auth) = remote_auth {
                CallFailure::Other(classify_dynamic_transport_error(server_name, auth, dynamic))
            } else {
                CallFailure::Other(bounded_mcp_error(server_name, error))
            }
        }
        ServiceError::McpError(data) => CallFailure::Other(bounded_mcp_error(
            server_name,
            clean_and_truncate(&data.message, 512),
        )),
        ServiceError::UnexpectedResponse => {
            CallFailure::Other(bounded_mcp_error(server_name, "unsupported tool response"))
        }
        _ => CallFailure::Other(bounded_mcp_error(server_name, error)),
    }
}

fn is_auth_failure_text(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("(http 401)")
        || lower.contains("(http 403")
        || lower.contains("insufficient permissions")
        || lower.contains("sign in to this service")
        || lower.contains("sign in to this mcp service")
        || lower.contains("sign-in expired")
        || lower.contains("api token is missing")
        || lower.contains("save an api token")
}

pub(crate) fn classify_desktop_test_error(
    config: &McpServerConfig,
    error: &AxiomError,
) -> (&'static str, String) {
    let redacted = redact_text(&redact_environment_text(&error.to_string(), &config.env));
    let status = if is_auth_failure_text(&redacted) {
        "needs_auth"
    } else {
        "error"
    };
    let detail = match error {
        AxiomError::Storage(_) => {
            "System credential store is unavailable or locked. Unlock it or reconnect in Settings."
                .to_owned()
        }
        AxiomError::Config(msg) => clean_and_truncate(
            &redact_environment_text(msg, &config.env),
            MAX_DESCRIPTION_BYTES,
        ),
        AxiomError::Protocol(_) | AxiomError::Tool(_) => clean_and_truncate(&redacted, 512),
        _ => "Could not initialize this remote service. Check its URL, availability and sign-in."
            .to_owned(),
    };
    (status, detail)
}

pub(crate) fn describe_turn_connect_error(
    servers: &[McpServerConfig],
    error: &AxiomError,
    timed_out: bool,
) -> String {
    let any_remote = servers.iter().any(|server| server.remote.is_some());
    let any_local = servers.iter().any(|server| server.remote.is_none());
    if timed_out {
        return match (any_remote, any_local) {
            (true, false) => "Remote MCP server initialization timed out. Check service availability and sign-in in Settings.".into(),
            (true, true) => "MCP server initialization timed out. Test the connections in Settings.".into(),
            (false, _) => "Local MCP server initialization timed out. Test the connections in Settings.".into(),
        };
    }
    if any_remote {
        let mut message = error.to_string();
        for server in servers {
            message = redact_environment_text(&message, &server.env);
        }
        message = redact_text(&message);
        if matches!(
            error,
            AxiomError::Storage(_) | AxiomError::Config(_) | AxiomError::Protocol(_)
        ) {
            return format!(
                "{} Test or reconnect in Settings before retrying.",
                clean_and_truncate(&message, 512)
            );
        }
        return "Could not initialize the selected remote MCP servers. Test or reconnect them in Settings before retrying.".into();
    }
    "Could not initialize the selected local MCP servers. Test the connections in Settings before retrying.".into()
}

struct ConnectedMcp {
    service: McpService,
    process_group: Option<crate::process_env::ProcessGroupGuard>,
    stale_flags: Arc<handler::McpCatalogStaleFlags>,
    transport_used: &'static str,
    stderr: Option<Arc<StderrRingBuffer>>,
    stderr_task: Option<tokio::task::JoinHandle<()>>,
}

pub(super) const MIN_OUTPUT_BYTES: usize = 1024;
const MAX_SCHEMA_BYTES: usize = 128 * 1024;
pub(super) const MAX_DESCRIPTION_BYTES: usize = 4 * 1024;
const MAX_MCP_RESULT_IMAGES: usize = axiom_inference::MAX_ATTACHMENTS;
const MCP_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const LIVENESS_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, PartialEq)]
pub(super) struct ToolDescriptor {
    pub(super) remote_name: String,
    pub(super) description: String,
    pub(super) schema: Value,
}

struct ConnectionState {
    peer: Peer<RoleClient>,
    service: Option<McpService>,
    cancel_token: CancellationToken,
    generation: u64,
    descriptors: BTreeMap<String, ToolDescriptor>,
    prompts: Vec<DesktopMcpPrompt>,
    process_group: Option<crate::process_env::ProcessGroupGuard>,
    stale_flags: Arc<handler::McpCatalogStaleFlags>,
    transport_used: &'static str,
    _stderr: Option<Arc<StderrRingBuffer>>,
    _stderr_task: Option<tokio::task::JoinHandle<()>>,
}

pub(crate) struct McpConnection {
    pub(super) config: McpServerConfig,
    state: RwLock<ConnectionState>,
    reconnect: Mutex<()>,
    next_generation: AtomicU64,
    process_groups: crate::process_env::ProcessGroupRegistry,
    elicitation_router: handler::McpElicitationRouter,
    advertise_elicitation: bool,
    supports_resources: AtomicBool,
    /// The last call was abandoned without an answer, so the server may be
    /// stuck or still working on it.
    unanswered: AtomicBool,
    shutting_down: AtomicBool,
}

impl McpConnection {
    fn new(
        config: McpServerConfig,
        connected: ConnectedMcp,
        process_groups: crate::process_env::ProcessGroupRegistry,
        descriptors: BTreeMap<String, ToolDescriptor>,
        prompts: Vec<DesktopMcpPrompt>,
        elicitation_router: handler::McpElicitationRouter,
        advertise_elicitation: bool,
    ) -> Self {
        let peer = connected.service.peer().clone();
        let cancel_token = CancellationToken::new();
        let supports_resources = peer
            .peer_info()
            .is_some_and(|info| info.capabilities.resources.is_some());
        Self {
            config,
            state: RwLock::new(ConnectionState {
                peer,
                service: Some(connected.service),
                cancel_token,
                generation: 1,
                descriptors,
                prompts,
                process_group: connected.process_group,
                stale_flags: connected.stale_flags,
                transport_used: connected.transport_used,
                _stderr: connected.stderr,
                _stderr_task: connected.stderr_task,
            }),
            reconnect: Mutex::new(()),
            next_generation: AtomicU64::new(2),
            process_groups,
            elicitation_router,
            advertise_elicitation,
            supports_resources: AtomicBool::new(supports_resources),
            unanswered: AtomicBool::new(false),
            shutting_down: AtomicBool::new(false),
        }
    }

    pub(super) fn supports_resources(&self) -> bool {
        self.supports_resources.load(Ordering::Acquire)
    }

    pub(super) fn is_tools_stale(&self) -> bool {
        self.state
            .try_read()
            .is_ok_and(|state| state.stale_flags.is_tools_stale())
    }

    pub(super) async fn current_peer(&self) -> Peer<RoleClient> {
        self.state.read().await.peer.clone()
    }

    pub(super) async fn current_descriptors(&self) -> BTreeMap<String, ToolDescriptor> {
        self.state.read().await.descriptors.clone()
    }

    pub(super) async fn discovered_prompts(&self) -> Vec<DesktopMcpPrompt> {
        self.state.read().await.prompts.clone()
    }

    pub(super) async fn transport_used(&self) -> &'static str {
        self.state.read().await.transport_used
    }

    pub(super) async fn verify_pinned_schemas(
        &self,
        pinned: &BTreeMap<String, String>,
    ) -> Result<()> {
        let descriptors = self.state.read().await.descriptors.clone();
        pool::descriptors_match_pinned(&descriptors, &self.config.name, pinned)
    }

    async fn current(&self) -> (Peer<RoleClient>, CancellationToken, u64) {
        let state = self.state.read().await;
        (
            state.peer.clone(),
            state.cancel_token.clone(),
            state.generation,
        )
    }

    async fn verified_current(
        &self,
        expected_name: &str,
        expected_schema: &Value,
    ) -> Result<(Peer<RoleClient>, CancellationToken, u64)> {
        let state = self.state.read().await;
        verify_reconnected_tool(
            &state.descriptors,
            &self.config.name,
            expected_name,
            expected_schema,
        )?;
        Ok((
            state.peer.clone(),
            state.cancel_token.clone(),
            state.generation,
        ))
    }

    async fn invalidate_if_current(&self, failed_generation: u64) {
        let state = self.state.read().await;
        if state.generation == failed_generation {
            state.cancel_token.cancel();
            if let Some(service) = state.service.as_ref() {
                service.cancellation_token().cancel();
            }
        }
    }

    /// Reconnect in place when the server is gone. Tools may hold this
    /// connection directly, so it must not be replaced by a new one.
    pub(super) async fn ensure_connected(&self, cancellation: &CancellationToken) -> Result<()> {
        let (peer, cancel_token, generation) = self.current().await;
        if peer_closed(&peer, &cancel_token) {
            self.reconnect_if_current(generation, None, cancellation)
                .await?;
        }
        Ok(())
    }

    pub(super) fn is_shut_down(&self) -> bool {
        self.shutting_down.load(Ordering::Acquire)
    }

    fn note_outcome<T>(&self, outcome: &std::result::Result<T, CallFailure>) {
        let abandoned = matches!(
            outcome,
            Err(CallFailure::Cancelled | CallFailure::Timeout(_))
        );
        self.unanswered.store(abandoned, Ordering::Release);
    }

    pub(super) fn note_unanswered(&self) {
        self.unanswered.store(true, Ordering::Release);
    }

    pub(super) fn has_unanswered_call(&self) -> bool {
        self.unanswered.load(Ordering::Acquire)
    }

    /// A remote service can end an idle session without telling the client.
    /// Find out before a call that must not be repeated depends on it.
    pub(super) async fn close_if_expired(&self) {
        if self.config.remote.is_none() {
            return;
        }
        let (peer, _, generation) = self.current().await;
        let ping = peer.send_request(rmcp::model::ClientRequest::PingRequest(
            rmcp::model::PingRequest::default(),
        ));
        let expired = match tokio::time::timeout(LIVENESS_TIMEOUT, ping).await {
            Ok(Err(error)) => matches!(
                classify_service_error(&self.config.name, None, &error),
                CallFailure::SessionExpired | CallFailure::TransportClosed(_)
            ),
            Ok(Ok(_)) => false,
            Err(_) => true,
        };
        if expired {
            self.invalidate_if_current(generation).await;
        }
    }

    /// Closing a connection is not a Stop: report it as an error so that the
    /// running turn can continue.
    fn ensure_open(&self, cancellation: &CancellationToken) -> Result<()> {
        if cancellation.is_cancelled() {
            return Err(AxiomError::Cancelled);
        }
        if self.is_shut_down() {
            return Err(bounded_mcp_error(
                &self.config.name,
                "the connection was closed; try again",
            ));
        }
        Ok(())
    }

    async fn healthy_service(
        &self,
        expected_name: &str,
        expected_schema: &Value,
        cancellation: &CancellationToken,
    ) -> Result<(Peer<RoleClient>, CancellationToken, u64)> {
        self.ensure_open(cancellation)?;
        let current = self.current().await;
        if !peer_closed(&current.0, &current.1) {
            return self.verified_current(expected_name, expected_schema).await;
        }
        self.reconnect_if_current(
            current.2,
            Some((expected_name, expected_schema)),
            cancellation,
        )
        .await
    }

    async fn reconnect_if_current(
        &self,
        failed_generation: u64,
        expected_tool: Option<(&str, &Value)>,
        cancellation: &CancellationToken,
    ) -> Result<(Peer<RoleClient>, CancellationToken, u64)> {
        let _guard = tokio::select! {
            biased;
            () = cancellation.cancelled() => return Err(AxiomError::Cancelled),
            guard = self.reconnect.lock() => guard,
        };
        self.ensure_open(cancellation)?;
        let current = self.current().await;
        if current.2 != failed_generation && !peer_closed(&current.0, &current.1) {
            return match expected_tool {
                Some((name, schema)) => self.verified_current(name, schema).await,
                None => Ok(current),
            };
        }

        let handler = handler::AxiomMcpClientHandler::new(
            self.config
                .display_name
                .clone()
                .unwrap_or_else(|| self.config.name.clone()),
            self.config.remote.as_ref().map(|r| r.url.as_str()),
            self.elicitation_router.clone(),
            self.advertise_elicitation,
        );
        let (connected, _) = connect(&self.config, &self.process_groups, handler, cancellation)
            .await
            .map_err(|(err, _)| err)?;
        let peer = connected.service.peer().clone();
        let cancel_token = CancellationToken::new();
        let timeout = Duration::from_secs(self.config.startup_timeout_secs.max(30));
        let descriptors = match discover_tools(
            &peer,
            &self.config.name,
            self.config.remote.as_ref().map(|r| r.auth),
            timeout,
            cancellation,
        )
        .await
        {
            Ok(descriptors) => descriptors,
            Err(error) => {
                graceful_close_parts(Some(connected.service), connected.process_group).await;
                return Err(error);
            }
        };
        if let Some((name, schema)) = expected_tool
            && let Err(error) =
                verify_reconnected_tool(&descriptors, &self.config.name, name, schema)
        {
            graceful_close_parts(Some(connected.service), connected.process_group).await;
            return Err(error);
        }
        if let Err(error) = self.ensure_open(cancellation) {
            graceful_close_parts(Some(connected.service), connected.process_group).await;
            return Err(error);
        }
        let prompts = resources::discover_prompts(
            &peer,
            &self.config.name,
            self.config.remote.as_ref().map(|r| r.auth),
            timeout,
            cancellation,
        )
        .await
        .unwrap_or_default();
        self.supports_resources.store(
            peer.peer_info()
                .is_some_and(|info| info.capabilities.resources.is_some()),
            Ordering::Release,
        );
        let generation = self.next_generation.fetch_add(1, Ordering::Relaxed);
        let (old_service, old_pg) = {
            let mut state = self.state.write().await;
            let old_service = state.service.take();
            let old_pg = state.process_group.take();
            *state = ConnectionState {
                peer: peer.clone(),
                service: Some(connected.service),
                cancel_token: cancel_token.clone(),
                generation,
                descriptors,
                prompts,
                process_group: connected.process_group,
                stale_flags: connected.stale_flags,
                transport_used: connected.transport_used,
                _stderr: connected.stderr,
                _stderr_task: connected.stderr_task,
            };
            (old_service, old_pg)
        };
        graceful_close_parts(old_service, old_pg).await;
        Ok((peer, cancel_token, generation))
    }

    pub(crate) async fn shutdown(&self) {
        if self.shutting_down.swap(true, Ordering::AcqRel) {
            return;
        }
        // Serialize against reconnect so no replacement process can be
        // installed after the final registry drain.
        let _reconnect = self.reconnect.lock().await;
        let (service, pg) = {
            let mut state = self.state.write().await;
            state.cancel_token.cancel();
            (state.service.take(), state.process_group.take())
        };
        graceful_close_parts(service, pg).await;
        self.process_groups.terminate_all();
    }
}

async fn graceful_close_parts(
    service: Option<McpService>,
    mut process_group: Option<crate::process_env::ProcessGroupGuard>,
) {
    if let Some(service) = service {
        // Awaits rmcp transport close(), including remote Streamable HTTP DELETE session cleanup.
        // A local server gets less time to leave by itself: its process group must be gone
        // before a client that closes the CLI stops waiting and ends it.
        let grace = if process_group.is_some() { 1 } else { 2 };
        let _ = tokio::time::timeout(Duration::from_secs(grace), service.cancel()).await;
    }
    if let Some(mut pg) = process_group.take() {
        // Graceful SIGTERM with 150ms window before guaranteed SIGKILL.
        pg.terminate().await;
    }
}

pub(super) async fn connect_and_discover(
    config: &McpServerConfig,
    elicitation_router: handler::McpElicitationRouter,
    advertise_elicitation: bool,
    cancellation: &CancellationToken,
) -> Result<(Arc<McpConnection>, BTreeMap<String, ToolDescriptor>)> {
    connect_and_discover_with_diagnostics(
        config,
        elicitation_router,
        advertise_elicitation,
        cancellation,
    )
    .await
    .map_err(|(error, _)| error)
}

async fn connect_and_discover_with_diagnostics(
    config: &McpServerConfig,
    elicitation_router: handler::McpElicitationRouter,
    advertise_elicitation: bool,
    cancellation: &CancellationToken,
) -> std::result::Result<
    (Arc<McpConnection>, BTreeMap<String, ToolDescriptor>),
    (AxiomError, Option<String>),
> {
    if cancellation.is_cancelled() {
        return Err((AxiomError::Cancelled, None));
    }
    if let Err(error) = validate_server_config(config) {
        return Err((error, None));
    }
    let process_groups = crate::process_env::ProcessGroupRegistry::default();
    let handler = handler::AxiomMcpClientHandler::new(
        config
            .display_name
            .clone()
            .unwrap_or_else(|| config.name.clone()),
        config.remote.as_ref().map(|r| r.url.as_str()),
        elicitation_router.clone(),
        advertise_elicitation,
    );
    let (connected, stderr_buf) = connect(config, &process_groups, handler, cancellation).await?;
    let peer = connected.service.peer().clone();
    let timeout = Duration::from_secs(config.startup_timeout_secs.max(30));
    let descriptors = match discover_tools(
        &peer,
        &config.name,
        config.remote.as_ref().map(|r| r.auth),
        timeout,
        cancellation,
    )
    .await
    {
        Ok(descriptors) => descriptors,
        Err(error) => {
            let diagnostics = stderr_buf
                .as_ref()
                .and_then(|buf| buf.redacted_snapshot(&config.env));
            graceful_close_parts(Some(connected.service), connected.process_group).await;
            process_groups.terminate_all();
            return Err((error, diagnostics));
        }
    };
    let prompts = resources::discover_prompts(
        &peer,
        &config.name,
        config.remote.as_ref().map(|r| r.auth),
        timeout,
        cancellation,
    )
    .await
    .unwrap_or_default();
    let connection = Arc::new(McpConnection::new(
        config.clone(),
        connected,
        process_groups,
        descriptors.clone(),
        prompts,
        elicitation_router,
        advertise_elicitation,
    ));
    Ok((connection, descriptors))
}

/// Inspect one MCP server for `Action::Test` or `axiomcli mcp test`.
/// Returns full catalog entries (for encrypted `SQLite` caching) + prompts +
/// resource capability + transport used, or `(error, Option<redacted_stderr>)`.
pub(crate) async fn inspect_server(
    config: &McpServerConfig,
    cancellation: &CancellationToken,
) -> std::result::Result<ServerTestSummary, (AxiomError, Option<String>)> {
    let (connection, descriptors) = connect_and_discover_with_diagnostics(
        config,
        handler::McpElicitationRouter::default(),
        false,
        cancellation,
    )
    .await?;
    let mut secrets = BTreeMap::new();
    if let Err(error) = collect_all_secrets(config, &mut secrets).await {
        connection.shutdown().await;
        return Err((error, None));
    }
    let mut tools: Vec<CatalogToolEntry> = descriptors
        .into_values()
        .filter(|d| config.allows_tool(&d.remote_name))
        .map(|d| {
            let public_name = mcp_public_name(&config.name, &d.remote_name);
            let schema_hash = crate::desktop_mcp::schema_hash(&d.schema);
            CatalogToolEntry {
                server_name: config.name.clone(),
                public_name,
                remote_name: d.remote_name,
                description: redact_environment_text(&d.description, &secrets),
                input_schema: d.schema,
                schema_hash,
            }
        })
        .collect();
    tools.sort_by(|a, b| a.public_name.cmp(&b.public_name));
    let prompts = connection.discovered_prompts().await;
    let supports_resources = connection.supports_resources();
    let transport_used = connection.transport_used().await.to_owned();
    connection.shutdown().await;
    Ok(ServerTestSummary {
        tools,
        prompts,
        supports_resources,
        transport_used,
    })
}

pub async fn connect_tools(
    configs: &[McpServerConfig],
    max_output_bytes: usize,
) -> Result<Vec<Arc<dyn Tool>>> {
    connect_tools_cancellable(configs, max_output_bytes, &CancellationToken::new()).await
}

/// Connect CLI MCP servers in parallel into a shared `McpConnectionPool`,
/// isolating optional (`required = false`) failures, attaching MCP resource tools,
/// and returning non-fatal warnings.
pub async fn connect_cli_servers(
    pool: &Arc<McpConnectionPool>,
    configs: &[McpServerConfig],
    max_output_bytes: usize,
    cancellation: &CancellationToken,
) -> Result<(Vec<Arc<dyn Tool>>, Vec<String>)> {
    if configs.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    let session_id = pool.startup_session();
    let batch = pool
        .connect_parallel(&session_id, configs, None, max_output_bytes, cancellation)
        .await?;
    let mut tools = batch.tools;
    if !batch.resource_servers.is_empty() {
        let rs = Arc::new(batch.resource_servers);
        tools.push(Arc::new(resources::ListMcpResourcesTool::new(
            session_id.clone(),
            Arc::clone(&rs),
            Arc::clone(pool),
            max_output_bytes,
        )));
        tools.push(Arc::new(resources::ListMcpResourceTemplatesTool::new(
            session_id.clone(),
            Arc::clone(&rs),
            Arc::clone(pool),
            max_output_bytes,
        )));
        tools.push(Arc::new(resources::ReadMcpResourceTool::new(
            session_id,
            rs,
            Arc::clone(pool),
            max_output_bytes,
        )));
    }
    let warnings = batch
        .skipped
        .into_iter()
        .map(|(name, error)| {
            format!("Optional MCP server `{name}` failed to connect and was skipped: {error}")
        })
        .collect();
    Ok((tools, warnings))
}

/// Inspect one MCP server for CLI `axiomcli mcp test`.
pub async fn inspect_cli_server(
    config: &McpServerConfig,
    cancellation: &CancellationToken,
) -> std::result::Result<ServerTestSummary, (AxiomError, Option<String>)> {
    inspect_server(config, cancellation).await
}

/// Fetch one MCP prompt template explicitly for CLI `axiomcli mcp prompt`.
pub async fn fetch_cli_prompt(
    config: &McpServerConfig,
    prompt_name: &str,
    arguments: BTreeMap<String, String>,
    cancellation: &CancellationToken,
) -> Result<String> {
    let pool = McpConnectionPool::new();
    let session_id = crate::app::SessionId::new();
    let result = resources::get_mcp_prompt_text(
        &pool,
        &session_id,
        config,
        prompt_name,
        arguments,
        cancellation,
    )
    .await;
    pool.shutdown_all().await;
    result
}

/// Strict parallel connection helper (fails if any configured server fails,
/// tearing down all established connections cleanly).
pub(crate) async fn connect_tools_cancellable(
    configs: &[McpServerConfig],
    max_output_bytes: usize,
    cancellation: &CancellationToken,
) -> Result<Vec<Arc<dyn Tool>>> {
    if configs.is_empty() {
        return Ok(Vec::new());
    }
    let mut join_set = tokio::task::JoinSet::new();
    let semaphore = Arc::new(tokio::sync::Semaphore::new(8));
    for (idx, config) in configs.iter().enumerate() {
        let cfg = config.clone();
        let cancel = cancellation.clone();
        let sem = Arc::clone(&semaphore);
        join_set.spawn(async move {
            let Ok(_permit) = sem.acquire_owned().await else {
                return (idx, cfg, Err(AxiomError::Cancelled));
            };
            let res = connect_and_discover(
                &cfg,
                handler::McpElicitationRouter::default(),
                false,
                &cancel,
            )
            .await;
            (idx, cfg, res)
        });
    }
    let mut ordered = Vec::with_capacity(configs.len());
    while let Some(joined) = join_set.join_next().await {
        match joined {
            Ok(item) => ordered.push(item),
            Err(_) => return Err(AxiomError::Cancelled),
        }
    }
    ordered.sort_by_key(|(idx, _, _)| *idx);

    let mut adapters: Vec<Arc<dyn Tool>> = Vec::new();
    let mut connections: Vec<Arc<McpConnection>> = Vec::new();
    let mut public_names = HashSet::new();
    let mut first_error: Option<AxiomError> = None;

    for (_idx, config, outcome) in ordered {
        match outcome {
            Ok((connection, descriptors)) => {
                connections.push(Arc::clone(&connection));
                if first_error.is_some() {
                    continue;
                }
                let mut secrets = BTreeMap::new();
                if let Err(error) = collect_all_secrets(&config, &mut secrets).await {
                    first_error = Some(error);
                    continue;
                }
                for descriptor in descriptors.into_values() {
                    if !config.allows_tool(&descriptor.remote_name) {
                        continue;
                    }
                    let public_name = mcp_public_name(&config.name, &descriptor.remote_name);
                    if !public_names.insert(public_name.clone()) {
                        first_error = Some(AxiomError::Protocol(format!(
                            "duplicate MCP tool namespace `{public_name}`"
                        )));
                        break;
                    }
                    let trusted_read_only = config
                        .read_only_tools
                        .iter()
                        .any(|name| name == &descriptor.remote_name);
                    adapters.push(Arc::new(McpTool {
                        public_name,
                        remote_name: descriptor.remote_name,
                        server_name: config.name.clone(),
                        description: redact_environment_text(&descriptor.description, &secrets),
                        schema: descriptor.schema,
                        trusted_read_only,
                        connection: Arc::clone(&connection),
                        max_output_bytes: max_output_bytes.max(MIN_OUTPUT_BYTES),
                        tool_timeout: Duration::from_secs(config.tool_timeout_secs),
                    }));
                }
            }
            Err(error) => {
                if first_error.is_none() {
                    first_error = Some(error);
                }
            }
        }
    }

    if let Some(error) = first_error {
        for connection in connections {
            connection.shutdown().await;
        }
        return Err(error);
    }
    Ok(adapters)
}

/// `cancellation` ends the setup only. An established connection outlives the
/// turn that opened it and stays open until its owner closes it.
async fn connect(
    config: &McpServerConfig,
    process_groups: &crate::process_env::ProcessGroupRegistry,
    handler: handler::AxiomMcpClientHandler,
    cancellation: &CancellationToken,
) -> std::result::Result<(ConnectedMcp, Option<Arc<StderrRingBuffer>>), (AxiomError, Option<String>)>
{
    if cancellation.is_cancelled() {
        return Err((AxiomError::Cancelled, None));
    }
    let startup_timeout =
        Duration::from_secs(if (1..=120).contains(&config.startup_timeout_secs) {
            config.startup_timeout_secs
        } else {
            MCP_REQUEST_TIMEOUT.as_secs()
        });
    if config.remote.is_some() {
        let connected = tokio::select! {
            biased;
            () = cancellation.cancelled() => return Err((AxiomError::Cancelled, None)),
            result = tokio::time::timeout(
                startup_timeout,
                connect_remote(config, handler, startup_timeout, cancellation),
            ) => match result {
                Ok(Ok(connected)) => connected,
                Ok(Err(error)) => return Err((error, None)),
                Err(_) => return Err((bounded_mcp_error(&config.name, "remote initialization timed out"), None)),
            }
        };
        return Ok((connected, None));
    }
    let mut command = configured_command(config).map_err(|e| (e, None))?;
    if let Some(cwd) = &config.cwd {
        command.current_dir(cwd);
    }
    crate::process_env::apply_sanitized_environment(&mut command);
    command.envs(&config.env);
    command.stdin(Stdio::null());
    #[cfg(unix)]
    command.process_group(0);
    let (transport, child_stderr) = TokioChildProcess::builder(command)
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| {
            (
                bounded_mcp_error(
                    &config.name,
                    format!("cannot start configured process: {error}"),
                ),
                None,
            )
        })?;
    let (stderr_buf, stderr_task) = match child_stderr {
        Some(stderr) => {
            let (buf, task) = spawn_stderr_collector(stderr);
            (Some(buf), Some(task))
        }
        None => (None, None),
    };
    // The lease is armed before initialization can await. Runtime teardown,
    // initialization timeout, reconnect replacement, and ACP EOF therefore
    // all terminate the MCP server's complete process group.
    let process_group = process_groups.register(transport.id());
    let stale_flags = handler.stale_flags();
    let service = tokio::select! {
        biased;
        () = cancellation.cancelled() => {
            drop(process_group);
            return Err((AxiomError::Cancelled, None));
        }
        result = tokio::time::timeout(
            startup_timeout,
            handler.serve(transport),
        ) => match result {
            Ok(Ok(service)) => service,
            Ok(Err(error)) => {
                // Allow a brief flush of stderr before snapping diagnostics.
                tokio::time::sleep(Duration::from_millis(25)).await;
                let diagnostics = stderr_buf
                    .as_ref()
                    .and_then(|buf| buf.redacted_snapshot(&config.env));
                drop(process_group);
                return Err((bounded_mcp_error(&config.name, error), diagnostics));
            }
            Err(_) => {
                let diagnostics = stderr_buf
                    .as_ref()
                    .and_then(|buf| buf.redacted_snapshot(&config.env));
                drop(process_group);
                return Err((bounded_mcp_error(&config.name, "initialization timed out"), diagnostics));
            }
        }
    };
    Ok((
        ConnectedMcp {
            service,
            process_group: Some(process_group),
            stale_flags,
            transport_used: "stdio",
            stderr: stderr_buf.clone(),
            stderr_task,
        },
        stderr_buf,
    ))
}

#[cfg(not(windows))]
// Keep the platform implementations type-identical: Windows resolution is
// fallible even though spawning a direct POSIX executable is not.
#[allow(clippy::unnecessary_wraps)]
fn configured_command(config: &McpServerConfig) -> Result<tokio::process::Command> {
    let mut command = tokio::process::Command::new(&config.command);
    command.args(&config.args);
    Ok(command)
}

#[cfg(windows)]
fn configured_command(config: &McpServerConfig) -> Result<tokio::process::Command> {
    let cwd = std::env::current_dir().map_err(AxiomError::Io)?;
    let program =
        crate::process_env::resolve_windows_program(&config.command, &cwd).ok_or_else(|| {
            AxiomError::Config(format!(
                "MCP server `{}` executable `{}` was not found on the sanitized Windows PATH",
                config.name, config.command
            ))
        })?;
    let system_root = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .ok_or_else(|| AxiomError::Config("Windows SystemRoot is unavailable".into()))?;
    let (launcher, arguments) = windows_mcp_launch(&program, &config.args, &system_root)?;
    if !launcher.is_file() {
        return Err(AxiomError::Config(format!(
            "Windows MCP launcher is missing: {}",
            launcher.display()
        )));
    }
    let mut command = tokio::process::Command::new(launcher);
    command.args(arguments);
    Ok(command)
}

#[cfg(any(windows, test))]
fn windows_mcp_launch(
    program: &Path,
    arguments: &[String],
    system_root: &Path,
) -> Result<(PathBuf, Vec<String>)> {
    let extension = program
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match extension.as_str() {
        "cmd" | "bat" => {
            let mut tokens = Vec::with_capacity(arguments.len() + 1);
            tokens.push(cmd_literal(program.as_os_str().to_string_lossy().as_ref())?);
            for argument in arguments {
                tokens.push(cmd_literal(argument)?);
            }
            // `/S /C` has one documented outer quote pair around the complete command. Every
            // inner token is separately quoted, and expansion-bearing `%`/quotes/newlines are
            // rejected so configured arguments cannot escape their token boundary.
            let invocation = format!("\"{}\"", tokens.join(" "));
            Ok((
                system_root.join("System32").join("cmd.exe"),
                vec![
                    "/D".into(),
                    "/V:OFF".into(),
                    "/S".into(),
                    "/C".into(),
                    invocation,
                ],
            ))
        }
        "ps1" => {
            let mut launch_arguments = vec![
                "-NoLogo".into(),
                "-NoProfile".into(),
                "-NonInteractive".into(),
                "-File".into(),
                program.as_os_str().to_string_lossy().into_owned(),
            ];
            launch_arguments.extend(arguments.iter().cloned());
            Ok((
                system_root
                    .join("System32")
                    .join("WindowsPowerShell")
                    .join("v1.0")
                    .join("powershell.exe"),
                launch_arguments,
            ))
        }
        _ => Ok((program.to_path_buf(), arguments.to_vec())),
    }
}

#[cfg(any(windows, test))]
fn cmd_literal(value: &str) -> Result<String> {
    if value.is_empty()
        || value
            .chars()
            .any(|character| matches!(character, '\0' | '\r' | '\n' | '"' | '%'))
    {
        return Err(AxiomError::Config(
            "Windows .cmd/.bat MCP paths and arguments cannot contain quotes, percent signs, or line breaks; use an executable wrapper for those values"
                .into(),
        ));
    }
    Ok(format!("\"{value}\""))
}

async fn discover_tools(
    peer: &Peer<RoleClient>,
    server_name: &str,
    remote_auth: Option<McpAuthentication>,
    timeout: Duration,
    cancellation: &CancellationToken,
) -> Result<BTreeMap<String, ToolDescriptor>> {
    let tools = tokio::select! {
        biased;
        () = cancellation.cancelled() => return Err(AxiomError::Cancelled),
        result = tokio::time::timeout(timeout, async {
            let mut tools = Vec::new();
            let mut cursor = None;
            let mut seen = HashSet::new();
            loop {
                let page = peer
                    .list_tools(Some(
                        rmcp::model::PaginatedRequestParams::default().with_cursor(cursor),
                    ))
                    .await
                    .map_err(|error| {
                        classify_service_error(server_name, remote_auth, &error).into_axiom_error()
                    })?;
                if tools.len() + page.tools.len() > MAX_MCP_TOOLS_PER_SERVER {
                    return Err(bounded_mcp_error(
                        server_name,
                        format!("discovery exceeds {MAX_MCP_TOOLS_PER_SERVER} tools"),
                    ));
                }
                tools.extend(page.tools);
                let Some(next) = page.next_cursor else {
                    return Ok(tools);
                };
                if next.len() > 4096 || seen.len() >= MAX_MCP_TOOLS_PER_SERVER || !seen.insert(next.clone()) {
                    return Err(bounded_mcp_error(
                        server_name,
                        "invalid or excessive tool discovery pagination",
                    ));
                }
                cursor = Some(next);
            }
        }) => result.map_err(|_| bounded_mcp_error(server_name, "tool discovery timed out"))??,
    };
    let mut descriptors = BTreeMap::new();
    for tool in tools {
        let descriptor = normalize_descriptor(server_name, tool)?;
        if descriptors
            .insert(descriptor.remote_name.clone(), descriptor)
            .is_some()
        {
            return Err(AxiomError::Protocol(format!(
                "MCP server `{server_name}` advertised a duplicate tool name"
            )));
        }
    }
    Ok(descriptors)
}

fn normalize_descriptor(server_name: &str, tool: RemoteTool) -> Result<ToolDescriptor> {
    let remote_name = tool.name.into_owned();
    if remote_name.trim().is_empty() || sanitize_name(&remote_name).is_empty() {
        return Err(AxiomError::Protocol(format!(
            "MCP server `{server_name}` advertised an invalid tool name"
        )));
    }
    let schema = Value::Object((*tool.input_schema).clone());
    let schema_bytes = serde_json::to_vec(&schema)?.len();
    if schema_bytes > MAX_SCHEMA_BYTES {
        return Err(AxiomError::Protocol(format!(
            "MCP server `{server_name}` tool `{remote_name}` schema exceeds {MAX_SCHEMA_BYTES} bytes"
        )));
    }
    if schema
        .get("type")
        .is_some_and(|kind| kind.as_str() != Some("object"))
    {
        return Err(AxiomError::Protocol(format!(
            "MCP server `{server_name}` tool `{remote_name}` has a non-object input schema"
        )));
    }
    let raw_description = tool.description.as_deref().unwrap_or("No description");
    let description = clean_and_truncate(raw_description, MAX_DESCRIPTION_BYTES);
    let combined_description = clean_and_truncate(
        &format!("MCP {server_name} / {remote_name}: {description}"),
        axiom_inference::MAX_TOOL_DESCRIPTION_BYTES,
    );
    Ok(ToolDescriptor {
        remote_name: remote_name.clone(),
        description: combined_description,
        schema,
    })
}

fn verify_reconnected_tool(
    tools: &BTreeMap<String, ToolDescriptor>,
    server_name: &str,
    expected_name: &str,
    expected_schema: &Value,
) -> Result<()> {
    let Some(tool) = tools.get(expected_name) else {
        return Err(AxiomError::Protocol(format!(
            "MCP server `{server_name}` no longer advertises tool `{expected_name}` after reconnect"
        )));
    };
    if &tool.schema != expected_schema {
        return Err(AxiomError::Protocol(format!(
            "MCP server `{server_name}` changed the schema for tool `{expected_name}`; restart AstreaAI CLI to review it"
        )));
    }
    Ok(())
}

fn validate_server_config(config: &McpServerConfig) -> Result<()> {
    if !(1..=86_400).contains(&config.tool_timeout_secs) {
        return Err(AxiomError::Config(
            "MCP tool_timeout_secs must be between 1 and 86400".into(),
        ));
    }
    if let Some(remote) = &config.remote {
        crate::desktop_mcp::remote::validate_connection(remote)?;
        if !config.command.is_empty() || !config.args.is_empty() {
            return Err(AxiomError::Config(
                "remote MCP connections cannot contain a command".into(),
            ));
        }
    }
    if config.name.trim().is_empty()
        || (config.remote.is_none() && config.command.trim().is_empty())
    {
        return Err(AxiomError::Config(
            "MCP server name and command cannot be empty".into(),
        ));
    }
    if sanitize_name(&config.name).is_empty() {
        return Err(AxiomError::Config(format!(
            "MCP server name `{}` has no safe namespace characters",
            config.name
        )));
    }
    Ok(())
}

#[must_use]
pub fn sanitize_name(input: &str) -> String {
    input
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || character == '_' {
                character.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect::<String>()
        .trim_matches('_')
        .to_owned()
}

/// Build a deterministic, collision-resistant MCP tool identifier bounded by
/// `axiom_inference::MAX_FUNCTION_NAME_CHARS` (64 ASCII characters).
#[must_use]
pub(crate) fn mcp_public_name(server_name: &str, remote_name: &str) -> String {
    let max_len = axiom_inference::MAX_FUNCTION_NAME_CHARS;
    let server_slug = sanitize_name(server_name);
    let tool_slug = sanitize_name(remote_name);
    let prefix = format!("mcp__{server_slug}__");
    if prefix.len() + tool_slug.len() <= max_len {
        return format!("{prefix}{tool_slug}");
    }
    let digest = format!(
        "{:x}",
        Sha256::digest(format!("{server_slug}\0{remote_name}").as_bytes())
    );
    // Keep the `mcp__{server}__` prefix intact whenever a 10-char hash fits.
    if prefix.len() + 11 <= max_len {
        let hash_suffix = &digest[..10];
        let max_tool = max_len - prefix.len() - 11;
        let kept = tool_slug[..tool_slug.len().min(max_tool)].trim_end_matches('_');
        return if kept.is_empty() {
            format!("{prefix}{hash_suffix}")
        } else {
            format!("{prefix}{kept}_{hash_suffix}")
        };
    }
    let hash_suffix = &digest[..12];
    let max_server = max_len - "mcp____".len() - hash_suffix.len();
    let kept_server = server_slug[..server_slug.len().min(max_server)].trim_end_matches('_');
    format!("mcp__{kept_server}__{hash_suffix}")
}

fn peer_closed(peer: &Peer<RoleClient>, cancel_token: &CancellationToken) -> bool {
    cancel_token.is_cancelled() || peer.is_transport_closed()
}

pub(super) struct McpTool {
    pub(super) public_name: String,
    pub(super) remote_name: String,
    pub(super) server_name: String,
    pub(super) description: String,
    pub(super) schema: Value,
    pub(super) trusted_read_only: bool,
    pub(super) connection: Arc<McpConnection>,
    pub(super) max_output_bytes: usize,
    pub(super) tool_timeout: Duration,
}

#[async_trait]
impl Tool for McpTool {
    fn mcp_source(&self) -> Option<axiom_acp_extension::McpToolSource> {
        Some(axiom_acp_extension::McpToolSource {
            server: self
                .connection
                .config
                .display_name
                .clone()
                .unwrap_or_else(|| self.server_name.clone()),
            destination: self
                .connection
                .config
                .remote
                .as_ref()
                .map(|r| r.url.clone()),
        })
    }

    fn mcp_remote_name(&self) -> Option<&str> {
        Some(&self.remote_name)
    }

    fn name(&self) -> &str {
        &self.public_name
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn access(&self) -> ToolAccess {
        if self.trusted_read_only {
            ToolAccess::Read
        } else {
            ToolAccess::Write
        }
    }

    fn parameters(&self) -> Value {
        self.schema.clone()
    }

    fn effects(&self, _context: &ToolContext, arguments: &Value) -> Result<Vec<Effect>> {
        if !arguments.is_object() {
            return Err(AxiomError::Tool(format!(
                "MCP tool `{}` arguments must be an object",
                self.public_name
            )));
        }
        Ok(vec![Effect::Mcp {
            server: self.server_name.clone(),
            tool: self.remote_name.clone(),
            side_effecting: !self.trusted_read_only,
        }])
    }

    async fn shutdown(&self) {
        self.connection.shutdown().await;
    }

    async fn execute(
        &self,
        context: &ToolContext,
        arguments: Value,
        cancellation: CancellationToken,
    ) -> Result<ToolResult> {
        execute_tool_on_connection(
            &self.connection,
            &self.remote_name,
            &self.schema,
            self.trusted_read_only,
            self.max_output_bytes,
            self.tool_timeout,
            context,
            arguments,
            cancellation,
        )
        .await
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn execute_tool_on_connection(
    connection: &McpConnection,
    remote_name: &str,
    expected_schema: &Value,
    trusted_read_only: bool,
    max_output_bytes: usize,
    tool_timeout: Duration,
    context: &ToolContext,
    arguments: Value,
    cancellation: CancellationToken,
) -> Result<ToolResult> {
    if cancellation.is_cancelled() {
        return Err(AxiomError::Cancelled);
    }
    let server_name = &connection.config.name;
    let mut secrets = BTreeMap::new();
    collect_all_secrets(&connection.config, &mut secrets).await?;
    let remote_auth = connection.config.remote.as_ref().map(|r| r.auth);
    let outcome = async {
        let arguments: JsonObject = arguments
            .as_object()
            .cloned()
            .ok_or_else(|| AxiomError::Tool("MCP arguments must be an object".into()))?;
        // The configured deadline belongs to the logical call. A reconnect,
        // schema check or safe retry must fit inside the original budget.
        let deadline = tokio::time::Instant::now() + tool_timeout;
        let timed_out = |_| tool_timeout_error(server_name, tool_timeout);
        let (mut peer, mut cancel_token, mut generation) = tokio::time::timeout_at(
            deadline,
            connection.healthy_service(remote_name, expected_schema, &cancellation),
        )
        .await
        .map_err(timed_out)??;
        let request = || {
            CallToolRequestParams::new(remote_name.to_owned()).with_arguments(arguments.clone())
        };

        // Also true if this future is dropped before the server answers.
        connection.note_unanswered();
        let first = call_with_limits(
            &peer,
            request(),
            &cancellation,
            server_name,
            remote_auth,
            tool_timeout,
            deadline,
        )
        .await;
        connection.note_outcome(&first);
        let result = match first {
            Ok(result) => result,
            Err(CallFailure::Cancelled) => return Err(AxiomError::Cancelled),
            Err(_) if cancellation.is_cancelled() => return Err(AxiomError::Cancelled),
            // Expiry of the call deadline leaves an unknown outcome. Never
            // retry it, even if the connection also closed.
            Err(CallFailure::Timeout(error)) => return Err(error),
            Err(error)
                if matches!(error, CallFailure::SessionExpired)
                    || peer_closed(&peer, &cancel_token) =>
            {
                let expired = matches!(error, CallFailure::SessionExpired);
                if expired {
                    connection.invalidate_if_current(generation).await;
                }
                if !trusted_read_only {
                    let cause = if expired {
                        "remote session expired (HTTP 404)".to_owned()
                    } else {
                        format!("connection closed: {}", error.into_axiom_error())
                    };
                    return Err(bounded_mcp_error(
                        server_name,
                        format!(
                            "{cause} during side-effecting tool `{remote_name}`; outcome is unknown and the call was not retried; the next call will start a new session"
                        ),
                    ));
                }
                (peer, cancel_token, generation) = tokio::time::timeout_at(
                    deadline,
                    connection.reconnect_if_current(
                        generation,
                        Some((remote_name, expected_schema)),
                        &cancellation,
                    ),
                )
                .await
                .map_err(timed_out)??;
                let _ = cancel_token;
                let retry = call_with_limits(
                    &peer,
                    request(),
                    &cancellation,
                    server_name,
                    remote_auth,
                    tool_timeout,
                    deadline,
                )
                .await;
                connection.note_outcome(&retry);
                if matches!(retry, Err(CallFailure::SessionExpired)) {
                    connection.invalidate_if_current(generation).await;
                }
                retry.map_err(|retry_error| match retry_error {
                    CallFailure::Cancelled => AxiomError::Cancelled,
                    other => bounded_mcp_error(
                        server_name,
                        format!(
                            "read-only retry failed after reconnect: {}",
                            other.into_axiom_error()
                        ),
                    ),
                })?
            }
            Err(error) => return Err(error.into_axiom_error()),
        };

        let success = result.is_error != Some(true);
        let (sanitized_result, images) =
            prepare_mcp_result(result, &context.images, &cancellation).await?;
        let envelope = serde_json::json!({
            "server": server_name,
            "tool": remote_name,
            "connection_generation": generation,
            "content_trust": "untrusted MCP result",
            "result": sanitized_result,
        });
        // Extend the pre-call secret map so both pre-refresh and refreshed
        // OAuth tokens are redacted from the response.
        collect_all_secrets(&connection.config, &mut secrets).await?;
        let serialized = serialize_result_content(&envelope, &secrets)?;
        let (output, truncated) = truncate(&serialized, max_output_bytes);
        Ok(ToolResult {
            images,
            image_observation_note: None,
            content: output,
            success,
            truncated,
            changed_paths: Vec::new(),
            diff: None,
            file_diffs: Vec::new(),
            background: None,
            events: Vec::new(),
            questions: None,
        })
    }
    .await;
    if matches!(outcome, Err(AxiomError::Cancelled)) {
        return outcome;
    }
    // A rejected or interrupted request can also contain a server-provided
    // error. Refresh the secret set before exposing that text to a model.
    collect_all_secrets(&connection.config, &mut secrets).await?;
    match outcome {
        Err(AxiomError::Cancelled) => Err(AxiomError::Cancelled),
        Err(error) => Err(AxiomError::Tool(redact_environment_text(
            &error.to_string(),
            &secrets,
        ))),
        Ok(result) => Ok(result),
    }
}

pub(super) fn serialize_result_content(
    envelope: &Value,
    env: &BTreeMap<String, String>,
) -> Result<String> {
    // Results are authoritative untrusted content. Preserve ordinary text;
    // protect only actual secrets injected into this server's environment.
    Ok(redact_environment_text(
        &serde_json::to_string_pretty(envelope)?,
        env,
    ))
}

fn normalize_mcp_image_mime(raw: &str) -> Option<&'static str> {
    let base = raw
        .split(';')
        .next()
        .unwrap_or(raw)
        .trim()
        .to_ascii_lowercase();
    match base.as_str() {
        "image/png" => Some("image/png"),
        "image/jpeg" | "image/jpg" => Some("image/jpeg"),
        "image/webp" => Some("image/webp"),
        "image/gif" => Some("image/gif"),
        _ => None,
    }
}

pub(super) fn is_image_mime(raw: &str) -> bool {
    raw.split(';')
        .next()
        .unwrap_or(raw)
        .trim()
        .to_ascii_lowercase()
        .starts_with("image/")
}

fn clean_base64_bounded(raw: &str, max_decoded_bytes: usize) -> Option<String> {
    let max_b64_len = max_decoded_bytes.div_ceil(3) * 4;
    if !raw.bytes().any(|byte| byte.is_ascii_whitespace()) {
        return (raw.len() <= max_b64_len && !raw.is_empty()).then(|| raw.to_owned());
    }
    let mut cleaned = String::with_capacity(raw.len().min(max_b64_len));
    for byte in raw.bytes() {
        if byte.is_ascii_whitespace() {
            continue;
        }
        if cleaned.len() >= max_b64_len {
            return None;
        }
        cleaned.push(byte as char);
    }
    (!cleaned.is_empty()).then_some(cleaned)
}

fn decoded_base64_len(clean: &str) -> usize {
    let padding = clean
        .bytes()
        .rev()
        .take(2)
        .filter(|byte| *byte == b'=')
        .count();
    (clean.len() / 4).saturating_mul(3).saturating_sub(padding)
}

pub(super) async fn prepare_mcp_image_block(
    raw_mime: &str,
    raw_data: &str,
    catalog: &crate::image_tool::ImageCatalog,
    cancellation: &CancellationToken,
    images: &mut Vec<axiom_inference::ImageContent>,
) -> Result<std::result::Result<(String, usize, usize), &'static str>> {
    if images.len() >= MAX_MCP_RESULT_IMAGES {
        return Ok(Err("exceeded maximum images per MCP tool call"));
    }
    let Some(mime_type) = normalize_mcp_image_mime(raw_mime) else {
        return Ok(Err(
            "unsupported image format (expected PNG, JPEG, WebP, or GIF)",
        ));
    };
    let Some(cleaned) = clean_base64_bounded(raw_data, axiom_inference::MAX_IMAGE_BYTES) else {
        return Ok(Err("image payload is empty or exceeds size limit"));
    };
    let size_bytes = decoded_base64_len(&cleaned);
    let candidate = axiom_inference::ImageContent {
        mime_type: mime_type.into(),
        data: cleaned,
    };
    if candidate.validate().is_err() {
        return Ok(Err("invalid or mismatched image bytes"));
    }
    match catalog
        .prepare_vision(candidate, cancellation.clone())
        .await
    {
        Ok(vision) => {
            images.push(vision);
            Ok(Ok((mime_type.into(), size_bytes, images.len())))
        }
        Err(AxiomError::Cancelled) => Err(AxiomError::Cancelled),
        Err(_) => Ok(Err(
            "image could not be decoded or prepared for visual input",
        )),
    }
}

async fn prepare_mcp_result(
    mut result: rmcp::model::CallToolResult,
    catalog: &crate::image_tool::ImageCatalog,
    cancellation: &CancellationToken,
) -> Result<(Value, Vec<axiom_inference::ImageContent>)> {
    let blocks = std::mem::take(&mut result.content);
    let mut images = Vec::new();
    let mut sanitized_blocks = Vec::with_capacity(blocks.len());
    for block in blocks {
        match block {
            ContentBlock::Image(image) => {
                let mut summary = match prepare_mcp_image_block(
                    &image.mime_type,
                    &image.data,
                    catalog,
                    cancellation,
                    &mut images,
                )
                .await?
                {
                    Ok((mime_type, size_bytes, observation_index)) => json!({
                        "type": "image",
                        "mimeType": mime_type,
                        "sizeBytes": size_bytes,
                        "visualObservationIndex": observation_index,
                        "note": "Image omitted from JSON text and supplied as visual input after the tool responses when supported by the selected chat model."
                    }),
                    Err(reason) => json!({
                        "type": "image",
                        "mimeType": image.mime_type,
                        "omittedReason": reason,
                    }),
                };
                if let Some(annotations) = image.annotations {
                    summary["annotations"] = serde_json::to_value(annotations)?;
                }
                sanitized_blocks.push(summary);
            }
            ContentBlock::Resource(embedded) => match embedded.resource {
                ResourceContents::BlobResourceContents {
                    uri,
                    mime_type: Some(mime),
                    blob,
                    meta,
                } if is_image_mime(&mime) => {
                    let mut resource_summary = match prepare_mcp_image_block(
                        &mime,
                        &blob,
                        catalog,
                        cancellation,
                        &mut images,
                    )
                    .await?
                    {
                        Ok((mime_type, size_bytes, observation_index)) => json!({
                            "uri": uri,
                            "mimeType": mime_type,
                            "sizeBytes": size_bytes,
                            "visualObservationIndex": observation_index,
                            "note": "Image blob omitted from JSON text and supplied as visual input after the tool responses when supported by the selected chat model."
                        }),
                        Err(reason) => json!({
                            "uri": uri,
                            "mimeType": mime,
                            "omittedReason": reason,
                        }),
                    };
                    if let Some(meta) = meta {
                        resource_summary["_meta"] = serde_json::to_value(meta)?;
                    }
                    let mut entry = json!({
                        "type": "resource",
                        "resource": resource_summary,
                    });
                    if let Some(annotations) = embedded.annotations {
                        entry["annotations"] = serde_json::to_value(annotations)?;
                    }
                    sanitized_blocks.push(entry);
                }
                other => {
                    let mut rebuilt = rmcp::model::EmbeddedResource::new(other);
                    if let Some(meta) = embedded.meta {
                        rebuilt = rebuilt.with_meta(meta);
                    }
                    if let Some(annotations) = embedded.annotations {
                        rebuilt = rebuilt.with_annotations(annotations);
                    }
                    sanitized_blocks.push(serde_json::to_value(ContentBlock::Resource(rebuilt))?);
                }
            },
            other => {
                sanitized_blocks.push(serde_json::to_value(other)?);
            }
        }
    }
    let mut sanitized = serde_json::to_value(&result)?;
    sanitized["content"] = Value::Array(sanitized_blocks);
    Ok((sanitized, images))
}

pub(super) async fn collect_all_secrets(
    config: &McpServerConfig,
    secrets: &mut BTreeMap<String, String>,
) -> Result<()> {
    for (k, v) in &config.env {
        secrets.insert(k.clone(), v.clone());
    }
    for (k, v) in &config.secret_headers {
        secrets.insert(format!("secret_header_{k}"), v.clone());
    }
    collect_oauth_secrets(config, secrets).await
}

async fn collect_oauth_secrets(
    config: &McpServerConfig,
    secrets: &mut BTreeMap<String, String>,
) -> Result<()> {
    if let Some(store) = &config.oauth_credentials {
        let credentials = store.load().await.map_err(|_| {
            bounded_mcp_error(
                &config.name,
                "cannot read MCP credentials to redact the service response",
            )
        })?;
        if let Some(credentials) = credentials {
            fn collect(value: &Value, secrets: &mut BTreeMap<String, String>) {
                if let Value::Object(object) = value {
                    for (key, value) in object {
                        if matches!(
                            key.as_str(),
                            "access_token" | "refresh_token" | "client_secret" | "id_token"
                        ) {
                            if let Some(secret) = value.as_str() {
                                secrets
                                    .insert(format!("secret_{}", secrets.len()), secret.to_owned());
                            }
                        } else {
                            collect(value, secrets);
                        }
                    }
                }
            }
            collect(&serde_json::to_value(credentials)?, secrets);
        }
    }
    Ok(())
}

pub(crate) fn redact_environment_text(text: &str, env: &BTreeMap<String, String>) -> String {
    let mut text = text.to_owned();
    let mut values: Vec<_> = env.values().filter(|value| !value.is_empty()).collect();
    values.sort_by_key(|value| std::cmp::Reverse(value.len()));
    for value in values {
        text = text.replace(value, "[REDACTED]");
        if let Ok(encoded) = serde_json::to_string(value) {
            text = text.replace(&encoded[1..encoded.len() - 1], "[REDACTED]");
        }
    }
    text
}

fn tool_timeout_error(server_name: &str, timeout: Duration) -> AxiomError {
    AxiomError::Tool(format!(
        "MCP server `{server_name}`: tool call timed out after {} seconds; increase this server's tool_timeout_secs for longer operations",
        timeout.as_secs()
    ))
}

async fn call_with_limits(
    peer: &Peer<RoleClient>,
    request: CallToolRequestParams,
    cancellation: &CancellationToken,
    server_name: &str,
    remote_auth: Option<McpAuthentication>,
    timeout: Duration,
    deadline: tokio::time::Instant,
) -> std::result::Result<rmcp::model::CallToolResult, CallFailure> {
    if tokio::time::Instant::now() >= deadline {
        return Err(CallFailure::Timeout(tool_timeout_error(
            server_name,
            timeout,
        )));
    }
    let mut handle = tokio::select! {
        biased;
        () = cancellation.cancelled() => return Err(CallFailure::Cancelled),
        result = tokio::time::timeout_at(
            deadline,
            peer.send_cancellable_request(
                rmcp::model::ClientRequest::CallToolRequest(rmcp::model::CallToolRequest::new(request)),
                rmcp::service::PeerRequestOptions::no_options(),
            ),
        ) => match result {
            Ok(Ok(handle)) => handle,
            Ok(Err(error)) => return Err(classify_service_error(server_name, remote_auth, &error)),
            Err(_) => {
                return Err(CallFailure::Timeout(tool_timeout_error(server_name, timeout)));
            }
        },
    };
    let result = tokio::select! {
        biased;
        () = cancellation.cancelled() => Err(CallFailure::Cancelled),
        result = tokio::time::timeout_at(deadline, &mut handle.rx) => match result {
            Ok(Ok(Ok(rmcp::model::ServerResult::CallToolResult(result)))) => return Ok(result),
            Ok(Ok(Ok(_))) => return Err(CallFailure::Other(bounded_mcp_error(server_name, "unsupported tool response"))),
            Ok(Ok(Err(error))) => return Err(classify_service_error(server_name, remote_auth, &error)),
            Ok(Err(_)) => return Err(CallFailure::TransportClosed(bounded_mcp_error(server_name, "tool connection closed"))),
            Err(_) => Err(CallFailure::Timeout(tool_timeout_error(server_name, timeout))),
        },
    };
    // Notify the server instead of merely abandoning the local future. A
    // timeout never authorizes replay of an operation with an unknown outcome.
    let _ = tokio::time::timeout(
        Duration::from_secs(1),
        handle.cancel(Some("AstreaAI stopped waiting for this tool call".into())),
    )
    .await;
    result
}

pub(super) fn clean_and_truncate(input: &str, max_bytes: usize) -> String {
    let clean: String = input
        .chars()
        .filter(|character| !character.is_control() || matches!(character, '\n' | '\t'))
        .collect();
    truncate(&redact_text(&clean), max_bytes).0
}

pub(super) fn truncate(input: &str, max_bytes: usize) -> (String, bool) {
    if input.len() <= max_bytes {
        return (input.into(), false);
    }
    let mut end = max_bytes;
    while !input.is_char_boundary(end) {
        end -= 1;
    }
    (input[..end].into(), true)
}

pub(super) fn bounded_mcp_error(server: &str, error: impl std::fmt::Display) -> AxiomError {
    AxiomError::Protocol(format!(
        "MCP server `{server}`: {}",
        clean_and_truncate(&error.to_string(), MAX_DESCRIPTION_BYTES)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn namespaces_are_stable_and_restricted() {
        assert_eq!(sanitize_name("GitHub Server"), "github_server");
        assert_eq!(sanitize_name("../../bad"), "bad");
    }

    #[test]
    fn output_truncation_preserves_utf8() {
        let (output, truncated) = truncate("cherry 🌸 tree", 10);
        assert!(truncated);
        assert!(std::str::from_utf8(output.as_bytes()).is_ok());
    }

    #[test]
    fn successful_results_preserve_ordinary_text_and_filter_exact_injected_secrets() {
        let content = serde_json::json!({"result":{"content":[{"type":"text","text":"task-management flask-sqlalchemy actual-env-secret"}]}});
        let env = BTreeMap::from([("TOKEN".into(), "actual-env-secret".into())]);
        let saved = serialize_result_content(&content, &env).unwrap();
        assert!(saved.contains("task-management flask-sqlalchemy"));
        assert!(!saved.contains("actual-env-secret"));
    }

    #[test]
    fn errors_are_bounded_and_redacted() {
        let error = bounded_mcp_error("fixture", format!("axm_{}", "x".repeat(10_000)));
        let rendered = error.to_string();
        assert!(!rendered.contains("axm_"));
        assert!(rendered.len() < MAX_DESCRIPTION_BYTES + 100);
    }

    #[test]
    fn windows_cmd_mcp_shim_uses_the_absolute_system_launcher() {
        let root = tempfile::tempdir().expect("temporary root");
        let system_root = root.path().join("Windows");
        let shim = root.path().join("node-bin").join("npx.cmd");
        let arguments = vec![
            "-y".into(),
            "@modelcontextprotocol/server-filesystem".into(),
        ];

        let (launcher, launcher_arguments) =
            windows_mcp_launch(&shim, &arguments, &system_root).expect("build Windows launch");

        assert_eq!(launcher, system_root.join("System32").join("cmd.exe"));
        assert_eq!(&launcher_arguments[..4], &["/D", "/V:OFF", "/S", "/C"]);
        assert_eq!(
            launcher_arguments[4],
            format!(
                "\"\"{}\" \"-y\" \"@modelcontextprotocol/server-filesystem\"\"",
                shim.display()
            )
        );
    }

    #[test]
    fn windows_cmd_mcp_shim_rejects_expansion_bearing_arguments() {
        let error = windows_mcp_launch(
            Path::new(r"C:\nodejs\npx.cmd"),
            &["%PATH%".into()],
            Path::new(r"C:\Windows"),
        )
        .expect_err("percent expansion must be rejected");

        assert!(error.to_string().contains("cannot contain quotes"));
    }

    fn encoded_test_image(format: image::ImageFormat) -> String {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        let mut bytes = Vec::new();
        let rgba = image::RgbaImage::from_pixel(16, 12, image::Rgba([10, 180, 90, 255]));
        if format == image::ImageFormat::Jpeg {
            image::DynamicImage::ImageRgba8(rgba)
                .to_rgb8()
                .write_to(&mut std::io::Cursor::new(&mut bytes), format)
                .expect("encode jpeg");
        } else {
            image::DynamicImage::ImageRgba8(rgba)
                .write_to(&mut std::io::Cursor::new(&mut bytes), format)
                .expect("encode png");
        }
        STANDARD.encode(bytes)
    }

    #[tokio::test]
    async fn mcp_image_and_embedded_blob_results_extract_vision_copies_and_strip_base64() {
        let png_b64 = encoded_test_image(image::ImageFormat::Png);
        let wrapped_png_b64 = format!("{}\n{}", &png_b64[..12], &png_b64[12..]);
        let jpg_b64 = encoded_test_image(image::ImageFormat::Jpeg);
        let svg_b64 = "PHN2Zy8+";

        let call_result = rmcp::model::CallToolResult::success(vec![
            ContentBlock::text("before image"),
            ContentBlock::image(wrapped_png_b64, "image/png; charset=binary"),
            ContentBlock::resource(ResourceContents::BlobResourceContents {
                uri: "file:///shot.jpg".into(),
                mime_type: Some("image/jpg".into()),
                blob: jpg_b64.clone(),
                meta: None,
            }),
            ContentBlock::image(svg_b64, "image/svg+xml"),
            ContentBlock::image("bm90LWEtcG5n", "image/png"),
            ContentBlock::text("after image"),
        ]);

        let catalog = crate::image_tool::ImageCatalog::default();
        let (sanitized, images) =
            prepare_mcp_result(call_result, &catalog, &CancellationToken::new())
                .await
                .expect("prepare mcp result");

        assert_eq!(images.len(), 2);
        assert!(images.iter().all(|img| img.mime_type == "image/webp"));

        let text = serde_json::to_string_pretty(&sanitized).expect("serialize");
        assert!(text.contains("before image"));
        assert!(text.contains("after image"));
        assert!(!text.contains(&png_b64));
        assert!(!text.contains(&jpg_b64));
        assert!(!text.contains(svg_b64));
        assert!(!text.contains("bm90LWEtcG5n"));

        let blocks = sanitized["content"].as_array().expect("content array");
        assert_eq!(blocks[1]["visualObservationIndex"], 1);
        assert_eq!(blocks[1]["mimeType"], "image/png");
        assert_eq!(blocks[2]["resource"]["uri"], "file:///shot.jpg");
        assert_eq!(blocks[2]["resource"]["visualObservationIndex"], 2);
        assert_eq!(blocks[2]["resource"]["mimeType"], "image/jpeg");
        assert!(
            blocks[3]["omittedReason"]
                .as_str()
                .unwrap()
                .contains("unsupported")
        );
        assert!(
            blocks[4]["omittedReason"]
                .as_str()
                .unwrap()
                .contains("invalid")
        );
    }

    #[tokio::test]
    async fn mcp_image_extraction_enforces_per_call_image_cap() {
        let png_b64 = encoded_test_image(image::ImageFormat::Png);
        let blocks = (0..(MAX_MCP_RESULT_IMAGES + 2))
            .map(|_| ContentBlock::image(png_b64.clone(), "image/png"))
            .collect();
        let call_result = rmcp::model::CallToolResult::success(blocks);
        let catalog = crate::image_tool::ImageCatalog::default();
        let (sanitized, images) =
            prepare_mcp_result(call_result, &catalog, &CancellationToken::new())
                .await
                .expect("prepare capped result");

        assert_eq!(images.len(), MAX_MCP_RESULT_IMAGES);
        let text = serde_json::to_string(&sanitized).expect("serialize");
        assert!(!text.contains(&png_b64));
        let entries = sanitized["content"].as_array().expect("array");
        assert!(
            entries[MAX_MCP_RESULT_IMAGES]["omittedReason"]
                .as_str()
                .unwrap()
                .contains("maximum images")
        );
    }

    #[test]
    fn mcp_public_name_stays_within_inference_limit_without_collisions() {
        assert_eq!(
            mcp_public_name("sume", "assets_search"),
            "mcp__sume__assets_search"
        );

        let long_a = mcp_public_name(
            "very_long_remote_mcp_service_name",
            "extremely_long_tool_name_that_exceeds_sixty_four_characters_alpha",
        );
        let long_b = mcp_public_name(
            "very_long_remote_mcp_service_name",
            "extremely_long_tool_name_that_exceeds_sixty_four_characters_beta",
        );
        assert!(long_a.len() <= axiom_inference::MAX_FUNCTION_NAME_CHARS);
        assert!(long_b.len() <= axiom_inference::MAX_FUNCTION_NAME_CHARS);
        assert_ne!(long_a, long_b);
        assert!(long_a.starts_with("mcp__very_long_remote_mcp_service_name__"));
        assert!(
            long_a
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        );

        // Even a 48-character server slug stays bounded at <= 64 chars.
        let max_server = "a".repeat(48);
        let max_server_tool = mcp_public_name(&max_server, "very_long_operation_name");
        assert!(max_server_tool.len() <= axiom_inference::MAX_FUNCTION_NAME_CHARS);
        assert!(max_server_tool.starts_with("mcp__"));
    }

    #[tokio::test]
    async fn search_mcp_tools_matches_keywords_and_records_activated_names() {
        let activated = Arc::new(std::sync::Mutex::new(Vec::new()));
        let entries = vec![
            DeferredMcpEntry {
                public_name: "mcp__sume__assets_search".into(),
                server_display: "Sume".into(),
                server_slug: "sume".into(),
                remote_name: "assets_search".into(),
                description: "Search generation history and assets library".into(),
                param_names: vec![],
            },
            DeferredMcpEntry {
                public_name: "mcp__sume__archive_project".into(),
                server_display: "Sume".into(),
                server_slug: "sume".into(),
                remote_name: "archive_project".into(),
                description: "Archive a project".into(),
                param_names: vec![],
            },
        ];
        let tool = SearchMcpTools::new(entries, Arc::clone(&activated));
        let context = ToolContext {
            session_id: crate::app::SessionId::new(),
            model_id: "test".into(),
            cwd: std::env::temp_dir(),
            permission_profile: crate::app::PermissionProfile::Web,
            free_tier: false,
            images: crate::image_tool::ImageCatalog::default(),
            videos: crate::video_tool::VideoCatalog::default(),
            progress: None,
        };
        let result = tool
            .execute(
                &context,
                json!({"query": "sume history", "limit": 5}),
                CancellationToken::new(),
            )
            .await
            .expect("search");
        assert!(result.success);
        let parsed: Value = serde_json::from_str(&result.content).expect("json");
        assert_eq!(
            parsed["loaded_tools"][0]["name"],
            "mcp__sume__assets_search"
        );
        assert!(
            activated
                .lock()
                .unwrap()
                .contains(&"mcp__sume__assets_search".to_string())
        );
    }
}
