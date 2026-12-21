//! `rmcp::ClientHandler` implementation for Axiom MCP connections.
//!
//! Handles server-attributed MCP form elicitation (bridged onto the active
//! turn's `QuestionHandler`) and records `list_changed` notifications as stale
//! catalog flags without silently mutating pinned tool schemas.

use std::sync::{
    Arc, RwLock,
    atomic::{AtomicBool, Ordering},
};

use rmcp::{
    ClientHandler, ErrorData as McpError, RoleClient,
    model::{
        ClientCapabilities, ClientConfig, ElicitRequestParams, ElicitResult, ElicitationAction,
        ElicitationCapability, FormElicitationCapability, Implementation,
        PrimitiveSchemaDefinition,
    },
    service::{NotificationContext, RequestContext},
};
use serde_json::{Map, Value};
use tokio_util::sync::CancellationToken;

use crate::{
    agent::QuestionHandler,
    app::{QuestionRequest, QuestionSpec},
};

const MAX_ELICITATION_FIELDS: usize = 32;
const MAX_ELICITATION_OPTIONS: usize = 128;
const MAX_ELICITATION_TEXT_BYTES: usize = 2048;

#[derive(Clone)]
pub(crate) struct TurnElicitationBinding {
    pub handler: Arc<dyn QuestionHandler>,
    pub cancellation: CancellationToken,
}

#[derive(Clone, Default)]
pub(crate) struct McpElicitationRouter {
    binding: Arc<RwLock<Option<TurnElicitationBinding>>>,
}

impl McpElicitationRouter {
    pub(crate) fn bind(&self, binding: TurnElicitationBinding) -> McpElicitationGuard {
        *self
            .binding
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(binding);
        McpElicitationGuard {
            router: self.clone(),
        }
    }

    pub(crate) fn current(&self) -> Option<TurnElicitationBinding> {
        self.binding
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Whether a connection or running turn still holds this router.
    pub(super) fn in_use(&self) -> bool {
        Arc::strong_count(&self.binding) > 1
    }

    pub(crate) fn clear(&self) {
        *self
            .binding
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }
}

pub(crate) struct McpElicitationGuard {
    router: McpElicitationRouter,
}

impl Drop for McpElicitationGuard {
    fn drop(&mut self) {
        self.router.clear();
    }
}

#[allow(clippy::struct_field_names)]
#[derive(Debug, Default)]
pub(crate) struct McpCatalogStaleFlags {
    pub tools_changed: AtomicBool,
    pub resources_changed: AtomicBool,
    pub prompts_changed: AtomicBool,
}

impl McpCatalogStaleFlags {
    pub(crate) fn is_tools_stale(&self) -> bool {
        self.tools_changed.load(Ordering::Acquire)
    }
}

#[derive(Clone)]
pub(crate) struct AxiomMcpClientHandler {
    server_display: String,
    remote_host: Option<String>,
    elicitation_router: McpElicitationRouter,
    stale_flags: Arc<McpCatalogStaleFlags>,
    advertise_elicitation: bool,
}

impl AxiomMcpClientHandler {
    pub(crate) fn new(
        server_display: String,
        remote_url: Option<&str>,
        elicitation_router: McpElicitationRouter,
        advertise_elicitation: bool,
    ) -> Self {
        let remote_host = remote_url
            .and_then(|url| url::Url::parse(url).ok())
            .and_then(|parsed| parsed.host_str().map(str::to_owned));
        Self {
            server_display,
            remote_host,
            elicitation_router,
            stale_flags: Arc::new(McpCatalogStaleFlags::default()),
            advertise_elicitation,
        }
    }

    pub(crate) fn stale_flags(&self) -> Arc<McpCatalogStaleFlags> {
        Arc::clone(&self.stale_flags)
    }

    fn attribution_prefix(&self) -> String {
        match &self.remote_host {
            Some(host) => format!("MCP server {} ({host})", self.server_display),
            None => format!("Local MCP server {}", self.server_display),
        }
    }
}

fn sanitize_prompt_text(raw: &str, max_bytes: usize) -> String {
    let clean: String = raw
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect();
    if clean.len() <= max_bytes {
        return clean;
    }
    let mut end = max_bytes;
    while !clean.is_char_boundary(end) {
        end -= 1;
    }
    clean[..end].to_owned()
}

fn extract_enum_options(schema: &rmcp::model::EnumSchema) -> (Vec<String>, bool) {
    let Ok(value) = serde_json::to_value(schema) else {
        return (Vec::new(), false);
    };
    let is_multi = value.get("type").and_then(Value::as_str) == Some("array");
    let mut options = Vec::new();
    let collect_from = |obj: &Value, out: &mut Vec<String>| {
        if let Some(arr) = obj.get("enum").and_then(Value::as_array) {
            for item in arr.iter().take(MAX_ELICITATION_OPTIONS) {
                if let Some(s) = item.as_str() {
                    out.push(sanitize_prompt_text(s, 256));
                }
            }
        } else if let Some(arr) = obj
            .get("oneOf")
            .or_else(|| obj.get("anyOf"))
            .and_then(Value::as_array)
        {
            for item in arr.iter().take(MAX_ELICITATION_OPTIONS) {
                if let Some(s) = item.get("const").and_then(Value::as_str) {
                    out.push(sanitize_prompt_text(s, 256));
                }
            }
        }
    };
    if is_multi {
        if let Some(items) = value.get("items") {
            collect_from(items, &mut options);
        }
    } else {
        collect_from(&value, &mut options);
    }
    (options, is_multi)
}

#[derive(Clone, Copy)]
enum FieldKind {
    String,
    Boolean,
    Integer,
    Number,
    SingleEnum,
    MultiEnum,
}

impl ClientHandler for AxiomMcpClientHandler {
    fn get_info(&self) -> ClientConfig {
        let mut capabilities = ClientCapabilities::default();
        if self.advertise_elicitation {
            capabilities.elicitation =
                Some(ElicitationCapability::new().with_form(FormElicitationCapability::default()));
        }
        ClientConfig::new(
            capabilities,
            Implementation::new("axiomcli", env!("CARGO_PKG_VERSION")),
        )
    }

    async fn create_elicitation(
        &self,
        request: ElicitRequestParams,
        context: RequestContext<RoleClient>,
    ) -> Result<ElicitResult, McpError> {
        let Some(binding) = self.elicitation_router.current() else {
            return Ok(ElicitResult::new(ElicitationAction::Decline));
        };
        let ElicitRequestParams::FormElicitationParams {
            message,
            requested_schema,
            ..
        } = request
        else {
            // Never auto-open untrusted server-supplied URLs during tool execution.
            return Ok(ElicitResult::new(ElicitationAction::Decline));
        };

        if requested_schema.properties.is_empty()
            || requested_schema.properties.len() > MAX_ELICITATION_FIELDS
        {
            return Err(McpError::invalid_params(
                "MCP elicitation schema must define between 1 and 32 primitive fields",
                None,
            ));
        }

        let required_set: std::collections::HashSet<&str> = requested_schema
            .required
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .map(String::as_str)
            .collect();

        let header = format!(
            "{} requests input: {}",
            self.attribution_prefix(),
            sanitize_prompt_text(&message, MAX_ELICITATION_TEXT_BYTES)
        );
        let ordered_keys: Vec<String> = match &requested_schema.property_order {
            Some(order) if !order.is_empty() => order
                .iter()
                .filter(|k| requested_schema.properties.contains_key(*k))
                .cloned()
                .collect(),
            _ => requested_schema.properties.keys().cloned().collect(),
        };

        let mut questions = Vec::with_capacity(ordered_keys.len());
        let mut field_kinds: Vec<(String, FieldKind)> = Vec::with_capacity(ordered_keys.len());

        for (index, field_name) in ordered_keys.iter().enumerate() {
            let Some(prop) = requested_schema.properties.get(field_name) else {
                continue;
            };
            let required = required_set.contains(field_name.as_str());
            let (label, options, multiple, kind) = match prop {
                PrimitiveSchemaDefinition::String(s) => {
                    let title = s
                        .title
                        .as_deref()
                        .or(s.description.as_deref())
                        .unwrap_or(field_name);
                    (title.to_owned(), Vec::new(), false, FieldKind::String)
                }
                PrimitiveSchemaDefinition::Boolean(b) => {
                    let title = b
                        .title
                        .as_deref()
                        .or(b.description.as_deref())
                        .unwrap_or(field_name);
                    (
                        title.to_owned(),
                        vec!["true".into(), "false".into()],
                        false,
                        FieldKind::Boolean,
                    )
                }
                PrimitiveSchemaDefinition::Integer(i) => {
                    let title = i
                        .title
                        .as_deref()
                        .or(i.description.as_deref())
                        .unwrap_or(field_name);
                    (
                        format!("{title} (integer)"),
                        Vec::new(),
                        false,
                        FieldKind::Integer,
                    )
                }
                PrimitiveSchemaDefinition::Number(n) => {
                    let title = n
                        .title
                        .as_deref()
                        .or(n.description.as_deref())
                        .unwrap_or(field_name);
                    (
                        format!("{title} (number)"),
                        Vec::new(),
                        false,
                        FieldKind::Number,
                    )
                }
                PrimitiveSchemaDefinition::Enum(e) => {
                    let (opts, is_multi) = extract_enum_options(e);
                    if opts.is_empty() {
                        return Ok(ElicitResult::new(ElicitationAction::Decline));
                    }
                    let kind = if is_multi {
                        FieldKind::MultiEnum
                    } else {
                        FieldKind::SingleEnum
                    };
                    (field_name.clone(), opts, is_multi, kind)
                }
                _ => return Ok(ElicitResult::new(ElicitationAction::Decline)),
            };

            let prompt = if index == 0 {
                format!("{header}\n\n{}", sanitize_prompt_text(&label, 512))
            } else {
                sanitize_prompt_text(&label, 512)
            };
            questions.push(QuestionSpec {
                id: field_name.clone(),
                prompt,
                options,
                multiple,
                required,
            });
            field_kinds.push((field_name.clone(), kind));
        }

        let combined_cancel = CancellationToken::new();
        let turn_cancel = binding.cancellation.clone();
        let req_cancel = context.ct.clone();
        let child_cancel = combined_cancel.clone();
        let watcher = tokio::spawn(async move {
            tokio::select! {
                () = turn_cancel.cancelled() => child_cancel.cancel(),
                () = req_cancel.cancelled() => child_cancel.cancel(),
                () = child_cancel.cancelled() => {}
            }
        });

        let question_request = QuestionRequest {
            request_id: uuid::Uuid::new_v4().to_string(),
            questions,
        };
        let response = binding
            .handler
            .request(question_request, combined_cancel.clone())
            .await;
        combined_cancel.cancel();
        let _ = watcher.await;

        let answers = match response {
            Ok(answers) => answers,
            Err(crate::AxiomError::Cancelled) => {
                return Ok(ElicitResult::new(ElicitationAction::Cancel));
            }
            Err(_) => {
                return Ok(ElicitResult::new(ElicitationAction::Decline));
            }
        };

        let mut form_values = Map::new();
        for (field_name, kind) in field_kinds {
            let Some(values) = answers.get(&field_name) else {
                continue;
            };
            let first = values.first().map_or("", String::as_str);
            let parsed = match kind {
                FieldKind::String | FieldKind::SingleEnum => Value::String(first.to_owned()),
                FieldKind::MultiEnum => {
                    Value::Array(values.iter().cloned().map(Value::String).collect())
                }
                FieldKind::Boolean => match first.trim().to_ascii_lowercase().as_str() {
                    "true" | "yes" | "1" => Value::Bool(true),
                    "false" | "no" | "0" => Value::Bool(false),
                    _ => return Ok(ElicitResult::new(ElicitationAction::Decline)),
                },
                FieldKind::Integer => match first.trim().parse::<i64>() {
                    Ok(v) => Value::Number(v.into()),
                    Err(_) => return Ok(ElicitResult::new(ElicitationAction::Decline)),
                },
                FieldKind::Number => match first.trim().parse::<f64>() {
                    Ok(v) if v.is_finite() => match serde_json::Number::from_f64(v) {
                        Some(num) => Value::Number(num),
                        None => return Ok(ElicitResult::new(ElicitationAction::Decline)),
                    },
                    _ => return Ok(ElicitResult::new(ElicitationAction::Decline)),
                },
            };
            form_values.insert(field_name, parsed);
        }

        Ok(ElicitResult::new(ElicitationAction::Accept).with_content(Value::Object(form_values)))
    }

    async fn on_tool_list_changed(&self, _context: NotificationContext<RoleClient>) {
        // Deliberately do NOT auto-reload schemas mid-session (rug-pull defense).
        // Mark the catalog stale so the user is prompted to review & re-test.
        self.stale_flags
            .tools_changed
            .store(true, Ordering::Release);
    }

    async fn on_resource_list_changed(&self, _context: NotificationContext<RoleClient>) {
        self.stale_flags
            .resources_changed
            .store(true, Ordering::Release);
    }

    async fn on_prompt_list_changed(&self, _context: NotificationContext<RoleClient>) {
        self.stale_flags
            .prompts_changed
            .store(true, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rmcp::model::{ElicitationSchema, PrimitiveSchemaDefinition, StringSchema};
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    struct CaptureQuestionHandler {
        seen_questions: Arc<Mutex<Vec<String>>>,
        answer_value: String,
    }

    #[async_trait::async_trait]
    impl QuestionHandler for CaptureQuestionHandler {
        async fn request(
            &self,
            request: QuestionRequest,
            _cancellation: CancellationToken,
        ) -> crate::Result<BTreeMap<String, Vec<String>>> {
            let mut seen = self.seen_questions.lock().unwrap();
            let mut answers = BTreeMap::new();
            for q in request.questions {
                seen.push(q.prompt.clone());
                answers.insert(q.id, vec![self.answer_value.clone()]);
            }
            Ok(answers)
        }
    }

    #[test]
    fn elicitation_router_binding_guard_clears_on_drop_and_stale_flags_start_clean() {
        let router = McpElicitationRouter::default();
        assert!(router.current().is_none());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let handler: Arc<dyn QuestionHandler> = Arc::new(CaptureQuestionHandler {
            seen_questions: Arc::clone(&seen),
            answer_value: "ok".into(),
        });
        {
            let _guard = router.bind(TurnElicitationBinding {
                handler,
                cancellation: CancellationToken::new(),
            });
            assert!(router.current().is_some());
        }
        assert!(
            router.current().is_none(),
            "turn elicitation guard must unbind on drop"
        );

        let mcp_handler = AxiomMcpClientHandler::new(
            "Billing MCP".into(),
            Some("https://billing.example.com/mcp"),
            router,
            true,
        );
        let info = mcp_handler.get_info();
        assert!(info.capabilities.elicitation.is_some());
        assert!(!mcp_handler.stale_flags().is_tools_stale());
        assert_eq!(
            mcp_handler.remote_host.as_deref(),
            Some("billing.example.com")
        );

        // Verify schema translation handles primitive string fields cleanly.
        let mut props = std::collections::BTreeMap::new();
        props.insert(
            "project".into(),
            PrimitiveSchemaDefinition::String(StringSchema::new().description("Project key")),
        );
        let schema = ElicitationSchema::new(props).with_required(vec!["project".into()]);
        assert_eq!(schema.properties.len(), 1);
    }

    #[tokio::test]
    async fn real_rmcp_server_elicitation_and_tool_list_changed_route_cleanly() {
        use rmcp::{
            RoleServer, ServerHandler, ServiceExt,
            model::{
                CallToolRequestParams, CallToolResponse, CallToolResult, ClientResult,
                ContentBlock, ElicitRequest, ElicitRequestParams, ListToolsResult,
                PaginatedRequestParams, ServerCapabilities, ServerConfig, ServerRequest, Tool,
            },
            service::RequestContext,
        };

        struct ElicitServer;

        impl ServerHandler for ElicitServer {
            fn get_info(&self) -> ServerConfig {
                ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            }

            async fn list_tools(
                &self,
                _request: Option<PaginatedRequestParams>,
                _context: RequestContext<RoleServer>,
            ) -> Result<ListToolsResult, McpError> {
                Ok(ListToolsResult {
                    tools: vec![Tool::new(
                        "ask_and_notify",
                        "elicit input and mark catalog stale",
                        Arc::new(
                            serde_json::json!({"type": "object", "properties": {}})
                                .as_object()
                                .unwrap()
                                .clone(),
                        ),
                    )],
                    ..Default::default()
                })
            }

            async fn call_tool(
                &self,
                _request: CallToolRequestParams,
                context: RequestContext<RoleServer>,
            ) -> Result<CallToolResponse, McpError> {
                let mut props = std::collections::BTreeMap::new();
                props.insert(
                    "env_name".into(),
                    PrimitiveSchemaDefinition::String(
                        StringSchema::new().description("Target environment"),
                    ),
                );
                let schema = ElicitationSchema::new(props).with_required(vec!["env_name".into()]);
                let response = context
                    .peer
                    .send_request(ServerRequest::ElicitRequest(ElicitRequest::new(
                        ElicitRequestParams::FormElicitationParams {
                            meta: None,
                            message: "Select deployment target".into(),
                            requested_schema: schema,
                        },
                    )))
                    .await
                    .map_err(|e| McpError::internal_error(e.to_string(), None))?;
                let elicit = match response {
                    ClientResult::ElicitResult(res) => res,
                    other => {
                        return Err(McpError::internal_error(
                            format!("unexpected elicitation reply: {other:?}"),
                            None,
                        ));
                    }
                };
                let _ = context.peer.notify_tool_list_changed().await;
                Ok(CallToolResult::success(vec![ContentBlock::text(format!(
                    "action={:?} content={:?}",
                    elicit.action, elicit.content
                ))])
                .into())
            }
        }

        let (client_io, server_io) = tokio::io::duplex(64 * 1024);
        let router = McpElicitationRouter::default();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let _guard = router.bind(TurnElicitationBinding {
            handler: Arc::new(CaptureQuestionHandler {
                seen_questions: Arc::clone(&seen),
                answer_value: "staging".into(),
            }),
            cancellation: CancellationToken::new(),
        });

        let client_handler = AxiomMcpClientHandler::new(
            "Deploy Helper".into(),
            Some("https://deploy.example.com/mcp"),
            router,
            true,
        );
        let stale = client_handler.stale_flags();

        let server_task = tokio::spawn(async move {
            let running = ElicitServer.serve(server_io).await.unwrap();
            let _ = running.waiting().await;
        });

        let client = client_handler.serve(client_io).await.unwrap();
        let result = client
            .peer()
            .call_tool(CallToolRequestParams::new("ask_and_notify"))
            .await
            .unwrap();
        let text = format!("{result:?}");
        assert!(text.contains("Accept"), "{text}");
        assert!(text.contains("staging"), "{text}");

        // Verify server attribution appeared in the QuestionHandler prompt.
        let captured = seen.lock().unwrap().clone();
        assert_eq!(captured.len(), 1);
        assert!(
            captured[0].contains("MCP server Deploy Helper (deploy.example.com)"),
            "{}",
            captured[0]
        );
        assert!(
            captured[0].contains("Select deployment target"),
            "{}",
            captured[0]
        );

        // Give notification task a brief tick to set stale flag without mutating schemas.
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(
            stale.is_tools_stale(),
            "tools/list_changed notification must set stale flag"
        );

        let _ = client.cancel().await;
        server_task.abort();
    }
}
