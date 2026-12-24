//! First-party MCP control; connection authority never comes from a prompt.
use super::*;
use crate::{
    AxiomError, Result,
    desktop_mcp::CatalogToolEntry,
    session::mcp::{DesktopMcpSelectionWrite, MAX_MCP_SERVERS},
};
use extension::{
    DesktopMcpAction as Action, DesktopMcpRequest, DesktopMcpResponse, DesktopMcpServer,
    DesktopMcpServerInput, DesktopMcpTool,
};
use std::collections::BTreeMap;

pub(super) async fn manage(
    context: &ServerContext,
    request: DesktopMcpRequest,
    responder: Responder<DesktopMcpResponse>,
    connection: &ConnectionTo<Client>,
) -> agent_client_protocol::Result<()> {
    if context.frontend != FrontendKind::DesktopChat
        || !extension_enabled(&context.extension_state, ExtensionFeature::DesktopMcp)
    {
        return responder.respond_with_error(extension_not_negotiated());
    }
    let remote_supported = extension_enabled(&context.extension_state, ExtensionFeature::RemoteMcp);
    let v3_supported = extension_enabled(&context.extension_state, ExtensionFeature::DesktopMcpV3);
    if !remote_supported
        && match &request.action {
            Action::Connect { .. } | Action::Disconnect { .. } | Action::CancelConnect { .. } => {
                true
            }
            Action::Save { server } => server.remote.is_some(),
            Action::Import { servers } => servers.iter().any(|s| s.remote.is_some()),
            _ => false,
        }
    {
        return responder.respond_with_error(extension_not_negotiated());
    }
    if !v3_supported
        && matches!(
            &request.action,
            Action::ListTools { .. } | Action::SelectServers { .. } | Action::GetPrompt { .. }
        )
    {
        return responder.respond_with_error(extension_not_negotiated());
    }
    let store = respond_or_return!(
        responder,
        context
            .store
            .as_ref()
            .ok_or_else(|| agent_client_protocol::util::internal_error(
                "account storage unavailable"
            ))
            .and_then(|s| s.bind_active_account().map_err(agent_error))
    );
    let thread = respond_or_return!(
        responder,
        request
            .thread_id
            .as_deref()
            .map(SessionId::from_str)
            .transpose()
            .map_err(|_| agent_client_protocol::util::internal_error("invalid thread ID"))
    );
    if thread.as_ref().is_some_and(SessionId::is_temporary) {
        return responder.respond_with_internal_error("MCP is unavailable in temporary chats.");
    }
    let sessions = context.sessions.clone();
    let runner = context.runner.clone();
    let lock = context.profile_settings_lock.clone();
    let cancellation = responder.cancellation();
    let work_cancellation = CancellationToken::new();
    let guard = respond_or_return!(
        responder,
        context
            .account_work
            .register(work_cancellation.clone())
            .map_err(agent_error)
    );
    let operation = McpOperation {
        store,
        thread,
        sessions,
        runner,
        lock,
        cancellation,
        work_cancellation,
        remote_supported,
        v3_supported,
    };
    connection.spawn(async move {
        let _guard = guard;
        match Box::pin(operation.apply(request)).await {
            Ok(mut state) => {
                state.remote_supported = remote_supported;
                state.v3_supported = v3_supported;
                if !remote_supported {
                    state.servers.retain(|server| server.remote.is_none());
                    state.selected_tools.retain(|name| {
                        state
                            .servers
                            .iter()
                            .any(|server| server.tools.iter().any(|tool| &tool.name == name))
                    });
                    state.server_selections.retain(|server_name, _| {
                        state.servers.iter().any(|s| &s.name == server_name)
                    });
                }
                responder.respond(state)
            }
            Err(error) => responder.respond_with_error(agent_error(error)),
        }
    })
}

struct McpOperation {
    store: SessionStore,
    thread: Option<SessionId>,
    sessions: Sessions,
    runner: Arc<dyn TurnRunner>,
    lock: Arc<Mutex<()>>,
    cancellation: agent_client_protocol::RequestCancellation,
    work_cancellation: CancellationToken,
    remote_supported: bool,
    v3_supported: bool,
}

impl McpOperation {
    async fn apply(self, request: DesktopMcpRequest) -> Result<DesktopMcpResponse> {
        let Self {
            store,
            thread,
            sessions,
            runner,
            lock,
            cancellation,
            work_cancellation,
            remote_supported,
            v3_supported,
        } = self;

        if let Action::CancelConnect { name } = &request.action {
            crate::desktop_mcp::remote::cancel_authorization(&store, name)?;
            return store.desktop_mcp_snapshot(thread.as_ref());
        }
        if let Action::ListTools {
            name,
            query,
            offset,
            limit,
        } = &request.action
        {
            if !v3_supported {
                return Err(AxiomError::Config(
                    "restart the updated Desktop app to paginate MCP tools".into(),
                ));
            }
            let mut snapshot = store.desktop_mcp_snapshot(thread.as_ref())?;
            let page = store.desktop_mcp_list_tools(
                name,
                query.as_deref(),
                offset.unwrap_or(0),
                limit.unwrap_or(50),
            )?;
            snapshot.tool_page = Some(page);
            return Ok(snapshot);
        }
        if let Action::GetPrompt {
            name,
            prompt,
            arguments,
        } = &request.action
        {
            if !v3_supported {
                return Err(AxiomError::Config(
                    "restart the updated Desktop app to fetch MCP prompts".into(),
                ));
            }
            let mut snapshot = store.desktop_mcp_snapshot(thread.as_ref())?;
            let saved = snapshot
                .servers
                .iter()
                .find(|s| &s.name == name)
                .cloned()
                .ok_or_else(|| AxiomError::Config("unknown MCP connection".into()))?;
            if !remote_supported && saved.remote.is_some() {
                return Err(AxiomError::Config(
                    "restart the updated Desktop app to use remote MCP prompts".into(),
                ));
            }
            let bound = store.clone();
            let config = crate::desktop_mcp::credential_task(move || {
                crate::desktop_mcp::launch_config(&bound, &saved)
            })
            .await?;
            let pool = crate::mcp::McpConnectionPool::new();
            let ephemeral_session = SessionId::new();
            let cancel = CancellationToken::new();
            let prompt_res = tokio::select! {
                () = cancellation.cancelled() => {
                    cancel.cancel();
                    Err(AxiomError::Cancelled)
                }
                () = work_cancellation.cancelled() => {
                    cancel.cancel();
                    Err(AxiomError::Cancelled)
                }
                res = crate::mcp::resources::get_mcp_prompt_text(
                    &pool,
                    &ephemeral_session,
                    &config,
                    prompt,
                    arguments.clone(),
                    &cancel,
                ) => res,
            };
            pool.shutdown_all().await;
            snapshot.prompt_text = Some(prompt_res?);
            return Ok(snapshot);
        }
        let lock_guard = lock.lock().await;
        let registry = sessions.lock().await;
        let mut snapshot = store.desktop_mcp_snapshot(thread.as_ref())?;
        if matches!(request.action, Action::List) {
            let stale = runner.stale_mcp_servers(thread.as_ref()).await;
            mark_stale_servers(&mut snapshot, &stale);
            return Ok(snapshot);
        }
        let revision = snapshot.revision;
        ensure_mcp_idle_state(
            request.expected_revision,
            revision,
            &registry,
            thread.as_ref(),
            &cancellation,
            &work_cancellation,
        )?;
        let mut updated_catalog: Option<(String, Vec<CatalogToolEntry>)> = None;
        let (servers, selection, _lock_guard, registry) = match request.action {
            Action::List
            | Action::CancelConnect { .. }
            | Action::ListTools { .. }
            | Action::GetPrompt { .. } => {
                unreachable!()
            }
            Action::Save { server } => {
                let mut servers = snapshot.servers;
                save_input(&store, &mut servers, *server).await?;
                (servers, None, lock_guard, registry)
            }
            Action::Import { servers: inputs } => {
                let mut servers = snapshot.servers;
                if inputs.len() > MAX_MCP_SERVERS {
                    return Err(AxiomError::Config(format!(
                        "at most {MAX_MCP_SERVERS} MCP connections can be imported"
                    )));
                }
                let mut names = std::collections::BTreeSet::new();
                for input in &inputs {
                    crate::desktop_mcp::validate_input(input)?;
                    if !names.insert(&input.name) {
                        return Err(AxiomError::Config(
                            "duplicate imported MCP server name".into(),
                        ));
                    }
                }
                for mut input in inputs {
                    input.enabled = false;
                    save_input(&store, &mut servers, input).await?;
                }
                (servers, None, lock_guard, registry)
            }
            Action::Delete { name } => {
                let mut servers = snapshot.servers;
                let Some(index) = servers.iter().position(|s| s.name == name) else {
                    return Err(AxiomError::Config("unknown MCP connection".into()));
                };
                servers.remove(index);
                (servers, None, lock_guard, registry)
            }
            Action::Connect { name } => {
                let saved = snapshot
                    .servers
                    .iter()
                    .find(|s| s.name == name)
                    .cloned()
                    .ok_or_else(|| AxiomError::Config("unknown MCP connection".into()))?;
                if saved
                    .remote
                    .as_ref()
                    .is_none_or(|r| r.auth != extension::McpAuthentication::Oauth)
                {
                    return Err(AxiomError::Config(
                        "browser sign-in requires an OAuth remote connection".into(),
                    ));
                }
                let (token, _authorization) =
                    crate::desktop_mcp::remote::begin_authorization(&store, &name)?;
                drop(registry);
                drop(lock_guard);
                let authorization =
                    crate::desktop_mcp::remote::authorize(&store, &saved, token.clone());
                tokio::pin!(authorization);
                let id = tokio::select! {
                    () = cancellation.cancelled() => { token.cancel(); authorization.await? },
                    () = work_cancellation.cancelled() => { token.cancel(); authorization.await? },
                    result = &mut authorization => result?,
                };
                let lock_guard = lock.lock().await;
                let registry = sessions.lock().await;
                let current = match store.desktop_mcp_snapshot(thread.as_ref()) {
                    Ok(current) => current,
                    Err(error) => {
                        clear_staged_credential(&store, &saved.name, &id).await;
                        return Err(error);
                    }
                };
                if let Err(error) = ensure_mcp_idle_state(
                    Some(revision),
                    current.revision,
                    &registry,
                    thread.as_ref(),
                    &cancellation,
                    &work_cancellation,
                ) {
                    clear_staged_credential(&store, &saved.name, &id).await;
                    return Err(error);
                }
                if !current
                    .servers
                    .iter()
                    .any(|s| s.name == name && s.remote == saved.remote)
                {
                    clear_staged_credential(&store, &saved.name, &id).await;
                    return Err(AxiomError::InvalidTransition(
                        "MCP connection changed during sign-in; refresh before saving".into(),
                    ));
                }
                let mut servers = current.servers;
                let server = servers
                    .iter_mut()
                    .find(|s| s.name == name)
                    .expect("verified server exists");
                server.credential_id = Some(id);
                server.tools.clear();
                server.tool_count = 0;
                server.prompts.clear();
                server.supports_resources = false;
                server.catalog_stale = false;
                server.status = "untested".into();
                server.error = None;
                server.diagnostics = None;
                (servers, None, lock_guard, registry)
            }
            Action::Disconnect { name } => {
                let mut servers = snapshot.servers;
                let server = servers
                    .iter_mut()
                    .find(|s| s.name == name)
                    .ok_or_else(|| AxiomError::Config("unknown MCP connection".into()))?;
                if server.remote.is_none() {
                    return Err(AxiomError::Config(
                        "only remote connections have a service sign-in".into(),
                    ));
                }
                server.credential_id = None;
                server.enabled = false;
                server.tools.clear();
                server.tool_count = 0;
                server.prompts.clear();
                server.supports_resources = false;
                server.catalog_stale = false;
                server.status = "needs_auth".into();
                server.error = None;
                server.diagnostics = None;
                (servers, None, lock_guard, registry)
            }
            Action::Test { name } => {
                enum TestOutcome {
                    Ready(crate::mcp::ServerTestSummary),
                    Error {
                        status: &'static str,
                        message: String,
                        diagnostics: Option<String>,
                    },
                }
                let saved = snapshot
                    .servers
                    .iter()
                    .find(|s| s.name == name)
                    .cloned()
                    .ok_or_else(|| AxiomError::Config("unknown MCP connection".into()))?;
                drop(registry);
                drop(lock_guard);
                let bound = store.clone();
                let server_for_config = saved.clone();
                let config = crate::desktop_mcp::credential_task(move || {
                    crate::desktop_mcp::launch_config(&bound, &server_for_config)
                })
                .await?;
                let test_timeout =
                    std::time::Duration::from_secs(config.startup_timeout_secs.max(30));
                let test_cancellation = CancellationToken::new();
                let result = tokio::select! {
                    () = cancellation.cancelled() => {
                        test_cancellation.cancel();
                        return Err(AxiomError::Cancelled);
                    }
                    () = work_cancellation.cancelled() => {
                        test_cancellation.cancel();
                        return Err(AxiomError::Cancelled);
                    }
                    result = tokio::time::timeout(
                        test_timeout,
                        crate::mcp::inspect_server(&config, &test_cancellation),
                    ) => result,
                };
                let outcome = match result {
                    Ok(Ok(summary)) => TestOutcome::Ready(summary),
                    Ok(Err((AxiomError::Cancelled, _))) => return Err(AxiomError::Cancelled),
                    Ok(Err((error, diagnostics))) => {
                        if saved.remote.is_some() {
                            let (status, message) =
                                crate::mcp::classify_desktop_test_error(&config, &error);
                            TestOutcome::Error {
                                status,
                                message,
                                diagnostics: None,
                            }
                        } else {
                            let message = format!(
                                "Could not initialize this local server within {} seconds. Check its command, arguments, working directory, dependencies and credentials.",
                                test_timeout.as_secs()
                            );
                            TestOutcome::Error {
                                status: "error",
                                message,
                                diagnostics,
                            }
                        }
                    }
                    Err(_elapsed) => {
                        test_cancellation.cancel();
                        TestOutcome::Error {
                            status: "error",
                            message: if saved.remote.is_some() {
                                format!(
                                    "Timed out connecting to this remote service after {} seconds. Check its URL, availability and sign-in.",
                                    test_timeout.as_secs()
                                )
                            } else {
                                format!(
                                    "Could not initialize this local server within {} seconds. Check its command, arguments, working directory, dependencies and credentials.",
                                    test_timeout.as_secs()
                                )
                            },
                            diagnostics: None,
                        }
                    }
                };
                let lock_guard = lock.lock().await;
                let registry = sessions.lock().await;
                let current = store.desktop_mcp_snapshot(thread.as_ref())?;
                ensure_mcp_idle_state(
                    Some(revision),
                    current.revision,
                    &registry,
                    thread.as_ref(),
                    &cancellation,
                    &work_cancellation,
                )?;
                let mut servers = current.servers;
                let Some(server) = servers.iter_mut().find(|s| {
                    s.name == name
                        && s.command == saved.command
                        && s.args == saved.args
                        && s.cwd == saved.cwd
                        && s.remote == saved.remote
                        && s.credential_id == saved.credential_id
                        && s.secret_headers_credential_id == saved.secret_headers_credential_id
                }) else {
                    return Err(AxiomError::InvalidTransition(
                        "MCP connection changed during test; refresh before saving".into(),
                    ));
                };
                match outcome {
                    TestOutcome::Ready(summary) => {
                        server.tool_count = summary.tools.len();
                        server.tools = summary
                            .tools
                            .iter()
                            .take(crate::session::mcp::MAX_INLINE_TOOLS_PER_SERVER)
                            .map(|e| DesktopMcpTool {
                                name: e.public_name.clone(),
                                remote_name: Some(e.remote_name.clone()),
                                description: e.description.clone(),
                                schema_hash: e.schema_hash.clone(),
                            })
                            .collect();
                        server.prompts = summary.prompts;
                        server.supports_resources = summary.supports_resources;
                        server.transport_used = Some(summary.transport_used);
                        server.catalog_stale = false;
                        server.status = "tested".into();
                        server.error = None;
                        server.diagnostics = None;
                        updated_catalog = Some((name.clone(), summary.tools));
                    }
                    TestOutcome::Error {
                        status,
                        message,
                        diagnostics,
                    } => {
                        server.tools.clear();
                        server.tool_count = 0;
                        server.prompts.clear();
                        server.supports_resources = false;
                        server.catalog_stale = false;
                        server.status = status.into();
                        server.error = Some(message);
                        server.diagnostics = diagnostics;
                    }
                }
                (servers, None, lock_guard, registry)
            }
            Action::Select { tools } => {
                let servers = snapshot.servers;
                if !remote_supported
                    && tools.iter().any(|name| {
                        servers.iter().any(|server| {
                            server.remote.is_some()
                                && server.tools.iter().any(|tool| &tool.name == name)
                        })
                    })
                {
                    return Err(AxiomError::Config(
                        "restart the updated Desktop app to select remote tools".into(),
                    ));
                }
                let id = thread.as_ref().ok_or_else(|| {
                    AxiomError::Config("a thread is required for MCP tool selection".into())
                })?;
                (
                    servers,
                    Some(DesktopMcpSelectionWrite::Flat(id, tools)),
                    lock_guard,
                    registry,
                )
            }
            Action::SelectServers {
                servers: server_selections,
            } => {
                if !v3_supported {
                    return Err(AxiomError::Config(
                        "restart the updated Desktop app to use server-scoped MCP selections"
                            .into(),
                    ));
                }
                let servers = snapshot.servers;
                if !remote_supported
                    && server_selections.keys().any(|name| {
                        servers
                            .iter()
                            .any(|server| &server.name == name && server.remote.is_some())
                    })
                {
                    return Err(AxiomError::Config(
                        "restart the updated Desktop app to select remote tools".into(),
                    ));
                }
                let id = thread.as_ref().ok_or_else(|| {
                    AxiomError::Config("a thread is required for MCP tool selection".into())
                })?;
                (
                    servers,
                    Some(DesktopMcpSelectionWrite::ByServer(id, server_selections)),
                    lock_guard,
                    registry,
                )
            }
        };
        if servers.len() > MAX_MCP_SERVERS {
            return Err(AxiomError::Config(format!(
                "at most {MAX_MCP_SERVERS} MCP connections are supported"
            )));
        }
        if cancellation.is_cancelled() || work_cancellation.is_cancelled() {
            return Err(AxiomError::Cancelled);
        }
        runner.invalidate_mcp_connections().await;
        for session in registry.values() {
            runner
                .reset_session_permissions(&session.internal_id)
                .await?;
        }
        let old_servers = store.desktop_mcp_snapshot(None)?.servers;
        let catalog_ref = updated_catalog
            .as_ref()
            .map(|(name, entries)| (name.as_str(), entries.clone()));
        store.save_desktop_mcp_with_catalog(revision, servers, catalog_ref, selection)?;
        let new_servers = store.desktop_mcp_snapshot(None)?.servers;
        let bound = store.clone();
        if crate::desktop_mcp::credential_task(move || {
            for old in old_servers {
                if let Some(id) = &old.credential_id
                    && !new_servers
                        .iter()
                        .any(|s| s.credential_id.as_ref() == Some(id))
                    && crate::desktop_mcp::write_environment(
                        &bound,
                        &format!("{}:{id}", old.name),
                        &BTreeMap::default(),
                    )
                    .is_err()
                {
                    tracing::warn!(
                        server = %old.name,
                        "could not clear retired MCP credentials from the system credential store"
                    );
                }
                if let Some(id) = &old.secret_headers_credential_id
                    && !new_servers
                        .iter()
                        .any(|s| s.secret_headers_credential_id.as_ref() == Some(id))
                    && crate::desktop_mcp::write_environment(
                        &bound,
                        &format!("{}:headers:{id}", old.name),
                        &BTreeMap::default(),
                    )
                    .is_err()
                {
                    tracing::warn!(
                        server = %old.name,
                        "could not clear retired MCP secret headers from the system credential store"
                    );
                }
            }
            Ok(())
        })
        .await
        .is_err()
        {
            tracing::warn!("MCP retired credential cleanup did not complete");
        }
        store.desktop_mcp_snapshot(thread.as_ref())
    }
}

fn ensure_mcp_idle_state(
    expected_revision: Option<u64>,
    actual_revision: u64,
    registry: &SessionRegistry,
    thread: Option<&SessionId>,
    cancellation: &agent_client_protocol::RequestCancellation,
    work_cancellation: &CancellationToken,
) -> Result<()> {
    if cancellation.is_cancelled() || work_cancellation.is_cancelled() {
        return Err(AxiomError::Cancelled);
    }
    if expected_revision != Some(actual_revision) {
        return Err(AxiomError::InvalidTransition(
            "MCP settings changed; refresh before saving".into(),
        ));
    }
    // Account-wide executable edits cannot race any active prompt. Tool selection
    // is also idle-only, and remains independent of Agent's builtin permissions.
    if !registry.active_work.is_empty() {
        return Err(AxiomError::InvalidTransition(
            "wait for active operations before changing MCP settings".into(),
        ));
    }
    if let Some(id) = thread
        && !registry.contains_key(&protocol::SessionId::new(id.to_string()))
    {
        return Err(AxiomError::InvalidTransition(
            "open the thread before selecting MCP tools".into(),
        ));
    }
    Ok(())
}

async fn clear_staged_credential(store: &SessionStore, server_name: &str, credential_id: &str) {
    let bound = store.clone();
    let entry = format!("{server_name}:{credential_id}");
    if crate::desktop_mcp::credential_task(move || {
        crate::desktop_mcp::write_environment(&bound, &entry, &BTreeMap::default())
    })
    .await
    .is_err()
    {
        tracing::warn!(
            server = %server_name,
            "could not clear staged MCP credentials from the system credential store"
        );
    }
}

async fn save_input(
    store: &SessionStore,
    servers: &mut Vec<DesktopMcpServer>,
    input: DesktopMcpServerInput,
) -> Result<()> {
    use extension::McpAuthentication;
    crate::desktop_mcp::validate_input(&input)?;
    let previous = servers.iter().find(|s| s.name == input.name);
    let same_transport = previous.is_some_and(|s| s.remote == input.remote);
    let mut environment_keys = Vec::new();
    let mut secrets = None;
    let mut secret_header_keys = Vec::new();
    let mut secret_headers_to_store = None;
    let mut secret_headers_credential_id = None;

    let credential_id = if let Some(remote) = &input.remote {
        if let Some(headers) = &input.secret_headers {
            secret_header_keys = headers.keys().cloned().collect();
            if !headers.is_empty() {
                secret_headers_to_store = Some(headers.clone());
                secret_headers_credential_id = Some(uuid::Uuid::new_v4().to_string());
            }
        } else if same_transport {
            secret_header_keys = previous
                .map(|s| s.secret_header_keys.clone())
                .unwrap_or_default();
            secret_headers_credential_id =
                previous.and_then(|s| s.secret_headers_credential_id.clone());
        }
        match remote.auth {
            McpAuthentication::None => None,
            McpAuthentication::Bearer => {
                if let Some(token) = &input.bearer_token {
                    if token.is_empty() {
                        None
                    } else {
                        secrets = Some(BTreeMap::from([(
                            crate::desktop_mcp::remote::BEARER_KEY.into(),
                            token.clone(),
                        )]));
                        Some(uuid::Uuid::new_v4().to_string())
                    }
                } else if same_transport {
                    previous.and_then(|s| s.credential_id.clone())
                } else {
                    None
                }
            }
            McpAuthentication::Oauth => {
                if same_transport {
                    previous.and_then(|s| s.credential_id.clone())
                } else {
                    None
                }
            }
        }
    } else if let Some(env) = &input.env {
        environment_keys = env.keys().cloned().collect();
        if env.is_empty() {
            None
        } else {
            secrets = Some(env.clone());
            Some(uuid::Uuid::new_v4().to_string())
        }
    } else if same_transport {
        environment_keys = previous
            .map(|s| s.environment_keys.clone())
            .unwrap_or_default();
        previous.and_then(|s| s.credential_id.clone())
    } else {
        None
    };
    if let Some(secrets) = secrets {
        let bound = store.clone();
        let name = format!(
            "{}:{}",
            input.name,
            credential_id.as_ref().expect("new credential ID")
        );
        crate::desktop_mcp::credential_task(move || {
            crate::desktop_mcp::write_environment(&bound, &name, &secrets)
        })
        .await?;
    }
    if let Some(secret_headers) = secret_headers_to_store {
        let bound = store.clone();
        let name = format!(
            "{}:headers:{}",
            input.name,
            secret_headers_credential_id
                .as_ref()
                .expect("new secret headers credential ID")
        );
        crate::desktop_mcp::credential_task(move || {
            crate::desktop_mcp::write_environment(&bound, &name, &secret_headers)
        })
        .await?;
    }
    let cwd = match &input.cwd {
        Some(value) if value.is_empty() => None,
        Some(value) => Some(value.clone()),
        None if same_transport => previous.and_then(|s| s.cwd.clone()),
        None => None,
    };
    let read_only_tools = input
        .read_only_tools
        .or_else(|| {
            same_transport
                .then(|| previous.map(|s| s.read_only_tools.clone()))
                .flatten()
        })
        .unwrap_or_default();
    let tool_timeout_secs = input
        .tool_timeout_secs
        .or_else(|| previous.map(|s| s.tool_timeout_secs))
        .unwrap_or_else(crate::config::default_mcp_tool_timeout_secs);
    let startup_timeout_secs = input
        .startup_timeout_secs
        .or_else(|| previous.map(|s| s.startup_timeout_secs))
        .unwrap_or_else(crate::config::default_mcp_startup_timeout_secs);
    let required = input
        .required
        .or_else(|| previous.map(|s| s.required))
        .unwrap_or(false);

    let unchanged = previous.is_some_and(|s| {
        same_transport
            && s.command == input.command
            && s.args == input.args
            && s.cwd == cwd
            && s.credential_id == credential_id
            && s.secret_headers_credential_id == secret_headers_credential_id
    });
    let (tools, tool_count, prompts, supports_resources, transport_used) = if unchanged {
        let prev = previous.expect("previous");
        (
            prev.tools.clone(),
            prev.tool_count.max(prev.tools.len()),
            prev.prompts.clone(),
            prev.supports_resources,
            prev.transport_used.clone(),
        )
    } else {
        (Vec::new(), 0, Vec::new(), false, None)
    };
    let needs_auth = input
        .remote
        .as_ref()
        .is_some_and(|r| r.auth != McpAuthentication::None)
        && credential_id.is_none();
    let status = if needs_auth {
        "needs_auth"
    } else if tool_count == 0 && tools.is_empty() {
        "untested"
    } else {
        "tested"
    }
    .into();
    let server = DesktopMcpServer {
        display_name: input
            .display_name
            .or_else(|| previous.and_then(|s| s.display_name.clone())),
        name: input.name,
        command: input.command,
        args: input.args,
        remote: input.remote,
        enabled: input.enabled,
        environment_keys,
        credential_id,
        secret_header_keys,
        secret_headers_credential_id,
        read_only_tools,
        tool_timeout_secs,
        startup_timeout_secs,
        required,
        cwd,
        tool_count,
        tools,
        prompts,
        supports_resources,
        transport_used,
        catalog_stale: false,
        status,
        error: None,
        diagnostics: None,
    };
    servers.retain(|s| s.name != server.name);
    servers.push(server);
    servers.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(())
}

fn mark_stale_servers(snapshot: &mut DesktopMcpResponse, stale_servers: &[String]) {
    if stale_servers.is_empty() {
        return;
    }
    let stale: std::collections::BTreeSet<&str> =
        stale_servers.iter().map(String::as_str).collect();
    for server in &mut snapshot.servers {
        if stale.contains(server.name.as_str()) {
            server.catalog_stale = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_server(name: &str) -> DesktopMcpServer {
        DesktopMcpServer {
            display_name: None,
            name: name.into(),
            command: "echo".into(),
            args: vec![],
            remote: None,
            enabled: true,
            environment_keys: vec![],
            credential_id: None,
            secret_header_keys: vec![],
            secret_headers_credential_id: None,
            read_only_tools: vec![],
            tool_timeout_secs: 300,
            startup_timeout_secs: 15,
            required: false,
            cwd: None,
            tool_count: 0,
            tools: vec![],
            prompts: vec![],
            supports_resources: false,
            transport_used: None,
            catalog_stale: false,
            status: "tested".into(),
            error: None,
            diagnostics: None,
        }
    }

    #[test]
    fn mark_stale_servers_flags_only_matching_entries() {
        let mut response = DesktopMcpResponse {
            remote_supported: true,
            v3_supported: true,
            revision: 1,
            servers: vec![test_server("alpha"), test_server("beta")],
            selected_tools: vec![],
            server_selections: BTreeMap::new(),
            tool_page: None,
            prompt_text: None,
        };
        mark_stale_servers(&mut response, &["beta".into()]);
        assert!(!response.servers[0].catalog_stale);
        assert!(response.servers[1].catalog_stale);
    }
}
