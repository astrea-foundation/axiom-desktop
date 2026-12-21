mod http;

use std::{
    collections::{BTreeMap, HashSet},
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
use axiom_acp_extension::McpAuthentication;
use rmcp::{
    RoleClient, ServiceExt as _,
    model::{
        CallToolRequestParams, ContentBlock, JsonObject, ResourceContents, Tool as RemoteTool,
    },
    service::{
        ClientInitializeError, RunningService, ServiceError, serve_client_with_lifecycle_and_ct,
    },
    transport::TokioChildProcess,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use tokio::sync::{Mutex, RwLock};
use tokio_util::sync::CancellationToken;

use crate::{
    AxiomError, Result,
    audit::redact_text,
    config::McpServerConfig,
    policy::{Effect, ToolAccess},
    tools::{Tool, ToolContext, ToolResult},
};

type McpService = RunningService<RoleClient, ()>;
type OAuthManager = tokio::sync::Mutex<rmcp::transport::auth::AuthorizationManager>;
type OAuthManagerSlot = Arc<tokio::sync::Mutex<std::sync::Weak<OAuthManager>>>;
type OAuthManagers = std::sync::Mutex<BTreeMap<String, OAuthManagerSlot>>;
static OAUTH_MANAGERS: std::sync::OnceLock<OAuthManagers> = std::sync::OnceLock::new();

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

async fn connect_remote(
    config: &McpServerConfig,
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
    let mut transport_config = StreamableHttpClientTransportConfig::with_uri(remote.url.clone())
        .max_sse_event_size(1024 * 1024)
        .reinit_on_expired_session(false);
    let lifecycle = ClientLifecycleMode::Auto {
        preferred_versions: vec![ProtocolVersion::V_2026_07_28, ProtocolVersion::V_2025_11_25],
        legacy_version: Some(ProtocolVersion::V_2025_11_25),
    };
    let http = http::BoundedHttpClient(crate::desktop_mcp::remote::http_client()?);
    let service = if remote.auth == McpAuthentication::Oauth {
        let manager = shared_oauth_manager(config, remote).await?;
        let client = http::SafeOAuthHttpClient::new(http, manager);
        let transport = StreamableHttpClientTransport::with_client(client, transport_config);
        serve_client_with_lifecycle_and_ct((), transport, lifecycle, cancellation.child_token())
            .await
    } else {
        if remote.auth == McpAuthentication::Bearer {
            let token = config
                .env
                .get(crate::desktop_mcp::remote::BEARER_KEY)
                .ok_or_else(|| bounded_mcp_error(&config.name, "MCP API token is missing"))?;
            transport_config = transport_config.auth_header(token);
        }
        let transport = StreamableHttpClientTransport::with_client(http, transport_config);
        serve_client_with_lifecycle_and_ct((), transport, lifecycle, cancellation.child_token())
            .await
    }
    .map_err(|error| {
        let mapped = classify_initialize_error(&config.name, remote.auth, &error);
        match mapped {
            AxiomError::Protocol(msg) => {
                AxiomError::Protocol(redact_environment_text(&msg, &config.env))
            }
            AxiomError::Config(msg) => {
                AxiomError::Config(redact_environment_text(&msg, &config.env))
            }
            other => other,
        }
    })?;
    Ok(ConnectedMcp {
        service,
        process_group: None,
    })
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
}

const MIN_OUTPUT_BYTES: usize = 1024;
const MAX_SCHEMA_BYTES: usize = 128 * 1024;
const MAX_DESCRIPTION_BYTES: usize = 4 * 1024;
const MAX_MCP_RESULT_IMAGES: usize = axiom_inference::MAX_ATTACHMENTS;
const MCP_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone, Debug, PartialEq)]
struct ToolDescriptor {
    remote_name: String,
    description: String,
    schema: Value,
}

struct ConnectionState {
    service: Arc<McpService>,
    generation: u64,
    descriptors: BTreeMap<String, ToolDescriptor>,
    _process_group: Option<crate::process_env::ProcessGroupGuard>,
}

struct McpConnection {
    config: McpServerConfig,
    state: RwLock<ConnectionState>,
    reconnect: Mutex<()>,
    next_generation: AtomicU64,
    process_groups: crate::process_env::ProcessGroupRegistry,
    shutting_down: AtomicBool,
}

impl McpConnection {
    fn new(
        config: McpServerConfig,
        connected: ConnectedMcp,
        process_groups: crate::process_env::ProcessGroupRegistry,
        descriptors: BTreeMap<String, ToolDescriptor>,
    ) -> Self {
        Self {
            config,
            state: RwLock::new(ConnectionState {
                service: Arc::new(connected.service),
                generation: 1,
                descriptors,
                _process_group: connected.process_group,
            }),
            reconnect: Mutex::new(()),
            next_generation: AtomicU64::new(2),
            process_groups,
            shutting_down: AtomicBool::new(false),
        }
    }

    async fn current(&self) -> (Arc<McpService>, u64) {
        let state = self.state.read().await;
        (state.service.clone(), state.generation)
    }

    async fn verified_current(
        &self,
        expected_name: &str,
        expected_schema: &Value,
    ) -> Result<(Arc<McpService>, u64)> {
        let state = self.state.read().await;
        verify_reconnected_tool(
            &state.descriptors,
            &self.config.name,
            expected_name,
            expected_schema,
        )?;
        Ok((state.service.clone(), state.generation))
    }

    async fn invalidate_if_current(&self, failed: &Arc<McpService>) {
        let current = self.current().await;
        if Arc::ptr_eq(&current.0, failed) {
            current.0.cancellation_token().cancel();
        }
    }

    async fn healthy_service(
        &self,
        expected_name: &str,
        expected_schema: &Value,
        cancellation: &CancellationToken,
    ) -> Result<(Arc<McpService>, u64)> {
        if self.shutting_down.load(Ordering::Acquire) || cancellation.is_cancelled() {
            return Err(AxiomError::Cancelled);
        }
        let current = self.current().await;
        if !connection_closed(&current.0) {
            return self.verified_current(expected_name, expected_schema).await;
        }
        self.reconnect_if_current(&current.0, expected_name, expected_schema, cancellation)
            .await
    }

    async fn reconnect_if_current(
        &self,
        failed: &Arc<McpService>,
        expected_name: &str,
        expected_schema: &Value,
        cancellation: &CancellationToken,
    ) -> Result<(Arc<McpService>, u64)> {
        let _guard = tokio::select! {
            biased;
            () = cancellation.cancelled() => return Err(AxiomError::Cancelled),
            guard = self.reconnect.lock() => guard,
        };
        if self.shutting_down.load(Ordering::Acquire) || cancellation.is_cancelled() {
            return Err(AxiomError::Cancelled);
        }
        let current = self.current().await;
        if !Arc::ptr_eq(&current.0, failed) && !connection_closed(&current.0) {
            return self.verified_current(expected_name, expected_schema).await;
        }

        let connected = connect(&self.config, &self.process_groups, cancellation).await?;
        let service = Arc::new(connected.service);
        let descriptors = match discover_tools(
            &service,
            &self.config.name,
            self.config.remote.as_ref().map(|r| r.auth),
            cancellation,
        )
        .await
        {
            Ok(descriptors) => descriptors,
            Err(error) => {
                service.cancellation_token().cancel();
                return Err(error);
            }
        };
        if let Err(error) = verify_reconnected_tool(
            &descriptors,
            &self.config.name,
            expected_name,
            expected_schema,
        ) {
            service.cancellation_token().cancel();
            return Err(error);
        }
        if self.shutting_down.load(Ordering::Acquire) || cancellation.is_cancelled() {
            service.cancellation_token().cancel();
            return Err(AxiomError::Cancelled);
        }
        let generation = self.next_generation.fetch_add(1, Ordering::Relaxed);
        let mut state = self.state.write().await;
        *state = ConnectionState {
            service: service.clone(),
            generation,
            descriptors,
            _process_group: connected.process_group,
        };
        Ok((service, generation))
    }

    async fn shutdown(&self) {
        if self.shutting_down.swap(true, Ordering::AcqRel) {
            return;
        }
        // Serialize against reconnect so no replacement process can be
        // installed after the final registry drain.
        let _reconnect = self.reconnect.lock().await;
        self.state
            .read()
            .await
            .service
            .cancellation_token()
            .cancel();
        self.process_groups.terminate_all();
    }
}

pub async fn connect_tools(
    configs: &[McpServerConfig],
    max_output_bytes: usize,
) -> Result<Vec<Arc<dyn Tool>>> {
    connect_tools_cancellable(configs, max_output_bytes, &CancellationToken::new()).await
}

pub(crate) async fn connect_tools_cancellable(
    configs: &[McpServerConfig],
    max_output_bytes: usize,
    cancellation: &CancellationToken,
) -> Result<Vec<Arc<dyn Tool>>> {
    let mut adapters: Vec<Arc<dyn Tool>> = Vec::new();
    let mut connections: Vec<Arc<McpConnection>> = Vec::new();
    let mut public_names = HashSet::new();
    let outcome: Result<()> = async {
        for config in configs {
            if cancellation.is_cancelled() {
                return Err(AxiomError::Cancelled);
            }
            validate_server_config(config)?;
            let process_groups = crate::process_env::ProcessGroupRegistry::default();
            let connected = connect(config, &process_groups, cancellation).await?;
            let descriptors = match discover_tools(
                &connected.service,
                &config.name,
                config.remote.as_ref().map(|r| r.auth),
                cancellation,
            )
            .await
            {
                Ok(descriptors) => descriptors,
                Err(error) => {
                    connected.service.cancellation_token().cancel();
                    drop(connected.process_group);
                    return Err(error);
                }
            };
            let connection = Arc::new(McpConnection::new(
                config.clone(),
                connected,
                process_groups,
                descriptors.clone(),
            ));
            connections.push(connection.clone());
            let mut secrets = config.env.clone();
            collect_oauth_secrets(config, &mut secrets).await?;

            for descriptor in descriptors.into_values() {
                let public_name = mcp_public_name(&config.name, &descriptor.remote_name);
                if !public_names.insert(public_name.clone()) {
                    return Err(AxiomError::Protocol(format!(
                        "duplicate MCP tool namespace `{public_name}`"
                    )));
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
                    connection: connection.clone(),
                    max_output_bytes: max_output_bytes.max(MIN_OUTPUT_BYTES),
                    tool_timeout: Duration::from_secs(config.tool_timeout_secs),
                }));
            }
        }
        Ok(())
    }
    .await;
    if let Err(error) = outcome {
        for connection in connections {
            connection.shutdown().await;
        }
        return Err(error);
    }
    Ok(adapters)
}

async fn connect(
    config: &McpServerConfig,
    process_groups: &crate::process_env::ProcessGroupRegistry,
    cancellation: &CancellationToken,
) -> Result<ConnectedMcp> {
    if cancellation.is_cancelled() {
        return Err(AxiomError::Cancelled);
    }
    if config.remote.is_some() {
        return tokio::select! {
            biased;
            () = cancellation.cancelled() => Err(AxiomError::Cancelled),
            result = tokio::time::timeout(MCP_REQUEST_TIMEOUT, connect_remote(config, cancellation)) => {
                result.map_err(|_| bounded_mcp_error(&config.name, "remote initialization timed out"))?
            }
        };
    }
    let mut command = configured_command(config)?;
    crate::process_env::apply_sanitized_environment(&mut command);
    command.envs(&config.env);
    command.stdin(Stdio::null());
    #[cfg(unix)]
    command.process_group(0);
    let transport = TokioChildProcess::builder(command)
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| {
            bounded_mcp_error(
                &config.name,
                format!("cannot start configured process: {error}"),
            )
        })?
        .0;
    // The lease is armed before initialization can await. Runtime teardown,
    // initialization timeout, reconnect replacement, and ACP EOF therefore
    // all terminate the MCP server's complete process group.
    let process_group = process_groups.register(transport.id());
    let service = tokio::select! {
        biased;
        () = cancellation.cancelled() => return Err(AxiomError::Cancelled),
        result = tokio::time::timeout(
            MCP_REQUEST_TIMEOUT,
            ().serve_with_ct(transport, cancellation.child_token()),
        ) => result
            .map_err(|_| bounded_mcp_error(&config.name, "initialization timed out"))?
            .map_err(|error| bounded_mcp_error(&config.name, error))?,
    };
    Ok(ConnectedMcp {
        service,
        process_group: Some(process_group),
    })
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
    service: &McpService,
    server_name: &str,
    remote_auth: Option<McpAuthentication>,
    cancellation: &CancellationToken,
) -> Result<BTreeMap<String, ToolDescriptor>> {
    let tools = tokio::select! {
        biased;
        () = cancellation.cancelled() => return Err(AxiomError::Cancelled),
        result = tokio::time::timeout(MCP_REQUEST_TIMEOUT, async {
            let mut tools = Vec::new();
            let mut cursor = None;
            let mut seen = HashSet::new();
            loop {
                let page = service
                    .list_tools(Some(
                        rmcp::model::PaginatedRequestParams::default().with_cursor(cursor),
                    ))
                    .await
                    .map_err(|error| {
                        classify_service_error(server_name, remote_auth, &error).into_axiom_error()
                    })?;
                if tools.len() + page.tools.len() > 512 {
                    return Err(bounded_mcp_error(
                        server_name,
                        "discovery exceeds 512 tools",
                    ));
                }
                tools.extend(page.tools);
                let Some(next) = page.next_cursor else {
                    return Ok(tools);
                };
                if next.len() > 4096 || seen.len() >= 512 || !seen.insert(next.clone()) {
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

/// Name of the built-in read-only metadata tool used when connected MCP
/// servers advertise more tools than fit inline in one inference request.
pub(crate) const SEARCH_MCP_TOOLS_NAME: &str = "search_mcp_tools";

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

#[derive(Clone, Debug)]
pub(crate) struct DeferredMcpEntry {
    pub public_name: String,
    pub server_display: String,
    pub server_slug: String,
    pub remote_name: String,
    pub description: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SearchMcpToolsArgs {
    query: String,
    #[serde(default)]
    server: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
}

/// Pure local metadata search over MCP tools already enabled for this turn.
/// Matched tool names are recorded so `AgentEngine` activates their full JSON
/// schemas into the next inference request while staying within `MAX_TOOLS`.
pub(crate) struct SearchMcpTools {
    entries: Arc<Vec<DeferredMcpEntry>>,
    activated: Arc<std::sync::Mutex<Vec<String>>>,
}

impl SearchMcpTools {
    #[must_use]
    pub(crate) fn new(
        entries: Vec<DeferredMcpEntry>,
        activated: Arc<std::sync::Mutex<Vec<String>>>,
    ) -> Self {
        Self {
            entries: Arc::new(entries),
            activated,
        }
    }
}

fn tokenize_search_query(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .map(str::to_ascii_lowercase)
        .filter(|token| !token.is_empty())
        .collect()
}

fn score_deferred_entry(entry: &DeferredMcpEntry, query_lower: &str, tokens: &[String]) -> u32 {
    if query_lower.is_empty() || query_lower == "*" {
        return 1;
    }
    let remote_lower = entry.remote_name.to_ascii_lowercase();
    let public_lower = entry.public_name.to_ascii_lowercase();
    let server_lower = entry.server_display.to_ascii_lowercase();
    let slug_lower = entry.server_slug.to_ascii_lowercase();
    let desc_lower = entry.description.to_ascii_lowercase();
    let mut score = 0_u32;
    if remote_lower == query_lower || public_lower == query_lower {
        score = score.saturating_add(120);
    } else if remote_lower.contains(query_lower) || public_lower.contains(query_lower) {
        score = score.saturating_add(50);
    }
    if server_lower == query_lower || slug_lower == query_lower {
        score = score.saturating_add(30);
    }
    for token in tokens {
        if remote_lower == *token {
            score = score.saturating_add(40);
        } else if remote_lower.contains(token) || public_lower.contains(token) {
            score = score.saturating_add(18);
        }
        if server_lower.contains(token) || slug_lower.contains(token) {
            score = score.saturating_add(10);
        }
        if desc_lower.contains(token) {
            score = score.saturating_add(6);
        }
    }
    score
}

#[async_trait]
impl Tool for SearchMcpTools {
    fn name(&self) -> &'static str {
        SEARCH_MCP_TOOLS_NAME
    }

    fn access(&self) -> ToolAccess {
        ToolAccess::Read
    }

    fn description(&self) -> &'static str {
        "Search enabled MCP tools by keyword or server name and load their full schemas so you can call them directly on the next step. Pass query \"*\" to browse available tools."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["query"],
            "properties": {
                "query": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 200,
                    "description": "Keywords, tool name, or \"*\" to browse enabled MCP tools."
                },
                "server": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 128,
                    "description": "Optional MCP server name to narrow the search."
                },
                "limit": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": 25,
                    "description": "Maximum number of matching tools to load (default 15, max 25)."
                }
            }
        })
    }

    fn effects(&self, _context: &ToolContext, arguments: &Value) -> Result<Vec<Effect>> {
        let _: SearchMcpToolsArgs = serde_json::from_value(arguments.clone()).map_err(|error| {
            AxiomError::Tool(format!("invalid search_mcp_tools arguments: {error}"))
        })?;
        Ok(Vec::new())
    }

    async fn execute(
        &self,
        _context: &ToolContext,
        arguments: Value,
        _cancellation: CancellationToken,
    ) -> Result<ToolResult> {
        let args: SearchMcpToolsArgs = serde_json::from_value(arguments).map_err(|error| {
            AxiomError::Tool(format!("invalid search_mcp_tools arguments: {error}"))
        })?;
        let limit = args.limit.unwrap_or(15).clamp(1, 25);
        let server_filter = args
            .server
            .as_deref()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        let query_trimmed = args.query.trim();
        let query_lower = query_trimmed.to_ascii_lowercase();
        let tokens = tokenize_search_query(query_trimmed);

        let candidates: Vec<&DeferredMcpEntry> = self
            .entries
            .iter()
            .filter(|entry| {
                server_filter.as_deref().is_none_or(|filter| {
                    entry.server_slug.contains(filter)
                        || entry.server_display.to_ascii_lowercase().contains(filter)
                })
            })
            .collect();

        let mut scored: Vec<(u32, &DeferredMcpEntry)> = candidates
            .iter()
            .filter_map(|entry| {
                let score = score_deferred_entry(entry, &query_lower, &tokens);
                (score > 0).then_some((score, *entry))
            })
            .collect();
        scored.sort_by(|left, right| {
            right
                .0
                .cmp(&left.0)
                .then_with(|| left.1.public_name.cmp(&right.1.public_name))
        });

        let fallback = scored.is_empty();
        let chosen: Vec<&DeferredMcpEntry> = if fallback {
            candidates.iter().copied().take(limit).collect()
        } else {
            scored.iter().take(limit).map(|(_, entry)| *entry).collect()
        };

        {
            let mut active = self
                .activated
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for entry in &chosen {
                active.push(entry.public_name.clone());
            }
        }

        let loaded_tools: Vec<Value> = chosen
            .iter()
            .map(|entry| {
                json!({
                    "name": entry.public_name,
                    "server": entry.server_display,
                    "remote_name": entry.remote_name,
                    "description": clean_and_truncate(&entry.description, 280),
                })
            })
            .collect();
        let payload = json!({
            "query": query_trimmed,
            "total_available_tools": candidates.len(),
            "matched_count": if fallback { 0 } else { scored.len() },
            "loaded_count": loaded_tools.len(),
            "fallback_sample": fallback,
            "loaded_tools": loaded_tools,
            "note": if fallback {
                "No exact keyword matches; loaded a sample of available tools. Try broader keywords or query \"*\" to browse."
            } else {
                "Matched tools are now loaded with their full schemas and can be called directly in your next step."
            }
        });
        Ok(ToolResult::success(serde_json::to_string_pretty(&payload)?))
    }
}

fn connection_closed(service: &McpService) -> bool {
    service.is_closed() || service.peer().is_transport_closed()
}

struct McpTool {
    public_name: String,
    remote_name: String,
    server_name: String,
    description: String,
    schema: Value,
    trusted_read_only: bool,
    connection: Arc<McpConnection>,
    max_output_bytes: usize,
    tool_timeout: Duration,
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
        if cancellation.is_cancelled() {
            return Err(AxiomError::Cancelled);
        }
        let mut secrets = self.connection.config.env.clone();
        collect_oauth_secrets(&self.connection.config, &mut secrets).await?;
        let remote_auth = self.connection.config.remote.as_ref().map(|r| r.auth);
        let outcome = async {
            let arguments: JsonObject = arguments
                .as_object()
                .cloned()
                .ok_or_else(|| AxiomError::Tool("MCP arguments must be an object".into()))?;
            // The configured deadline belongs to the logical call. A reconnect,
            // schema check or safe retry must fit inside the original budget.
            let deadline = tokio::time::Instant::now() + self.tool_timeout;
            let timed_out = |_| tool_timeout_error(&self.server_name, self.tool_timeout);
            let (mut service, mut generation) = tokio::time::timeout_at(
                deadline,
                self.connection.healthy_service(&self.remote_name, &self.schema, &cancellation),
            ).await.map_err(timed_out)??;
            let request = || {
                CallToolRequestParams::new(self.remote_name.clone()).with_arguments(arguments.clone())
            };

            let first = call_with_limits(
                &service,
                request(),
                &cancellation,
                &self.server_name,
                remote_auth,
                self.tool_timeout,
                deadline,
            ).await;
            let result = match first {
                Ok(result) => result,
                Err(CallFailure::Cancelled) => return Err(AxiomError::Cancelled),
                Err(_) if cancellation.is_cancelled() => return Err(AxiomError::Cancelled),
                // Expiry of the call deadline leaves an unknown outcome. Never
                // retry it, even if the connection also closed.
                Err(CallFailure::Timeout(error)) => return Err(error),
                Err(error) if matches!(error, CallFailure::SessionExpired) || connection_closed(&service) => {
                    let expired = matches!(error, CallFailure::SessionExpired);
                    if expired {
                        self.connection.invalidate_if_current(&service).await;
                    }
                    if !self.trusted_read_only {
                        let cause = if expired {
                            "remote session expired (HTTP 404)".to_owned()
                        } else {
                            format!("connection closed: {}", error.into_axiom_error())
                        };
                        return Err(bounded_mcp_error(
                            &self.server_name,
                            format!(
                                "{cause} during side-effecting tool `{}`; outcome is unknown and the call was not retried; the next call will start a new session",
                                self.remote_name
                            ),
                        ));
                    }
                    (service, generation) = tokio::time::timeout_at(
                        deadline,
                        self.connection.reconnect_if_current(
                            &service,
                            &self.remote_name,
                            &self.schema,
                            &cancellation,
                        ),
                    ).await.map_err(timed_out)??;
                    let retry = call_with_limits(
                        &service,
                        request(),
                        &cancellation,
                        &self.server_name,
                        remote_auth,
                        self.tool_timeout,
                        deadline,
                    ).await;
                    if matches!(retry, Err(CallFailure::SessionExpired)) {
                        self.connection.invalidate_if_current(&service).await;
                    }
                    retry.map_err(|retry_error| match retry_error {
                        CallFailure::Cancelled => AxiomError::Cancelled,
                        other => bounded_mcp_error(
                            &self.server_name,
                            format!("read-only retry failed after reconnect: {}", other.into_axiom_error()),
                        ),
                    })?
                }
                Err(error) => return Err(error.into_axiom_error()),
            };

            let success = result.is_error != Some(true);
            let (sanitized_result, images) =
                prepare_mcp_result(result, &context.images, &cancellation).await?;
            let envelope = serde_json::json!({
                "server": self.server_name,
                "tool": self.remote_name,
                "connection_generation": generation,
                "content_trust": "untrusted MCP result",
                "result": sanitized_result,
            });
            // Extend the pre-call secret map so both pre-refresh and refreshed
            // OAuth tokens are redacted from the response.
            collect_oauth_secrets(&self.connection.config, &mut secrets).await?;
            let serialized = serialize_result_content(&envelope, &secrets)?;
            let (output, truncated) = truncate(&serialized, self.max_output_bytes);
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
        collect_oauth_secrets(&self.connection.config, &mut secrets).await?;
        match outcome {
            Err(AxiomError::Cancelled) => Err(AxiomError::Cancelled),
            Err(error) => Err(AxiomError::Tool(redact_environment_text(
                &error.to_string(),
                &secrets,
            ))),
            Ok(result) => Ok(result),
        }
    }
}

fn serialize_result_content(envelope: &Value, env: &BTreeMap<String, String>) -> Result<String> {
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

fn is_image_mime(raw: &str) -> bool {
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

async fn prepare_mcp_image_block(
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
    service: &McpService,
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
            service.peer().send_cancellable_request(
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

fn clean_and_truncate(input: &str, max_bytes: usize) -> String {
    let clean: String = input
        .chars()
        .filter(|character| !character.is_control() || matches!(character, '\n' | '\t'))
        .collect();
    truncate(&redact_text(&clean), max_bytes).0
}

fn truncate(input: &str, max_bytes: usize) -> (String, bool) {
    if input.len() <= max_bytes {
        return (input.into(), false);
    }
    let mut end = max_bytes;
    while !input.is_char_boundary(end) {
        end -= 1;
    }
    (input[..end].into(), true)
}

fn bounded_mcp_error(server: &str, error: impl std::fmt::Display) -> AxiomError {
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
            },
            DeferredMcpEntry {
                public_name: "mcp__sume__archive_project".into(),
                server_display: "Sume".into(),
                server_slug: "sume".into(),
                remote_name: "archive_project".into(),
                description: "Archive a project".into(),
            },
        ];
        let tool = SearchMcpTools::new(entries, Arc::clone(&activated));
        let context = ToolContext {
            session_id: crate::app::SessionId::new(),
            model_id: "test".into(),
            cwd: std::env::temp_dir(),
            permission_profile: crate::app::PermissionProfile::Web,
            images: crate::image_tool::ImageCatalog::default(),
            videos: crate::video_tool::VideoCatalog::default(),
            progress: None,
            free_tier: false,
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
