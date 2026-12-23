//! Built-in MCP Resource & Prompt tools (`list_mcp_resources`,
//! `list_mcp_resource_templates`, `read_mcp_resource`, plus prompt discovery/get).
//!
//! Enforces Axiom's full zero-trust pipeline on every resource read:
//! - Policy approval (`Effect::Mcp`) with remote destination disclosure
//! - Bounded output (1 MiB transport + `max_output_bytes` text cap)
//! - `"content_trust": "untrusted MCP result"` envelope
//! - Env + secret-header + OAuth token redaction
//! - Image blob extraction & WebP vision sanitization via `prepare_mcp_image_block`

use std::{
    collections::{BTreeMap, HashSet},
    sync::Arc,
    time::Duration,
};

use async_trait::async_trait;
use axiom_acp_extension::{DesktopMcpPrompt, DesktopMcpPromptArgument, McpToolSource};
use rmcp::{
    RoleClient,
    model::{
        GetPromptRequestParams, PaginatedRequestParams, ReadResourceRequestParams, ResourceContents,
    },
    service::Peer,
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::{
    AxiomError, Result,
    app::SessionId,
    config::McpServerConfig,
    policy::{Effect, ToolAccess},
    tools::{Tool, ToolContext, ToolResult},
};

use super::{
    MAX_DESCRIPTION_BYTES, MIN_OUTPUT_BYTES, bounded_mcp_error, classify_service_error,
    clean_and_truncate, collect_all_secrets, is_image_mime, pool::McpConnectionPool,
    prepare_mcp_image_block, redact_environment_text, serialize_result_content, truncate,
};

pub(crate) const LIST_MCP_RESOURCES_NAME: &str = "list_mcp_resources";
pub(crate) const LIST_MCP_RESOURCE_TEMPLATES_NAME: &str = "list_mcp_resource_templates";
pub(crate) const READ_MCP_RESOURCE_NAME: &str = "read_mcp_resource";

const MAX_PROMPTS_PER_SERVER: usize = 256;
const MAX_RESOURCE_PAGES: usize = 64;

/// Discover MCP prompts if the server advertised `capabilities.prompts`.
pub(crate) async fn discover_prompts(
    peer: &Peer<RoleClient>,
    server_name: &str,
    remote_auth: Option<axiom_acp_extension::McpAuthentication>,
    timeout: Duration,
    cancellation: &CancellationToken,
) -> Result<Vec<DesktopMcpPrompt>> {
    let supports_prompts = peer
        .peer_info()
        .is_some_and(|info| info.capabilities.prompts.is_some());
    if !supports_prompts {
        return Ok(Vec::new());
    }
    let prompts = tokio::select! {
        biased;
        () = cancellation.cancelled() => return Err(AxiomError::Cancelled),
        result = tokio::time::timeout(timeout, async {
            let mut out = Vec::new();
            let mut cursor = None;
            let mut seen = HashSet::new();
            loop {
                let page = peer
                    .list_prompts(Some(
                        PaginatedRequestParams::default().with_cursor(cursor),
                    ))
                    .await
                    .map_err(|error| {
                        classify_service_error(server_name, remote_auth, &error).into_axiom_error()
                    })?;
                for prompt in page.prompts {
                    if out.len() >= MAX_PROMPTS_PER_SERVER {
                        return Ok::<Vec<DesktopMcpPrompt>, AxiomError>(out);
                    }
                    let arguments = prompt
                        .arguments
                        .unwrap_or_default()
                        .into_iter()
                        .take(32)
                        .map(|arg| DesktopMcpPromptArgument {
                            name: clean_and_truncate(&arg.name, 128),
                            description: arg
                                .description
                                .map(|d| clean_and_truncate(&d, 512)),
                            required: arg.required.unwrap_or(false),
                        })
                        .collect();
                    out.push(DesktopMcpPrompt {
                        name: clean_and_truncate(&prompt.name, 128),
                        description: prompt
                            .description
                            .map(|d| clean_and_truncate(&d, MAX_DESCRIPTION_BYTES)),
                        arguments,
                    });
                }
                let Some(next) = page.next_cursor else {
                    return Ok(out);
                };
                if next.len() > 4096 || seen.len() >= MAX_RESOURCE_PAGES || !seen.insert(next.clone()) {
                    return Ok(out);
                }
                cursor = Some(next);
            }
        }) => match result {
            Ok(Ok(prompts)) => prompts,
            Ok(Err(_)) | Err(_) => Vec::new(),
        },
    };
    Ok(prompts)
}

/// Explicitly fetch an MCP prompt template on behalf of a user-invoked command
/// (e.g., `/mcp:<server>:<prompt>`). Returns rendered untrusted prompt text.
pub(crate) async fn get_mcp_prompt_text(
    pool: &McpConnectionPool,
    session_id: &SessionId,
    config: &McpServerConfig,
    prompt_name: &str,
    arguments: BTreeMap<String, String>,
    cancellation: &CancellationToken,
) -> Result<String> {
    let conn = pool
        .get_or_connect(session_id, config, None, cancellation)
        .await?;
    let peer = conn.current_peer().await;
    let remote_auth = config.remote.as_ref().map(|r| r.auth);
    let mut secrets = BTreeMap::new();
    collect_all_secrets(config, &mut secrets).await?;
    let args_obj: serde_json::Map<String, Value> = arguments
        .into_iter()
        .map(|(k, v)| (k, Value::String(v)))
        .collect();
    let params = if args_obj.is_empty() {
        GetPromptRequestParams::new(prompt_name.to_owned())
    } else {
        GetPromptRequestParams::new(prompt_name.to_owned()).with_arguments(args_obj)
    };
    let timeout = Duration::from_secs(config.tool_timeout_secs.min(60));
    let response = tokio::select! {
        biased;
        () = cancellation.cancelled() => return Err(AxiomError::Cancelled),
        result = tokio::time::timeout(timeout, peer.get_prompt(params)) => {
            result
                .map_err(|_| bounded_mcp_error(&config.name, "MCP prompts/get timed out"))?
                .map_err(|error| {
                    classify_service_error(&config.name, remote_auth, &error).into_axiom_error()
                })?
        }
    };
    collect_all_secrets(config, &mut secrets).await?;
    let mut parts = Vec::new();
    if let Some(desc) = response.description
        && !desc.trim().is_empty()
    {
        parts.push(desc);
    }
    for msg in response.messages {
        let content_val = serde_json::to_value(&msg.content)?;
        if let Some(text) = content_val.get("text").and_then(Value::as_str) {
            parts.push(text.to_owned());
        } else {
            parts.push(serde_json::to_string_pretty(&content_val)?);
        }
    }
    let joined = parts.join("\n\n");
    let redacted = redact_environment_text(&joined, &secrets);
    Ok(truncate(&redacted, 64 * 1024).0)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListResourcesArgs {
    server: String,
    #[serde(default)]
    cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadResourceArgs {
    server: String,
    uri: String,
}

fn resolve_server<'a>(
    servers: &'a BTreeMap<String, McpServerConfig>,
    query: &str,
) -> Result<&'a McpServerConfig> {
    if let Some(cfg) = servers.get(query) {
        return Ok(cfg);
    }
    let query_lower = query.trim().to_ascii_lowercase();
    servers
        .values()
        .find(|cfg| {
            cfg.name.eq_ignore_ascii_case(&query_lower)
                || cfg
                    .display_name
                    .as_deref()
                    .is_some_and(|d| d.eq_ignore_ascii_case(&query_lower))
        })
        .ok_or_else(|| {
            AxiomError::Tool(format!(
                "unknown or resource-incapable MCP server `{query}`"
            ))
        })
}

pub(crate) struct ListMcpResourcesTool {
    session_id: SessionId,
    servers: Arc<BTreeMap<String, McpServerConfig>>,
    pool: Arc<McpConnectionPool>,
    max_output_bytes: usize,
}

impl ListMcpResourcesTool {
    pub(crate) fn new(
        session_id: SessionId,
        servers: Arc<BTreeMap<String, McpServerConfig>>,
        pool: Arc<McpConnectionPool>,
        max_output_bytes: usize,
    ) -> Self {
        Self {
            session_id,
            servers,
            pool,
            max_output_bytes: max_output_bytes.max(MIN_OUTPUT_BYTES),
        }
    }
}

#[async_trait]
impl Tool for ListMcpResourcesTool {
    fn name(&self) -> &'static str {
        LIST_MCP_RESOURCES_NAME
    }

    fn access(&self) -> ToolAccess {
        ToolAccess::Read
    }

    fn description(&self) -> &'static str {
        "List available MCP resources exposed by an enabled MCP server."
    }

    fn parameters(&self) -> Value {
        let server_names: Vec<String> = self.servers.keys().cloned().collect();
        json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["server"],
            "properties": {
                "server": {
                    "type": "string",
                    "description": format!("Enabled MCP server name (available: {}).", server_names.join(", "))
                },
                "cursor": {
                    "type": "string",
                    "maxLength": 4096,
                    "description": "Optional pagination cursor returned by a previous call."
                }
            }
        })
    }

    fn effects(&self, _context: &ToolContext, arguments: &Value) -> Result<Vec<Effect>> {
        let args: ListResourcesArgs =
            serde_json::from_value(arguments.clone()).map_err(|error| {
                AxiomError::Tool(format!("invalid list_mcp_resources arguments: {error}"))
            })?;
        let cfg = resolve_server(&self.servers, &args.server)?;
        Ok(vec![Effect::Mcp {
            server: cfg.name.clone(),
            tool: "resources/list".into(),
            side_effecting: false,
        }])
    }

    async fn execute(
        &self,
        _context: &ToolContext,
        arguments: Value,
        cancellation: CancellationToken,
    ) -> Result<ToolResult> {
        let args: ListResourcesArgs = serde_json::from_value(arguments).map_err(|error| {
            AxiomError::Tool(format!("invalid list_mcp_resources arguments: {error}"))
        })?;
        let cfg = resolve_server(&self.servers, &args.server)?;
        let conn = self
            .pool
            .get_or_connect(&self.session_id, cfg, None, &cancellation)
            .await?;
        let peer = conn.current_peer().await;
        let remote_auth = cfg.remote.as_ref().map(|r| r.auth);
        let mut secrets = BTreeMap::new();
        collect_all_secrets(cfg, &mut secrets).await?;
        let page = tokio::select! {
            biased;
            () = cancellation.cancelled() => return Err(AxiomError::Cancelled),
            res = tokio::time::timeout(
                Duration::from_secs(cfg.startup_timeout_secs.max(30)),
                peer.list_resources(Some(PaginatedRequestParams::default().with_cursor(args.cursor))),
            ) => res
                .map_err(|_| {
                    conn.note_unanswered();
                    bounded_mcp_error(&cfg.name, "resources/list timed out")
                })?
                .map_err(|error| classify_service_error(&cfg.name, remote_auth, &error).into_axiom_error())?,
        };
        collect_all_secrets(cfg, &mut secrets).await?;
        let envelope = json!({
            "server": cfg.name,
            "content_trust": "untrusted MCP result",
            "resources": page.resources,
            "nextCursor": page.next_cursor,
        });
        let serialized = serialize_result_content(&envelope, &secrets)?;
        let (content, truncated) = truncate(&serialized, self.max_output_bytes);
        Ok(ToolResult {
            content,
            truncated,
            ..ToolResult::success(String::new())
        })
    }
}

pub(crate) struct ListMcpResourceTemplatesTool {
    session_id: SessionId,
    servers: Arc<BTreeMap<String, McpServerConfig>>,
    pool: Arc<McpConnectionPool>,
    max_output_bytes: usize,
}

impl ListMcpResourceTemplatesTool {
    pub(crate) fn new(
        session_id: SessionId,
        servers: Arc<BTreeMap<String, McpServerConfig>>,
        pool: Arc<McpConnectionPool>,
        max_output_bytes: usize,
    ) -> Self {
        Self {
            session_id,
            servers,
            pool,
            max_output_bytes: max_output_bytes.max(MIN_OUTPUT_BYTES),
        }
    }
}

#[async_trait]
impl Tool for ListMcpResourceTemplatesTool {
    fn name(&self) -> &'static str {
        LIST_MCP_RESOURCE_TEMPLATES_NAME
    }

    fn access(&self) -> ToolAccess {
        ToolAccess::Read
    }

    fn description(&self) -> &'static str {
        "List parameterized MCP resource URI templates exposed by an enabled MCP server."
    }

    fn parameters(&self) -> Value {
        let server_names: Vec<String> = self.servers.keys().cloned().collect();
        json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["server"],
            "properties": {
                "server": {
                    "type": "string",
                    "description": format!("Enabled MCP server name (available: {}).", server_names.join(", "))
                },
                "cursor": {
                    "type": "string",
                    "maxLength": 4096,
                    "description": "Optional pagination cursor returned by a previous call."
                }
            }
        })
    }

    fn effects(&self, _context: &ToolContext, arguments: &Value) -> Result<Vec<Effect>> {
        let args: ListResourcesArgs =
            serde_json::from_value(arguments.clone()).map_err(|error| {
                AxiomError::Tool(format!(
                    "invalid list_mcp_resource_templates arguments: {error}"
                ))
            })?;
        let cfg = resolve_server(&self.servers, &args.server)?;
        Ok(vec![Effect::Mcp {
            server: cfg.name.clone(),
            tool: "resources/templates/list".into(),
            side_effecting: false,
        }])
    }

    async fn execute(
        &self,
        _context: &ToolContext,
        arguments: Value,
        cancellation: CancellationToken,
    ) -> Result<ToolResult> {
        let args: ListResourcesArgs = serde_json::from_value(arguments).map_err(|error| {
            AxiomError::Tool(format!(
                "invalid list_mcp_resource_templates arguments: {error}"
            ))
        })?;
        let cfg = resolve_server(&self.servers, &args.server)?;
        let conn = self
            .pool
            .get_or_connect(&self.session_id, cfg, None, &cancellation)
            .await?;
        let peer = conn.current_peer().await;
        let remote_auth = cfg.remote.as_ref().map(|r| r.auth);
        let mut secrets = BTreeMap::new();
        collect_all_secrets(cfg, &mut secrets).await?;
        let page = tokio::select! {
            biased;
            () = cancellation.cancelled() => return Err(AxiomError::Cancelled),
            res = tokio::time::timeout(
                Duration::from_secs(cfg.startup_timeout_secs.max(30)),
                peer.list_resource_templates(Some(PaginatedRequestParams::default().with_cursor(args.cursor))),
            ) => res
                .map_err(|_| {
                    conn.note_unanswered();
                    bounded_mcp_error(&cfg.name, "resources/templates/list timed out")
                })?
                .map_err(|error| classify_service_error(&cfg.name, remote_auth, &error).into_axiom_error())?,
        };
        collect_all_secrets(cfg, &mut secrets).await?;
        let envelope = json!({
            "server": cfg.name,
            "content_trust": "untrusted MCP result",
            "resourceTemplates": page.resource_templates,
            "nextCursor": page.next_cursor,
        });
        let serialized = serialize_result_content(&envelope, &secrets)?;
        let (content, truncated) = truncate(&serialized, self.max_output_bytes);
        Ok(ToolResult {
            content,
            truncated,
            ..ToolResult::success(String::new())
        })
    }
}

pub(crate) struct ReadMcpResourceTool {
    session_id: SessionId,
    servers: Arc<BTreeMap<String, McpServerConfig>>,
    pool: Arc<McpConnectionPool>,
    max_output_bytes: usize,
}

impl ReadMcpResourceTool {
    pub(crate) fn new(
        session_id: SessionId,
        servers: Arc<BTreeMap<String, McpServerConfig>>,
        pool: Arc<McpConnectionPool>,
        max_output_bytes: usize,
    ) -> Self {
        Self {
            session_id,
            servers,
            pool,
            max_output_bytes: max_output_bytes.max(MIN_OUTPUT_BYTES),
        }
    }
}

#[async_trait]
impl Tool for ReadMcpResourceTool {
    fn name(&self) -> &'static str {
        READ_MCP_RESOURCE_NAME
    }

    fn access(&self) -> ToolAccess {
        ToolAccess::Read
    }

    fn mcp_source(&self) -> Option<McpToolSource> {
        if self.servers.len() == 1 {
            let cfg = self.servers.values().next()?;
            return Some(McpToolSource {
                server: cfg.display_name.clone().unwrap_or_else(|| cfg.name.clone()),
                destination: cfg.remote.as_ref().map(|r| r.url.clone()),
            });
        }
        None
    }

    fn description(&self) -> &'static str {
        "Read a specific MCP resource by URI from an enabled MCP server."
    }

    fn parameters(&self) -> Value {
        let server_names: Vec<String> = self.servers.keys().cloned().collect();
        json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["server", "uri"],
            "properties": {
                "server": {
                    "type": "string",
                    "description": format!("Enabled MCP server name (available: {}).", server_names.join(", "))
                },
                "uri": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 4096,
                    "description": "Resource URI returned by list_mcp_resources or constructed from a resource template."
                }
            }
        })
    }

    fn effects(&self, _context: &ToolContext, arguments: &Value) -> Result<Vec<Effect>> {
        let args: ReadResourceArgs =
            serde_json::from_value(arguments.clone()).map_err(|error| {
                AxiomError::Tool(format!("invalid read_mcp_resource arguments: {error}"))
            })?;
        let cfg = resolve_server(&self.servers, &args.server)?;
        if args.uri.trim().is_empty() || args.uri.contains('\0') {
            return Err(AxiomError::Tool("MCP resource URI cannot be empty".into()));
        }
        Ok(vec![Effect::Mcp {
            server: cfg.name.clone(),
            tool: format!("resources/read:{}", clean_and_truncate(&args.uri, 256)),
            side_effecting: false,
        }])
    }

    async fn execute(
        &self,
        context: &ToolContext,
        arguments: Value,
        cancellation: CancellationToken,
    ) -> Result<ToolResult> {
        let args: ReadResourceArgs = serde_json::from_value(arguments).map_err(|error| {
            AxiomError::Tool(format!("invalid read_mcp_resource arguments: {error}"))
        })?;
        let cfg = resolve_server(&self.servers, &args.server)?;
        let conn = self
            .pool
            .get_or_connect(&self.session_id, cfg, None, &cancellation)
            .await?;
        let peer = conn.current_peer().await;
        let remote_auth = cfg.remote.as_ref().map(|r| r.auth);
        let mut secrets = BTreeMap::new();
        collect_all_secrets(cfg, &mut secrets).await?;
        let read_result = tokio::select! {
            biased;
            () = cancellation.cancelled() => return Err(AxiomError::Cancelled),
            res = tokio::time::timeout(
                Duration::from_secs(cfg.tool_timeout_secs),
                peer.read_resource(ReadResourceRequestParams::new(args.uri.clone())),
            ) => res
                .map_err(|_| {
                    conn.note_unanswered();
                    bounded_mcp_error(&cfg.name, "resources/read timed out")
                })?
                .map_err(|error| classify_service_error(&cfg.name, remote_auth, &error).into_axiom_error())?,
        };

        let mut images = Vec::new();
        let mut sanitized_contents = Vec::with_capacity(read_result.contents.len());
        for item in read_result.contents {
            match item {
                ResourceContents::BlobResourceContents {
                    uri,
                    mime_type: Some(mime),
                    blob,
                    meta,
                } if is_image_mime(&mime) => {
                    let mut entry = match prepare_mcp_image_block(
                        &mime,
                        &blob,
                        &context.images,
                        &cancellation,
                        &mut images,
                    )
                    .await?
                    {
                        Ok((mime_type, size_bytes, observation_index)) => json!({
                            "uri": uri,
                            "mimeType": mime_type,
                            "sizeBytes": size_bytes,
                            "visualObservationIndex": observation_index,
                            "note": "Image resource blob omitted from JSON text and supplied as visual input when supported by the selected chat model."
                        }),
                        Err(reason) => json!({
                            "uri": uri,
                            "mimeType": mime,
                            "omittedReason": reason,
                        }),
                    };
                    if let Some(meta) = meta {
                        entry["_meta"] = serde_json::to_value(meta)?;
                    }
                    sanitized_contents.push(entry);
                }
                other => sanitized_contents.push(serde_json::to_value(other)?),
            }
        }

        collect_all_secrets(cfg, &mut secrets).await?;
        let envelope = json!({
            "server": cfg.name,
            "uri": args.uri,
            "content_trust": "untrusted MCP result",
            "contents": sanitized_contents,
        });
        let serialized = serialize_result_content(&envelope, &secrets)?;
        let (output_text, truncated) = truncate(&serialized, self.max_output_bytes);
        Ok(ToolResult {
            content: output_text,
            images,
            truncated,
            ..ToolResult::success(String::new())
        })
    }
}
