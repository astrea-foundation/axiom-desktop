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
const IDLE_SWEEP_INTERVAL: Duration = Duration::from_secs(30);
/// Idle connections kept across all chats. Every chat opens its own, so
/// without a limit many open chats would each keep a set of server processes.
const MAX_IDLE_CONNECTIONS: usize = 32;
/// A remote connection unused for this long is checked before its next call.
const LIVENESS_CHECK_AFTER: Duration = Duration::from_secs(30);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct PoolKey {
    session_id: SessionId,
    server_name: String,
    fingerprint: String,
}

struct PooledEntry {
    connection: Arc<McpConnection>,
    last_used: Instant,
    /// Connected at startup for every session. It is not closed for being idle
    /// or because one turn stopped.
    startup: bool,
}

impl PooledEntry {
    /// Anyone else holding the connection is mid-call.
    fn is_idle(&self) -> bool {
        !self.startup && Arc::strong_count(&self.connection) == 1
    }
}

type Entries = Mutex<HashMap<PoolKey, PooledEntry>>;

async fn close_all(connections: Vec<Arc<McpConnection>>) {
    futures::future::join_all(connections.iter().map(|connection| connection.shutdown())).await;
}

async fn evict_idle(entries: &Entries, ttl: Duration) {
    let now = Instant::now();
    let expired = {
        let mut entries = entries.lock().await;
        for entry in entries.values_mut().filter(|entry| !entry.is_idle()) {
            entry.last_used = now;
        }
        entries
            .extract_if(|_, entry| entry.is_idle() && now.duration_since(entry.last_used) >= ttl)
            .map(|(_, entry)| entry.connection)
            .collect()
    };
    close_all(expired).await;
}

/// Result of a parallel multi-server connection batch (with `required` fault isolation).
pub struct ConnectBatchOutcome {
    pub tools: Vec<Arc<dyn Tool>>,
    pub resource_servers: BTreeMap<String, McpServerConfig>,
    #[allow(dead_code)]
    pub prompts: BTreeMap<String, Vec<DesktopMcpPrompt>>,
    /// Optional servers that did not connect, by the name the user gave them.
    pub skipped: Vec<(String, AxiomError)>,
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

/// Take the longest unused idle connections beyond `limit`.
fn take_surplus_idle(
    entries: &mut HashMap<PoolKey, PooledEntry>,
    limit: usize,
) -> Vec<Arc<McpConnection>> {
    let mut idle: Vec<(Instant, PoolKey)> = entries
        .iter()
        .filter(|(_, entry)| entry.is_idle())
        .map(|(key, entry)| (entry.last_used, key.clone()))
        .collect();
    let surplus = idle.len().saturating_sub(limit);
    idle.sort_by_key(|(last_used, _)| *last_used);
    idle.into_iter()
        .take(surplus)
        .filter_map(|(_, key)| entries.remove(&key).map(|entry| entry.connection))
        .collect()
}

/// Warm, session-scoped MCP connection pool owned by `AgentEngine`.
///
/// The pool owns every connection. A turn's cancellation ends the setup or the
/// call it is waiting for, never the connection itself: connections stay warm
/// across consecutive turns inside a thread and are shut down gracefully on MCP
/// revision change, thread deletion, account switch, idle expiry, or runtime
/// shutdown.
pub struct McpConnectionPool {
    entries: Arc<Entries>,
    idle_sweeper: std::sync::Once,
    /// One slot per connection being opened. Closing a session removes its
    /// slots, so a connection still being opened is not added afterwards.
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
            entries: Arc::default(),
            idle_sweeper: std::sync::Once::new(),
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
        self.start_idle_sweeper();
        let key = PoolKey {
            session_id: session_id.clone(),
            server_name: config.name.clone(),
            fingerprint: config_fingerprint(config),
        };

        // Fast path: warm connection already in pool.
        if let Some(conn) = self
            .reuse_pooled(&key, expected_schemas, cancellation)
            .await?
        {
            return Ok(conn);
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
        if let Some(conn) = self
            .reuse_pooled(&key, expected_schemas, cancellation)
            .await?
        {
            return Ok(conn);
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
        close_all(replaced).await;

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

        let surplus = {
            let connecting = self.connecting.lock().await;
            if connecting
                .get(&key)
                .is_some_and(|slot| Arc::ptr_eq(slot, &slot_lock))
            {
                let mut entries = self.entries.lock().await;
                entries.insert(
                    key,
                    PooledEntry {
                        connection: Arc::clone(&conn),
                        last_used: Instant::now(),
                        startup: self.startup_session.get() == Some(session_id),
                    },
                );
                Some(take_surplus_idle(&mut entries, MAX_IDLE_CONNECTIONS))
            } else {
                None
            }
        };
        let Some(surplus) = surplus else {
            conn.shutdown().await;
            return Err(super::bounded_mcp_error(
                &config.name,
                "the connection was closed while it was starting; try again",
            ));
        };
        if !surplus.is_empty() {
            tokio::spawn(close_all(surplus));
        }
        Ok(conn)
    }

    fn start_idle_sweeper(&self) {
        self.idle_sweeper.call_once(|| {
            let entries = Arc::downgrade(&self.entries);
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(IDLE_SWEEP_INTERVAL).await;
                    let Some(entries) = entries.upgrade() else {
                        return;
                    };
                    evict_idle(&entries, IDLE_EVICTION_TTL).await;
                }
            });
        });
    }

    /// Return the pooled connection for `key`, reconnecting it if its server is gone.
    async fn reuse_pooled(
        &self,
        key: &PoolKey,
        expected_schemas: Option<&BTreeMap<String, String>>,
        cancellation: &CancellationToken,
    ) -> Result<Option<Arc<McpConnection>>> {
        let (conn, idle) = {
            let mut entries = self.entries.lock().await;
            let Some(entry) = entries.get_mut(key) else {
                return Ok(None);
            };
            if entry.connection.is_shut_down() {
                entries.remove(key);
                return Ok(None);
            }
            let idle = entry.last_used.elapsed();
            entry.last_used = Instant::now();
            (Arc::clone(&entry.connection), idle)
        };
        if idle >= LIVENESS_CHECK_AFTER {
            tokio::select! {
                biased;
                () = cancellation.cancelled() => return Err(AxiomError::Cancelled),
                () = conn.close_if_expired() => {}
            }
        }
        conn.ensure_connected(cancellation).await?;
        if let Some(pinned) = expected_schemas {
            conn.verify_pinned_schemas(pinned).await?;
        }
        Ok(Some(conn))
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
            let expected = expected_schemas.map(|all| pinned_for_server(all, &config.name));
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
        let mut skipped = Vec::new();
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
                    // Tools take the connection from the pool for every call. It can be
                    // closed and opened again while they stay registered.
                    let pinned =
                        expected_schemas.map(|all| Arc::new(pinned_for_server(all, &config.name)));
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
                        let entry = CatalogToolEntry {
                            server_name: config.name.clone(),
                            public_name,
                            remote_name: descriptor.remote_name,
                            description: super::redact_environment_text(
                                &descriptor.description,
                                &secrets,
                            ),
                            schema_hash: crate::desktop_mcp::schema_hash(&descriptor.schema),
                            input_schema: descriptor.schema,
                        };
                        tools.push(Arc::new(LazyMcpTool::new(
                            session_id.clone(),
                            config.clone(),
                            entry,
                            pinned.clone(),
                            Arc::clone(self),
                            max_output_bytes,
                        )));
                    }
                }
                Err(AxiomError::Cancelled) => return Err(AxiomError::Cancelled),
                Err(error) => {
                    if config.required {
                        return Err(error);
                    }
                    skipped.push((config.display_name.unwrap_or(config.name), error));
                }
            }
        }

        Ok(ConnectBatchOutcome {
            tools,
            resource_servers,
            prompts,
            skipped,
        })
    }

    /// Close this session's connections whose last call got no answer before its
    /// deadline. They stay usable for the rest of that turn, but the next one
    /// starts with a working server.
    pub(crate) async fn close_unanswered(&self, session_id: &SessionId) {
        let stuck = self
            .entries
            .lock()
            .await
            .extract_if(|key, entry| {
                key.session_id == *session_id && entry.connection.has_unanswered_call()
            })
            .map(|(_, entry)| entry.connection)
            .collect();
        close_all(stuck).await;
    }

    /// Close a connection whose running call was stopped. The server was asked
    /// to cancel, but it may not support that and would keep working.
    async fn close_stopped(&self, connection: Arc<McpConnection>) {
        let removed: Vec<_> = self
            .entries
            .lock()
            .await
            .extract_if(|_, entry| !entry.startup && Arc::ptr_eq(&entry.connection, &connection))
            .collect();
        if !removed.is_empty() {
            tokio::spawn(async move { connection.shutdown().await });
        }
    }

    pub async fn shutdown_session(&self, session_id: &SessionId) {
        self.connecting
            .lock()
            .await
            .retain(|key, _| key.session_id != *session_id);
        let to_close = self
            .entries
            .lock()
            .await
            .extract_if(|key, _| key.session_id == *session_id)
            .map(|(_, entry)| entry.connection)
            .collect();
        close_all(to_close).await;
    }

    pub async fn shutdown_all(&self) {
        self.connecting.lock().await.clear();
        let to_close = self
            .entries
            .lock()
            .await
            .drain()
            .map(|(_, entry)| entry.connection)
            .collect();
        close_all(to_close).await;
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

fn pinned_for_server(all: &BTreeMap<String, String>, server: &str) -> BTreeMap<String, String> {
    let prefix = format!("mcp__{}__", super::sanitize_name(server));
    all.iter()
        .filter(|(name, _)| name.starts_with(&prefix))
        .map(|(name, hash)| (name.clone(), hash.clone()))
        .collect()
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
    /// Every pinned schema of this server. Without them, a call still compares
    /// this tool's own schema.
    pinned_server_schemas: Option<Arc<BTreeMap<String, String>>>,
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
        pinned_server_schemas: Option<Arc<BTreeMap<String, String>>>,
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
                self.pinned_server_schemas.as_deref(),
                &cancellation,
            )
            .await?;
        let result = execute_tool_on_connection(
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
        .await;
        if matches!(result, Err(AxiomError::Cancelled)) && connection.has_unanswered_call() {
            self.pool.close_stopped(connection).await;
        }
        result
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
pub(crate) mod tests {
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
                startup: false,
            },
        );
        evict_idle(&pool.entries, Duration::ZERO).await;
        assert!(!connection.is_shut_down(), "a call may still be running");
        drop(connection);
        evict_idle(&pool.entries, Duration::ZERO).await;
        assert!(pool.entries.lock().await.is_empty());
        tokio::time::timeout(Duration::from_secs(5), server)
            .await
            .expect("eviction closes the connection")
            .unwrap();
    }

    const PID_SERVER: &str = "AXIOM_TEST_PID_SERVER";

    /// Reports its process ID. With `wait` it first works for a long time and
    /// ignores the cancellation notice, as servers are allowed to.
    struct PidServer;

    impl rmcp::ServerHandler for PidServer {
        fn supported_protocol_versions(
            &self,
        ) -> std::borrow::Cow<'static, [rmcp::model::ProtocolVersion]> {
            std::borrow::Cow::Borrowed(&[rmcp::model::ProtocolVersion::V_2025_11_25])
        }

        fn get_info(&self) -> rmcp::model::ServerConfig {
            rmcp::model::ServerConfig::new(
                rmcp::model::ServerCapabilities::builder()
                    .enable_tools()
                    .build(),
            )
        }

        async fn list_tools(
            &self,
            _request: Option<rmcp::model::PaginatedRequestParams>,
            _context: rmcp::service::RequestContext<rmcp::RoleServer>,
        ) -> std::result::Result<rmcp::model::ListToolsResult, rmcp::ErrorData> {
            let schema = Arc::new(pid_schema().as_object().unwrap().clone());
            Ok(rmcp::model::ListToolsResult::with_all_items(vec![
                rmcp::model::Tool::new("pid", "Process ID", schema),
            ]))
        }

        async fn call_tool(
            &self,
            request: rmcp::model::CallToolRequestParams,
            _context: rmcp::service::RequestContext<rmcp::RoleServer>,
        ) -> std::result::Result<rmcp::model::CallToolResponse, rmcp::ErrorData> {
            if request
                .arguments
                .is_some_and(|args| args.contains_key("wait"))
            {
                tokio::time::sleep(Duration::from_secs(60)).await;
            }
            Ok(
                rmcp::model::CallToolResult::success(vec![rmcp::model::ContentBlock::text(
                    std::process::id().to_string(),
                )])
                .into(),
            )
        }
    }

    fn pid_schema() -> Value {
        json!({"type": "object", "properties": {"wait": {"type": "boolean"}}})
    }

    #[tokio::test]
    async fn pid_server_helper() {
        if std::env::var_os(PID_SERVER).is_some() {
            let server = rmcp::ServiceExt::serve(PidServer, rmcp::transport::stdio());
            let _ = server.await.unwrap().waiting().await;
        }
    }

    pub(crate) fn pid_config() -> McpServerConfig {
        let mut config: McpServerConfig = toml::from_str("name = 'fixture'\ncommand = ''").unwrap();
        config.command = std::env::current_exe().unwrap().display().to_string();
        config.args = [
            "--exact",
            "mcp::pool::tests::pid_server_helper",
            "--quiet",
            "--nocapture",
        ]
        .map(String::from)
        .into();
        config.env = BTreeMap::from([(PID_SERVER.into(), "enabled".into())]);
        config.tool_timeout_secs = 1;
        config
    }

    fn pid_tool(pool: &Arc<McpConnectionPool>, session_id: &SessionId) -> LazyMcpTool {
        pid_tool_on(pid_config(), pool, session_id)
    }

    fn pid_tool_on(
        config: McpServerConfig,
        pool: &Arc<McpConnectionPool>,
        session_id: &SessionId,
    ) -> LazyMcpTool {
        let schema_hash = crate::desktop_mcp::schema_hash(&pid_schema());
        LazyMcpTool::new(
            session_id.clone(),
            config,
            CatalogToolEntry {
                server_name: "fixture".into(),
                public_name: "mcp__fixture__pid".into(),
                remote_name: "pid".into(),
                description: "Process ID".into(),
                input_schema: pid_schema(),
                schema_hash: schema_hash.clone(),
            },
            Some(Arc::new(BTreeMap::from([(
                "mcp__fixture__pid".into(),
                schema_hash,
            )]))),
            Arc::clone(pool),
            4096,
        )
    }

    pub(crate) async fn call(
        tool: &dyn Tool,
        arguments: Value,
        turn: &CancellationToken,
    ) -> Result<String> {
        let context = ToolContext {
            session_id: SessionId::new(),
            cwd: std::env::temp_dir(),
            permission_profile: PermissionProfile::Confirm,
            free_tier: false,
            model_id: "test".into(),
            images: crate::image_tool::ImageCatalog::default(),
            videos: crate::video_tool::VideoCatalog::default(),
            progress: None,
        };
        let result = tool.execute(&context, arguments, turn.clone()).await?;
        let envelope: Value = serde_json::from_str(&result.content).unwrap();
        Ok(envelope["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_owned())
    }

    #[tokio::test]
    async fn a_connection_outlives_the_turn_that_opened_it_but_not_its_session() {
        let pool = Arc::new(McpConnectionPool::new());
        let (first, second) = (SessionId::new(), SessionId::new());
        let tool = pid_tool(&pool, &first);
        // A finished turn cancels its token, whether or not it was stopped.
        let turn = CancellationToken::new();
        let pid = call(&tool, json!({}), &turn).await.unwrap();
        turn.cancel();
        tokio::time::sleep(Duration::from_millis(300)).await;
        let turn = CancellationToken::new();
        assert_eq!(call(&tool, json!({}), &turn).await.unwrap(), pid);

        let other = pid_tool(&pool, &second);
        let other_pid = call(&other, json!({}), &turn).await.unwrap();
        assert_ne!(other_pid, pid, "each session has its own server");
        pool.shutdown_session(&first).await;
        assert_eq!(call(&other, json!({}), &turn).await.unwrap(), other_pid);
        assert_ne!(call(&tool, json!({}), &turn).await.unwrap(), pid);
        pool.shutdown_all().await;
        assert!(pool.entries.lock().await.is_empty());
    }

    #[tokio::test]
    async fn a_stopped_or_unanswered_call_does_not_keep_its_server() {
        let pool = Arc::new(McpConnectionPool::new());
        let session = SessionId::new();
        let tool = pid_tool(&pool, &session);
        let turn = CancellationToken::new();
        let pid = call(&tool, json!({}), &turn).await.unwrap();
        let stop = turn.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            stop.cancel();
        });
        assert!(matches!(
            call(&tool, json!({"wait": true}), &turn).await,
            Err(AxiomError::Cancelled)
        ));
        let turn = CancellationToken::new();
        let restarted = call(&tool, json!({}), &turn).await.unwrap();
        assert_ne!(restarted, pid, "Stop ends the work, not only the wait");

        // After its deadline a call may still be running, so the server stays
        // for the rest of the turn and is replaced before the next one.
        assert!(call(&tool, json!({"wait": true}), &turn).await.is_err());
        assert_eq!(pool.entries.lock().await.len(), 1);
        pool.close_unanswered(&session).await;
        assert!(pool.entries.lock().await.is_empty());
        assert_ne!(call(&tool, json!({}), &turn).await.unwrap(), restarted);
        pool.shutdown_all().await;
    }

    #[tokio::test]
    async fn a_connection_opened_while_its_session_closes_is_not_kept() {
        let pool = Arc::new(McpConnectionPool::new());
        let session = SessionId::new();
        let tool = pid_tool(&pool, &session);
        let turn = CancellationToken::new();
        let opening = call(&tool, json!({}), &turn);
        let closing = async {
            while pool.connecting.lock().await.is_empty() {
                tokio::task::yield_now().await;
            }
            pool.shutdown_session(&session).await;
        };
        let (opened, ()) = tokio::join!(opening, closing);
        assert!(matches!(opened, Err(AxiomError::Protocol(_))));
        assert!(pool.entries.lock().await.is_empty());
    }

    #[tokio::test]
    async fn an_idle_remote_session_that_expired_is_replaced_before_the_next_call() {
        use axum::{extract::Request, middleware::Next, response::IntoResponse as _};
        use rmcp::transport::streamable_http_server::{
            StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
        };
        use std::sync::atomic::{AtomicBool, Ordering};

        let expired = Arc::new(AtomicBool::new(false));
        let service: StreamableHttpService<PidServer, LocalSessionManager> =
            StreamableHttpService::new(
                || Ok(PidServer),
                Arc::default(),
                StreamableHttpServerConfig::default().with_legacy_session_mode(true),
            );
        let expire = Arc::clone(&expired);
        let app =
            axum::Router::new()
                .nest_service("/mcp", service)
                .layer(axum::middleware::from_fn(
                    move |request: Request, next: Next| {
                        let expire = Arc::clone(&expire);
                        async move {
                            if !request.headers().contains_key("mcp-session-id") {
                                expire.store(false, Ordering::SeqCst);
                            } else if expire.load(Ordering::SeqCst) {
                                return axum::http::StatusCode::NOT_FOUND.into_response();
                            }
                            next.run(request).await
                        }
                    },
                ));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut config: McpServerConfig = toml::from_str("name = 'fixture'\ncommand = ''").unwrap();
        config.remote = Some(axiom_acp_extension::McpRemoteConnection {
            url: format!("http://{}/mcp", listener.local_addr().unwrap()),
            auth: axiom_acp_extension::McpAuthentication::None,
            client_id: None,
            client_metadata_url: None,
            http_headers: BTreeMap::new(),
            legacy_sse: false,
        });
        let server = tokio::spawn(async move { axum::serve(listener, app).await });

        let pool = Arc::new(McpConnectionPool::new());
        let tool = pid_tool_on(config, &pool, &SessionId::new());
        let turn = CancellationToken::new();
        call(&tool, json!({}), &turn).await.unwrap();
        expired.store(true, Ordering::SeqCst);
        for entry in pool.entries.lock().await.values_mut() {
            entry.last_used -= LIVENESS_CHECK_AFTER;
        }
        call(&tool, json!({}), &turn)
            .await
            .expect("a call that may have side effects does not meet the expired session");
        pool.shutdown_all().await;
        server.abort();
    }

    #[tokio::test]
    async fn idle_connections_are_limited_across_sessions() {
        let pool = Arc::new(McpConnectionPool::new());
        let sessions = [SessionId::new(), SessionId::new(), SessionId::new()];
        let turn = CancellationToken::new();
        for session in &sessions {
            call(&pid_tool(&pool, session), json!({}), &turn)
                .await
                .unwrap();
        }
        let mut entries = pool.entries.lock().await;
        let in_use = entries
            .iter()
            .find(|(key, _)| key.session_id == sessions[0])
            .map(|(_, entry)| Arc::clone(&entry.connection));
        let surplus = take_surplus_idle(&mut entries, 1);
        assert_eq!(surplus.len(), 1);
        assert!(
            entries.keys().all(|key| key.session_id != sessions[1]),
            "the longest unused idle connection goes first"
        );
        assert_eq!(entries.len(), 2);
        drop((entries, in_use));
        close_all(surplus).await;
        pool.shutdown_all().await;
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
            Some(Arc::new(pinned)),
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
