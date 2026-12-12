//! First-party MCP control; connection authority never comes from a prompt.
use super::*;
use crate::{AxiomError, Result};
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
    };
    connection.spawn(async move {
        let _guard = guard;
        match Box::pin(operation.apply(request)).await {
            Ok(mut state) => {
                state.remote_supported = remote_supported;
                if !remote_supported {
                    state.servers.retain(|server| server.remote.is_none());
                    state.selected_tools.retain(|name| {
                        state
                            .servers
                            .iter()
                            .any(|server| server.tools.iter().any(|tool| &tool.name == name))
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
        } = self;

        if let Action::CancelConnect { name } = &request.action {
            crate::desktop_mcp::remote::cancel_authorization(&store, name)?;
            return store.desktop_mcp_snapshot(thread.as_ref());
        }
        let lock_guard = lock.lock().await;
        let registry = sessions.lock().await;
        let snapshot = store.desktop_mcp_snapshot(thread.as_ref())?;
        if matches!(request.action, Action::List) {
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
        let (servers, selection, _lock_guard, registry) = match request.action {
            Action::List | Action::CancelConnect { .. } => unreachable!(),
            Action::Save { server } => {
                let mut servers = snapshot.servers;
                save_input(&store, &mut servers, *server).await?;
                (servers, None, lock_guard, registry)
            }
            Action::Import { servers: inputs } => {
                let mut servers = snapshot.servers;
                if inputs.len() > 32 {
                    return Err(AxiomError::Config(
                        "at most 32 MCP connections can be imported".into(),
                    ));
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
                server.status = "untested".into();
                server.error = None;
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
                server.status = "needs_auth".into();
                server.error = None;
                (servers, None, lock_guard, registry)
            }
            Action::Test { name } => {
                enum TestOutcome {
                    Tools(Vec<DesktopMcpTool>),
                    Error {
                        status: &'static str,
                        message: String,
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
                let configs = [config];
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
                        std::time::Duration::from_secs(30),
                        crate::mcp::connect_tools_cancellable(&configs, 64 * 1024, &test_cancellation),
                    ) => result,
                };
                let outcome = match result {
                    Ok(Ok(tools)) => {
                        let mut mapped: Vec<DesktopMcpTool> = tools
                            .iter()
                            .map(|t| DesktopMcpTool {
                                name: t.name().into(),
                                description: crate::mcp::redact_environment_text(
                                    t.description(),
                                    &configs[0].env,
                                ),
                                schema_hash: crate::desktop_mcp::schema_hash(&t.parameters()),
                            })
                            .collect();
                        mapped.sort_by(|a, b| a.name.cmp(&b.name));
                        for tool in tools {
                            tool.shutdown().await;
                        }
                        TestOutcome::Tools(mapped)
                    }
                    Ok(Err(AxiomError::Cancelled)) => return Err(AxiomError::Cancelled),
                    Ok(Err(error)) => {
                        if saved.remote.is_some() {
                            let (status, message) =
                                crate::mcp::classify_desktop_test_error(&configs[0], &error);
                            TestOutcome::Error { status, message }
                        } else {
                            // Process errors can echo credentials; keep local errors generic.
                            TestOutcome::Error {
                                status: "error",
                                message: "Could not initialize this local server within 30 seconds. Check its command, arguments, dependencies and credentials.".into(),
                            }
                        }
                    }
                    Err(_elapsed) => {
                        test_cancellation.cancel();
                        TestOutcome::Error {
                            status: "error",
                            message: if saved.remote.is_some() {
                                "Timed out connecting to this remote service after 30 seconds. Check its URL, availability and sign-in.".into()
                            } else {
                                "Could not initialize this local server within 30 seconds. Check its command, arguments, dependencies and credentials.".into()
                            },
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
                        && s.remote == saved.remote
                        && s.credential_id == saved.credential_id
                }) else {
                    return Err(AxiomError::InvalidTransition(
                        "MCP connection changed during test; refresh before saving".into(),
                    ));
                };
                match outcome {
                    TestOutcome::Tools(tools) => {
                        server.tools = tools;
                        server.status = "tested".into();
                        server.error = None;
                    }
                    TestOutcome::Error { status, message } => {
                        server.tools.clear();
                        server.status = status.into();
                        server.error = Some(message);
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
                (servers, Some((id, tools)), lock_guard, registry)
            }
        };
        if servers.len() > 32 {
            return Err(AxiomError::Config(
                "at most 32 MCP connections are supported".into(),
            ));
        }
        if cancellation.is_cancelled() || work_cancellation.is_cancelled() {
            return Err(AxiomError::Cancelled);
        }
        for session in registry.values() {
            runner
                .reset_session_permissions(&session.internal_id)
                .await?;
        }
        let old_servers = store.desktop_mcp_snapshot(None)?.servers;
        store.save_desktop_mcp(revision, servers, selection)?;
        let new_servers = store.desktop_mcp_snapshot(None)?.servers;
        let bound = store.clone();
        if crate::desktop_mcp::credential_task(move || {
                for old in old_servers {
                    if let Some(id) = &old.credential_id && !new_servers.iter().any(|s| s.credential_id.as_ref() == Some(id)) && crate::desktop_mcp::write_environment(&bound, &format!("{}:{id}", old.name), &BTreeMap::default()).is_err() {
                        tracing::warn!(server = %old.name, "could not clear retired MCP credentials from the system credential store");
                    }
                }
                Ok(())
            }).await.is_err() {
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
    let credential_id = if let Some(remote) = &input.remote {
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
    let unchanged = previous.is_some_and(|s| {
        same_transport
            && s.command == input.command
            && s.args == input.args
            && s.credential_id == credential_id
    });
    let tools = if unchanged {
        previous.expect("previous").tools.clone()
    } else {
        Vec::new()
    };
    let needs_auth = input
        .remote
        .as_ref()
        .is_some_and(|r| r.auth != McpAuthentication::None)
        && credential_id.is_none();
    let status = if needs_auth {
        "needs_auth"
    } else if tools.is_empty() {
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
        tools,
        status,
        error: None,
    };
    servers.retain(|s| s.name != server.name);
    servers.push(server);
    servers.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(())
}
