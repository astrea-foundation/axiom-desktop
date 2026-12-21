#![recursion_limit = "256"]

use std::{
    fs::File,
    io::Read as _,
    path::{Path, PathBuf},
    str::FromStr as _,
    sync::Arc,
};

use anyhow::Context as _;
use axiomcli::{
    AxiomError,
    account_store::SessionStoreRouter,
    agent::{
        APP_EVENT_QUEUE_CAPACITY, AgentEngine, AgentLimits, ApprovalTurnRunner, BlockingTurnRunner,
        EchoTurnRunner, MAX_CUSTOM_SYSTEM_PROMPT_BYTES, PlanReviewTurnRunner, QuestionTurnRunner,
        TurnContext, TurnRunner, WorkspaceEditTurnRunner,
    },
    app::{AppCommand, AppEvent, Origin, Runtime, SessionId},
    auth::{AuthManager, ValidationStatus},
    config::Config,
    paths::{AxiomPaths, FrontendKind},
    planning::PlanArtifact,
    policy::{EffectClass, PolicyRule, RuleAction},
    provider::{InferenceProvider, SecureAxiomProvider},
    session::{ExportOptions, SessionStore},
    tools::registry_with_search,
    web::HostedSearchClient,
};
use clap::{Parser, Subcommand};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

#[cfg(windows)]
static PROCESS_JOB: std::sync::OnceLock<Result<win32job::Job, String>> = std::sync::OnceLock::new();

/// Keep this process and every inheriting child in a kill-on-close Job Object.
///
/// Windows closes the retained handle even after an abrupt process exit, which
/// prevents tool and MCP descendants from surviving their owning `AstreaAI` CLI.
#[cfg(windows)]
fn install_descendant_cleanup() {
    let job = PROCESS_JOB.get_or_init(|| {
        let mut limits = win32job::ExtendedLimitInfo::new();
        limits.limit_kill_on_job_close();

        let job = win32job::Job::create_with_limit_info(&limits)
            .map_err(|error| format!("could not create a Windows Job Object: {error:?}"))?;
        job.assign_current_process().map_err(|error| {
            format!("could not assign AstreaAI CLI to its Windows Job Object: {error:?}")
        })?;
        Ok(job)
    });

    if let Err(error) = job {
        eprintln!(
            "astrea: warning: descendant cleanup is unavailable; child processes may outlive AstreaAI CLI: {error}"
        );
    }
}

#[cfg(not(windows))]
fn install_descendant_cleanup() {}

#[derive(Debug, Parser)]
#[command(name = "astrea", version, about = "AstreaAI coding-agent TUI")]
struct Cli {
    /// Load agent instructions from a UTF-8 file for this process.
    #[arg(long, global = true, value_name = "PATH")]
    system_prompt_file: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Manage account credits, subscriptions, card payments and automatic top-up.
    Billing(axiomcli::billing::command::Arguments),
    #[command(about = "Download, verify, install and restart an installed AstreaAI release.")]
    Update(axiomcli::updates::Arguments),
    #[command(
        about = "Permanently delete all local AstreaAI data and saved credentials. Stop AstreaAI first."
    )]
    FactoryReset(axiomcli::factory_reset::Arguments),
    /// Back up or recover an encrypted local store without starting account or inference services.
    LocalData(axiomcli::storage_backup::Arguments),
    /// Run the account-bound secure loopback proxy under Desktop supervision.
    DesktopProxy {
        #[arg(long)]
        account_id: String,
        #[command(flatten)]
        arguments: axiom_proxy::Arguments,
    },
    /// Run the terminal interface in the current terminal viewport.
    Tui {
        #[arg(long)]
        cwd: Option<PathBuf>,
        /// Resume a durable session by ID. Its original workspace identity is enforced.
        #[arg(long)]
        resume: Option<String>,
    },
    /// Run one prompt without a terminal interface.
    Exec {
        prompt: String,
        #[arg(long)]
        cwd: Option<PathBuf>,
    },
    /// Serve Agent Client Protocol over stdin/stdout.
    Acp {
        /// Select the policy, storage, prompt, and workspace contract for the ACP client.
        #[arg(long, value_enum, default_value_t = FrontendKind::Cli)]
        frontend: FrontendKind,
        /// Refuse macOS Keychain dialogs in a disposable background probe.
        #[arg(long)]
        no_keychain_ui: bool,
    },
    /// Check configuration and local dependencies.
    Doctor,
    #[command(about = "List models exposed by the configured secure AstreaAI service.")]
    Models,
    /// Delete one account/frontend state database. Stop Desktop and CLI first.
    ResetLocalState {
        #[arg(long)]
        account: String,
        #[arg(long, value_enum)]
        frontend: FrontendKind,
        /// Confirm permanent deletion of this frontend's local threads and collections.
        #[arg(long)]
        confirm: bool,
    },
    /// Inspect and manage durable local threads.
    Sessions {
        #[command(subcommand)]
        action: SessionAction,
    },
    /// Inspect and review persisted workspace plans.
    Plans {
        #[arg(long)]
        cwd: Option<PathBuf>,
        #[command(subcommand)]
        action: PlanAction,
    },
    /// Add restrictive, reviewable policy rules to a project's configuration.
    Permissions {
        #[command(subcommand)]
        action: PermissionAction,
    },
    /// Manage user-level CLI MCP server connections and OAuth credentials.
    Mcp {
        #[command(subcommand)]
        action: McpAction,
    },
}

#[derive(Debug, Subcommand)]
enum McpAction {
    /// List configured CLI MCP servers.
    List,
    /// Add or update a local stdio MCP server in user config.toml.
    AddLocal {
        name: String,
        #[arg(long)]
        command: String,
        #[arg(long = "arg")]
        args: Vec<String>,
        #[arg(long = "env-var")]
        env_vars: Vec<String>,
        #[arg(long)]
        cwd: Option<PathBuf>,
        #[arg(long = "read-only-tool")]
        read_only_tools: Vec<String>,
        #[arg(long = "enable-tool")]
        enabled_tools: Vec<String>,
        #[arg(long = "disable-tool")]
        disabled_tools: Vec<String>,
        #[arg(long, default_value_t = 15)]
        startup_timeout_secs: u64,
        #[arg(long, default_value_t = 300)]
        tool_timeout_secs: u64,
        #[arg(long)]
        required: bool,
    },
    /// Add or update a remote Streamable HTTP (or legacy SSE) MCP server in user config.toml.
    AddRemote {
        name: String,
        #[arg(long)]
        url: String,
        #[arg(long, default_value = "none")]
        auth: String,
        #[arg(long)]
        bearer_token_env: Option<String>,
        #[arg(long = "header", value_name = "NAME=VALUE")]
        headers: Vec<String>,
        #[arg(long = "env-header", value_name = "NAME=ENV_VAR")]
        env_headers: Vec<String>,
        #[arg(long)]
        client_id: Option<String>,
        #[arg(long)]
        client_metadata_url: Option<String>,
        #[arg(long)]
        legacy_sse: bool,
        #[arg(long = "read-only-tool")]
        read_only_tools: Vec<String>,
        #[arg(long = "enable-tool")]
        enabled_tools: Vec<String>,
        #[arg(long = "disable-tool")]
        disabled_tools: Vec<String>,
        #[arg(long, default_value_t = 15)]
        startup_timeout_secs: u64,
        #[arg(long, default_value_t = 300)]
        tool_timeout_secs: u64,
        #[arg(long)]
        required: bool,
    },
    /// Remove a configured CLI MCP server and clear any saved CLI OAuth grant.
    Remove { name: String },
    /// Connect to a configured CLI MCP server and list its discovered tools and prompts.
    Test { name: String },
    /// Run browser OAuth 2.1 sign-in for a remote CLI MCP server.
    Login { name: String },
    /// Clear the saved CLI OAuth grant for a remote MCP server.
    Logout { name: String },
    /// Explicitly fetch and print an MCP prompt template from a configured server.
    Prompt {
        name: String,
        prompt: String,
        #[arg(long = "arg", value_name = "KEY=VALUE")]
        arguments: Vec<String>,
    },
}

#[derive(Debug, Subcommand)]
enum PermissionAction {
    /// Persist an `ask` or `deny` rule; project rules can never grant authority.
    AddProjectRule {
        #[arg(long)]
        cwd: Option<PathBuf>,
        #[arg(long, value_enum)]
        action: RuleAction,
        #[arg(long, value_enum)]
        effect: Option<EffectClass>,
        #[arg(long)]
        resource_prefix: Option<String>,
        #[arg(long)]
        reason: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum PlanAction {
    List,
    Show {
        id: String,
    },
    Comment {
        id: String,
        start_line: usize,
        end_line: usize,
        text: String,
    },
    RequestRevision {
        id: String,
        start_line: usize,
        end_line: usize,
        text: String,
    },
    Revise {
        id: String,
        expected_revision: u64,
        markdown: String,
    },
    Propose {
        id: String,
    },
    Approve {
        id: String,
    },
    Abandon {
        id: String,
    },
}

#[derive(Debug, Subcommand)]
enum SessionAction {
    List {
        #[arg(long)]
        all: bool,
    },
    Show {
        id: String,
    },
    Export {
        id: String,
        #[arg(long)]
        omit_prompts: bool,
        #[arg(long)]
        omit_tool_output: bool,
        #[arg(long, default_value_t = 10_000)]
        max_items: usize,
    },
    Rename {
        id: String,
        title: String,
    },
    Archive {
        id: String,
    },
    Unarchive {
        id: String,
    },
}

/// The existing synthetic runner may use plaintext `SQLite` fixtures for direct
/// SQL assertions, but it must never open the real desktop or CLI data roots.
#[cfg(debug_assertions)]
fn validate_synthetic_storage_roots(paths: &AxiomPaths) -> anyhow::Result<()> {
    let temporary = std::env::temp_dir().canonicalize()?;
    for (variable, actual) in [
        ("XDG_CONFIG_HOME", paths.config_root()),
        ("XDG_DATA_HOME", paths.data_root()),
    ] {
        let explicit = std::env::var_os(variable)
            .map(PathBuf::from)
            .with_context(|| format!("synthetic storage requires an isolated {variable}"))?
            .canonicalize()?;
        anyhow::ensure!(
            explicit != temporary
                && explicit.starts_with(&temporary)
                && actual.canonicalize()?.starts_with(&explicit),
            "synthetic storage is restricted to explicit temporary data and config roots"
        );
    }
    Ok(())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    // Set this before constructing authentication: protocol discovery can be
    // a short-lived background process. An OS dialog must never outlive that
    // owner or repeatedly ask the user to approve an already-exited helper.
    // This only suppresses UI; denied credentials still fail closed. Normal
    // Desktop, CLI and explicit browser sign-in retain interactive Keychain.
    #[cfg(target_os = "macos")]
    let _keychain_ui = if matches!(
        &cli.command,
        Some(Command::Acp {
            no_keychain_ui: true,
            ..
        })
    ) {
        Some(
            security_framework::os::macos::keychain::SecKeychain::disable_user_interaction()
                .context("could not disable Keychain dialogs for the background probe")?,
        )
    } else {
        None
    };
    if let Some(Command::Update(arguments)) = cli.command {
        // Update helpers must survive shutdown of the process being replaced.
        let paths = AxiomPaths::discover().context("failed to resolve AstreaAI platform paths")?;
        let _reset_lease = axiomcli::factory_reset::runtime_lease(&paths)?;
        return axiomcli::updates::command(arguments).await;
    }
    if let Some(Command::FactoryReset(arguments)) = cli.command {
        // Recovery must work without loading configuration, account or databases.
        return axiomcli::factory_reset::command(&arguments);
    }
    if let Some(Command::LocalData(arguments)) = &cli.command {
        return axiomcli::storage_backup::command(arguments);
    }
    if let Some(Command::ResetLocalState {
        account,
        frontend,
        confirm,
    }) = &cli.command
    {
        return axiomcli::storage_backup::reset_local_state(account, *frontend, *confirm);
    }
    install_descendant_cleanup();
    let _installation_lease = axiomcli::updates::lease()?;
    let paths = AxiomPaths::discover().context("failed to resolve AstreaAI platform paths")?;
    let _reset_lease = axiomcli::factory_reset::runtime_lease(&paths)?;
    // The proxy owns no chat store, tools, agent configuration or system prompt.
    if let Some(Command::DesktopProxy {
        account_id,
        arguments,
    }) = cli.command
    {
        return axiomcli::proxy::run(arguments, account_id).await;
    }
    let frontend = match &cli.command {
        Some(Command::Acp { frontend, .. }) => *frontend,
        _ => FrontendKind::Cli,
    };
    anyhow::ensure!(
        frontend != FrontendKind::DesktopChat || cli.system_prompt_file.is_none(),
        "--system-prompt-file cannot replace the AstreaAI Desktop product prompt"
    );
    let system_prompt = cli
        .system_prompt_file
        .as_deref()
        .map(load_system_prompt_file)
        .transpose()?;
    paths
        .prepare()
        .context("failed to prepare AstreaAI platform paths")?;
    #[cfg(debug_assertions)]
    if std::env::var_os("AXIOMCLI_TEST_RUNNER").is_some() {
        validate_synthetic_storage_roots(&paths)?;
    }
    let config =
        Config::load_for(frontend, &paths).context("failed to load AstreaAI CLI configuration")?;
    if let Some(Command::Mcp { action }) = cli.command {
        return manage_mcp(action, &config, &paths).await;
    }
    let tui_mode = matches!(cli.command, None | Some(Command::Tui { .. }));
    let origin_notice = route_origin_notice(
        tui_mode,
        config.legacy_origin_notice.as_deref(),
        std::io::stderr(),
    )?;
    let auth = {
        #[cfg(debug_assertions)]
        {
            if std::env::var_os("AXIOMCLI_TEST_RUNNER").is_some()
                && std::env::var_os("AXIOM_API_KEY").is_none()
            {
                AuthManager::new_ephemeral_test(&config.base_url, config.request_timeout(), &paths)
            } else {
                AuthManager::new_with_paths_async(
                    &config.base_url,
                    config.request_timeout(),
                    &paths,
                )
                .await
            }
        }
        #[cfg(not(debug_assertions))]
        {
            AuthManager::new_with_paths_async(&config.base_url, config.request_timeout(), &paths)
                .await
        }
    }
    .context("failed to initialize AstreaAI authentication")?
    .with_client_kind(match frontend {
        FrontendKind::DesktopChat => axiom_secure_client::NativeClientKind::Desktop,
        FrontendKind::Cli => axiom_secure_client::NativeClientKind::Cli,
    });
    let account_store_router = SessionStoreRouter::new(paths.clone(), frontend);
    if cfg!(debug_assertions) && std::env::var_os("AXIOMCLI_TEST_RUNNER").is_some() {
        #[cfg(debug_assertions)]
        {
            validate_synthetic_storage_roots(&paths)?;
            account_store_router
                .activate_fixture("local-test-account")
                .context("failed to initialize isolated test account storage")?;
        }
    } else if !matches!(&cli.command, Some(Command::Acp { .. }))
        && let ValidationStatus::Valid(account) = auth.validate().await
    {
        // ACP handlers activate the store lazily on demand so `initialize`
        // responds immediately (CLI lazy activation; Desktop via account_status).
        account_store_router
            .activate(&account.account.id)
            .context("failed to open account-scoped local state")?;
    }
    let account_store = account_store_router.store();
    init_tracing(tui_mode);

    match cli.command.unwrap_or(Command::Tui {
        cwd: None,
        resume: None,
    }) {
        Command::Billing(arguments) => axiomcli::billing::command::run(arguments, &auth)
            .await
            .map_err(Into::into),
        Command::Update(_) => unreachable!("update is handled before agent initialization"),
        Command::FactoryReset(_) => {
            unreachable!("factory reset is handled before agent initialization")
        }
        Command::LocalData(_) => {
            unreachable!("local data maintenance is handled before initialization")
        }
        Command::DesktopProxy { .. } => {
            unreachable!("desktop proxy is handled before agent initialization")
        }
        Command::Doctor => {
            doctor(&config, &auth, &paths).await;
            Ok(())
        }
        Command::Models => {
            let provider = build_provider(&config, &auth)?;
            for model in provider.models(CancellationToken::new()).await? {
                println!("{}", model.id);
            }
            Ok(())
        }
        Command::ResetLocalState { .. } => {
            unreachable!("local reset handled before authentication")
        }
        Command::Sessions { action } => manage_sessions(action, &account_store),
        Command::Plans { cwd, action } => manage_plans(&resolve_cwd(cwd)?, action),
        Command::Permissions { action } => manage_permissions(action),
        Command::Mcp { .. } => unreachable!("mcp subcommands are handled before authentication"),
        Command::Tui { cwd, resume } => {
            let store = account_store.clone();
            let resume = resume
                .map(|id| SessionId::from_str(&id).context("invalid session ID"))
                .transpose()?;
            anyhow::ensure!(
                resume.is_none() || store.is_active(),
                "authentication required; sign in before resuming local threads"
            );
            let (cwd, saved_profile) = if let Some(id) = &resume {
                let summary = store.summary(id)?;
                let saved = summary.cwd.canonicalize().with_context(|| {
                    format!("saved workspace is unavailable: {}", summary.cwd.display())
                })?;
                if let Some(requested) = cwd {
                    let requested = resolve_cwd(Some(requested))?;
                    anyhow::ensure!(
                        requested == saved,
                        "--cwd does not match the resumed session workspace"
                    );
                }
                let profile = axiomcli::app::PermissionProfile::from_str(&summary.profile)?;
                (saved, Some(profile))
            } else {
                (resolve_cwd(cwd)?, None)
            };
            let workspace_config = config
                .for_workspace(&cwd)
                .context("failed to load workspace configuration")?;
            let profile = saved_profile.unwrap_or(workspace_config.permission_profile);
            axiomcli::tui::run(
                build_runner(
                    &workspace_config,
                    &auth,
                    system_prompt.as_deref(),
                    FrontendKind::Cli,
                )
                .await?,
                cwd,
                workspace_config.model.clone(),
                profile,
                axiomcli::tui::TuiLaunch {
                    origin_notice,
                    options: axiomcli::tui::TuiOptions::from_environment(
                        workspace_config.animation,
                    ),
                    store: Some(store),
                    resume,
                    auth,
                },
            )
            .await
            .map_err(anyhow::Error::from)
        }
        Command::Exec { prompt, cwd } => {
            let cwd = resolve_cwd(cwd)?;
            let workspace_config = config
                .for_workspace(&cwd)
                .context("failed to load workspace configuration")?;
            let profile = workspace_config.permission_profile;
            run_headless(
                build_runner(
                    &workspace_config,
                    &auth,
                    system_prompt.as_deref(),
                    FrontendKind::Cli,
                )
                .await?,
                cwd,
                profile,
                workspace_config.model.clone(),
                prompt,
                account_store.clone(),
            )
            .await
        }
        Command::Acp { frontend, .. } => axiomcli::acp::serve_stdio(
            build_runner(&config, &auth, system_prompt.as_deref(), frontend).await?,
            config.clone(),
            Some(account_store),
            auth,
            frontend,
        )
        .await
        .map_err(anyhow::Error::from),
    }
}

fn manage_plans(cwd: &std::path::Path, action: PlanAction) -> anyhow::Result<()> {
    match action {
        PlanAction::List => {
            for plan in PlanArtifact::list(cwd)? {
                println!("{}\tr{}\t{:?}", plan.id, plan.revision, plan.state);
            }
        }
        PlanAction::Show { id } => {
            println!(
                "{}",
                serde_json::to_string_pretty(&PlanArtifact::load(cwd, &id)?)?
            );
        }
        PlanAction::Comment {
            id,
            start_line,
            end_line,
            text,
        } => {
            let mut plan = PlanArtifact::load(cwd, &id)?;
            plan.comment(start_line, end_line, text)?;
            plan.save(cwd)?;
        }
        PlanAction::RequestRevision {
            id,
            start_line,
            end_line,
            text,
        } => {
            let mut plan = PlanArtifact::load(cwd, &id)?;
            plan.request_revision(start_line, end_line, text)?;
            plan.save(cwd)?;
        }
        PlanAction::Revise {
            id,
            expected_revision,
            markdown,
        } => {
            let mut plan = PlanArtifact::load(cwd, &id)?;
            plan.revise(expected_revision, markdown)?;
            plan.save(cwd)?;
        }
        PlanAction::Propose { id } => {
            let mut plan = PlanArtifact::load(cwd, &id)?;
            plan.propose()?;
            plan.save(cwd)?;
        }
        PlanAction::Approve { id } => {
            let mut plan = PlanArtifact::load(cwd, &id)?;
            plan.approve()?;
            plan.save(cwd)?;
        }
        PlanAction::Abandon { id } => {
            let mut plan = PlanArtifact::load(cwd, &id)?;
            plan.abandon()?;
            plan.save(cwd)?;
        }
    }
    Ok(())
}

// ACP reserves stdout for framed protocol messages. The alternate screen
// owns the entire terminal, so its status travels with the launch request.
fn route_origin_notice(
    tui: bool,
    notice: Option<&str>,
    mut stderr: impl std::io::Write,
) -> std::io::Result<Option<String>> {
    if tui {
        return Ok(notice.map(str::to_owned));
    }
    if let Some(text) = notice {
        writeln!(stderr, "{text}")?;
    }
    Ok(None)
}

#[test]
fn origin_notice_has_one_destination() {
    let mut stderr = Vec::new();
    let notice = Some("Using canonical API");
    assert_eq!(
        route_origin_notice(true, notice, &mut stderr)
            .unwrap()
            .as_deref(),
        notice
    );
    assert!(stderr.is_empty());
    assert!(
        route_origin_notice(false, notice, &mut stderr)
            .unwrap()
            .is_none()
    );
    assert!(
        route_origin_notice(false, None, &mut stderr)
            .unwrap()
            .is_none()
    );
    assert_eq!(stderr, b"Using canonical API\n");
}

fn init_tracing(tui_mode: bool) {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn"));
    let builder = tracing_subscriber::fmt().with_env_filter(filter);
    if tui_mode {
        // Direct stderr writes corrupt Ratatui's alternate-screen renderer.
        // Actionable failures are delivered through typed UI messages; traces
        // remain available in ACP and non-interactive CLI modes.
        builder.with_writer(std::io::sink).init();
    } else {
        builder.with_writer(std::io::stderr).init();
    }
}

async fn doctor(config: &Config, auth: &AuthManager, paths: &AxiomPaths) {
    println!("AstreaAI CLI diagnostics");
    println!("model: {}", config.model);
    println!("base URL: {}", config.base_url);
    println!("security: local attestation and E2EE required per inference request");
    println!("permission profile: {}", config.permission_profile);
    println!("web search provider: {}", config.web_search_provider);
    let auth_status = match auth.validate().await {
        ValidationStatus::Missing => "not signed in".to_owned(),
        ValidationStatus::Valid(account) => format!(
            "valid ({}, stored in {})",
            account
                .account
                .display_name
                .as_deref()
                .unwrap_or(&account.account.id),
            account.source.label()
        ),
        ValidationStatus::Expired => "expired or revoked".to_owned(),
        ValidationStatus::Unavailable(message) => format!("not checked ({message})"),
    };
    println!("AstreaAI authorization: {auth_status}");
    println!(
        "web search: authenticated AstreaAI API (Decodo); no paid search issued by diagnostics"
    );
    if let Some(path) = Config::user_path() {
        println!("user config: {}", path.display());
    }
    println!("shared config: {}", paths.shared_config_path().display());
    println!("AstreaAI data root: {}", paths.data_root().display());
    println!(
        "CLI data: {}",
        paths
            .data_root()
            .join("accounts/<account-id>/cli")
            .display()
    );
    println!(
        "desktop data: {}",
        paths
            .data_root()
            .join("accounts/<account-id>/desktop")
            .display()
    );
    println!(
        "local state database: {}",
        auth.active_account_id().map_or_else(
            || "unavailable while signed out".to_owned(),
            |account_id| paths
                .account_state_database(&account_id, FrontendKind::Cli)
                .map_or_else(
                    |_| "invalid account path".to_owned(),
                    |path| path.display().to_string()
                ),
        )
    );
    match auth.active_account_id().map_or_else(
        || Err(AxiomError::InvalidTransition("signed out".into())),
        |account_id| paths.account_desktop_chat_cwd(&account_id),
    ) {
        Ok(path) => println!("desktop chat workspace: {}", path.display()),
        Err(error) => println!("desktop chat workspace: unavailable ({error})"),
    }
    if config.mcp_servers.is_empty() {
        println!("MCP servers: none configured");
    } else {
        println!("MCP servers: {} configured", config.mcp_servers.len());
        for server in &config.mcp_servers {
            if let Some(remote) = &server.remote {
                let host = url::Url::parse(&remote.url).ok().map_or_else(
                    || "invalid URL".to_owned(),
                    |url| {
                        let host = url.host_str().unwrap_or("unknown");
                        match url.port() {
                            Some(port) => format!("{host}:{port}"),
                            None => host.to_owned(),
                        }
                    },
                );
                let auth_label = match remote.auth {
                    axiom_acp_extension::McpAuthentication::None => "none",
                    axiom_acp_extension::McpAuthentication::Bearer => "bearer",
                    axiom_acp_extension::McpAuthentication::Oauth => "oauth",
                };
                let token_status =
                    server
                        .bearer_token_env
                        .as_deref()
                        .map_or_else(String::new, |var| {
                            let valid = std::env::var(var).ok().is_some_and(|value| {
                                !value.trim().is_empty()
                                    && value.len() <= 16_384
                                    && !value.chars().any(char::is_control)
                            });
                            if valid {
                                format!(", token env {var}: set")
                            } else {
                                format!(", token env {var}: missing or invalid")
                            }
                        });
                println!(
                    "  - {} (remote: {host}, auth: {auth_label}{token_status})",
                    server.name
                );
            } else {
                println!("  - {} (local process: {})", server.name, server.command);
            }
        }
    }
}

fn manage_permissions(action: PermissionAction) -> anyhow::Result<()> {
    match action {
        PermissionAction::AddProjectRule {
            cwd,
            action,
            effect,
            resource_prefix,
            reason,
        } => {
            anyhow::ensure!(
                resource_prefix.is_none() || effect.is_some(),
                "--resource-prefix requires --effect"
            );
            let root = resolve_cwd(cwd)?;
            let path = Config::add_project_rule(
                &root,
                PolicyRule {
                    action,
                    effect,
                    resource_prefix,
                    reason,
                },
            )?;
            println!(
                "Added a restrictive project rule to {}. It can require approval or deny an operation; it cannot grant authority.",
                path.display()
            );
        }
    }
    Ok(())
}

fn manage_sessions(action: SessionAction, store: &SessionStore) -> anyhow::Result<()> {
    anyhow::ensure!(
        store.is_active(),
        "authentication required; sign in before inspecting local threads"
    );
    match action {
        SessionAction::List { all } => {
            for session in store.list(all)? {
                println!(
                    "{}\t{}\t{}\t{}",
                    session.id,
                    session.title.as_deref().unwrap_or("(untitled)"),
                    session.profile,
                    session.cwd.display()
                );
            }
        }
        SessionAction::Show { id } => {
            let id = SessionId::from_str(&id).context("invalid session ID")?;
            println!("{}", store.export(&id)?);
            let recovery = store.recovery_status(&id)?;
            if recovery.interrupted_turns > 0 {
                eprintln!(
                    "warning: {} turn(s) were interrupted and will not be replayed",
                    recovery.interrupted_turns
                );
            }
        }
        SessionAction::Export {
            id,
            omit_prompts,
            omit_tool_output,
            max_items,
        } => {
            let id = SessionId::from_str(&id).context("invalid session ID")?;
            println!(
                "{}",
                store.export_with_options(
                    &id,
                    ExportOptions {
                        include_prompts: !omit_prompts,
                        include_tool_output: !omit_tool_output,
                        max_items,
                    },
                )?
            );
        }
        SessionAction::Rename { id, title } => {
            store.rename(
                &SessionId::from_str(&id).context("invalid session ID")?,
                &title,
            )?;
        }
        SessionAction::Archive { id } => {
            store.archive(
                &SessionId::from_str(&id).context("invalid session ID")?,
                true,
            )?;
        }
        SessionAction::Unarchive { id } => {
            store.archive(
                &SessionId::from_str(&id).context("invalid session ID")?,
                false,
            )?;
        }
    }
    Ok(())
}

async fn build_runner(
    config: &Config,
    auth: &AuthManager,
    system_prompt: Option<&str>,
    frontend: FrontendKind,
) -> anyhow::Result<Arc<dyn TurnRunner>> {
    if cfg!(debug_assertions) {
        match std::env::var("AXIOMCLI_TEST_RUNNER").as_deref() {
            Ok("echo") => return Ok(Arc::new(EchoTurnRunner)),
            Ok("blocking") => return Ok(Arc::new(BlockingTurnRunner)),
            Ok("questions") => return Ok(Arc::new(QuestionTurnRunner)),
            Ok("approval") => return Ok(Arc::new(ApprovalTurnRunner)),
            Ok("workspace_edit") => return Ok(Arc::new(WorkspaceEditTurnRunner)),
            Ok("plan_review") => return Ok(Arc::new(PlanReviewTurnRunner)),
            _ => {}
        }
    }
    let provider = build_provider(config, auth)?;
    let mut tools = registry_with_search(
        config.max_tool_output_bytes,
        Arc::new(HostedSearchClient::new(auth.clone())?),
    )?;
    tools.register(Arc::new(axiomcli::pricing_tool::GetPricingTool {
        provider: Arc::clone(&provider),
    }))?;
    if provider.has_image_service() || provider.direct_capabilities().video_generation {
        tools.register(Arc::new(axiomcli::image_tool::ImageGenerationTool {
            provider: Arc::clone(&provider),
        }))?;
        tools.register(Arc::new(axiomcli::video_tool::VideoGenerationTool {
            provider: Arc::clone(&provider),
        }))?;
        tools.register(Arc::new(axiomcli::video_tool::ViewVideoFramesTool))?;
        tools.register(Arc::new(axiomcli::image_tool::ViewImageTool))?;
    }
    let mcp_pool = Arc::new(axiomcli::mcp::McpConnectionPool::new());
    if frontend == FrontendKind::Cli {
        let resolved_mcp = Config::resolve_mcp_credentials(&config.mcp_servers)?;
        let (mcp_tools, warnings) = axiomcli::mcp::connect_cli_servers(
            &mcp_pool,
            &resolved_mcp,
            config.max_tool_output_bytes,
            &CancellationToken::new(),
        )
        .await?;
        for warning in warnings {
            eprintln!("astrea: warning: {warning}");
        }
        for tool in mcp_tools {
            tools.register(tool)?;
        }
    }
    let policy_rules = config.policy_rules.clone();
    let mut engine = AgentEngine::with_limits(
        provider,
        Arc::new(tools),
        config.model.clone(),
        AgentLimits {
            max_steps: config.max_agent_steps,
            max_context_bytes: config.max_context_bytes,
            max_context_tokens: config.max_context_tokens,
            max_tool_output_bytes: config.max_tool_output_bytes,
            max_wall_time: config.max_turn_secs.map(std::time::Duration::from_secs),
        },
    )
    .with_mcp_pool(mcp_pool);
    if frontend == FrontendKind::DesktopChat {
        engine =
            engine.with_system_prompt(axiomcli::agent::DESKTOP_CHAT_SYSTEM_PROMPT.to_owned())?;
    } else if let Some(system_prompt) = system_prompt {
        engine = engine.with_system_prompt(system_prompt.to_owned())?;
    }
    Ok(Arc::new(engine.with_policy_rules(policy_rules)))
}

fn load_system_prompt_file(path: &Path) -> anyhow::Result<String> {
    let file = File::open(path)
        .with_context(|| format!("failed to open system prompt file `{}`", path.display()))?;
    let mut bytes = Vec::new();
    file.take(MAX_CUSTOM_SYSTEM_PROMPT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .with_context(|| format!("failed to read system prompt file `{}`", path.display()))?;
    anyhow::ensure!(
        bytes.len() <= MAX_CUSTOM_SYSTEM_PROMPT_BYTES,
        "system prompt file `{}` exceeds the 256 KiB limit",
        path.display()
    );
    let prompt = String::from_utf8(bytes)
        .with_context(|| format!("system prompt file `{}` is not valid UTF-8", path.display()))?;
    let prompt = prompt
        .strip_prefix('\u{feff}')
        .unwrap_or(&prompt)
        .to_owned();
    anyhow::ensure!(
        !prompt.trim().is_empty(),
        "system prompt file `{}` is empty",
        path.display()
    );
    anyhow::ensure!(
        !prompt.contains('\0'),
        "system prompt file `{}` contains a NUL byte",
        path.display()
    );
    Ok(prompt)
}

fn build_provider(
    config: &Config,
    auth: &AuthManager,
) -> anyhow::Result<Arc<dyn InferenceProvider>> {
    Ok(Arc::new(
        SecureAxiomProvider::with_auth(&config.base_url, auth.clone(), config.request_timeout())?
            .with_image_routing(config.strict_image_routing),
    ))
}

fn resolve_cwd(cwd: Option<PathBuf>) -> anyhow::Result<PathBuf> {
    cwd.unwrap_or(std::env::current_dir()?)
        .canonicalize()
        .context("working directory is unavailable")
}

async fn run_headless(
    runner: Arc<dyn TurnRunner>,
    cwd: PathBuf,
    profile: axiomcli::app::PermissionProfile,
    configured_model: String,
    prompt: String,
    store: SessionStore,
) -> anyhow::Result<()> {
    let runtime = Runtime::new(APP_EVENT_QUEUE_CAPACITY);
    let session_id = runtime.session_id();
    let turn_id = runtime.turn_id();
    let durable_store = store.is_active().then_some(store.clone());
    let preferred_model = durable_store
        .as_ref()
        .map(SessionStore::last_used_model)
        .transpose()?
        .flatten();
    let preferred_thinking = durable_store
        .as_ref()
        .map(SessionStore::last_used_thinking)
        .transpose()?
        .flatten()
        .unwrap_or(axiomcli::app::ThinkingLevel::Medium);
    let model_details = runner
        .available_model_details(CancellationToken::new())
        .await?;
    let settings = axiomcli::agent::reconcile_new_session_settings(
        model_details,
        preferred_model.as_deref(),
        &configured_model,
        preferred_thinking,
    )?;
    let model = settings.model.clone();
    let thinking = settings.thinking;
    let created = runtime
        .dispatch(AppCommand::CreateSession {
            session_id: session_id.clone(),
            cwd: cwd.clone(),
            origin: Origin::Headless,
            profile,
        })
        .await?;
    if let Some(store) = &durable_store {
        store.append_all(&created)?;
    }
    runner.restore_session(&session_id, &created).await?;
    runner.set_model_settings(&session_id, &settings).await?;
    let selected_settings = runtime
        .dispatch(AppCommand::ChangeModelSettings {
            session_id: session_id.clone(),
            model: model.clone(),
            thinking,
            reset_security: false,
        })
        .await?;
    if let Some(store) = &durable_store {
        store.append_all(&selected_settings)?;
    }
    let submitted = runtime
        .dispatch(AppCommand::SubmitPrompt {
            attachments: Vec::new(),
            session_id: session_id.clone(),
            turn_id: turn_id.clone(),
            text: prompt.clone(),
        })
        .await?;
    if let Some(store) = &durable_store {
        store.append_all(&submitted)?;
        store.set_last_used_model(&model)?;
        store.set_last_used_thinking(thinking)?;
    }

    if let Some(store) = &durable_store {
        let title = axiomcli::session_title::session_title(&prompt);
        if let Err(error) = store.set_title_if_absent(&session_id, &title) {
            tracing::warn!(%session_id, %error, "could not persist session title");
        }
    }

    let (events_tx, mut events_rx) = mpsc::channel(APP_EVENT_QUEUE_CAPACITY);
    let context = TurnContext {
        exclude_previous_attachments: false,
        mcp: None,
        attachments: Vec::new(),
        session_id: session_id.clone(),
        turn_id: turn_id.clone(),
        cwd,
        permission_profile: profile,
        web_enabled: true,
        image_tools_available: true,
        free_tier: false,
        steering: None,
        approval: None,
        questions: None,
    };
    let cancellation = CancellationToken::new();
    let run = runner.run(context, prompt, events_tx, cancellation.clone());
    tokio::pin!(run);
    let mut events_open = true;
    let result = loop {
        tokio::select! {
            result = &mut run => {
                if result.is_err() {
                    cancellation.cancel();
                }
                break result;
            }
            event = events_rx.recv(), if events_open => {
                let Some(event) = event else {
                    events_open = false;
                    continue;
                };
                record_headless_event(
                    &runtime,
                    durable_store.as_ref(),
                    &session_id,
                    event,
                )
                .await?;
            }
            _ = tokio::signal::ctrl_c() => {
                cancellation.cancel();
            },
        }
    };
    while let Ok(event) = events_rx.try_recv() {
        record_headless_event(&runtime, durable_store.as_ref(), &session_id, event).await?;
    }

    let terminal = match &result {
        Ok(()) => AppCommand::FinishTurn {
            session_id: session_id.clone(),
            turn_id,
        },
        Err(AxiomError::Cancelled) => AppCommand::CancelTurn {
            session_id: session_id.clone(),
            turn_id,
        },
        Err(error) => AppCommand::FailTurn {
            session_id: session_id.clone(),
            turn_id,
            message: error.to_string(),
        },
    };
    let terminal = runtime.dispatch(terminal).await?;
    if let Some(store) = &durable_store {
        store.append_all(&terminal)?;
    }
    result.map_err(anyhow::Error::from)
}

async fn record_headless_event(
    runtime: &Runtime,
    store: Option<&SessionStore>,
    session_id: &SessionId,
    event: AppEvent,
) -> anyhow::Result<()> {
    print_headless_event(event.clone());
    let envelope = runtime.emit(session_id.clone(), event).await?;
    if let Some(store) = store {
        store.append(&envelope)?;
    }
    Ok(())
}

fn print_headless_event(event: AppEvent) {
    match event {
        AppEvent::TextDelta { text, .. } => {
            use std::io::Write as _;
            print!("{text}");
            let _ = std::io::stdout().flush();
        }
        AppEvent::ReasoningDelta { text, .. } => eprint!("{text}"),
        AppEvent::ToolStarted { name, .. } => eprintln!("\n[tool] {name}"),
        AppEvent::ToolOutput { content, .. } => eprintln!("{content}"),
        AppEvent::ErrorRaised { message, .. } => eprintln!("error: {message}"),
        AppEvent::ProviderStatusChanged { detail, .. }
            if detail.starts_with("Connection interrupted. Retrying")
                || detail == "Continuing…" =>
        {
            eprintln!("\n{detail}");
        }
        _ => {}
    }
}

fn parse_key_value_pairs(
    pairs: &[String],
    flag: &str,
) -> anyhow::Result<std::collections::BTreeMap<String, String>> {
    let mut map = std::collections::BTreeMap::new();
    for pair in pairs {
        let Some((key, value)) = pair.split_once('=') else {
            anyhow::bail!("invalid {flag} `{pair}`: expected KEY=VALUE");
        };
        let key = key.trim();
        anyhow::ensure!(!key.is_empty(), "empty key in {flag} `{pair}`");
        map.insert(key.to_owned(), value.to_owned());
    }
    Ok(map)
}

fn save_cli_mcp_servers(
    paths: &AxiomPaths,
    servers: &[axiomcli::config::McpServerConfig],
) -> anyhow::Result<PathBuf> {
    let config_path = paths.frontend_config_path(FrontendKind::Cli);
    if let Some(parent) = config_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if config_path.exists() {
        let meta = std::fs::symlink_metadata(&config_path)?;
        anyhow::ensure!(
            !meta.file_type().is_symlink() && meta.is_file(),
            "CLI config.toml must be a regular non-symlink file"
        );
    }
    let mut document: toml::Value = if config_path.exists() {
        toml::from_str(&std::fs::read_to_string(&config_path)?)
            .with_context(|| format!("failed to parse {}", config_path.display()))?
    } else {
        toml::Value::Table(toml::map::Map::new())
    };
    let table = document
        .as_table_mut()
        .context("CLI config.toml root must be a TOML table")?;
    if servers.is_empty() {
        table.remove("mcp_servers");
    } else {
        let value =
            toml::Value::try_from(servers).context("failed to serialize mcp_servers to TOML")?;
        table.insert("mcp_servers".into(), value);
    }
    let serialized = toml::to_string_pretty(&document)?;
    let mut tmp =
        tempfile::NamedTempFile::new_in(config_path.parent().unwrap_or_else(|| Path::new(".")))?;
    std::io::Write::write_all(&mut tmp, serialized.as_bytes())?;
    tmp.as_file().sync_all()?;
    tmp.persist(&config_path).map_err(|err| {
        anyhow::anyhow!("failed to persist {}: {}", config_path.display(), err.error)
    })?;
    Ok(config_path)
}

async fn manage_mcp(action: McpAction, config: &Config, paths: &AxiomPaths) -> anyhow::Result<()> {
    match action {
        McpAction::List => {
            if config.mcp_servers.is_empty() {
                println!("No CLI MCP servers configured.");
                return Ok(());
            }
            for server in &config.mcp_servers {
                let kind = if let Some(remote) = &server.remote {
                    let auth = match remote.auth {
                        axiom_acp_extension::McpAuthentication::None => "none",
                        axiom_acp_extension::McpAuthentication::Bearer => "bearer",
                        axiom_acp_extension::McpAuthentication::Oauth => "oauth",
                    };
                    format!(
                        "remote ({}, auth={auth}{})",
                        remote.url,
                        if remote.legacy_sse {
                            ", legacy_sse"
                        } else {
                            ""
                        }
                    )
                } else {
                    format!("local ({})", server.command)
                };
                println!(
                    "- {}: {kind}, required={}, startup={}s, timeout={}s",
                    server.name,
                    server.required,
                    server.startup_timeout_secs,
                    server.tool_timeout_secs
                );
            }
            Ok(())
        }
        McpAction::AddLocal {
            name,
            command,
            args,
            env_vars,
            cwd,
            read_only_tools,
            enabled_tools,
            disabled_tools,
            startup_timeout_secs,
            tool_timeout_secs,
            required,
        } => {
            let entry = axiomcli::config::McpServerConfig {
                name: name.clone(),
                display_name: None,
                command,
                args,
                env_vars,
                env: std::collections::BTreeMap::new(),
                remote: None,
                http_headers: std::collections::BTreeMap::new(),
                env_http_headers: std::collections::BTreeMap::new(),
                secret_headers: std::collections::BTreeMap::new(),
                oauth_credentials: None,
                oauth_identity: None,
                bearer_token_env: None,
                enabled_tools,
                disabled_tools,
                read_only_tools,
                tool_timeout_secs,
                startup_timeout_secs,
                required,
                cwd,
            };
            let mut next = config.clone();
            next.mcp_servers.retain(|s| s.name != name);
            next.mcp_servers.push(entry);
            next.validate()?;
            let path = save_cli_mcp_servers(paths, &next.mcp_servers)?;
            println!("Saved local MCP server `{name}` to {}", path.display());
            Ok(())
        }
        McpAction::AddRemote {
            name,
            url,
            auth,
            bearer_token_env,
            headers,
            env_headers,
            client_id,
            client_metadata_url,
            legacy_sse,
            read_only_tools,
            enabled_tools,
            disabled_tools,
            startup_timeout_secs,
            tool_timeout_secs,
            required,
        } => {
            let auth = match auth.to_ascii_lowercase().as_str() {
                "none" => axiom_acp_extension::McpAuthentication::None,
                "bearer" => axiom_acp_extension::McpAuthentication::Bearer,
                "oauth" => axiom_acp_extension::McpAuthentication::Oauth,
                other => {
                    anyhow::bail!("unsupported auth `{other}` (expected none, bearer, or oauth)")
                }
            };
            let http_headers = parse_key_value_pairs(&headers, "--header")?;
            let env_http_headers = parse_key_value_pairs(&env_headers, "--env-header")?;
            let entry = axiomcli::config::McpServerConfig {
                name: name.clone(),
                display_name: None,
                command: String::new(),
                args: Vec::new(),
                env_vars: Vec::new(),
                env: std::collections::BTreeMap::new(),
                remote: Some(axiom_acp_extension::McpRemoteConnection {
                    url,
                    auth,
                    client_id,
                    client_metadata_url,
                    http_headers,
                    legacy_sse,
                }),
                http_headers: std::collections::BTreeMap::new(),
                env_http_headers,
                secret_headers: std::collections::BTreeMap::new(),
                oauth_credentials: None,
                oauth_identity: None,
                bearer_token_env,
                enabled_tools,
                disabled_tools,
                read_only_tools,
                tool_timeout_secs,
                startup_timeout_secs,
                required,
                cwd: None,
            };
            let mut next = config.clone();
            next.mcp_servers.retain(|s| s.name != name);
            next.mcp_servers.push(entry);
            next.validate()?;
            let path = save_cli_mcp_servers(paths, &next.mcp_servers)?;
            println!("Saved remote MCP server `{name}` to {}", path.display());
            Ok(())
        }
        McpAction::Remove { name } => {
            let existing = config.mcp_servers.iter().find(|s| s.name == name).cloned();
            let Some(removed) = existing else {
                anyhow::bail!("unknown MCP server `{name}`");
            };
            if let Some(remote) = &removed.remote
                && remote.auth == axiom_acp_extension::McpAuthentication::Oauth
                && let Err(error) = axiomcli::desktop_mcp::cli_logout(&removed.name, remote).await
            {
                eprintln!("astrea: warning: could not clear saved sign-in for `{name}`: {error}");
            }
            let mut servers = config.mcp_servers.clone();
            servers.retain(|s| s.name != name);
            let path = save_cli_mcp_servers(paths, &servers)?;
            println!("Removed MCP server `{name}` from {}", path.display());
            Ok(())
        }
        McpAction::Test { name } => {
            let server = config
                .mcp_servers
                .iter()
                .find(|s| s.name == name)
                .cloned()
                .with_context(|| format!("unknown MCP server `{name}`"))?;
            let resolved = Config::resolve_mcp_credentials(&[server])?;
            match axiomcli::mcp::inspect_cli_server(&resolved[0], &CancellationToken::new()).await {
                Ok(summary) => {
                    println!(
                        "MCP server `{name}` ready (transport={}, tools={}, prompts={}, resources={})",
                        summary.transport_used,
                        summary.tools.len(),
                        summary.prompts.len(),
                        summary.supports_resources
                    );
                    for tool in &summary.tools {
                        println!("  tool: {} ({})", tool.remote_name, tool.public_name);
                    }
                    for prompt in &summary.prompts {
                        println!("  prompt: {}", prompt.name);
                    }
                    Ok(())
                }
                Err((error, diagnostics)) => {
                    eprintln!("MCP server `{name}` test failed: {error}");
                    if let Some(diag) = diagnostics {
                        eprintln!("Redacted stderr diagnostics:\n{diag}");
                    }
                    Err(anyhow::Error::from(error))
                }
            }
        }
        McpAction::Login { name } => {
            let server = config
                .mcp_servers
                .iter()
                .find(|s| s.name == name)
                .cloned()
                .with_context(|| format!("unknown MCP server `{name}`"))?;
            let remote = server
                .remote
                .as_ref()
                .filter(|r| r.auth == axiom_acp_extension::McpAuthentication::Oauth)
                .with_context(|| {
                    format!("MCP server `{name}` is not configured with auth = \"oauth\"")
                })?;
            let cancellation = CancellationToken::new();
            let cancel_clone = cancellation.clone();
            tokio::spawn(async move {
                let _ = tokio::signal::ctrl_c().await;
                cancel_clone.cancel();
            });
            axiomcli::desktop_mcp::cli_authorize(&server.name, remote, cancellation).await?;
            println!("Authorized CLI MCP server `{name}`.");
            Ok(())
        }
        McpAction::Logout { name } => {
            let server = config
                .mcp_servers
                .iter()
                .find(|s| s.name == name)
                .cloned()
                .with_context(|| format!("unknown MCP server `{name}`"))?;
            let remote = server
                .remote
                .as_ref()
                .filter(|r| r.auth == axiom_acp_extension::McpAuthentication::Oauth)
                .with_context(|| {
                    format!("MCP server `{name}` is not configured with auth = \"oauth\"")
                })?;
            axiomcli::desktop_mcp::cli_logout(&server.name, remote).await?;
            println!("Cleared saved OAuth credentials for CLI MCP server `{name}`.");
            Ok(())
        }
        McpAction::Prompt {
            name,
            prompt,
            arguments,
        } => {
            let server = config
                .mcp_servers
                .iter()
                .find(|s| s.name == name)
                .cloned()
                .with_context(|| format!("unknown MCP server `{name}`"))?;
            let resolved = Config::resolve_mcp_credentials(&[server])?;
            let args = parse_key_value_pairs(&arguments, "--arg")?;
            let rendered = axiomcli::mcp::fetch_cli_prompt(
                &resolved[0],
                &prompt,
                args,
                &CancellationToken::new(),
            )
            .await?;
            println!("{rendered}");
            Ok(())
        }
    }
}
