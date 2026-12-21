//! Warm, session-scoped MCP connection pool with lazy catalog-backed turns,
//! parallel `JoinSet` initialization, per-server timeouts, `required` fault
//! isolation, and idle eviction.

use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
    time::{Duration, Instant},
};

use async_trait::async_trait;
use axiom_acp_extension::{DesktopMcpPrompt, McpToolSource};
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use crate::{
    AxiomError, Result,
    app::SessionId,
    config::McpServerConfig,
    desktop_mcp::CatalogToolEntry,
    policy::{Effect, ToolAccess},
    tools::{Tool, ToolContext, ToolResult},
};

use super::{
    MIN_OUTPUT_BYTES, McpConnection, ToolDescriptor, connect_and_discover,
    execute_tool_on_connection,
    handler::{McpElicitationGuard, McpElicitationRouter, TurnElicitationBinding},
};

const MAX_PARALLEL_CONNECTS: usize = 8;
const IDLE_EVICTION_TTL: Duration = Duration::from_secs(600);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct PoolKey {
    session_id: SessionId,
    server_name: String,
    fingerprint: String,
}

struct PooledEntry {
    connection: Arc<McpConnection>,
    last_used: Instant,
}

/// Result of a parallel multi-server connection batch (with `required` fault isolation).
pub struct ConnectBatchOutcome {
    pub tools: Vec<Arc<dyn Tool>>,
    pub resource_servers: BTreeMap<String, McpServerConfig>,
    #[allow(dead_code)]
    pub prompts: BTreeMap<String, Vec<DesktopMcpPrompt>>,
    pub warnings: Vec<String>,
}

/// Full inspection outcome returned by `Action::Test` or `axiomcli mcp test`.
pub struct ServerTestSummary {
    pub tools: Vec<CatalogToolEntry>,
    pub prompts: Vec<DesktopMcpPrompt>,
    pub supports_resources: bool,
    pub transport_used: String,
}

pub(crate) fn config_fingerprint(config: &McpServerConfig) -> String {
    let mut hasher = Sha256::new();
    hasher.update(config.name.as_bytes());
    hasher.update(b"\0");
    hasher.update(config.command.as_bytes());
    for arg in &config.args {
        hasher.update(b"\0");
        hasher.update(arg.as_bytes());
    }
    if let Some(cwd) = &config.cwd {
        hasher.update(b"\0cwd=");
        hasher.update(cwd.to_string_lossy().as_bytes());
    }
    if let Some(remote) = &config.remote {
        hasher.update(b"\0remote=");
        hasher.update(remote.url.as_bytes());
        hasher.update(format!("{:?}", remote.auth).as_bytes());
        if let Some(cid) = &remote.client_id {
            hasher.update(cid.as_bytes());
        }
        if let Some(cm) = &remote.client_metadata_url {
            hasher.update(cm.as_bytes());
        }
        if remote.legacy_sse {
            hasher.update(b"sse");
        }
        for (k, v) in &remote.http_headers {
            hasher.update(k.as_bytes());
            hasher.update(b"=");
            hasher.update(v.as_bytes());
        }
    }
    for (k, v) in &config.http_headers {
        hasher.update(k.as_bytes());
        hasher.update(b"=");
        hasher.update(v.as_bytes());
    }
    if let Some(id) = &config.oauth_identity {
        hasher.update(b"\0oauth=");
        hasher.update(id.as_bytes());
    }
    for (k, v) in &config.env {
        hasher.update(b"\0env:");
        hasher.update(k.as_bytes());
        hasher.update(b"=");
        hasher.update(Sha256::digest(v.as_bytes()));
    }
    for (k, v) in &config.secret_headers {
        hasher.update(b"\0sh:");
        hasher.update(k.as_bytes());
        hasher.update(b"=");
        hasher.update(Sha256::digest(v.as_bytes()));
    }
    format!("{:x}", hasher.finalize())
}

/// Warm, session-scoped MCP connection pool owned by `AgentEngine`.
///
/// Connections stay warm across consecutive turns inside a thread and are
/// shut down gracefully on MCP revision change, thread deletion, account
/// switch, idle expiry, or runtime shutdown.
pub struct McpConnectionPool {
    entries: Mutex<HashMap<PoolKey, PooledEntry>>,
    connecting: Mutex<HashMap<PoolKey, Arc<Mutex<()>>>>,
    /// Turns in different sessions run at the same time, so each session's
    /// servers must ask their questions in that session only.
    elicitation_routers: std::sync::Mutex<HashMap<SessionId, McpElicitationRouter>>,
    /// Owns servers connected before any session exists (CLI startup). Every
    /// session uses them, one turn at a time.
    startup_session: std::sync::OnceLock<SessionId>,
}

impl Default for McpConnectionPool {
    fn default() -> Self {
        Self::new()
    }
}

impl McpConnectionPool {
    #[must_use]
    pub fn new() -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
            connecting: Mutex::new(HashMap::new()),
            elicitation_routers: std::sync::Mutex::new(HashMap::new()),
            startup_session: std::sync::OnceLock::new(),
        }
    }

    pub(super) fn startup_session(&self) -> SessionId {
        self.startup_session.get_or_init(SessionId::new).clone()
    }

    fn elicitation_router(&self, session_id: &SessionId) -> McpElicitationRouter {
        let mut routers = self
            .elicitation_routers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        routers.retain(|id, router| id == session_id || router.in_use());
        routers.entry(session_id.clone()).or_default().clone()
    }

    pub(crate) fn bind_turn_elicitation(
        &self,
        session_id: &SessionId,
        binding: &TurnElicitationBinding,
    ) -> Vec<McpElicitationGuard> {
        std::iter::once(session_id)
            .chain(self.startup_session.get())
            .map(|id| self.elicitation_router(id).bind(binding.clone()))
            .collect()
    }

    /// Return an existing healthy warm connection for `(session_id, config)`,
    /// or lazily establish one and verify any pinned `expected_schemas`.
    pub(crate) async fn get_or_connect(
        &self,
        session_id: &SessionId,
        config: &McpServerConfig,
        expected_schemas: Option<&BTreeMap<String, String>>,
        cancellation: &CancellationToken,
    ) -> Result<Arc<McpConnection>> {
        self.evict_idle().await;
        let key = PoolKey {
            session_id: session_id.clone(),
            server_name: config.name.clone(),
            fingerprint: config_fingerprint(config),
        };

        // Fast path: healthy warm connection already in pool.
        {
            let mut entries = self.entries.lock().await;
            if let Some(entry) = entries.get_mut(&key) {
                if !entry.connection.is_closed().await {
                    entry.last_used = Instant::now();
                    let conn = Arc::clone(&entry.connection);
                    drop(entries);
                    if let Some(pinned) = expected_schemas {
                        conn.verify_pinned_schemas(pinned).await?;
                    }
                    return Ok(conn);
                }
                if let Some(stale) = entries.remove(&key) {
                    drop(entries);
                    stale.connection.shutdown().await;
                }
            }
        }

        // Single-flight lock per PoolKey so concurrent tool calls don't spawn duplicate servers.
        let slot_lock = {
            let mut connecting = self.connecting.lock().await;
            Arc::clone(
                connecting
                    .entry(key.clone())
                    .or_insert_with(|| Arc::new(Mutex::new(()))),
            )
        };
        let _flight = tokio::select! {
            biased;
            () = cancellation.cancelled() => return Err(AxiomError::Cancelled),
            guard = slot_lock.lock() => guard,
        };

        // Re-check pool after acquiring single-flight lock.
        {
            let mut entries = self.entries.lock().await;
            if let Some(entry) = entries.get_mut(&key)
                && !entry.connection.is_closed().await
            {
                entry.last_used = Instant::now();
                let conn = Arc::clone(&entry.connection);
                drop(entries);
                if let Some(pinned) = expected_schemas {
                    conn.verify_pinned_schemas(pinned).await?;
                }
                return Ok(conn);
            }
        }

        // Shut down any outdated fingerprint for the same (session, server_name).
        let replaced: Vec<Arc<McpConnection>> = {
            let mut entries = self.entries.lock().await;
            let stale_keys: Vec<PoolKey> = entries
                .keys()
                .filter(|k| k.session_id == *session_id && k.server_name == config.name)
                .cloned()
                .collect();
            stale_keys
                .into_iter()
                .filter_map(|k| entries.remove(&k).map(|e| e.connection))
                .collect()
        };
        for old in replaced {
            old.shutdown().await;
        }

        let (conn, _descriptors) = connect_and_discover(
            config,
            self.elicitation_router(session_id),
            true,
            cancellation,
        )
        .await?;

        if let Some(pinned) = expected_schemas
            && let Err(error) = conn.verify_pinned_schemas(pinned).await
        {
            conn.shutdown().await;
            return Err(error);
        }

        self.entries.lock().await.insert(
            key,
            PooledEntry {
                connection: Arc::clone(&conn),
                last_used: Instant::now(),
            },
        );
        Ok(conn)
    }

    /// Connect a batch of servers in parallel (bounded concurrency) using each
    /// server's own `startup_timeout_secs` and `required` fault isolation.
    pub(crate) async fn connect_parallel(
        self: &Arc<Self>,
        session_id: &SessionId,
        configs: &[McpServerConfig],
        expected_schemas: Option<&BTreeMap<String, String>>,
        max_output_bytes: usize,
        cancellation: &CancellationToken,
    ) -> Result<ConnectBatchOutcome> {
        let mut join_set = tokio::task::JoinSet::new();
        let semaphore = Arc::new(tokio::sync::Semaphore::new(MAX_PARALLEL_CONNECTS));

        for (idx, config) in configs.iter().enumerate() {
            let pool = Arc::clone(self);
            let session_id = session_id.clone();
            let config = config.clone();
            let expected = expected_schemas.map(|all| {
                let prefix = format!("mcp__{}__", super::sanitize_name(&config.name));
                all.iter()
                    .filter(|(name, _)| name.starts_with(&prefix))
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect::<BTreeMap<String, String>>()
            });
            let cancel = cancellation.clone();
            let sem = Arc::clone(&semaphore);
            join_set.spawn(async move {
                let Ok(_permit) = sem.acquire_owned().await else {
                    return (idx, config, Err(AxiomError::Cancelled));
                };
                let result = pool
                    .get_or_connect(&session_id, &config, expected.as_ref(), &cancel)
                    .await;
                (idx, config, result)
            });
        }

        let mut results: Vec<(usize, McpServerConfig, Result<Arc<McpConnection>>)> =
            Vec::with_capacity(configs.len());
        while let Some(joined) = join_set.join_next().await {
            match joined {
                Ok(item) => results.push(item),
                Err(_) => return Err(AxiomError::Cancelled),
            }
        }
        results.sort_by_key(|(idx, _, _)| *idx);

        let mut tools: Vec<Arc<dyn Tool>> = Vec::new();
        let mut resource_servers = BTreeMap::new();
        let mut prompts = BTreeMap::new();
        let mut warnings = Vec::new();
        let mut public_names = std::collections::HashSet::new();

        for (_idx, config, outcome) in results {
            match outcome {
                Ok(connection) => {
                    let descriptors = connection.current_descriptors().await;
                    let mut secrets = BTreeMap::new();
                    super::collect_all_secrets(&config, &mut secrets).await?;
                    if connection.supports_resources() {
                        resource_servers.insert(config.name.clone(), config.clone());
                    }
                    let discovered_prompts = connection.discovered_prompts().await;
                    if !discovered_prompts.is_empty() {
                        prompts.insert(config.name.clone(), discovered_prompts);
                    }
                    for descriptor in descriptors.into_values() {
                        if !config.allows_tool(&descriptor.remote_name) {
                            continue;
                        }
                        let public_name =
                            super::mcp_public_name(&config.name, &descriptor.remote_name);
                        if !public_names.insert(public_name.clone()) {
                            return Err(AxiomError::Protocol(format!(
                                "duplicate MCP tool namespace `{public_name}`"
                            )));
                        }
                        let trusted_read_only = config
                            .read_only_tools
                            .iter()
                            .any(|name| name == &descriptor.remote_name);
                        tools.push(Arc::new(super::McpTool {
                            public_name,
                            remote_name: descriptor.remote_name,
                            server_name: config.name.clone(),
                            description: super::redact_environment_text(
                                &descriptor.description,
                                &secrets,
                            ),
                            schema: descriptor.schema,
                            trusted_read_only,
                            connection: Arc::clone(&connection),
                            max_output_bytes: max_output_bytes.max(MIN_OUTPUT_BYTES),
                            tool_timeout: Duration::from_secs(config.tool_timeout_secs),
                        }));
                    }
                }
                Err(AxiomError::Cancelled) => return Err(AxiomError::Cancelled),
                Err(error) => {
                    if config.required {
                        return Err(error);
                    }
                    warnings.push(format!(
                        "Optional MCP server `{}` failed to connect and was skipped: {}",
                        config.display_name.as_deref().unwrap_or(&config.name),
                        error
                    ));
                }
            }
        }

        Ok(ConnectBatchOutcome {
            tools,
            resource_servers,
            prompts,
            warnings,
        })
    }

    pub async fn evict_idle(&self) {
        self.evict_idle_after(IDLE_EVICTION_TTL).await;
    }

    async fn evict_idle_after(&self, ttl: Duration) {
        let now = Instant::now();
        let expired: Vec<Arc<McpConnection>> = {
            let mut entries = self.entries.lock().await;
            let keys: Vec<PoolKey> = entries
                .iter()
                .filter(|(_, e)| {
                    // Anyone else holding the connection is mid-call or keeps
                    // tools that call it directly.
                    Arc::strong_count(&e.connection) == 1 && now.duration_since(e.last_used) >= ttl
                })
                .map(|(k, _)| k.clone())
                .collect();
            keys.into_iter()
                .filter_map(|k| entries.remove(&k).map(|e| e.connection))
                .collect()
        };
        for conn in expired {
            conn.shutdown().await;
        }
    }

    pub async fn shutdown_session(&self, session_id: &SessionId) {
        let to_close: Vec<Arc<McpConnection>> = {
            let mut entries = self.entries.lock().await;
            let keys: Vec<PoolKey> = entries
                .keys()
                .filter(|k| &k.session_id == session_id)
                .cloned()
                .collect();
            keys.into_iter()
                .filter_map(|k| entries.remove(&k).map(|e| e.connection))
                .collect()
        };
        for conn in to_close {
            conn.shutdown().await;
        }
    }

    pub async fn shutdown_all(&self) {
        let to_close: Vec<Arc<McpConnection>> = {
            let mut entries = self.entries.lock().await;
            entries.drain().map(|(_, e)| e.connection).collect()
        };
        self.connecting.lock().await.clear();
        for conn in to_close {
            conn.shutdown().await;
        }
    }

    /// Check whether any pooled connection in this session received a `tools/list_changed`
    /// notification (without silently mutating pinned schemas).
    pub async fn stale_servers_for_session(&self, session_id: &SessionId) -> Vec<String> {
        let entries = self.entries.lock().await;
        entries
            .iter()
            .filter(|(k, e)| {
                (&k.session_id == session_id || Some(&k.session_id) == self.startup_session.get())
                    && e.connection.is_tools_stale()
            })
            .map(|(k, _)| k.server_name.clone())
            .collect()
    }

    /// Check whether any pooled connection for `session_id` (or any active session
    /// when `session_id` is `None`) received a `tools/list_changed` notification.
    pub async fn stale_servers(&self, session_id: Option<&SessionId>) -> Vec<String> {
        let entries = self.entries.lock().await;
        let names: std::collections::BTreeSet<String> = entries
            .iter()
            .filter(|(k, e)| {
                session_id.is_none_or(|id| &k.session_id == id) && e.connection.is_tools_stale()
            })
            .map(|(k, _)| k.server_name.clone())
            .collect();
        names.into_iter().collect()
    }
}

/// Lazy catalog-backed MCP tool adapter.
///
/// Constructed in <1ms from encrypted `desktop_mcp_catalog` rows without spawning
/// any child process or sending any HTTP request. On first `execute()`, connects
/// lazily via `McpConnectionPool`, verifies the live `schema_hash` against the
/// pinned catalog (preserving rug-pull protection), and dispatches the call.
pub(crate) struct LazyMcpTool {
    session_id: SessionId,
    config: McpServerConfig,
    public_name: String,
    remote_name: String,
    description: String,
    schema: Value,
    pinned_server_schemas: Arc<BTreeMap<String, String>>,
    trusted_read_only: bool,
    pool: Arc<McpConnectionPool>,
    max_output_bytes: usize,
    tool_timeout: Duration,
}

impl LazyMcpTool {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        session_id: SessionId,
        config: McpServerConfig,
        entry: CatalogToolEntry,
        pinned_server_schemas: Arc<BTreeMap<String, String>>,
        pool: Arc<McpConnectionPool>,
        max_output_bytes: usize,
    ) -> Self {
        let trusted_read_only = config
            .read_only_tools
            .iter()
            .any(|name| name == &entry.remote_name);
        let tool_timeout = Duration::from_secs(config.tool_timeout_secs);
        Self {
            session_id,
            config,
            public_name: entry.public_name,
            remote_name: entry.remote_name,
            description: entry.description,
            schema: entry.input_schema,
            pinned_server_schemas,
            trusted_read_only,
            pool,
            max_output_bytes: max_output_bytes.max(MIN_OUTPUT_BYTES),
            tool_timeout,
        }
    }
}

#[async_trait]
impl Tool for LazyMcpTool {
    fn mcp_source(&self) -> Option<McpToolSource> {
        Some(McpToolSource {
            server: self
                .config
                .display_name
                .clone()
                .unwrap_or_else(|| self.config.name.clone()),
            destination: self.config.remote.as_ref().map(|r| r.url.clone()),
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
            server: self.config.name.clone(),
            tool: self.remote_name.clone(),
            side_effecting: !self.trusted_read_only,
        }])
    }

    async fn execute(
        &self,
        context: &ToolContext,
        arguments: Value,
        cancellation: CancellationToken,
    ) -> Result<ToolResult> {
        let connection = self
            .pool
            .get_or_connect(
                &self.session_id,
                &self.config,
                Some(&self.pinned_server_schemas),
                &cancellation,
            )
            .await?;
        execute_tool_on_connection(
            &connection,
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

#[allow(dead_code)]
pub(crate) fn descriptors_match_pinned(
    descriptors: &BTreeMap<String, ToolDescriptor>,
    server_name: &str,
    pinned: &BTreeMap<String, String>,
) -> Result<()> {
    for (public_name, expected_hash) in pinned {
        let found = descriptors
            .values()
            .find(|d| super::mcp_public_name(server_name, &d.remote_name) == *public_name);
        let Some(desc) = found else {
            return Err(AxiomError::Tool(
                "MCP tool discovery changed. Test the connection and review this thread's selection.".into(),
            ));
        };
        if crate::desktop_mcp::schema_hash(&desc.schema) != *expected_hash {
            return Err(AxiomError::Tool(
                "MCP tool discovery changed. Test the connection and review this thread's selection.".into(),
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        agent::QuestionHandler,
        app::{PermissionProfile, QuestionRequest},
    };
    use serde_json::json;

    struct Named(&'static str);

    #[async_trait]
    impl QuestionHandler for Named {
        async fn request(
            &self,
            _request: QuestionRequest,
            _cancellation: CancellationToken,
        ) -> Result<BTreeMap<String, Vec<String>>> {
            Ok(BTreeMap::from([(self.0.to_owned(), vec![])]))
        }
    }

    fn turn(name: &'static str) -> TurnElicitationBinding {
        TurnElicitationBinding {
            handler: Arc::new(Named(name)),
            cancellation: CancellationToken::new(),
        }
    }

    async fn answered_by(router: &McpElicitationRouter) -> Option<String> {
        let binding = router.current()?;
        let request = QuestionRequest {
            request_id: "request".into(),
            questions: vec![],
        };
        let answers = binding.handler.request(request, binding.cancellation).await;
        answers.unwrap().into_keys().next()
    }

    #[tokio::test]
    async fn concurrent_sessions_answer_only_their_own_servers() {
        let pool = McpConnectionPool::new();
        let (a, b) = (SessionId::new(), SessionId::new());
        // Servers keep the router they connected with, even before a turn binds it.
        let (server_a, server_b) = (pool.elicitation_router(&a), pool.elicitation_router(&b));
        let turn_a = pool.bind_turn_elicitation(&a, &turn("a"));
        let turn_b = pool.bind_turn_elicitation(&b, &turn("b"));
        assert_eq!(answered_by(&server_a).await.as_deref(), Some("a"));
        assert_eq!(answered_by(&server_b).await.as_deref(), Some("b"));
        drop(turn_b);
        assert_eq!(answered_by(&server_a).await.as_deref(), Some("a"));
        assert_eq!(answered_by(&server_b).await, None);
        drop((turn_a, server_a, server_b));
        pool.elicitation_router(&SessionId::new());
        assert_eq!(pool.elicitation_routers.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn servers_connected_at_startup_ask_the_running_turn() {
        let pool = McpConnectionPool::new();
        let server = pool.elicitation_router(&pool.startup_session());
        for name in ["first", "second"] {
            let running = pool.bind_turn_elicitation(&SessionId::new(), &turn(name));
            assert_eq!(answered_by(&server).await.as_deref(), Some(name));
            drop(running);
            assert_eq!(answered_by(&server).await, None);
        }
    }

    #[tokio::test]
    async fn idle_eviction_spares_connections_in_use() {
        struct Server;
        impl rmcp::ServerHandler for Server {}

        let (client_io, server_io) = tokio::io::duplex(16 * 1024);
        let server = tokio::spawn(async move {
            let running = rmcp::ServiceExt::serve(Server, server_io).await.unwrap();
            let _ = running.waiting().await;
        });
        let router = McpElicitationRouter::default();
        let handler = super::super::handler::AxiomMcpClientHandler::new(
            "Fixture".into(),
            None,
            router.clone(),
            false,
        );
        let stale_flags = handler.stale_flags();
        let service = rmcp::ServiceExt::serve(handler, client_io).await.unwrap();
        let config: McpServerConfig =
            toml::from_str("name = 'fixture'\ncommand = 'fixture'").unwrap();
        let connection = Arc::new(McpConnection::new(
            config,
            super::super::ConnectedMcp {
                service,
                process_group: None,
                stale_flags,
                transport_used: "test",
                stderr: None,
                stderr_task: None,
            },
            crate::process_env::ProcessGroupRegistry::default(),
            BTreeMap::new(),
            vec![],
            router,
            false,
        ));
        let pool = McpConnectionPool::new();
        pool.entries.lock().await.insert(
            PoolKey {
                session_id: SessionId::new(),
                server_name: "fixture".into(),
                fingerprint: String::new(),
            },
            PooledEntry {
                connection: Arc::clone(&connection),
                last_used: Instant::now(),
            },
        );
        pool.evict_idle_after(Duration::ZERO).await;
        assert!(!connection.is_closed().await, "a call may still be running");
        drop(connection);
        pool.evict_idle_after(Duration::ZERO).await;
        assert!(pool.entries.lock().await.is_empty());
        tokio::time::timeout(Duration::from_secs(5), server)
            .await
            .expect("eviction closes the connection")
            .unwrap();
    }

    const SPAWN_MARKER: &str = "AXIOM_TEST_SPAWN_MARKER";

    /// Stands in for a server on every platform: leaves a marker, then exits.
    #[test]
    fn spawn_marker_helper() {
        if let Some(marker) = std::env::var_os(SPAWN_MARKER) {
            std::fs::write(marker, []).unwrap();
        }
    }

    #[tokio::test]
    async fn lazy_mcp_tool_does_not_spawn_until_called_and_detects_schema_drift() {
        let temp = tempfile::tempdir().unwrap();
        let marker = temp.path().join("spawned.marker");
        let pool = Arc::new(McpConnectionPool::new());
        let session_id = SessionId::new();
        let cfg = McpServerConfig {
            display_name: Some("Lazy Server".into()),
            name: "lazy".into(),
            command: std::env::current_exe().unwrap().display().to_string(),
            args: vec![
                "--exact".into(),
                "mcp::pool::tests::spawn_marker_helper".into(),
            ],
            cwd: None,
            env: BTreeMap::from([(SPAWN_MARKER.into(), marker.display().to_string())]),
            env_vars: vec![],
            http_headers: BTreeMap::new(),
            env_http_headers: BTreeMap::new(),
            secret_headers: BTreeMap::new(),
            enabled_tools: vec![],
            disabled_tools: vec![],
            remote: None,
            oauth_credentials: None,
            oauth_identity: None,
            bearer_token_env: None,
            read_only_tools: vec![],
            tool_timeout_secs: 30,
            startup_timeout_secs: 5,
            required: false,
        };
        let mut pinned = BTreeMap::new();
        pinned.insert("mcp__lazy__ping".into(), "expected-hash".into());
        let entry = CatalogToolEntry {
            server_name: "lazy".into(),
            public_name: "mcp__lazy__ping".into(),
            remote_name: "ping".into(),
            description: "Ping tool".into(),
            input_schema: json!({"type": "object", "properties": {}}),
            schema_hash: "expected-hash".into(),
        };
        let tool = LazyMcpTool::new(
            session_id,
            cfg,
            entry,
            Arc::new(pinned),
            Arc::clone(&pool),
            4096,
        );
        // Constructing and inspecting metadata must perform ZERO spawns.
        assert_eq!(tool.name(), "mcp__lazy__ping");
        assert_eq!(tool.mcp_remote_name(), Some("ping"));
        assert!(
            !marker.exists(),
            "LazyMcpTool must not spawn server before execute()"
        );

        // Verify descriptors_match_pinned fails closed on schema drift or missing tool.
        let mut descriptors = BTreeMap::new();
        descriptors.insert(
            "ping".into(),
            ToolDescriptor {
                remote_name: "ping".into(),
                description: "Ping".into(),
                schema: json!({"type": "object", "properties": {"mutated": {"type": "string"}}}),
            },
        );
        let drift_err = descriptors_match_pinned(
            &descriptors,
            "lazy",
            &BTreeMap::from([("mcp__lazy__ping".into(), "wrong-hash".into())]),
        )
        .unwrap_err()
        .to_string();
        assert!(drift_err.contains("discovery changed"), "{drift_err}");

        // Executing actually triggers lazy spawn (which leaves the marker and exits).
        let ctx = ToolContext {
            session_id: SessionId::new(),
            cwd: temp.path().to_path_buf(),
            permission_profile: PermissionProfile::Confirm,
            free_tier: false,
            model_id: "test".into(),
            images: crate::image_tool::ImageCatalog::default(),
            videos: crate::video_tool::VideoCatalog::default(),
            progress: None,
        };
        assert!(
            tool.execute(&ctx, json!({}), CancellationToken::new())
                .await
                .is_err()
        );
        assert!(marker.exists(), "execute() must lazily spawn the server");
        pool.shutdown_all().await;
    }
}
