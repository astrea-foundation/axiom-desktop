use std::{
    collections::HashSet,
    fs::OpenOptions,
    io::Write as _,
    path::{Path, PathBuf},
    str::FromStr,
    time::Duration,
};

use clap::ValueEnum;
use serde::{Deserialize, Serialize};

use crate::{
    Result,
    app::PermissionProfile,
    error::AxiomError,
    paths::{AxiomPaths, FrontendKind},
    policy::PolicyRule,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum PermissionProfileArg {
    None,
    Web,
    Observe,
    #[default]
    Confirm,
    FullAccess,
}

impl From<PermissionProfileArg> for PermissionProfile {
    fn from(value: PermissionProfileArg) -> Self {
        match value {
            PermissionProfileArg::None => Self::None,
            PermissionProfileArg::Web => Self::Web,
            PermissionProfileArg::Observe => Self::Observe,
            PermissionProfileArg::Confirm => Self::Confirm,
            PermissionProfileArg::FullAccess => Self::FullAccess,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub model: String,
    pub base_url: String,
    pub permission_profile: PermissionProfile,
    pub web_search_provider: String,
    pub max_agent_steps: Option<usize>,
    pub max_context_bytes: usize,
    pub max_context_tokens: usize,
    pub max_tool_output_bytes: usize,
    pub max_turn_secs: Option<u64>,
    pub request_timeout_secs: u64,
    #[serde(default)]
    pub strict_image_routing: bool,
    pub animation: bool,
    pub policy_rules: Vec<PolicyRule>,
    /// Restrictions loaded from the current repository. Kept separate so a
    /// project layer can never replace trusted-user restrictions.
    #[serde(skip)]
    pub project_policy_rules: Vec<PolicyRule>,
    /// Notice emitted when a system-profile `config.toml` explicitly set the
    /// legacy `https://api.axiom.stream` origin and was canonicalized to Astrea.
    #[serde(skip)]
    pub legacy_origin_notice: Option<String>,
    pub mcp_servers: Vec<McpServerConfig>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct McpServerConfig {
    pub name: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    /// Host environment variable names forwarded safely to local stdio servers
    /// (keeps secrets out of config.toml while passing required tokens/paths).
    #[serde(default)]
    pub env_vars: Vec<String>,
    #[serde(skip)]
    pub env: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub remote: Option<axiom_acp_extension::McpRemoteConnection>,
    /// Static non-secret HTTP headers for remote servers (CLI alias / merged with `remote.http_headers`).
    #[serde(default)]
    pub http_headers: std::collections::BTreeMap<String, String>,
    /// Mapping of HTTP header name -> host environment variable name for remote secrets.
    #[serde(default)]
    pub env_http_headers: std::collections::BTreeMap<String, String>,
    /// Resolved write-only secret HTTP headers (never serialized; redacted from outputs/errors).
    #[serde(skip)]
    pub secret_headers: std::collections::BTreeMap<String, String>,
    #[serde(skip)]
    pub oauth_credentials: Option<std::sync::Arc<dyn rmcp::transport::auth::CredentialStore>>,
    #[serde(skip)]
    pub oauth_identity: Option<String>,
    /// Environment variable name supplying the bearer token for remote CLI servers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bearer_token_env: Option<String>,
    /// Optional allowlist of remote tool names exposed from this server.
    #[serde(default)]
    pub enabled_tools: Vec<String>,
    /// Optional denylist of remote tool names hidden from this server (applied after `enabled_tools`).
    #[serde(default)]
    pub disabled_tools: Vec<String>,
    /// Names explicitly trusted by the user as read-only. Server annotations
    /// are display hints and never grant this policy classification.
    #[serde(default)]
    pub read_only_tools: Vec<String>,
    /// Trusted per-server tool deadline; discovery keeps a separate short timeout.
    #[serde(default = "default_mcp_tool_timeout_secs")]
    pub tool_timeout_secs: u64,
    /// Per-server startup/initialization timeout in seconds (1..=120; default 15).
    #[serde(default = "default_mcp_startup_timeout_secs")]
    pub startup_timeout_secs: u64,
    /// When true, initialization failure aborts startup/turns; otherwise isolated gracefully.
    #[serde(default)]
    pub required: bool,
    /// Optional explicit working directory for local stdio processes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<PathBuf>,
}

#[must_use]
pub const fn default_mcp_tool_timeout_secs() -> u64 {
    300
}

#[must_use]
pub const fn default_mcp_startup_timeout_secs() -> u64 {
    15
}

impl McpServerConfig {
    /// Whether `remote_name` passes this server's `enabled_tools` / `disabled_tools` filter.
    #[must_use]
    pub fn allows_tool(&self, remote_name: &str) -> bool {
        let allowed_by_whitelist = self.enabled_tools.is_empty()
            || self.enabled_tools.iter().any(|name| name == remote_name);
        allowed_by_whitelist && !self.disabled_tools.iter().any(|name| name == remote_name)
    }

    /// Merged static non-secret HTTP headers (`remote.http_headers` + `self.http_headers`).
    #[must_use]
    pub fn merged_public_headers(&self) -> std::collections::BTreeMap<String, String> {
        let mut merged = self
            .remote
            .as_ref()
            .map(|r| r.http_headers.clone())
            .unwrap_or_default();
        for (k, v) in &self.http_headers {
            merged.insert(k.clone(), v.clone());
        }
        merged
    }
}

impl std::fmt::Debug for McpServerConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpServerConfig")
            .field("name", &self.name)
            .field("command", &self.command)
            .field("args", &self.args)
            .field("env_vars", &self.env_vars)
            .field("environment_keys", &self.env.keys().collect::<Vec<_>>())
            .field("has_remote", &self.remote.is_some())
            .field(
                "http_header_keys",
                &self.http_headers.keys().collect::<Vec<_>>(),
            )
            .field("env_http_headers", &self.env_http_headers)
            .field(
                "secret_header_keys",
                &self.secret_headers.keys().collect::<Vec<_>>(),
            )
            .field("bearer_token_env", &self.bearer_token_env)
            .field("startup_timeout_secs", &self.startup_timeout_secs)
            .field("tool_timeout_secs", &self.tool_timeout_secs)
            .field("required", &self.required)
            .field("cwd", &self.cwd)
            .finish_non_exhaustive()
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ConfigLayer {
    model: Option<String>,
    base_url: Option<String>,
    permission_profile: Option<PermissionProfile>,
    web_search_provider: Option<String>,
    max_agent_steps: Option<usize>,
    max_context_bytes: Option<usize>,
    max_context_tokens: Option<usize>,
    max_tool_output_bytes: Option<usize>,
    max_turn_secs: Option<u64>,
    request_timeout_secs: Option<u64>,
    strict_image_routing: Option<bool>,
    animation: Option<bool>,
    policy_rules: Option<Vec<PolicyRule>>,
    mcp_servers: Option<Vec<McpServerConfig>>,
}

impl ConfigLayer {
    fn apply_trusted(self, config: &mut Config) {
        if let Some(value) = self.model {
            config.model = value;
        }
        if let Some(value) = self.base_url {
            config.base_url = value;
        }
        if let Some(value) = self.permission_profile {
            config.permission_profile = value;
        }
        if let Some(value) = self.web_search_provider {
            config.web_search_provider = value;
        }
        if let Some(value) = self.max_agent_steps {
            config.max_agent_steps = Some(value);
        }
        if let Some(value) = self.max_context_bytes {
            config.max_context_bytes = value;
        }
        if let Some(value) = self.max_context_tokens {
            config.max_context_tokens = value;
        }
        if let Some(value) = self.max_tool_output_bytes {
            config.max_tool_output_bytes = value;
        }
        if let Some(value) = self.max_turn_secs {
            config.max_turn_secs = Some(value);
        }
        if let Some(strict) = self.strict_image_routing {
            config.strict_image_routing = strict;
        }
        if let Some(value) = self.request_timeout_secs {
            config.request_timeout_secs = value;
        }
        if let Some(value) = self.animation {
            config.animation = value;
        }
        if let Some(value) = self.policy_rules {
            config.policy_rules = value;
        }
        if let Some(value) = self.mcp_servers {
            config.mcp_servers = value;
        }
    }

    fn apply_desktop_shared(mut self, config: &mut Config) {
        // The shared file is also the CLI's trusted configuration. Desktop
        // consumes its common fields, but these two CLI-only authority
        // surfaces cannot alter Desktop startup authority or its separately managed MCP connections.
        self.permission_profile = None;
        self.mcp_servers = None;
        self.apply_trusted(config);
    }

    fn apply_project(self, config: &mut Config) -> Result<()> {
        if self.strict_image_routing.is_some() {
            return Err(AxiomError::Config(
                "strict_image_routing belongs in trusted user configuration".into(),
            ));
        }
        if self.base_url.is_some()
            || self.web_search_provider.is_some()
            || self.mcp_servers.is_some()
        {
            return Err(AxiomError::Config(
                "project config cannot set network endpoints or MCP server commands; use the trusted user config or environment"
                    .into(),
            ));
        }
        if let Some(profile) = self.permission_profile {
            if !profile_is_narrower_or_equal(profile, config.permission_profile) {
                return Err(AxiomError::Config(
                    "project config cannot broaden the trusted permission profile".into(),
                ));
            }
            config.permission_profile = profile;
        }
        if let Some(value) = self.model {
            config.model = value;
        }
        if let Some(value) = self.max_agent_steps {
            config.max_agent_steps = Some(
                config
                    .max_agent_steps
                    .map_or(value, |trusted| value.min(trusted)),
            );
        }
        if let Some(value) = self.max_context_bytes {
            config.max_context_bytes = value.min(config.max_context_bytes);
        }
        if let Some(value) = self.max_context_tokens {
            config.max_context_tokens = value.min(config.max_context_tokens);
        }
        if let Some(value) = self.max_tool_output_bytes {
            config.max_tool_output_bytes = value.min(config.max_tool_output_bytes);
        }
        if let Some(value) = self.max_turn_secs {
            config.max_turn_secs = Some(
                config
                    .max_turn_secs
                    .map_or(value, |trusted| value.min(trusted)),
            );
        }
        if let Some(value) = self.request_timeout_secs {
            config.request_timeout_secs = value.min(config.request_timeout_secs);
        }
        if let Some(value) = self.animation {
            config.animation = value;
        }
        if let Some(value) = self.policy_rules {
            config.project_policy_rules = value;
        }
        Ok(())
    }
}

const fn profile_is_narrower_or_equal(
    candidate: PermissionProfile,
    trusted: PermissionProfile,
) -> bool {
    match trusted {
        PermissionProfile::None => matches!(candidate, PermissionProfile::None),
        PermissionProfile::Web => {
            matches!(candidate, PermissionProfile::None | PermissionProfile::Web)
        }
        PermissionProfile::Observe => {
            matches!(
                candidate,
                PermissionProfile::None | PermissionProfile::Observe
            )
        }
        PermissionProfile::Confirm => !matches!(candidate, PermissionProfile::FullAccess),
        PermissionProfile::FullAccess => true,
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            model: "auto".into(),
            base_url: "https://api.ai.astrea.systems".into(),
            permission_profile: PermissionProfile::Confirm,
            web_search_provider: "axiom".into(),
            max_agent_steps: None,
            // Provider model metadata owns the normal context/compaction
            // limit. These deliberately larger values are only local memory
            // safety ceilings and may still be lowered by trusted config.
            max_context_bytes: 16 * 1024 * 1024,
            max_context_tokens: 4 * 1024 * 1024,
            max_tool_output_bytes: 128 * 1024,
            max_turn_secs: None,
            request_timeout_secs: 120,
            strict_image_routing: false,
            animation: true,
            policy_rules: Vec::new(),
            project_policy_rules: Vec::new(),
            legacy_origin_notice: None,
            mcp_servers: Vec::new(),
        }
    }
}

impl Config {
    pub fn load() -> Result<Self> {
        let paths = AxiomPaths::discover()?;
        Self::load_for(FrontendKind::Cli, &paths)
    }

    pub fn load_for(frontend: FrontendKind, paths: &AxiomPaths) -> Result<Self> {
        Self::load_for_with_env(frontend, paths, |name| std::env::var(name).ok())
    }

    pub(crate) fn load_for_with_env(
        frontend: FrontendKind,
        paths: &AxiomPaths,
        lookup_env: impl Fn(&str) -> Option<String>,
    ) -> Result<Self> {
        let mut config = Self::default();
        let shared_path = paths.shared_config_path();
        if shared_path.exists() {
            let layer = read_layer(&shared_path)?;
            if frontend == FrontendKind::DesktopChat {
                layer.apply_desktop_shared(&mut config);
            } else {
                layer.apply_trusted(&mut config);
            }
        }
        let frontend_path = paths.frontend_config_path(frontend);
        if frontend_path.exists() {
            let layer = read_layer(&frontend_path)?;
            if frontend == FrontendKind::DesktopChat
                && layer
                    .permission_profile
                    .is_some_and(|profile| profile != PermissionProfile::Web)
            {
                return Err(AxiomError::Config(format!(
                    "{}: desktop chat permission_profile is fixed to web",
                    frontend_path.display()
                )));
            }
            layer.apply_trusted(&mut config);
        }
        if frontend == FrontendKind::DesktopChat
            && let Some(profile) = lookup_env("AXIOM_PERMISSION_PROFILE")
            && profile != "web"
        {
            return Err(AxiomError::Config(
                "AXIOM_PERMISSION_PROFILE cannot override desktop chat; use web".into(),
            ));
        }
        let has_env_base_url = lookup_env("AXIOM_BASE_URL").is_some();
        if !has_env_base_url
            && is_system_profile_with(paths, &lookup_env)
            && config.base_url.trim_end_matches('/') == "https://api.axiom.stream"
        {
            config.base_url = "https://api.ai.astrea.systems".into();
            config.legacy_origin_notice = Some(
                "Notice: config.toml targeted legacy https://api.axiom.stream; using https://api.ai.astrea.systems for the system profile."
                    .into(),
            );
        }
        // Inspect the file before applying Desktop's pinned account audience.
        if frontend == FrontendKind::DesktopChat
            && lookup_env("AXIOM_DESKTOP_PRODUCTION").as_deref() == Some("1")
        {
            config.base_url = Self::default().base_url;
        }
        apply_environment_with(&mut config, &lookup_env)?;
        if frontend == FrontendKind::DesktopChat {
            // This is a product invariant, not a mutable user preference.
            config.permission_profile = PermissionProfile::Web;
            config.mcp_servers.clear();
        }
        config.validate()?;
        Ok(config)
    }

    /// Apply the untrusted restrictions belonging to `workspace`, rather than
    /// whichever directory happened to launch the process.
    pub fn for_workspace(&self, workspace: &Path) -> Result<Self> {
        let mut config = self.clone();
        config.project_policy_rules.clear();
        let project_path = workspace.join(".axiomcli/config.toml");
        if project_path.exists() {
            read_layer(&project_path)?.apply_project(&mut config)?;
        }
        // Environment values are the final trusted override, matching the
        // documented layer order even though the workspace is selected after
        // process-wide configuration is initially loaded.
        apply_environment(&mut config)?;
        config.validate()?;
        Ok(config)
    }

    /// Read only the current workspace's restrictive policy rules. The agent
    /// uses this when one ACP process owns sessions for several workspaces.
    pub fn project_policy_rules_for(workspace: &Path) -> Result<Vec<PolicyRule>> {
        let project_path = workspace.join(".axiomcli/config.toml");
        if !project_path.exists() {
            return Ok(Vec::new());
        }
        let layer = read_layer(&project_path)?;
        // Applying against a maximally permissive trusted profile validates
        // that the project layer contains no authority-granting settings.
        let mut config = Config {
            permission_profile: PermissionProfile::FullAccess,
            ..Config::default()
        };
        layer.apply_project(&mut config)?;
        Ok(config.project_policy_rules)
    }

    pub fn validate(&self) -> Result<()> {
        if self.model.trim().is_empty() {
            return Err(AxiomError::Config("model cannot be empty".into()));
        }
        if let Some(max_agent_steps) = self.max_agent_steps
            && (max_agent_steps == 0 || max_agent_steps > 256)
        {
            return Err(AxiomError::Config(
                "max_agent_steps must be between 1 and 256 when enabled".into(),
            ));
        }
        if !(1024..=64 * 1024 * 1024).contains(&self.max_tool_output_bytes) {
            return Err(AxiomError::Config(
                "max_tool_output_bytes must be between 1024 and 67108864".into(),
            ));
        }
        if self.max_context_bytes < 4096 || self.max_context_bytes > 64 * 1024 * 1024 {
            return Err(AxiomError::Config(
                "max_context_bytes must be between 4096 and 67108864".into(),
            ));
        }
        if self.max_context_tokens < 1024 || self.max_context_tokens > 4 * 1024 * 1024 {
            return Err(AxiomError::Config(
                "max_context_tokens must be between 1024 and 4194304".into(),
            ));
        }
        if let Some(max_turn_secs) = self.max_turn_secs
            && (max_turn_secs == 0 || max_turn_secs > 24 * 60 * 60)
        {
            return Err(AxiomError::Config(
                "max_turn_secs must be between 1 and 86400 when enabled".into(),
            ));
        }
        if !(1..=3600).contains(&self.request_timeout_secs) {
            return Err(AxiomError::Config(
                "request_timeout_secs must be between 1 and 3600".into(),
            ));
        }
        let base_url = reqwest::Url::parse(&self.base_url)
            .map_err(|error| AxiomError::Config(format!("invalid base_url: {error}")))?;
        if self.web_search_provider != "axiom" {
            return Err(AxiomError::Config(
                "web_search_provider must be axiom; other search providers are not supported"
                    .into(),
            ));
        }
        if !valid_endpoint(&base_url) {
            return Err(AxiomError::Config(
                "base_url must use http(s), include a host, and contain no embedded credentials"
                    .into(),
            ));
        }
        let mut names = HashSet::new();
        let mut sanitized_names = HashSet::new();
        for rule in self.policy_rules.iter().chain(&self.project_policy_rules) {
            rule.validate()?;
        }
        for server in &self.mcp_servers {
            if server.display_name.as_ref().is_some_and(|name| {
                name.trim().is_empty()
                    || name.len() > 512
                    || name.chars().count() > 128
                    || name.chars().any(char::is_control)
            }) {
                return Err(AxiomError::Config(
                    "MCP display_name must contain 1–128 visible characters".into(),
                ));
            }
            if !(1..=86_400).contains(&server.tool_timeout_secs) {
                return Err(AxiomError::Config(
                    "MCP tool_timeout_secs must be between 1 and 86400".into(),
                ));
            }
            if !(1..=120).contains(&server.startup_timeout_secs) {
                return Err(AxiomError::Config(
                    "MCP startup_timeout_secs must be between 1 and 120".into(),
                ));
            }
            if server.name.trim().is_empty()
                || (server.remote.is_none() && server.command.trim().is_empty())
                || server.name.contains('\0')
                || server.command.contains('\0')
                || server.args.iter().any(|argument| argument.contains('\0'))
                || server
                    .read_only_tools
                    .iter()
                    .chain(&server.enabled_tools)
                    .chain(&server.disabled_tools)
                    .any(|tool| tool.trim().is_empty() || tool.contains('\0'))
            {
                return Err(AxiomError::Config(
                    "MCP server fields must be non-empty where required and contain no NUL bytes"
                        .into(),
                ));
            }
            if !names.insert(&server.name) {
                return Err(AxiomError::Config(format!(
                    "duplicate MCP server name `{}`",
                    server.name
                )));
            }
            let sanitized = crate::mcp::sanitize_name(&server.name);
            if sanitized.is_empty() {
                return Err(AxiomError::Config(format!(
                    "MCP server name `{}` has no safe namespace characters",
                    server.name
                )));
            }
            if !sanitized_names.insert(sanitized) {
                return Err(AxiomError::Config(format!(
                    "MCP server `{}` collides with another server's namespace",
                    server.name
                )));
            }
            let valid_env_var = |var: &str| {
                !var.is_empty()
                    && var.len() <= 128
                    && !var.as_bytes()[0].is_ascii_digit()
                    && var.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            };
            if let Some(var) = &server.bearer_token_env
                && !valid_env_var(var)
            {
                return Err(AxiomError::Config(format!(
                    "MCP server `{}` has invalid bearer_token_env variable name",
                    server.name
                )));
            }
            if server.env_vars.len() > 64 || server.env_vars.iter().any(|v| !valid_env_var(v)) {
                return Err(AxiomError::Config(format!(
                    "MCP server `{}` has invalid env_vars entry",
                    server.name
                )));
            }
            if let Some(cwd) = &server.cwd {
                let text = cwd.to_string_lossy();
                if !cwd.is_absolute() || text.contains('\0') || text.len() > 4096 {
                    return Err(AxiomError::Config(format!(
                        "MCP server `{}` cwd must be an absolute path",
                        server.name
                    )));
                }
            }
            if let Some(remote) = &server.remote {
                crate::desktop_mcp::remote::validate_connection(remote)?;
                crate::mcp::validate_custom_headers(&server.merged_public_headers())?;
                if !server.command.is_empty()
                    || !server.args.is_empty()
                    || !server.env_vars.is_empty()
                    || server.cwd.is_some()
                {
                    return Err(AxiomError::Config(format!(
                        "remote MCP server `{}` cannot contain command, args, env_vars, or cwd",
                        server.name
                    )));
                }
                if server.env_http_headers.len() > 32 {
                    return Err(AxiomError::Config(format!(
                        "remote MCP server `{}` defines too many env_http_headers",
                        server.name
                    )));
                }
                for (header_name, var) in &server.env_http_headers {
                    crate::mcp::validate_custom_headers(&std::collections::BTreeMap::from([(
                        header_name.clone(),
                        "placeholder".into(),
                    )]))?;
                    if !valid_env_var(var) {
                        return Err(AxiomError::Config(format!(
                            "remote MCP server `{}` env_http_headers `{header_name}` has invalid environment variable name `{var}`",
                            server.name
                        )));
                    }
                }
                match remote.auth {
                    axiom_acp_extension::McpAuthentication::None => {
                        if server.bearer_token_env.is_some() {
                            return Err(AxiomError::Config(format!(
                                "remote MCP server `{}` sets bearer_token_env without auth = \"bearer\"",
                                server.name
                            )));
                        }
                    }
                    axiom_acp_extension::McpAuthentication::Bearer => {
                        if server.bearer_token_env.is_none()
                            && !server
                                .env
                                .contains_key(crate::desktop_mcp::remote::BEARER_KEY)
                        {
                            return Err(AxiomError::Config(format!(
                                "remote MCP server `{}` with bearer auth requires `bearer_token_env` (never store tokens directly in config.toml)",
                                server.name
                            )));
                        }
                    }
                    axiom_acp_extension::McpAuthentication::Oauth => {
                        if server.bearer_token_env.is_some() {
                            return Err(AxiomError::Config(format!(
                                "remote MCP server `{}` sets bearer_token_env with auth = \"oauth\"",
                                server.name
                            )));
                        }
                    }
                }
            } else if server.bearer_token_env.is_some()
                || !server.http_headers.is_empty()
                || !server.env_http_headers.is_empty()
            {
                return Err(AxiomError::Config(format!(
                    "local MCP server `{}` cannot set bearer_token_env or HTTP headers",
                    server.name
                )));
            }
        }
        Ok(())
    }

    #[must_use]
    pub fn request_timeout(&self) -> Duration {
        Duration::from_secs(self.request_timeout_secs)
    }

    pub fn resolve_mcp_credentials(servers: &[McpServerConfig]) -> Result<Vec<McpServerConfig>> {
        Self::resolve_mcp_credentials_with(servers, |name| std::env::var(name).ok())
    }

    pub fn resolve_mcp_credentials_with(
        servers: &[McpServerConfig],
        lookup: impl Fn(&str) -> Option<String>,
    ) -> Result<Vec<McpServerConfig>> {
        let mut resolved = servers.to_vec();
        for server in &mut resolved {
            for var in &server.env_vars {
                if server.env.contains_key(var) {
                    continue;
                }
                let Some(value) = lookup(var) else {
                    return Err(AxiomError::Config(format!(
                        "local MCP server `{}` requires environment variable `{var}` to be set",
                        server.name
                    )));
                };
                if value.len() > 16_384 || value.contains('\0') {
                    return Err(AxiomError::Config(format!(
                        "local MCP server `{}` environment variable `{var}` is invalid",
                        server.name
                    )));
                }
                server.env.insert(var.clone(), value);
            }
            for (header_name, var) in &server.env_http_headers {
                if server.secret_headers.contains_key(header_name) {
                    continue;
                }
                let Some(value) = lookup(var) else {
                    return Err(AxiomError::Config(format!(
                        "remote MCP server `{}` header `{header_name}` requires environment variable `{var}` to be set",
                        server.name
                    )));
                };
                if value.trim().is_empty()
                    || value.len() > 16_384
                    || value.chars().any(char::is_control)
                {
                    return Err(AxiomError::Config(format!(
                        "remote MCP server `{}` header `{header_name}` environment variable `{var}` must contain a valid non-empty value",
                        server.name
                    )));
                }
                server.secret_headers.insert(header_name.clone(), value);
            }
            if let Some(var) = server.bearer_token_env.as_deref()
                && !server
                    .env
                    .contains_key(crate::desktop_mcp::remote::BEARER_KEY)
            {
                let Some(value) = lookup(var) else {
                    return Err(AxiomError::Config(format!(
                        "remote MCP server `{}` requires environment variable `{var}` to be set",
                        server.name
                    )));
                };
                if value.trim().is_empty()
                    || value.len() > 16_384
                    || value.chars().any(char::is_control)
                {
                    return Err(AxiomError::Config(format!(
                        "remote MCP server `{}` environment variable `{var}` must contain a valid non-empty bearer token",
                        server.name
                    )));
                }
                server
                    .env
                    .insert(crate::desktop_mcp::remote::BEARER_KEY.into(), value);
            }
            if let Some(remote) = &server.remote
                && remote.auth == axiom_acp_extension::McpAuthentication::Oauth
                && server.oauth_credentials.is_none()
            {
                let (store, identity) =
                    crate::desktop_mcp::remote::cli_oauth_store(&server.name, remote)?;
                server.oauth_credentials = Some(store);
                server.oauth_identity = Some(identity);
            }
        }
        Ok(resolved)
    }

    #[must_use]
    pub fn user_dir() -> Option<PathBuf> {
        AxiomPaths::discover()
            .ok()
            .map(|paths| paths.frontend_config_dir(FrontendKind::Cli))
    }

    #[must_use]
    pub fn user_path() -> Option<PathBuf> {
        Self::user_dir().map(|directory| directory.join("config.toml"))
    }

    /// Persist one restrictive project policy rule through an explicit user
    /// action. Project configuration can only add `ask`/`deny` rules, never an
    /// authority-granting rule.
    pub fn add_project_rule(workspace: &Path, rule: PolicyRule) -> Result<PathBuf> {
        rule.validate()?;
        let root = workspace.canonicalize()?;
        let directory = root.join(".axiomcli");
        std::fs::create_dir_all(&directory)?;
        let directory = directory.canonicalize()?;
        if !directory.starts_with(&root) {
            return Err(AxiomError::OutsideWorkspace(directory));
        }
        let path = directory.join("config.toml");
        if path.exists() {
            let metadata = std::fs::symlink_metadata(&path)?;
            if metadata.file_type().is_symlink() || !metadata.is_file() {
                return Err(AxiomError::Config(
                    "project config must be a regular non-symlink file".into(),
                ));
            }
        }
        let mut document = if path.exists() {
            toml::from_str::<toml::Value>(&std::fs::read_to_string(&path)?)
                .map_err(|error| AxiomError::Config(format!("{}: {error}", path.display())))?
        } else {
            toml::Value::Table(toml::map::Map::new())
        };
        let table = document.as_table_mut().ok_or_else(|| {
            AxiomError::Config("project configuration root must be a TOML table".into())
        })?;
        let encoded = toml::Value::try_from(rule)
            .map_err(|error| AxiomError::Config(format!("cannot encode policy rule: {error}")))?;
        match table.get_mut("policy_rules") {
            Some(toml::Value::Array(rules)) => rules.push(encoded),
            Some(_) => {
                return Err(AxiomError::Config(
                    "project policy_rules must be an array of tables".into(),
                ));
            }
            None => {
                table.insert("policy_rules".into(), toml::Value::Array(vec![encoded]));
            }
        }
        let temporary = directory.join(format!(".config.{}.tmp", uuid::Uuid::new_v4()));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let mut file = options.open(&temporary)?;
        let encoded = toml::to_string_pretty(&document).map_err(|error| {
            AxiomError::Config(format!("cannot encode project config: {error}"))
        })?;
        file.write_all(encoded.as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&temporary, &path)?;
        Ok(path)
    }
}

fn valid_endpoint(url: &reqwest::Url) -> bool {
    matches!(url.scheme(), "http" | "https")
        && url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none()
}

fn has_development_profile_component(path: &Path) -> bool {
    path.components().any(|component| {
        matches!(
            component.as_os_str().to_str(),
            Some(".axiom-staging" | ".axiom-local")
        )
    })
}

fn is_system_profile_with(paths: &AxiomPaths, lookup_env: impl Fn(&str) -> Option<String>) -> bool {
    lookup_env("AXIOM_DESKTOP_STAGING_PROFILE").as_deref() != Some("1")
        && lookup_env("AXIOM_DESKTOP_LOCAL_PROFILE").as_deref() != Some("1")
        && !has_development_profile_component(paths.config_root())
        && !has_development_profile_component(paths.data_root())
}

fn apply_environment(config: &mut Config) -> Result<()> {
    apply_environment_with(config, |name| std::env::var(name).ok())
}

fn apply_environment_with(
    config: &mut Config,
    lookup_env: impl Fn(&str) -> Option<String>,
) -> Result<()> {
    if let Some(value) = lookup_env("AXIOM_BASE_URL") {
        config.base_url = value;
    }
    if let Some(value) = lookup_env("AXIOM_MODEL") {
        config.model = value;
    }
    if let Some(value) = lookup_env("AXIOM_WEB_SEARCH_PROVIDER") {
        config.web_search_provider = value;
    }
    if let Some(value) = lookup_env("AXIOM_PERMISSION_PROFILE") {
        config.permission_profile = PermissionProfile::from_str(&value)?;
    }
    Ok(())
}

fn read_layer(path: &std::path::Path) -> Result<ConfigLayer> {
    let metadata = std::fs::symlink_metadata(path)?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(AxiomError::Config(format!(
            "{} must be a regular non-symlink file",
            path.display()
        )));
    }
    let content = std::fs::read_to_string(path)?;
    warn_about_unknown_config_fields(path, &content)?;
    toml::from_str(&content)
        .map_err(|error| AxiomError::Config(format!("{}: {error}", path.display())))
}

fn warn_about_unknown_config_fields(path: &Path, content: &str) -> Result<()> {
    const TOP_LEVEL_FIELDS: &[&str] = &[
        "model",
        "base_url",
        "permission_profile",
        "web_search_provider",
        "max_agent_steps",
        "max_context_bytes",
        "max_context_tokens",
        "max_tool_output_bytes",
        "max_turn_secs",
        "request_timeout_secs",
        "strict_image_routing",
        "animation",
        "policy_rules",
        "mcp_servers",
    ];
    const MCP_FIELDS: &[&str] = &[
        "display_name",
        "remote",
        "bearer_token_env",
        "name",
        "command",
        "args",
        "env_vars",
        "http_headers",
        "env_http_headers",
        "enabled_tools",
        "disabled_tools",
        "read_only_tools",
        "tool_timeout_secs",
        "startup_timeout_secs",
        "required",
        "cwd",
    ];

    let document: toml::Value = toml::from_str(content)
        .map_err(|error| AxiomError::Config(format!("{}: {error}", path.display())))?;
    let Some(table) = document.as_table() else {
        return Err(AxiomError::Config(format!(
            "{}: configuration root must be a TOML table",
            path.display()
        )));
    };
    for field in table.keys() {
        if !TOP_LEVEL_FIELDS.contains(&field.as_str()) {
            tracing::warn!(path = %path.display(), field, "unknown config field was ignored");
        }
    }
    if let Some(toml::Value::Array(servers)) = table.get("mcp_servers") {
        for (index, server) in servers.iter().enumerate() {
            if let Some(server) = server.as_table() {
                for field in server.keys() {
                    if !MCP_FIELDS.contains(&field.as_str()) {
                        tracing::warn!(
                            path = %path.display(),
                            index,
                            field,
                            "unknown MCP config field was ignored"
                        );
                    }
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_config_lives_in_the_shared_axiom_cli_directory() {
        let directory = Config::user_dir().expect("platform config directory");
        let path = Config::user_path().expect("user config path");

        assert!(directory.ends_with(Path::new("axiom/cli")));
        assert_eq!(path, directory.join("config.toml"));
    }

    #[test]
    fn image_routing_opt_out_comes_only_from_trusted_settings() {
        let mut config = Config::default();
        let layer: ConfigLayer = toml::from_str("strict_image_routing=true").unwrap();
        layer.apply_desktop_shared(&mut config);
        assert!(config.strict_image_routing);
        let project: ConfigLayer = toml::from_str("strict_image_routing=false").unwrap();
        assert!(project.apply_project(&mut config).is_err());
        assert!(config.strict_image_routing);
    }

    #[test]
    fn desktop_configuration_is_layered_but_web_policy_is_immutable() {
        let root = tempfile::tempdir().expect("temp dir");
        let paths = AxiomPaths::from_roots(root.path().join("config"), root.path().join("data"));
        paths.prepare().expect("prepare paths");
        std::fs::write(
            paths.frontend_config_path(FrontendKind::DesktopChat),
            "model = \"desktop-model\"\npermission_profile = \"web\"\n",
        )
        .expect("desktop config");

        for (profile, expected) in [
            ("confirm", PermissionProfile::Confirm),
            ("full_access", PermissionProfile::FullAccess),
        ] {
            std::fs::write(
                paths.shared_config_path(),
                format!(
                    "model = \"shared-model\"\npermission_profile = \"{profile}\"\nrequest_timeout_secs = 321\n[[mcp_servers]]\nname = \"shared-tools\"\ncommand = \"shared-command\"\n"
                ),
            )
            .expect("shared config");

            let desktop =
                Config::load_for(FrontendKind::DesktopChat, &paths).expect("desktop config");
            assert_eq!(desktop.model, "desktop-model");
            assert_eq!(desktop.request_timeout_secs, 321);
            assert_eq!(desktop.permission_profile, PermissionProfile::Web);
            assert!(desktop.mcp_servers.is_empty());

            let cli = Config::load_for(FrontendKind::Cli, &paths).expect("CLI config");
            assert_eq!(cli.model, "shared-model");
            assert_eq!(cli.request_timeout_secs, 321);
            assert_eq!(cli.permission_profile, expected);
            assert_eq!(cli.mcp_servers.len(), 1);
            assert_eq!(cli.mcp_servers[0].name, "shared-tools");
        }

        std::fs::write(
            paths.frontend_config_path(FrontendKind::DesktopChat),
            "permission_profile = \"confirm\"\n",
        )
        .expect("invalid desktop config");
        assert!(Config::load_for(FrontendKind::DesktopChat, &paths).is_err());

        std::fs::write(
            paths.frontend_config_path(FrontendKind::DesktopChat),
            "permission_profile = \"web\"\n",
        )
        .expect("restored desktop config");
        std::fs::write(paths.shared_config_path(), "unknown_shared_field = true\n")
            .expect("additive shared config");
        let desktop = Config::load_for(FrontendKind::DesktopChat, &paths)
            .expect("unknown additive keys do not block desktop");
        assert_eq!(desktop.permission_profile, PermissionProfile::Web);
    }

    #[test]
    fn invalid_urls_fail_validation() {
        let config = Config {
            base_url: "not a url".into(),
            ..Config::default()
        };
        assert!(config.validate().is_err());
        for url in ["ftp://example.com", "https://user:secret@example.com"] {
            let config = Config {
                base_url: url.into(),
                ..Config::default()
            };
            assert!(config.validate().is_err());
        }
    }

    #[test]
    fn unsupported_search_providers_fail_instead_of_changing_the_destination() {
        assert!(Config::default().validate().is_ok());
        for provider in ["retired-provider", "", "AXIOM"] {
            let mut config = Config::default();
            let layer: ConfigLayer = toml::from_str(&format!("web_search_provider = {provider:?}"))
                .expect("provider config");
            layer.apply_trusted(&mut config);
            let error = config.validate().expect_err("unsupported provider");
            assert!(
                error
                    .to_string()
                    .contains("web_search_provider must be axiom")
            );
        }
    }

    #[test]
    fn release_resource_limits_are_bounded() {
        for config in [
            Config {
                request_timeout_secs: 0,
                ..Config::default()
            },
            Config {
                request_timeout_secs: 3601,
                ..Config::default()
            },
            Config {
                max_tool_output_bytes: 64 * 1024 * 1024 + 1,
                ..Config::default()
            },
        ] {
            assert!(config.validate().is_err());
        }
    }

    #[test]
    fn profile_parser_is_strict() {
        assert_eq!(
            PermissionProfile::from_str("full_access").expect("profile"),
            PermissionProfile::FullAccess
        );
        assert!(PermissionProfile::from_str("workspace").is_err());
        assert!(PermissionProfile::from_str("autonomous").is_err());
        assert!(PermissionProfile::from_str("plan").is_err());
        assert!(PermissionProfile::from_str("YOLO").is_err());
    }

    #[test]
    fn partial_layers_preserve_unspecified_values() {
        let mut config = Config::default();
        let layer: ConfigLayer = toml::from_str("model = 'cherry'").expect("layer");
        layer.apply_trusted(&mut config);
        assert_eq!(config.model, "cherry");
        assert_eq!(config.permission_profile, PermissionProfile::Confirm);
        assert_eq!(config.web_search_provider, "axiom");
    }

    #[test]
    fn additive_config_and_mcp_fields_are_ignored_without_losing_known_values() {
        let root = tempfile::tempdir().expect("config root");
        let path = root.path().join("config.toml");
        std::fs::write(
            &path,
            "model='cherry'\nfuture_ui_setting=true\n[[mcp_servers]]\nname='future'\ncommand='helper'\nfuture_transport='v2'\n",
        )
        .expect("config fixture");
        let layer = read_layer(&path).expect("additive config");
        let mut config = Config::default();
        layer.apply_trusted(&mut config);
        assert_eq!(config.model, "cherry");
        assert_eq!(config.mcp_servers[0].name, "future");
    }

    #[test]
    fn agent_step_and_wall_time_limits_default_off_and_can_be_enabled() {
        let mut config = Config::default();
        assert_eq!(config.max_agent_steps, None);
        assert_eq!(config.max_turn_secs, None);

        let trusted: ConfigLayer =
            toml::from_str("max_agent_steps = 64\nmax_turn_secs = 3600\n").expect("layer");
        trusted.apply_trusted(&mut config);
        assert_eq!(config.max_agent_steps, Some(64));
        assert_eq!(config.max_turn_secs, Some(3600));
        config.validate().expect("enabled optional limits");
    }

    #[test]
    fn project_limits_can_only_add_or_narrow_optional_limits() {
        let mut unlimited = Config::default();
        let project: ConfigLayer =
            toml::from_str("max_agent_steps = 40\nmax_turn_secs = 1200\n").expect("layer");
        project
            .apply_project(&mut unlimited)
            .expect("project adds restriction");
        assert_eq!(unlimited.max_agent_steps, Some(40));
        assert_eq!(unlimited.max_turn_secs, Some(1200));

        let mut limited = Config {
            max_agent_steps: Some(20),
            max_turn_secs: Some(600),
            ..Config::default()
        };
        let project: ConfigLayer =
            toml::from_str("max_agent_steps = 40\nmax_turn_secs = 1200\n").expect("layer");
        project
            .apply_project(&mut limited)
            .expect("project preserves tighter trusted limits");
        assert_eq!(limited.max_agent_steps, Some(20));
        assert_eq!(limited.max_turn_secs, Some(600));
    }

    #[test]
    fn project_layer_cannot_broaden_authority_or_launch_mcp() {
        let mut config = Config::default();
        let broad: ConfigLayer =
            toml::from_str("permission_profile = 'full_access'").expect("layer");
        assert!(broad.apply_project(&mut config).is_err());

        let mcp: ConfigLayer =
            toml::from_str("[[mcp_servers]]\nname='bad'\ncommand='arbitrary'\n").expect("layer");
        assert!(mcp.apply_project(&mut config).is_err());

        let narrow: ConfigLayer = toml::from_str("permission_profile = 'observe'").expect("layer");
        narrow.apply_project(&mut config).expect("narrowing");
        assert_eq!(config.permission_profile, PermissionProfile::Observe);
    }

    #[test]
    fn project_policy_only_adds_restrictions_and_cannot_replace_global_rules() {
        let mut config = Config::default();
        let trusted: ConfigLayer = toml::from_str(
            "[[policy_rules]]\naction='deny'\neffect='network'\nreason='trusted deny'\n",
        )
        .expect("trusted rule");
        trusted.apply_trusted(&mut config);
        let project: ConfigLayer = toml::from_str(
            "[[policy_rules]]\naction='ask'\neffect='file_write'\nresource_prefix='src'\n",
        )
        .expect("project rule");
        project.apply_project(&mut config).expect("narrowing rule");
        assert_eq!(config.policy_rules.len(), 1);
        assert_eq!(config.project_policy_rules.len(), 1);
        assert!(
            toml::from_str::<ConfigLayer>("[[policy_rules]]\naction='allow'\neffect='process'\n")
                .is_err()
        );
    }

    #[test]
    fn explicit_project_rule_flow_appends_only_restrictive_rules() {
        let root = tempfile::tempdir().expect("workspace");
        let path = Config::add_project_rule(
            root.path(),
            PolicyRule {
                action: crate::policy::RuleAction::Ask,
                effect: Some(crate::policy::EffectClass::Network),
                resource_prefix: Some("https://example.com/".into()),
                reason: Some("fixture review".into()),
            },
        )
        .expect("first rule");
        Config::add_project_rule(
            root.path(),
            PolicyRule {
                action: crate::policy::RuleAction::Deny,
                effect: Some(crate::policy::EffectClass::CredentialAccess),
                resource_prefix: None,
                reason: Some("never read credentials".into()),
            },
        )
        .expect("second rule");
        let layer: ConfigLayer = read_layer(&path).expect("project layer");
        let rules = layer.policy_rules.expect("rules");
        assert_eq!(rules.len(), 2);
        assert_eq!(rules[0].action, crate::policy::RuleAction::Ask);
        assert_eq!(rules[1].action, crate::policy::RuleAction::Deny);
    }

    #[test]
    fn workspace_configuration_is_loaded_from_the_selected_workspace() {
        let selected = tempfile::tempdir().expect("selected workspace");
        let launch = tempfile::tempdir().expect("launch workspace");
        std::fs::create_dir_all(selected.path().join(".axiomcli")).expect("config directory");
        std::fs::write(
            selected.path().join(".axiomcli/config.toml"),
            "permission_profile='observe'\n[[policy_rules]]\naction='ask'\neffect='network'\n",
        )
        .expect("project config");

        let trusted = Config::default();
        let selected_config = trusted
            .for_workspace(selected.path())
            .expect("selected config");
        let launch_config = trusted.for_workspace(launch.path()).expect("launch config");

        assert_eq!(
            selected_config.permission_profile,
            PermissionProfile::Observe
        );
        assert_eq!(selected_config.project_policy_rules.len(), 1);
        assert_eq!(launch_config.permission_profile, PermissionProfile::Confirm);
        assert!(launch_config.project_policy_rules.is_empty());
    }

    #[test]
    fn remote_cli_mcp_configs_validate_auth_and_resolve_bearer_env_without_leaking() {
        let layer: ConfigLayer = toml::from_str(
            r#"
[[mcp_servers]]
name = "remote-docs"
bearer_token_env = "DOCS_MCP_TOKEN"
read_only_tools = ["search"]
[mcp_servers.remote]
url = "https://mcp.example.com/mcp"
auth = "bearer"
"#,
        )
        .expect("remote bearer layer");
        let mut config = Config::default();
        layer.apply_trusted(&mut config);
        config.validate().expect("valid remote bearer config");

        let secret = "fixture-secret-token-value-123";
        let resolved = Config::resolve_mcp_credentials_with(&config.mcp_servers, |name| {
            (name == "DOCS_MCP_TOKEN").then(|| secret.to_owned())
        })
        .expect("resolve env bearer token");
        assert_eq!(
            resolved[0]
                .env
                .get(crate::desktop_mcp::remote::BEARER_KEY)
                .map(String::as_str),
            Some(secret)
        );
        let debug = format!("{:?}", resolved[0]);
        assert!(!debug.contains(secret));
        assert!(debug.contains("DOCS_MCP_TOKEN"));

        assert!(
            Config::resolve_mcp_credentials_with(&config.mcp_servers, |_| None).is_err(),
            "missing env var must fail"
        );
        for bad_secret in ["", "   ", "bad\nline"] {
            let err = Config::resolve_mcp_credentials_with(&config.mcp_servers, |_| {
                Some(bad_secret.into())
            })
            .unwrap_err();
            assert!(!err.to_string().contains("bad\nline"));
        }

        // CLI OAuth remote MCP servers are now supported (tokens live in OS Keychain).
        let mut oauth_cfg = Config::default();
        let oauth_layer: ConfigLayer = toml::from_str(
            "[[mcp_servers]]\nname='oauth_docs'\nenv_http_headers = { 'X-Tenant' = 'TENANT_KEY' }\nhttp_headers = { 'X-Client' = 'astrea' }\nstartup_timeout_secs = 20\nrequired = true\n[mcp_servers.remote]\nurl='https://mcp.example.com/mcp'\nauth='oauth'\nlegacy_sse = true\n",
        )
        .expect("oauth toml parses");
        oauth_layer.apply_trusted(&mut oauth_cfg);
        oauth_cfg
            .validate()
            .expect("CLI OAuth remote MCP config with custom headers validates");

        for invalid_toml in [
            "[[mcp_servers]]\nname='bad'\ncommand='cmd'\n[mcp_servers.remote]\nurl='https://mcp.example.com/mcp'\nauth='none'\n",
            "[[mcp_servers]]\nname='bad'\n[mcp_servers.remote]\nurl='https://mcp.example.com/mcp'\nauth='bearer'\n",
            "[[mcp_servers]]\nname='bad'\nbearer_token_env='1INVALID'\n[mcp_servers.remote]\nurl='https://mcp.example.com/mcp'\nauth='bearer'\n",
            "[[mcp_servers]]\nname='bad'\nbearer_token_env='DOCS_TOKEN'\n[mcp_servers.remote]\nurl='https://mcp.example.com/mcp'\nauth='none'\n",
            "[[mcp_servers]]\nname='bad'\nbearer_token_env='DOCS_TOKEN'\n[mcp_servers.remote]\nurl='https://mcp.example.com/mcp'\nauth='oauth'\n",
            "[[mcp_servers]]\nname='bad'\nhttp_headers = { 'Authorization' = 'Bearer nope' }\n[mcp_servers.remote]\nurl='https://mcp.example.com/mcp'\nauth='none'\n",
            "[[mcp_servers]]\nname='bad'\nstartup_timeout_secs = 0\ncommand='echo'\n",
            "[[mcp_servers]]\nname='bad'\nenv_vars = ['1BAD_NAME']\ncommand='echo'\n",
            "[[mcp_servers]]\nname='a-b'\ncommand='echo'\n[[mcp_servers]]\nname='a_b'\ncommand='echo'\n",
        ] {
            let mut bad = Config::default();
            let layer: ConfigLayer = toml::from_str(invalid_toml).expect("toml parses");
            layer.apply_trusted(&mut bad);
            assert!(
                bad.validate().is_err(),
                "{invalid_toml} must fail validation"
            );
        }
    }

    #[test]
    fn system_profile_canonicalizes_legacy_api_origin_while_preserving_overrides() {
        let dir = tempfile::tempdir().unwrap();
        let system_paths = AxiomPaths::from_roots(
            dir.path().join("config/axiom"),
            dir.path().join("data/axiom"),
        );
        std::fs::create_dir_all(system_paths.config_root()).unwrap();

        // Default config uses Astrea production origin and frozen web_search_provider.
        let default_cfg = Config::default();
        assert_eq!(default_cfg.base_url, "https://api.ai.astrea.systems");
        assert_eq!(default_cfg.web_search_provider, "axiom");
        assert!(default_cfg.legacy_origin_notice.is_none());

        // Legacy shared/config.toml in system profile canonicalizes (with and without trailing slash)
        // for both CLI and DesktopChat, and sets a clear notice.
        for origin in ["https://api.axiom.stream", "https://api.axiom.stream/"] {
            std::fs::write(
                system_paths.shared_config_path(),
                format!("base_url = \"{origin}\"\n"),
            )
            .unwrap();
            for frontend in [FrontendKind::Cli, FrontendKind::DesktopChat] {
                let loaded = Config::load_for_with_env(frontend, &system_paths, |_| None).unwrap();
                assert_eq!(loaded.base_url, "https://api.ai.astrea.systems");
                assert!(loaded.legacy_origin_notice.is_some());
            }
        }

        let sidecar =
            Config::load_for_with_env(FrontendKind::DesktopChat, &system_paths, |key| match key {
                "AXIOM_DESKTOP_PRODUCTION" => Some("1".into()),
                "AXIOM_AUTH_URL" => Some("https://auth.ai.astrea.systems".into()),
                _ => None,
            })
            .unwrap();
        assert_eq!(sidecar.base_url, default_cfg.base_url);
        assert!(
            sidecar
                .legacy_origin_notice
                .as_deref()
                .unwrap()
                .contains("api.axiom.stream")
        );

        // Explicit AXIOM_BASE_URL env override wins without canonicalization or notice.
        std::fs::write(
            system_paths.shared_config_path(),
            "base_url = \"https://api.axiom.stream\"\n",
        )
        .unwrap();
        let env_override = Config::load_for_with_env(FrontendKind::Cli, &system_paths, |name| {
            (name == "AXIOM_BASE_URL").then(|| "https://api.axiom.stream".to_owned())
        })
        .unwrap();
        assert_eq!(env_override.base_url, "https://api.axiom.stream");
        assert!(env_override.legacy_origin_notice.is_none());

        // Staging/Local profile env flags leave config.toml untouched.
        for env_flag in [
            "AXIOM_DESKTOP_STAGING_PROFILE",
            "AXIOM_DESKTOP_LOCAL_PROFILE",
        ] {
            let dev_cfg = Config::load_for_with_env(FrontendKind::Cli, &system_paths, |name| {
                (name == env_flag).then(|| "1".to_owned())
            })
            .unwrap();
            assert_eq!(dev_cfg.base_url, "https://api.axiom.stream");
            assert!(dev_cfg.legacy_origin_notice.is_none());
        }

        // .axiom-staging and .axiom-local roots leave config.toml untouched.
        for dev_dir in [".axiom-staging", ".axiom-local"] {
            let dev_paths = AxiomPaths::from_roots(
                dir.path().join(dev_dir).join("config/axiom"),
                dir.path().join(dev_dir).join("data/axiom"),
            );
            std::fs::create_dir_all(dev_paths.config_root()).unwrap();
            std::fs::write(
                dev_paths.shared_config_path(),
                "base_url = \"https://api.axiom.stream\"\n",
            )
            .unwrap();
            let loaded =
                Config::load_for_with_env(FrontendKind::Cli, &dev_paths, |_| None).unwrap();
            assert_eq!(loaded.base_url, "https://api.axiom.stream");
            assert!(loaded.legacy_origin_notice.is_none());
        }

        // Custom URLs in system profile are never overwritten.
        std::fs::write(
            system_paths.shared_config_path(),
            "base_url = \"https://custom.example\"\n",
        )
        .unwrap();
        let custom = Config::load_for_with_env(FrontendKind::Cli, &system_paths, |_| None).unwrap();
        assert_eq!(custom.base_url, "https://custom.example");
        assert!(custom.legacy_origin_notice.is_none());
    }
}
