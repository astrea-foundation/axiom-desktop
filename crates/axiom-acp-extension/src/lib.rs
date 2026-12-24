#![forbid(unsafe_code)]

//! Versioned first-party extensions layered on top of standard ACP.
//!
//! These types are deliberately presentation-neutral. Standard ACP remains the
//! primary representation for prompts, tool calls, plans, permissions, modes,
//! configuration, and cancellation. This crate only describes Axiom-specific
//! control and state that standard ACP cannot faithfully carry.

use agent_client_protocol::{JsonRpcNotification, JsonRpcRequest, JsonRpcResponse};
pub use axiom_inference::RequestUsage;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
mod composer;
pub use composer::*;
mod credit_billing;
pub use credit_billing::*;

pub const PROTOCOL_VERSION: &str = "0.2";
const PROTOCOL_FAMILY: &str = "0";
pub const META_KEY: &str = "axiom";
pub const MAX_SESSION_IDS: usize = 1_000;
pub const MAX_QUERY_BYTES: usize = 512;
pub const MAX_FOCUS_BYTES: usize = 4 * 1024;
pub const MAX_EVIDENCE_CLAIMS: usize = 128;
pub const MAX_EVIDENCE_VALUE_BYTES: usize = 8 * 1024;
pub const MAX_WORKLOAD_MANIFEST_BYTES: usize = 1024 * 1024;
pub const MAX_IDENTIFIER_BYTES: usize = 512;
pub const MAX_COLLECTION_NAME_BYTES: usize = 256;
pub const MAX_CUSTOM_INSTRUCTIONS_CHARS: usize = 8_000;
pub const MAX_CUSTOM_INSTRUCTIONS_BYTES: usize = 32 * 1024;
pub const MAX_TIMELINE_PAGE_SIZE: u32 = 500;

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionCapabilities {
    pub protocol_version: String,
    pub features: FeatureVersions,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_instance_id: Option<String>,
}

impl ExtensionCapabilities {
    #[must_use]
    pub fn agent(runtime_instance_id: impl Into<String>) -> Self {
        Self {
            protocol_version: PROTOCOL_VERSION.into(),
            features: FeatureVersions::all(),
            runtime_instance_id: Some(runtime_instance_id.into()),
        }
    }

    #[must_use]
    pub fn client() -> Self {
        Self {
            protocol_version: PROTOCOL_VERSION.into(),
            features: FeatureVersions::all(),
            runtime_instance_id: None,
        }
    }

    #[must_use]
    pub fn is_compatible(&self) -> bool {
        self.protocol_version
            .split('.')
            .next()
            .is_some_and(|family| family == PROTOCOL_FAMILY)
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct FeatureVersions {
    pub desktop_chat: u16,
    pub desktop_agent: u16,
    pub desktop_mcp: u16,
    /// Account-bound encrypted local drafts and outbox data. Version 2 adds
    /// transactional, omission-tolerant legacy browser import.
    pub local_payload: u16,
    pub thread_catalog: u16,
    pub timeline: u16,
    pub model_catalog: u16,
    pub profile_preferences: u16,
    pub collections: u16,
    pub account: u16,
    pub billing: u16,
    pub usage: u16,
    pub security_evidence: u16,
    pub web_consent: u16,
    /// Version 2 exposes one image tool automatically for vision models.
    pub image_generation: u16,
    /// Metadata-only image presentation with account-scoped on-demand reads.
    /// Version 2 adds conversation-local image ID resolution.
    pub image_resources: u16,
    /// Conversation-local attested video generation and regeneration.
    pub video_generation: u16,
    /// Metadata-only video presentation with account-scoped on-demand MP4 reads.
    pub video_resources: u16,
    pub steering: u16,
    /// Version 2 adds `replaceAttachments` to revise prompts with updated files/images.
    pub message_revision: u16,
    pub attachments: u16,
    pub exclude_previous_attachments: u16,
    pub compaction: u16,
    /// Version 2 adds display-only tool-call drafting activity.
    pub activity: u16,
    /// Explicit application command invocation; prompt text stays literal.
    pub command_invocation: u16,
    /// Retry/Continue without submitting a visible user message.
    pub session_continuation: u16,
    /// Standalone composer mode for image/video generation and prompt rewriting.
    pub composer: u16,
    /// Authenticated user feedback and problem report submission.
    pub feedback: u16,
}

impl FeatureVersions {
    #[must_use]
    pub const fn all() -> Self {
        Self {
            desktop_chat: 2,
            desktop_agent: 1,
            desktop_mcp: 3,
            local_payload: 2,
            thread_catalog: 1,
            timeline: 2,
            model_catalog: 1,
            profile_preferences: 1,
            collections: 1,
            account: 2,
            billing: 9,
            usage: 1,
            security_evidence: 4,
            web_consent: 1,
            image_generation: 4,
            image_resources: 2,
            // Desktop requests videos through the chat tool.
            video_generation: 0,
            video_resources: 1,
            steering: 1,
            message_revision: 2,
            attachments: 2,
            exclude_previous_attachments: 1,
            compaction: 1,
            activity: 2,
            command_invocation: 1,
            session_continuation: 1,
            composer: 1,
            feedback: 1,
        }
    }
}

#[derive(
    Debug, Clone, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcRequest,
)]
#[request(method = "_axiom/desktop/bootstrap", response = DesktopBootstrapResponse)]
pub struct DesktopBootstrapRequest {}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcResponse)]
#[serde(rename_all = "camelCase")]
pub struct DesktopBootstrapResponse {
    /// Stable front-end identifier selected when the sidecar was launched.
    pub frontend: String,
    /// Canonical parent of application-owned, per-thread desktop workspaces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_cwd: Option<String>,
    /// Default permission profile for a new desktop chat (Agent starts off).
    pub permission_profile: String,
    /// Settings `AxiomCLI` will apply to the next thread. On a clean profile the
    /// thinking level is `medium`; afterward these are the last-used values.
    pub new_thread_settings: ProfilePreferences,
}

/// Native-only local persistence. The renderer never receives encryption keys.
#[derive(Clone, Serialize, Deserialize, JsonSchema, JsonRpcRequest)]
#[request(method = "_axiom/desktop/local-payload", response = LocalPayloadResponse)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LocalPayloadRequest {
    pub account_id: String,
    pub id: String,
    pub action: LocalPayloadAction,
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum LocalPayloadAction {
    Get,
    Put {
        value: serde_json::Value,
    },
    /// Normalize and archive legacy media; create only a missing destination.
    /// The response value is the normalized source, even if the ID was occupied.
    ImportLegacy {
        value: serde_json::Value,
        /// Normalize/archive without creating the destination (composer merge).
        #[serde(default)]
        preview: bool,
    },
    Remove,
}

#[derive(Clone, Serialize, Deserialize, JsonSchema, JsonRpcResponse)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LocalPayloadResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<serde_json::Value>,
    /// Media omitted during an explicit legacy import; authored text is unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub omitted_media: Option<usize>,
}

impl std::fmt::Debug for LocalPayloadRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalPayloadRequest")
            .finish_non_exhaustive()
    }
}
impl std::fmt::Debug for LocalPayloadResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalPayloadResponse")
            .finish_non_exhaustive()
    }
}

/// Application controls selected explicitly by the client. Never infer this
/// request from ordinary pasted or submitted prompt text.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcRequest)]
#[request(method = "_axiom/session/command", response = SessionCommandResponse)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionCommandRequest {
    pub session_id: String,
    /// A slash command selected intentionally, such as `/thinking high`.
    pub command: String,
}

pub type SessionCommandResponse = agent_client_protocol::schema::v1::PromptResponse;

/// Resume the existing model history using a native application instruction.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcRequest)]
#[request(method = "_axiom/session/continue", response = SessionCommandResponse)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionContinuationRequest {
    pub session_id: String,
    pub web_enabled: bool,
    pub agent_revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp_revision: Option<u64>,
}

/// Metadata Axiom Desktop attaches beneath the standard ACP `_meta.axiom`
/// namespace when submitting a user message.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PromptMetadata {
    pub client_item_id: String,
    /// Explicit per-message desktop consent to external web tools. Never
    /// inherited from an earlier turn, saved thread, or permission profile.
    #[serde(default)]
    pub web_enabled: bool,
    /// Omit prior file uploads from this turn. Current uploads, images,
    /// text and previous answers remain. Does not delete saved history.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclude_previous_attachments: Option<bool>,
    /// Bind queued input to the exact locally approved Agent configuration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp_revision: Option<u64>,
    /// Replace local history starting at this user message before the normal
    /// native E2EE turn. Never interpreted by the hosted backend.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<PromptRevision>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<axiom_inference::PromptAttachment>,
}

#[allow(clippy::trivially_copy_pass_by_ref)]
const fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PromptRevision {
    pub user_item_id: String,
    pub expected_revision: u64,
    /// When true, use the attachments supplied with this prompt (including an
    /// empty list to remove all attachments) instead of copying the original
    /// message's stored attachments.
    #[serde(default, skip_serializing_if = "is_false")]
    pub replace_attachments: bool,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DesktopAgentPermission {
    #[default]
    ApproveCommands,
    FullAccess,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DesktopAgentSettings {
    pub enabled: bool,
    pub permission: DesktopAgentPermission,
    pub working_directory: String,
    pub default_working_directory: String,
    pub uses_default_directory: bool,
    pub revision: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcRequest)]
#[request(method = "_axiom/desktop/agent/configure", response = ConfigureDesktopAgentResponse)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConfigureDesktopAgentRequest {
    pub thread_id: String,
    pub expected_revision: u64,
    pub enabled: bool,
    pub permission: DesktopAgentPermission,
    /// None resets to the application-owned per-thread directory. A custom
    /// directory must be an absolute, existing directory on this machine.
    #[serde(default)]
    pub working_directory: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcResponse)]
#[serde(rename_all = "camelCase")]
pub struct ConfigureDesktopAgentResponse {
    pub thread: ThreadSummary,
    pub agent: DesktopAgentSettings,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum McpAuthentication {
    #[default]
    None,
    Bearer,
    Oauth,
}

/// Public remote connection identity. Secrets never appear in snapshots.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McpRemoteConnection {
    pub url: String,
    #[serde(default)]
    pub auth: McpAuthentication,
    #[serde(default, alias = "client_id", skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    #[serde(
        default,
        alias = "client_metadata_url",
        skip_serializing_if = "Option::is_none"
    )]
    pub client_metadata_url: Option<String>,
    /// Non-secret static HTTP headers forwarded with every remote MCP request.
    #[serde(
        default,
        alias = "http_headers",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub http_headers: BTreeMap<String, String>,
    /// Prefer legacy HTTP+SSE transport directly (Streamable HTTP also auto-falls back).
    #[serde(default, alias = "legacy_sse", skip_serializing_if = "is_false")]
    pub legacy_sse: bool,
}

#[must_use]
const fn default_mcp_tool_timeout_secs() -> u64 {
    300
}

#[must_use]
const fn default_mcp_startup_timeout_secs() -> u64 {
    15
}

/// Connection provenance captured by the native client at call time.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct McpToolSource {
    pub server: String,
    /// None identifies a local process, never an attestation claim.
    pub destination: Option<String>,
}

/// Missing remote configuration preserves existing local stdio connections.
/// Environment values, bearer tokens, and secret headers are write-only secrets.
#[derive(Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DesktopMcpServerInput {
    pub name: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    pub enabled: bool,
    /// None preserves existing credentials; an empty map clears them.
    #[serde(default)]
    pub env: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub remote: Option<McpRemoteConnection>,
    /// None preserves the saved token; an empty string clears it.
    #[serde(default)]
    pub bearer_token: Option<String>,
    /// Write-only remote secret headers stored in the OS credential store.
    /// None preserves existing secret headers; an empty map clears them.
    #[serde(default)]
    pub secret_headers: Option<BTreeMap<String, String>>,
    /// Remote tool names explicitly trusted by the user as read-only.
    /// None preserves the existing list on edit.
    #[serde(default)]
    pub read_only_tools: Option<Vec<String>>,
    /// Per-call absolute tool timeout in seconds (1..=86400; default 300).
    #[serde(default)]
    pub tool_timeout_secs: Option<u64>,
    /// Per-server startup/initialization timeout in seconds (1..=120; default 15).
    #[serde(default)]
    pub startup_timeout_secs: Option<u64>,
    /// When true, a connection failure aborts turns that select this server.
    #[serde(default)]
    pub required: Option<bool>,
    /// Explicit absolute working directory for local stdio processes.
    /// None preserves existing value; empty string clears back to default.
    #[serde(default)]
    pub cwd: Option<String>,
}

impl std::fmt::Debug for DesktopMcpServerInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DesktopMcpServerInput")
            .field("name", &self.name)
            .field("display_name", &self.display_name)
            .field("command", &self.command)
            .field("args", &self.args)
            .field("enabled", &self.enabled)
            .field("has_environment", &self.env.is_some())
            .field("has_remote", &self.remote.is_some())
            .field("has_bearer_token", &self.bearer_token.is_some())
            .field("has_secret_headers", &self.secret_headers.is_some())
            .field("read_only_tools", &self.read_only_tools)
            .field("tool_timeout_secs", &self.tool_timeout_secs)
            .field("startup_timeout_secs", &self.startup_timeout_secs)
            .field("required", &self.required)
            .field("cwd", &self.cwd)
            .finish()
    }
}

/// Compact per-server selection rule for a thread (scales cleanly to 2,000+ tools).
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum DesktopMcpServerSelection {
    All,
    Include { tools: Vec<String> },
    Exclude { tools: Vec<String> },
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DesktopMcpAction {
    List,
    Save {
        server: Box<DesktopMcpServerInput>,
    },
    Delete {
        name: String,
    },
    Test {
        name: String,
    },
    Connect {
        name: String,
    },
    CancelConnect {
        name: String,
    },
    Disconnect {
        name: String,
    },
    Select {
        tools: Vec<String>,
    },
    SelectServers {
        servers: BTreeMap<String, DesktopMcpServerSelection>,
    },
    ListTools {
        name: String,
        #[serde(default)]
        query: Option<String>,
        #[serde(default)]
        offset: Option<usize>,
        #[serde(default)]
        limit: Option<usize>,
    },
    GetPrompt {
        name: String,
        prompt: String,
        #[serde(default)]
        arguments: BTreeMap<String, String>,
    },
    Import {
        servers: Vec<DesktopMcpServerInput>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcRequest)]
#[request(method = "_axiom/desktop/mcp", response = DesktopMcpResponse)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DesktopMcpRequest {
    #[serde(default)]
    pub thread_id: Option<String>,
    #[serde(default)]
    pub expected_revision: Option<u64>,
    pub action: DesktopMcpAction,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DesktopMcpTool {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_name: Option<String>,
    pub description: String,
    pub schema_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DesktopMcpPromptArgument {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default)]
    pub required: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DesktopMcpPrompt {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub arguments: Vec<DesktopMcpPromptArgument>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DesktopMcpToolPage {
    pub server_name: String,
    pub total: usize,
    pub offset: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_offset: Option<usize>,
    pub tools: Vec<DesktopMcpTool>,
}

#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DesktopMcpServer {
    pub name: String,
    #[serde(default)]
    pub display_name: Option<String>,
    pub command: String,
    pub args: Vec<String>,
    #[serde(default)]
    pub remote: Option<McpRemoteConnection>,
    pub enabled: bool,
    pub environment_keys: Vec<String>,
    pub credential_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secret_header_keys: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret_headers_credential_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub read_only_tools: Vec<String>,
    #[serde(default = "default_mcp_tool_timeout_secs")]
    pub tool_timeout_secs: u64,
    #[serde(default = "default_mcp_startup_timeout_secs")]
    pub startup_timeout_secs: u64,
    #[serde(default)]
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Total discovered tools in the encrypted catalog (may exceed inline `tools` when paginated).
    #[serde(default)]
    pub tool_count: usize,
    pub tools: Vec<DesktopMcpTool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prompts: Vec<DesktopMcpPrompt>,
    #[serde(default)]
    pub supports_resources: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport_used: Option<String>,
    #[serde(default)]
    pub catalog_stale: bool,
    pub status: String,
    pub error: Option<String>,
    /// Bounded, redacted stderr diagnostics from the most recent local test failure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostics: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcResponse)]
#[serde(rename_all = "camelCase")]
pub struct DesktopMcpResponse {
    #[serde(default)]
    pub remote_supported: bool,
    #[serde(default)]
    pub v3_supported: bool,
    pub revision: u64,
    pub servers: Vec<DesktopMcpServer>,
    pub selected_tools: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub server_selections: BTreeMap<String, DesktopMcpServerSelection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_page: Option<DesktopMcpToolPage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_text: Option<String>,
}

/// Durable identity attached beneath `_meta.axiom` on standard ACP
/// notifications. Content still belongs exclusively to standard ACP; this
/// metadata lets a client reconcile it with an authoritative timeline page.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DeliveryMetadata {
    pub thread_revision: u64,
    pub last_timeline_sequence: u64,
    /// Latest actual message activity; operational updates do not advance it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_message_at: Option<String>,
    /// Latest user submission. Streaming output does not advance sidebar order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_user_message_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeline_item_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_item_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ExtensionErrorCode {
    UnsupportedFeature,
    InvalidRequest,
    InvalidState,
    NotFound,
    Conflict,
    PermissionDenied,
    AuthenticationRequired,
    SecurityVerificationFailed,
    Cancelled,
    Expired,
    ProviderUnavailable,
    Internal,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionError {
    pub code: ExtensionErrorCode,
    pub message: String,
    pub retryable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub correlation_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ThreadLifecycle {
    Ready,
    Running,
    WaitingForApproval,
    WaitingForAnswer,
    Compacting,
    Closed,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ThreadSummary {
    pub thread_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub cwd: String,
    pub origin: String,
    pub profile: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_model: Option<String>,
    pub thinking_level: String,
    pub lifecycle: ThreadLifecycle,
    pub archived: bool,
    pub revision: u64,
    pub last_timeline_sequence: u64,
    pub created_at: String,
    pub updated_at: String,
    /// Latest actual message activity, absent for message-free threads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_message_at: Option<String>,
    /// Latest user submission. Streaming output does not advance sidebar order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_user_message_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TimelineItemKind {
    UserMessage,
    AssistantMessage,
    Reasoning,
    ToolCall,
    Plan,
    Notice,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TimelineItemStatus {
    Pending,
    InProgress,
    Completed,
    Cancelled,
    Failed,
    Interrupted,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TimelineItem {
    pub id: String,
    pub thread_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    pub sequence: u64,
    pub kind: TimelineItemKind,
    pub status: TimelineItemStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_item_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_id: Option<String>,
    pub content: String,
    pub metadata: serde_json::Value,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SecurityState {
    Unverified,
    Verifying,
    UnattestedDevelopment,
    Verified,
    Degraded,
    Outdated,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SecurityStatus {
    pub state: SecurityState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct EvidenceCheck {
    pub name: String,
    pub passed: bool,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct EvidenceClaim {
    pub name: String,
    pub value: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SecurityEvidence {
    pub status: SecurityStatus,
    pub provider_id: String,
    pub model_id: String,
    pub attestation_protocol: String,
    pub e2ee_protocol: String,
    pub e2ee_encryption_version: u16,
    pub trust_policy_version: String,
    pub verified_at_unix_seconds: u64,
    /// Relay lease generation, when the provider protocol uses relay leases.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attestation_generation: Option<u64>,
    pub hard_expires_at_unix_seconds: u64,
    pub model_key_fingerprint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_spki_fingerprint: Option<String>,
    pub checks: Vec<EvidenceCheck>,
    pub provider_claims: Vec<EvidenceClaim>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workload_manifest: Option<String>,
}

/// Color vocabulary for model tags.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ModelTagTone {
    #[default]
    Gray,
    Green,
    Blue,
    Violet,
    Amber,
    Pink,
    Orange,
    Teal,
    Red,
}

impl From<axiom_inference::ModelTagTone> for ModelTagTone {
    fn from(tone: axiom_inference::ModelTagTone) -> Self {
        use axiom_inference::ModelTagTone as Source;
        match tone {
            Source::Gray => Self::Gray,
            Source::Green => Self::Green,
            Source::Blue => Self::Blue,
            Source::Violet => Self::Violet,
            Source::Amber => Self::Amber,
            Source::Pink => Self::Pink,
            Source::Orange => Self::Orange,
            Source::Teal => Self::Teal,
            Source::Red => Self::Red,
        }
    }
}

/// Backend-curated model label. Tags filter and annotate model lists, and the
/// native runtime uses the `uncensored` tag to select the uncensored image
/// adapter. Tags never affect routing, pricing, attestation or availability.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ModelTag {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub tone: ModelTagTone,
    #[serde(default)]
    pub position: u16,
}

impl From<axiom_inference::ModelTag> for ModelTag {
    fn from(tag: axiom_inference::ModelTag) -> Self {
        Self {
            id: tag.id,
            label: tag.label,
            tone: tag.tone.into(),
            position: tag.position,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ModelInfo {
    pub id: String,
    pub label: String,
    pub short_label: String,
    pub provider_id: String,
    pub provider_label: String,
    pub upstream_model: String,
    pub thinking_levels: Vec<String>,
    pub context_window_tokens: u32,
    pub max_output_tokens: u32,
    #[serde(default)]
    pub supports_images: bool,
    #[serde(default)]
    pub file_mime_types: Vec<String>,
    pub auto_compact_threshold_tokens: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_price_microusd_per_million_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_price_microusd_per_million_tokens: Option<u64>,
    /// Catalog tags, sorted by position then ID.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<ModelTag>,
}

/// Last provider-reported conversation request, not a measurement of the next
/// request or a cumulative billing total. Auxiliary title/compaction requests
/// never replace this report. Limits describe the model used by that request.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ContextUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub model_id: String,
    pub reported_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_compact_threshold_tokens: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProfilePreferences {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub thinking_level: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_instructions: Option<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Collection {
    pub id: String,
    pub name: String,
    pub collapsed: bool,
    pub position: i64,
    pub thread_ids: Vec<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CollectionState {
    pub revision: u64,
    pub collections: Vec<Collection>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AccountStatus {
    /// Monotonic within one agent runtime. Clients must ignore account states
    /// whose revision is not newer than the state they already applied.
    pub revision: u64,
    pub state: AccountState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<AccountProfile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<NativeSession>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Current native preparation work; never inferred from an error string.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preparation_phase: Option<AccountPreparationPhase>,
    /// Local storage work must finish before this account becomes usable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage_migration: Option<StorageMigrationProgress>,
    /// With `unavailable`: this account's store and open sessions are still in
    /// use because only the check failed. Absent when the failure left no
    /// usable account context; clients must then discard the previous one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retained_account_id: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AccountPreparationPhase {
    CheckingSignIn,
    OpeningChats,
    DecryptingChats,
    SwitchingAccount,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StorageMigrationProgress {
    pub phase: StorageMigrationPhase,
    /// Counts describe this phase only; omitted for indivisible database work.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum StorageMigrationPhase {
    Encrypting,
    MovingMedia,
    Checking,
    Finalizing,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AccountState {
    Starting,
    SignedOut,
    Valid,
    Expired,
    Unavailable,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AccountProfile {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified_email: Option<String>,
    pub linked_methods: Vec<LoginMethod>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LoginMethod {
    Passkey,
    Google,
    Password,
    EthereumWallet,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct NativeSession {
    pub expires_at: String,
    pub credential_store: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct NativeLoginState {
    pub login_id: String,
    pub user_code: String,
    pub authorization_url: String,
    pub browser_opened: bool,
    pub expires_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BillingStatus {
    /// Monotonic within one agent runtime; clients ignore older projections.
    pub revision: u64,
    pub posted_microusd: i64,
    pub available_microusd: i64,
    pub ledger_sequence: u64,
    pub trial_microusd: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trial_granted_microusd: Option<u64>,
    pub paid_microusd: i64,
    #[serde(default)]
    pub payment_review_required: bool,
    pub currency: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payment_account: Option<PaymentAccount>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zec_usd_quote: Option<ZecUsdQuote>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trial_capacity: Option<Box<TrialCapacity>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TrialCapacity {
    pub available: bool,
    pub capacity_microusd: u64,
    pub spent_microusd: String,
    pub retry_at: Option<String>,
}

/// Independent funding contract; billing/status remains compatible with older clients.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CryptoCurrency {
    pub code: String,
    pub name: String,
    pub network: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_amount_microusd: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CryptoOptions {
    pub enabled: bool,
    pub zcash_discount_bps: u16,
    pub min_amount_microusd: u64,
    pub max_amount_microusd: u64,
    pub currencies: Vec<CryptoCurrency>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CryptoPayment {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quote_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invoice_expires_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active: Option<bool>,
    pub status: String,
    pub amount_microusd: u64,
    pub credited_microusd: u64,
    pub pay_currency: String,
    pub pay_amount: Option<String>,
    pub pay_address: Option<String>,
    pub payin_extra_id: Option<String>,
    pub expires_at: Option<String>,
    pub review_required: bool,
    pub created_at: String,
}

/// Indicative live market price; deposit credit uses its confirmation-time rate.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ZecUsdQuote {
    pub price_microusd_per_zec: String,
    pub source: String,
    pub as_of: String,
    pub expires_at: String,
}

/// Payment-service values remain exact decimal strings across Rust/ACP/JS.
/// Nested fields retain the backend's `snake_case` HTTP contract.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PaymentAccount {
    pub network: String,
    pub asset: String,
    pub conversion_status: String,
    #[serde(default)]
    pub valuation_enabled: bool,
    pub state: String,
    pub address: Option<String>,
    pub payment_uri: Option<String>,
    pub monitoring_status: String,
    pub required_confirmations: Option<String>,
    pub confirmed_zatoshis: String,
    pub confirming_zatoshis: String,
    pub review_required: bool,
    pub deposits: Vec<DepositReceipt>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DepositReceipt {
    pub id: String,
    pub amount_zatoshis: String,
    pub state: String,
    pub object_version: String,
    pub confirmations: String,
    pub required_confirmations: String,
    pub review_required: bool,
    pub observed_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valuation_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credit_microusd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price_microusd_per_zec: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price_source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priced_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ActivityEvent {
    ActiveTurnChanged {
        #[serde(rename = "turnId")]
        turn_id: Option<String>,
    },
    ContextUsageChanged {
        usage: ContextUsage,
    },
    RequestUsageChanged {
        usage: RequestUsage,
    },
    SecurityChanged {
        status: SecurityStatus,
        /// Public report from the locally verified session for this request.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        evidence: Option<Box<SecurityEvidence>>,
    },
    AccountChanged {
        status: AccountStatus,
    },
    BillingChanged {
        status: BillingStatus,
    },
    BackgroundTask {
        task_id: String,
        state: String,
    },
    WorkspaceChanged {
        paths: Vec<String>,
    },
    Compaction {
        phase: CompactionPhase,
        detail: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        progress: Option<CompactionProgress>,
    },
    CollectionsChanged {
        state: CollectionState,
    },
    ProfilePreferencesChanged {
        preferences: ProfilePreferences,
    },
    /// The model began emitting tool-call arguments in this turn. Display-only:
    /// no name or arguments are exposed, and the call itself arrives later as
    /// an ordinary validated ACP tool call.
    ToolCallDrafting {
        #[serde(rename = "turnId")]
        turn_id: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CompactionPhase {
    Started,
    Summarizing,
    ReplacingContext,
    Completed,
    Cancelled,
    Failed,
}

/// Live work counters, independent of billable request usage. Streamed text and
/// reasoning are estimates until the provider supplies an output-token count.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CompactionProgress {
    pub completed: u64,
    pub total: u64,
    pub generated_tokens: u64,
    pub estimated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, JsonRpcNotification)]
#[notification(method = "_axiom/event")]
#[serde(rename_all = "camelCase")]
pub struct EventNotification {
    pub runtime_instance_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub sequence: u64,
    /// RFC 3339 time recorded by `AxiomCLI` when the outward event was created.
    pub occurred_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub correlation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_timeline_sequence: Option<u64>,
    pub event: ActivityEvent,
}

#[derive(
    Debug, Clone, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcRequest,
)]
#[request(method = "_axiom/thread/list", response = ListThreadsResponse)]
#[serde(rename_all = "camelCase")]
pub struct ListThreadsRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    #[serde(default)]
    pub include_archived: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    /// Opaque cursor returned by the previous page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcResponse)]
#[serde(rename_all = "camelCase")]
pub struct ListThreadsResponse {
    pub threads: Vec<ThreadSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcRequest)]
#[request(method = "_axiom/thread/rename", response = RenameThreadResponse)]
#[serde(rename_all = "camelCase")]
pub struct RenameThreadRequest {
    pub thread_id: String,
    pub title: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcResponse)]
#[serde(rename_all = "camelCase")]
pub struct RenameThreadResponse {
    pub thread: ThreadSummary,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcRequest)]
#[request(method = "_axiom/thread/timeline", response = GetThreadTimelineResponse)]
#[serde(rename_all = "camelCase")]
pub struct GetThreadTimelineRequest {
    pub thread_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_sequence: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_request_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcResponse)]
#[serde(rename_all = "camelCase")]
pub struct GetThreadTimelineResponse {
    pub thread: ThreadSummary,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desktop_agent: Option<DesktopAgentSettings>,
    /// Active durable turn, including when a client missed its start event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_usage: Option<ContextUsage>,
    #[serde(default)]
    pub request_usage: Vec<RequestUsage>,
    pub items: Vec<TimelineItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_request_usage_cursor: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcRequest)]
#[request(method = "_axiom/thread/attachments", response = GetAttachmentsResponse)]
#[serde(rename_all = "camelCase")]
pub struct GetAttachmentsRequest {
    pub thread_id: String,
    pub user_item_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcResponse)]
#[serde(rename_all = "camelCase")]
pub struct GetAttachmentsResponse {
    pub attachments: Vec<axiom_inference::PromptAttachment>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcRequest)]
#[request(method = "_axiom/image/regenerate", response = RegenerateImageResponse)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RegenerateImageRequest {
    pub thread_id: String,
    pub call_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcResponse)]
#[serde(rename_all = "camelCase")]
pub struct RegenerateImageResponse {
    pub call_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcRequest)]
#[request(method = "_axiom/image/read", response = ReadImageResponse)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReadImageRequest {
    pub thread_id: String,
    pub call_id: String,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcResponse)]
#[serde(rename_all = "camelCase")]
pub struct ReadImageResponse {
    pub data: String,
    pub mime_type: String,
    pub width: u32,
    pub height: u32,
    pub sha256: String,
}

/// Read one conversation-local image by the exact `img_…` ID that image tools
/// accept, so a client can show what `view_image` inspected or which references
/// an image request used. IDs never resolve across threads or accounts.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcRequest)]
#[request(method = "_axiom/image/resolve", response = ResolveImageResponse)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResolveImageRequest {
    pub thread_id: String,
    pub image_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcResponse)]
#[serde(rename_all = "camelCase")]
pub struct ResolveImageResponse {
    pub image_id: String,
    /// `uploaded`, `generated` or `edited`.
    pub origin: String,
    pub name: String,
    pub data: String,
    pub mime_type: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcRequest)]
#[request(method = "_axiom/video/generate", response = GenerateVideoResponse)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GenerateVideoRequest {
    pub thread_id: String,
    pub prompt: String,
    pub reference_image_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opening_reference_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aspect_ratio: Option<axiom_inference::VideoAspectRatio>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcResponse)]
#[serde(rename_all = "camelCase")]
pub struct GenerateVideoResponse {
    pub call_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcRequest)]
#[request(method = "_axiom/video/regenerate", response = RegenerateVideoResponse)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RegenerateVideoRequest {
    pub thread_id: String,
    pub call_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcResponse)]
#[serde(rename_all = "camelCase")]
pub struct RegenerateVideoResponse {
    pub call_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcRequest)]
#[request(method = "_axiom/video/read", response = ReadVideoResponse)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReadVideoRequest {
    pub thread_id: String,
    pub call_id: String,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcResponse)]
#[serde(rename_all = "camelCase")]
pub struct ReadVideoResponse {
    pub data: String,
    pub mime_type: String,
    pub width: u32,
    pub height: u32,
    pub frames: u32,
    pub fps: u32,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcRequest)]
#[request(method = "_axiom/thread/delete_preview", response = DeletePreviewResponse)]
#[serde(rename_all = "camelCase")]
pub struct DeletePreviewRequest {
    pub thread_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcResponse)]
#[serde(rename_all = "camelCase")]
pub struct DeletePreviewResponse {
    pub confirmation_token: String,
    pub expires_at_unix_seconds: u64,
    pub threads: Vec<ThreadSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcRequest)]
#[request(method = "_axiom/thread/delete_confirm", response = DeleteConfirmResponse)]
#[serde(rename_all = "camelCase")]
pub struct DeleteConfirmRequest {
    pub confirmation_token: String,
    pub thread_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcResponse)]
#[serde(rename_all = "camelCase")]
pub struct DeleteConfirmResponse {
    pub deleted: u32,
}

#[derive(
    Debug, Clone, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcRequest,
)]
#[request(method = "_axiom/models/list", response = ListModelsResponse)]
pub struct ListModelsRequest {}

/// Live capabilities of the installed or publisher-updated Direct worker.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DirectCapabilities {
    #[serde(default)]
    pub chat: bool,
    #[serde(default)]
    pub image_generation: bool,
    #[serde(default)]
    pub video_generation: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub video_aspect_ratios: Vec<axiom_inference::VideoAspectRatio>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_price_microusd: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_price_version: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcResponse)]
#[serde(rename_all = "camelCase")]
pub struct ListModelsResponse {
    pub models: Vec<ModelInfo>,
    /// Offerings whose provider is temporarily unavailable. Clients show them
    /// greyed out and must not select them; they are never in `models`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unavailable_models: Vec<ModelInfo>,
    /// Live Direct media capabilities from the verified baseline or signed update.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct_capabilities: Option<DirectCapabilities>,
}

#[derive(
    Debug, Clone, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcRequest,
)]
#[request(method = "_axiom/profile/preferences", response = ProfilePreferencesResponse)]
pub struct GetProfilePreferencesRequest {}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcRequest)]
#[request(method = "_axiom/profile/preferences/set", response = ProfilePreferencesResponse)]
#[serde(rename_all = "camelCase")]
pub struct SetProfilePreferencesRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_level: Option<String>,
    /// Additional user instructions appended for newly created chats.
    /// `Some("")` clears saved instructions; `None` leaves them unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_instructions: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcResponse)]
#[serde(rename_all = "camelCase")]
pub struct ProfilePreferencesResponse {
    pub preferences: ProfilePreferences,
}

#[derive(
    Debug, Clone, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcRequest,
)]
#[request(method = "_axiom/collection/list", response = CollectionStateResponse)]
pub struct ListCollectionsRequest {}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcRequest)]
#[request(method = "_axiom/collection/create", response = CollectionStateResponse)]
#[serde(rename_all = "camelCase")]
pub struct CreateCollectionRequest {
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcRequest)]
#[request(method = "_axiom/collection/rename", response = CollectionStateResponse)]
#[serde(rename_all = "camelCase")]
pub struct RenameCollectionRequest {
    pub collection_id: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcRequest)]
#[request(method = "_axiom/collection/set_collapsed", response = CollectionStateResponse)]
#[serde(rename_all = "camelCase")]
pub struct SetCollectionCollapsedRequest {
    pub collection_id: String,
    pub collapsed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcRequest)]
#[request(method = "_axiom/collection/move", response = CollectionStateResponse)]
#[serde(rename_all = "camelCase")]
pub struct MoveCollectionRequest {
    pub collection_id: String,
    pub position: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcRequest)]
#[request(method = "_axiom/collection/delete", response = CollectionStateResponse)]
#[serde(rename_all = "camelCase")]
pub struct DeleteCollectionRequest {
    pub collection_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcRequest)]
#[request(method = "_axiom/collection/assign", response = AssignThreadCollectionResponse)]
#[serde(rename_all = "camelCase")]
pub struct AssignThreadCollectionRequest {
    pub thread_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collection_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcResponse)]
#[serde(rename_all = "camelCase")]
pub struct CollectionStateResponse {
    pub state: CollectionState,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcResponse)]
#[serde(rename_all = "camelCase")]
pub struct AssignThreadCollectionResponse {
    pub state: CollectionState,
    pub thread_revision: u64,
    pub last_timeline_sequence: u64,
}

#[derive(
    Debug, Clone, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcRequest,
)]
#[request(method = "_axiom/account/status", response = AccountStatusResponse)]
pub struct AccountStatusRequest {}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcResponse)]
#[serde(rename_all = "camelCase")]
pub struct AccountStatusResponse {
    pub status: AccountStatus,
}

#[derive(
    Debug, Clone, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcRequest,
)]
#[request(method = "_axiom/account/native_login_start", response = NativeLoginStartResponse)]
#[serde(rename_all = "camelCase")]
pub struct NativeLoginStartRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method_hint: Option<LoginMethod>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcResponse)]
#[serde(rename_all = "camelCase")]
pub struct NativeLoginStartResponse {
    pub login: NativeLoginState,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcRequest)]
#[request(method = "_axiom/account/native_login_complete", response = AccountStatusResponse)]
#[serde(rename_all = "camelCase")]
pub struct NativeLoginCompleteRequest {
    pub login_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcRequest)]
#[request(method = "_axiom/account/native_login_cancel", response = AccountStatusResponse)]
#[serde(rename_all = "camelCase")]
pub struct NativeLoginCancelRequest {
    pub login_id: String,
}

#[derive(
    Debug, Clone, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcRequest,
)]
#[request(method = "_axiom/account/logout", response = AccountStatusResponse)]
pub struct LogoutRequest {}

#[derive(
    Debug, Clone, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcRequest,
)]
#[request(method = "_axiom/billing/status", response = BillingStatusResponse)]
pub struct BillingStatusRequest {}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, JsonRpcRequest)]
#[request(method = "_axiom/billing/crypto_options", response = CryptoOptionsResponse)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CryptoOptionsRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_minimums: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, JsonRpcRequest)]
#[request(method = "_axiom/billing/create_crypto_payment", response = CryptoPaymentResponse)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateCryptoPaymentRequest {
    pub id: String,
    pub amount_microusd: u64,
    pub pay_currency: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, JsonRpcRequest)]
#[request(method = "_axiom/billing/crypto_payments", response = CryptoPaymentsResponse)]
pub struct CryptoPaymentsRequest {}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, JsonRpcRequest)]
#[request(method = "_axiom/billing/crypto_invoice_action", response = CryptoPaymentResponse)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CryptoInvoiceActionRequest {
    pub invoice_id: String,
    pub action: CryptoInvoiceAction,
    pub id: Option<String>,
    pub previous_quote_id: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CryptoInvoiceAction {
    Cancel,
    Check,
    Refresh,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, JsonRpcResponse)]
pub struct CryptoOptionsResponse {
    pub options: CryptoOptions,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, JsonRpcResponse)]
pub struct CryptoPaymentResponse {
    pub payment: CryptoPayment,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, JsonRpcResponse)]
pub struct CryptoPaymentsResponse {
    pub payments: Vec<CryptoPayment>,
}

#[derive(Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcRequest)]
#[request(method = "_axiom/billing/redeem_gift_code", response = GiftCodeRedeemResponse)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GiftCodeRedeemRequest {
    #[schemars(length(min = 1, max = 64))]
    pub code: String,
}

impl std::fmt::Debug for GiftCodeRedeemRequest {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("GiftCodeRedeemRequest { code: [REDACTED] }")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcResponse)]
#[serde(rename_all = "camelCase")]
pub struct GiftCodeRedeemResponse {
    pub credited_microusd: u64,
    pub already_redeemed: bool,
    pub status: BillingStatus,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UsagePeriod {
    Week,
    Month,
    #[default]
    AllTime,
}

impl UsagePeriod {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Week => "week",
            Self::Month => "month",
            Self::AllTime => "all_time",
        }
    }
}

#[derive(
    Debug, Clone, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcRequest,
)]
#[request(method = "_axiom/usage/summary", response = UsageSummaryResponse)]
pub struct UsageSummaryRequest {
    #[serde(default)]
    pub period: UsagePeriod,
    /// IANA timezone for calendar boundaries. Omitted clients retain UTC/all-time behavior.
    #[schemars(length(min = 1, max = 128))]
    pub timezone: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ModelSpend {
    pub provider: String,
    pub model_id: Option<String>,
    pub model_name: Option<String>,
    /// Exact USD millionths; never an IEEE-754 amount.
    pub cost_microusd: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UsageSummary {
    pub period: String,
    pub total_cost_microusd: String,
    pub models: Vec<ModelSpend>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcResponse)]
#[serde(rename_all = "camelCase")]
pub struct UsageSummaryResponse {
    pub summary: UsageSummary,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ApiKeyUsage {
    #[serde(alias = "request_count")]
    pub request_count: String,
    #[serde(alias = "input_tokens")]
    pub input_tokens: String,
    #[serde(alias = "cached_input_tokens")]
    pub cached_input_tokens: String,
    #[serde(alias = "output_tokens")]
    pub output_tokens: String,
    #[serde(alias = "cost_microusd")]
    pub cost_microusd: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ApiKeyRecord {
    pub id: String,
    pub name: String,
    pub scopes: Vec<String>,
    #[serde(alias = "created_at")]
    pub created_at: String,
    #[serde(alias = "last_used_at")]
    pub last_used_at: Option<String>,
    #[serde(alias = "expires_at")]
    pub expires_at: Option<String>,
    #[serde(alias = "revoked_at")]
    pub revoked_at: Option<String>,
    #[serde(alias = "usage_started_at")]
    pub usage_started_at: String,
    pub usage: ApiKeyUsage,
}

#[derive(
    Debug, Clone, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcRequest,
)]
#[request(method = "_axiom/account/api_keys", response = ApiKeyListResponse)]
pub struct ApiKeyListRequest {}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcResponse)]
#[serde(deny_unknown_fields)]
pub struct ApiKeyListResponse {
    pub keys: Vec<ApiKeyRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcRequest)]
#[request(method = "_axiom/account/api_key_create", response = ApiKeyCreatedResponse)]
#[serde(deny_unknown_fields)]
pub struct ApiKeyCreateRequest {
    pub name: String,
}

// A newly issued key is intentionally shown once, never included in account state or Debug output.
#[derive(Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcResponse)]
pub struct ApiKeyCreatedResponse {
    pub key: ApiKeyRecord,
    pub token: String,
}

impl std::fmt::Debug for ApiKeyCreatedResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApiKeyCreatedResponse")
            .field("key", &self.key)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcRequest)]
#[request(method = "_axiom/account/api_key_revoke", response = ApiKeyRevokeResponse)]
#[serde(deny_unknown_fields)]
pub struct ApiKeyRevokeRequest {
    pub id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcResponse)]
pub struct ApiKeyRevokeResponse {}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcResponse)]
#[serde(rename_all = "camelCase")]
pub struct BillingStatusResponse {
    pub status: BillingStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcRequest)]
#[request(method = "_axiom/security/verify", response = VerifySecurityResponse)]
#[serde(rename_all = "camelCase")]
pub struct VerifySecurityRequest {
    pub thread_id: String,
    #[serde(default)]
    pub accept_outdated_tee: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
}

/// Model-only warmup: no thread, prompt, inference, or implicit consent.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcRequest)]
#[request(method = "_axiom/security/prewarm", response = VerifySecurityResponse)]
#[serde(rename_all = "camelCase")]
pub struct PrewarmSecurityRequest {
    pub model_id: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub refresh: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcResponse)]
#[serde(rename_all = "camelCase")]
pub struct VerifySecurityResponse {
    pub evidence: Option<SecurityEvidence>,
    pub status: SecurityStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcRequest)]
#[request(method = "_axiom/compaction/start", response = CompactResponse)]
#[serde(rename_all = "camelCase")]
pub struct CompactRequest {
    pub thread_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcResponse)]
#[serde(rename_all = "camelCase")]
pub struct CompactResponse {
    pub messages_before: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcRequest)]
#[request(method = "_axiom/turn/steer", response = SteerTurnResponse)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SteerTurnRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_revision: Option<u64>,
    pub thread_id: String,
    pub expected_turn_id: String,
    pub client_item_id: String,
    pub text: String,
    pub web_enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcResponse)]
#[serde(rename_all = "camelCase")]
pub struct SteerTurnResponse {
    pub turn_id: String,
    pub client_item_id: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FeedbackCategory {
    Bug,
    BrokenFeature,
    Performance,
    UiUx,
    Other,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct FeedbackDiagnostics {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub os: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub browser_family: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub surface_context: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcRequest)]
#[request(method = "_axiom/feedback/submit", response = FeedbackSubmitResponse)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FeedbackSubmitRequest {
    pub category: FeedbackCategory,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub description: String,
    #[serde(default)]
    pub include_diagnostics: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostics: Option<FeedbackDiagnostics>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq, JsonRpcResponse)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackSubmitResponse {
    pub id: String,
    pub status: String,
}

/// Schema root used to generate the checked-in language-neutral contract.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProtocolSchema {
    pub local_payload_request: LocalPayloadRequest,
    pub local_payload_response: LocalPayloadResponse,
    pub desktop_mcp_request: DesktopMcpRequest,
    pub desktop_mcp_response: DesktopMcpResponse,
    pub configure_desktop_agent_request: ConfigureDesktopAgentRequest,
    pub configure_desktop_agent_response: ConfigureDesktopAgentResponse,
    pub capabilities: ExtensionCapabilities,
    pub desktop_bootstrap_request: DesktopBootstrapRequest,
    pub desktop_bootstrap_response: DesktopBootstrapResponse,
    pub prompt_metadata: PromptMetadata,
    pub session_command_request: SessionCommandRequest,
    pub session_continuation_request: SessionContinuationRequest,
    pub get_attachments_request: GetAttachmentsRequest,
    pub get_attachments_response: GetAttachmentsResponse,
    pub regenerate_image_request: RegenerateImageRequest,
    pub regenerate_image_response: RegenerateImageResponse,
    pub read_image_request: ReadImageRequest,
    pub read_image_response: ReadImageResponse,
    pub resolve_image_request: ResolveImageRequest,
    pub resolve_image_response: ResolveImageResponse,
    pub generate_video_request: GenerateVideoRequest,
    pub generate_video_response: GenerateVideoResponse,
    pub regenerate_video_request: RegenerateVideoRequest,
    pub regenerate_video_response: RegenerateVideoResponse,
    pub read_video_request: ReadVideoRequest,
    pub read_video_response: ReadVideoResponse,
    pub direct_capabilities: DirectCapabilities,
    pub delivery_metadata: DeliveryMetadata,
    pub list_threads_request: ListThreadsRequest,
    pub list_threads_response: ListThreadsResponse,
    pub rename_thread_request: RenameThreadRequest,
    pub rename_thread_response: RenameThreadResponse,
    pub get_thread_timeline_request: GetThreadTimelineRequest,
    pub get_thread_timeline_response: GetThreadTimelineResponse,
    pub delete_preview_request: DeletePreviewRequest,
    pub delete_preview_response: DeletePreviewResponse,
    pub delete_confirm_request: DeleteConfirmRequest,
    pub delete_confirm_response: DeleteConfirmResponse,
    pub list_models_request: ListModelsRequest,
    pub list_models_response: ListModelsResponse,
    pub get_profile_preferences_request: GetProfilePreferencesRequest,
    pub set_profile_preferences_request: SetProfilePreferencesRequest,
    pub profile_preferences_response: ProfilePreferencesResponse,
    pub list_collections_request: ListCollectionsRequest,
    pub create_collection_request: CreateCollectionRequest,
    pub rename_collection_request: RenameCollectionRequest,
    pub set_collection_collapsed_request: SetCollectionCollapsedRequest,
    pub move_collection_request: MoveCollectionRequest,
    pub delete_collection_request: DeleteCollectionRequest,
    pub assign_thread_collection_request: AssignThreadCollectionRequest,
    pub collection_state_response: CollectionStateResponse,
    pub assign_thread_collection_response: AssignThreadCollectionResponse,
    pub account_status_request: AccountStatusRequest,
    pub account_status_response: AccountStatusResponse,
    pub native_login_start_request: NativeLoginStartRequest,
    pub native_login_start_response: NativeLoginStartResponse,
    pub native_login_complete_request: NativeLoginCompleteRequest,
    pub native_login_cancel_request: NativeLoginCancelRequest,
    pub logout_request: LogoutRequest,
    pub billing_status_request: BillingStatusRequest,
    pub billing_status_response: BillingStatusResponse,
    pub credit_billing_request: CreditBillingRequest,
    pub credit_billing_response: CreditBillingResponse,
    pub crypto_options_request: CryptoOptionsRequest,
    pub crypto_options_response: CryptoOptionsResponse,
    pub create_crypto_payment_request: CreateCryptoPaymentRequest,
    pub crypto_payment_response: CryptoPaymentResponse,
    pub crypto_payments_request: CryptoPaymentsRequest,
    pub crypto_invoice_action_request: CryptoInvoiceActionRequest,
    pub crypto_payments_response: CryptoPaymentsResponse,
    pub gift_code_redeem_request: GiftCodeRedeemRequest,
    pub gift_code_redeem_response: GiftCodeRedeemResponse,
    pub usage_summary_request: UsageSummaryRequest,
    pub usage_summary_response: UsageSummaryResponse,
    pub api_key_list_request: ApiKeyListRequest,
    pub api_key_list_response: ApiKeyListResponse,
    pub api_key_create_request: ApiKeyCreateRequest,
    pub api_key_created_response: ApiKeyCreatedResponse,
    pub api_key_revoke_request: ApiKeyRevokeRequest,
    pub api_key_revoke_response: ApiKeyRevokeResponse,
    pub prewarm_security_request: PrewarmSecurityRequest,
    pub verify_security_request: VerifySecurityRequest,
    pub verify_security_response: VerifySecurityResponse,
    pub compact_request: CompactRequest,
    pub compact_response: CompactResponse,
    pub steer_turn_request: SteerTurnRequest,
    pub steer_turn_response: SteerTurnResponse,
    pub composer_capabilities_request: ComposerCapabilitiesRequest,
    pub composer_capabilities_response: ComposerCapabilitiesResponse,
    pub list_composer_history_request: ListComposerHistoryRequest,
    pub list_composer_history_response: ListComposerHistoryResponse,
    pub read_composer_asset_request: ReadComposerAssetRequest,
    pub read_composer_asset_response: ReadComposerAssetResponse,
    pub delete_composer_item_request: DeleteComposerItemRequest,
    pub delete_composer_item_response: DeleteComposerItemResponse,
    pub composer_rewrite_request: ComposerRewriteRequest,
    pub composer_rewrite_response: ComposerRewriteResponse,
    pub composer_rewrite_delta_notification: ComposerRewriteDeltaNotification,
    pub composer_generate_request: ComposerGenerateRequest,
    pub composer_generate_response: ComposerGenerateResponse,
    pub composer_generate_progress_notification: ComposerGenerateProgressNotification,
    pub composer_cancel_request: ComposerCancelRequest,
    pub composer_cancel_response: ComposerCancelResponse,
    pub feedback_submit_request: FeedbackSubmitRequest,
    pub feedback_submit_response: FeedbackSubmitResponse,
    pub event_notification: EventNotification,
    pub error: ExtensionError,
    pub metadata: BTreeMap<String, serde_json::Value>,
}

#[must_use]
pub fn schema_json() -> String {
    serde_json::to_string_pretty(&schemars::schema_for!(ProtocolSchema))
        .expect("protocol schema must serialize")
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn capabilities_are_versioned_and_do_not_claim_a_runtime_for_clients() {
        let client = ExtensionCapabilities::client();
        assert!(client.is_compatible());
        assert!(client.runtime_instance_id.is_none());
        assert_eq!(client.features, FeatureVersions::all());

        let mut additive = client.clone();
        additive.protocol_version = "0.9".into();
        assert!(additive.is_compatible());
        additive.protocol_version = "1.0".into();
        assert!(!additive.is_compatible());
    }

    #[test]
    fn missing_and_unknown_feature_versions_are_additive() {
        let decoded: ExtensionCapabilities = serde_json::from_value(serde_json::json!({
            "protocolVersion": "0.2",
            "features": {
                "desktopChat": 1,
                "futureFeature": 4
            }
        }))
        .unwrap();
        assert!(decoded.is_compatible());
        assert_eq!(decoded.features.desktop_chat, 1);
        assert_eq!(decoded.features.timeline, 0);
    }

    #[test]
    fn schema_contains_every_extension_domain() {
        let schema = schema_json();
        for needle in [
            "ListThreadsRequest",
            "RenameThreadRequest",
            "DesktopBootstrapRequest",
            "GetThreadTimelineRequest",
            "SetProfilePreferencesRequest",
            "CreateCollectionRequest",
            "NativeLoginStartRequest",
            "VerifySecurityRequest",
            "PrewarmSecurityRequest",
            "CompactRequest",
            "FeedbackSubmitRequest",
            "EventNotification",
        ] {
            assert!(schema.contains(needle), "missing {needle}");
        }
    }

    #[test]
    fn checked_in_schema_matches_the_rust_contract() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../protocol/axiom-acp-extension/v0.2/schema.json");
        let checked_in = std::fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("could not read {}: {error}", path.display()));
        assert_eq!(
            checked_in.trim(),
            schema_json().trim(),
            "regenerate with `cargo run -p axiom-acp-extension --example export_schema`"
        );
    }

    proptest! {
        #[test]
        fn capability_round_trips_for_bounded_runtime_ids(runtime in "[a-zA-Z0-9_-]{0,128}") {
            let capabilities = ExtensionCapabilities::agent(runtime);
            let json = serde_json::to_value(&capabilities).expect("serialize");
            let decoded: ExtensionCapabilities = serde_json::from_value(json).expect("deserialize");
            prop_assert_eq!(decoded, capabilities);
        }
    }
}
