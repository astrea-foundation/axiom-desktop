//! Explicit local operator connection to a measured SNP/NVIDIA worker.
use crate::{
    ApiCredential, EvidenceCheck, EvidenceClaim, Result, SecureClientError, SecurityEvidence,
    SecurityState, TrustPolicy,
    provider::{SecureProvider, VerifiedSession, sealed},
};
use async_trait::async_trait;
use axiom_inference::{
    AssistantTurn, ChatRole, FinishReason, InferenceRequest, InferenceResponse, ModelInfo,
    ProviderEvent, ReasoningEffort, ResponseFormat, SamplingParameters, ThinkingMode, Usage,
};
use axiom_pool_client::{
    attestation::VerifiedWorker,
    direct::{
        CapacityUnavailable, DirectClient, DirectConfig, ExchangeRejected, ExecutionOptions,
        QueueRecheck, QueueStatus, UploadExpired,
    },
};
use axiom_pool_protocol::{
    frames::Rejection,
    types::{Input, Limits, Message},
    vision::ReferenceFormat,
};
use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{sync::mpsc, time::Instant};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DirectOperation {
    Chat,
    Image,
    Video,
}

fn exchange_error(
    error: &anyhow::Error,
    cancelled: bool,
    operation: DirectOperation,
) -> SecureClientError {
    if cancelled {
        return SecureClientError::cancelled();
    }
    if error.is::<axiom_pool_client::InsufficientCredit>() {
        return SecureClientError::with_code(
            axiom_inference::ProviderFailureKind::InsufficientCredit,
            crate::error::SecureErrorCode::InsufficientCredit,
            crate::INSUFFICIENT_CREDIT_MESSAGE,
            false,
        );
    }
    if error.is::<axiom_pool_client::AuthenticationRejected>() {
        return SecureClientError::with_code(
            axiom_inference::ProviderFailureKind::Authentication,
            crate::error::SecureErrorCode::Authentication,
            "Your AstreaAI session is no longer valid. Sign in again.",
            false,
        );
    }
    if let Some(limit) = error.downcast_ref::<axiom_pool_client::AccountConcurrencyLimit>() {
        return SecureClientError::concurrency_limit(limit.operation);
    }
    if let Some(limit) = error.downcast_ref::<axiom_pool_client::FreeTierLimit>() {
        let code = match limit.kind {
            axiom_pool_client::FreeTierLimitKind::LifetimeImage => {
                crate::error::SecureErrorCode::FreeLifetimeImageLimit
            }
            axiom_pool_client::FreeTierLimitKind::LifetimeVideo => {
                crate::error::SecureErrorCode::FreeLifetimeVideoLimit
            }
            axiom_pool_client::FreeTierLimitKind::ConcurrentChat => {
                crate::error::SecureErrorCode::FreeConcurrentChatLimit
            }
            axiom_pool_client::FreeTierLimitKind::ConcurrentImage => {
                crate::error::SecureErrorCode::FreeConcurrentImageLimit
            }
            axiom_pool_client::FreeTierLimitKind::ConcurrentVideo => {
                crate::error::SecureErrorCode::FreeConcurrentVideoLimit
            }
            axiom_pool_client::FreeTierLimitKind::MediaTier => {
                crate::error::SecureErrorCode::FreeMediaTierRequired
            }
        };
        return SecureClientError::free_tier_limit(code);
    }
    if let Some(capacity) = error.downcast_ref::<axiom_pool_client::TrialCapacity>() {
        return SecureClientError::trial_capacity(capacity.retry_at);
    }
    if let Some(capacity) = error.downcast_ref::<CapacityUnavailable>() {
        let detail = match capacity {
            CapacityUnavailable::Preparation
            | CapacityUnavailable::QueuedImage
            | CapacityUnavailable::QueuedVideo => {
                "AstreaAI is temporarily busy. Your request was not submitted; try again shortly."
            }
            CapacityUnavailable::Exchange => {
                "AstreaAI is overloaded. Your request did not complete; it was not replayed."
            }
        };
        return SecureClientError::with_code(
            axiom_inference::ProviderFailureKind::RateLimited,
            crate::error::SecureErrorCode::RateLimited,
            detail,
            false,
        )
        .with_retry_at(Some(
            i64::try_from(now().saturating_add(2)).unwrap_or(i64::MAX),
        ));
    }
    if error.is::<UploadExpired>() {
        // The worker returned HTTP 403 after the upload elapsed past the proof
        // or grant freshness window. Never claim inference was not started and
        // never auto-replay at the transport boundary.
        return SecureClientError::with_code(
            axiom_inference::ProviderFailureKind::Transient,
            crate::error::SecureErrorCode::StreamTimeout,
            "Request upload timed out before AstreaAI could accept it. Your request did not complete; it was not replayed.",
            false,
        );
    }
    if error.is::<ExchangeRejected>() {
        // The attested worker refused /v1/exchange at the HTTP boundary (for
        // example while quarantined, draining, or unleased). Never mislabel
        // this as failed attestation and never auto-replay.
        return SecureClientError::with_code(
            axiom_inference::ProviderFailureKind::ModelUnavailable,
            crate::error::SecureErrorCode::ModelUnavailable,
            match operation {
                DirectOperation::Image | DirectOperation::Video => {
                    "AstreaAI media worker is currently unavailable. Your request did not complete; it was not replayed."
                }
                DirectOperation::Chat => {
                    "AstreaAI worker is currently unavailable. Your request did not complete; it was not replayed."
                }
            },
            false,
        );
    }
    if let Some(refusal) = error.downcast_ref::<Rejection>() {
        // Only the request-bound encrypted refusal followed by clean EOF can
        // reach this type. A terminal error for the caller carries no replay permission.
        if refusal.code == "CONTEXT_LENGTH_EXCEEDED" && operation == DirectOperation::Chat {
            return SecureClientError::with_code(
                axiom_inference::ProviderFailureKind::InvalidRequest,
                crate::error::SecureErrorCode::ContextLengthExceeded,
                "The provider rejected the request before generation because its context limit was exceeded.",
                false,
            );
        }
        return SecureClientError::with_code(
            axiom_inference::ProviderFailureKind::RateLimited,
            crate::error::SecureErrorCode::RateLimited,
            "AstreaAI is busy. Your request was not started; try again shortly.",
            false,
        )
        .with_retry_at(Some(
            i64::try_from(now().saturating_add(u64::from(refusal.retry_after_secs)))
                .unwrap_or(i64::MAX),
        ));
    }
    SecureClientError::attestation(match operation {
        DirectOperation::Image => {
            "AstreaAI image response incomplete or unauthenticated; inference was not replayed"
        }
        DirectOperation::Video => {
            "AstreaAI video response incomplete or unauthenticated; inference was not replayed"
        }
        DirectOperation::Chat => {
            "AstreaAI response incomplete or unauthenticated; inference was not replayed"
        }
    })
}

fn image_error(error: anyhow::Error, cancelled: bool) -> SecureClientError {
    if cancelled {
        return SecureClientError::cancelled();
    }
    error
        .downcast::<SecureClientError>()
        .unwrap_or_else(|error| exchange_error(&error, false, DirectOperation::Image))
}

pub const ID: &str = "axiom-direct";
pub const MODEL: &str = "direct:qwen3.8-27b";
pub const IMAGE_MODEL: &str = "direct:image-generation";
pub const VIDEO_MODEL: &str = "direct:video-generation";
const PROFILE: &str = "axiom-snp-nvidia-v1";
const IMAGE_ADMISSION_WAIT: Duration = Duration::from_secs(1800);
const VIDEO_ADMISSION_WAIT: Duration = Duration::from_secs(4200);
/// The controller paces these polls by holding each one open.
const QUEUE_RECHECK_DELAY: Duration = Duration::from_millis(100);

fn video_error(error: anyhow::Error, cancelled: bool) -> SecureClientError {
    if cancelled {
        return SecureClientError::cancelled();
    }
    error
        .downcast::<SecureClientError>()
        .unwrap_or_else(|error| exchange_error(&error, false, DirectOperation::Video))
}

#[derive(Clone, Copy)]
enum MediaKind {
    Image,
    Video,
}

impl MediaKind {
    fn queued(self) -> CapacityUnavailable {
        match self {
            Self::Image => CapacityUnavailable::QueuedImage,
            Self::Video => CapacityUnavailable::QueuedVideo,
        }
    }
}

// Queue offers, request limits and worker proofs belong to the original
// client. Never transfer them to a newly authorized origin or policy floor.
struct MediaAdmission<'a> {
    kind: MediaKind,
    shared: &'a crate::SharedDirectConfig,
    cfg: &'a DirectConfig,
    policy: &'a TrustPolicy,
}

impl MediaAdmission<'_> {
    fn check(&self) -> Result<()> {
        if self.shared.current()? != *self.cfg {
            return Err(SecureClientError::attestation(
                "direct configuration changed during media admission",
            ));
        }
        if !self.policy.is_valid_at(now()) {
            return Err(SecureClientError::attestation(
                "trust policy expired during media admission",
            ));
        }
        Ok(())
    }

    async fn run<T, W, Q, P, E>(
        &self,
        deadline: Option<Instant>,
        cancel: &CancellationToken,
        queue: impl Fn() -> Q,
        prepare: impl Fn() -> P,
        execute: impl Fn(Option<Instant>) -> E,
    ) -> anyhow::Result<T>
    where
        Q: Future<Output = anyhow::Result<QueueStatus>>,
        P: Future<Output = anyhow::Result<W>>,
        E: Future<Output = anyhow::Result<T>>,
    {
        let dispatch = |offer| {
            let prepare = &prepare;
            let execute = &execute;
            async move {
                self.check()?;
                let _worker = match offer {
                    Some(until) => tokio::time::timeout_at(until, prepare())
                        .await
                        .map_err(|_| self.kind.queued())??,
                    None => prepare().await?,
                };
                self.check()?;
                execute(offer).await
            }
        };
        let Some(until) = deadline else {
            return dispatch(None).await;
        };
        wait_for_media_capacity(self.kind, until, cancel, || async {
            self.check()?;
            if queue().await?.turn(self.kind.queued())? {
                dispatch(Some(until)).await.map(Ok)
            } else {
                // No long-queue offer. Preserve the worker's single short wait.
                Ok(dispatch(None).await)
            }
        })
        .await?
    }
}

async fn wait_for_media_capacity<T, F, Fut>(
    kind: MediaKind,
    retry_until: Instant,
    cancel: &CancellationToken,
    mut attempt: F,
) -> anyhow::Result<T>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<T>>,
{
    let mut backoff = Duration::from_secs(2);
    loop {
        anyhow::ensure!(!cancel.is_cancelled(), "cancelled");
        if Instant::now() >= retry_until {
            return Err(kind.queued().into());
        }
        let error = match attempt().await {
            Ok(value) => return Ok(value),
            Err(error) => error,
        };
        // Preparation backpressure precedes dispatch. The typed worker refusal
        // also proves the request never reached the engine. Exchange errors do not.
        let delay = match error.downcast_ref::<CapacityUnavailable>() {
            // The controller already held this poll at the head of the queue.
            // Only a new poll can accept the turn, so repeat it promptly.
            Some(_) if error.is::<QueueRecheck>() => QUEUE_RECHECK_DELAY,
            Some(CapacityUnavailable::QueuedImage | CapacityUnavailable::QueuedVideo) => {
                Duration::from_secs(5)
            }
            Some(CapacityUnavailable::Preparation) => {
                let delay = backoff;
                backoff = (backoff * 2).min(Duration::from_secs(16));
                delay
            }
            _ => match error.downcast_ref::<Rejection>() {
                Some(refusal)
                    if matches!(refusal.code.as_str(), "WORKER_BUSY" | "QUEUE_TIMEOUT") =>
                {
                    Duration::from_secs(u64::from(refusal.retry_after_secs))
                }
                _ => return Err(error),
            },
        };
        let retry_at = (Instant::now() + delay).min(retry_until);
        tokio::select! {
            () = cancel.cancelled() => anyhow::bail!("cancelled"),
            () = tokio::time::sleep_until(retry_at) => {}
        }
        if Instant::now() >= retry_until {
            return Err(error);
        }
    }
}

/// The grant bounds the decrypted envelope, including JSON escaping, signed
/// bindings and proof. Reserve a coarse MiB budget for this input rather than
/// the protocol-wide ceiling: older account APIs can admit ordinary requests
/// without supporting the largest newer image/history envelope.
fn request_input_budget(input: &Input) -> Result<u64> {
    const MIB: usize = 1024 * 1024;
    const ENVELOPE_HEADROOM: usize = 512 * 1024;
    #[derive(Default)]
    struct EscapedJsonSize(usize);
    impl std::io::Write for EscapedJsonSize {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            // Input JSON becomes a string inside the encrypted envelope. Its
            // quotes and backslashes need one additional level of escaping.
            let extra = bytes
                .iter()
                .filter(|&&byte| byte == b'"' || byte == b'\\')
                .count();
            self.0 = self.0.saturating_add(bytes.len()).saturating_add(extra);
            if self.0 > axiom_pool_protocol::MAX_REQUEST {
                return Err(std::io::Error::other("direct input exceeds its byte limit"));
            }
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    // Count without making another copy of plaintext or base64 image data.
    let mut size = EscapedJsonSize::default();
    serde_json::to_writer(&mut size, input)
        .map_err(|_| SecureClientError::capability("AstreaAI input exceeds its byte limit"))?;
    let required = size
        .0
        .checked_add(ENVELOPE_HEADROOM)
        .filter(|&bytes| bytes <= axiom_pool_protocol::MAX_REQUEST)
        .ok_or_else(|| SecureClientError::capability("AstreaAI input exceeds its byte limit"))?;
    let budget = (required.div_ceil(MIB) * MIB).min(axiom_pool_protocol::MAX_REQUEST);
    u64::try_from(budget)
        .map_err(|_| SecureClientError::capability("AstreaAI input exceeds its byte limit"))
}

pub(crate) fn relay_supports_installed_direct_config(relay: &url::Url) -> bool {
    matches!(
        relay.as_str().trim_end_matches('/'),
        "https://api.ai.astrea.systems" | "https://api.axiom.stream"
    )
}

pub(crate) fn installed_config(relay: &url::Url) -> Result<Option<DirectConfig>> {
    if let Some(path) = std::env::var_os("AXIOM_DIRECT_CLIENT_CONFIG_FILE") {
        return load_config(std::path::Path::new(&path), false, relay).map(Some);
    }
    if !relay_supports_installed_direct_config(relay) {
        return Ok(None);
    }
    let executable = std::env::current_exe()
        .map_err(|_| SecureClientError::configuration("native executable location unavailable"))?;
    if let Some(path) = bundled_config(&executable)? {
        return load_bundled_config(&path, relay).map(Some);
    }
    #[cfg(all(target_os = "macos", debug_assertions))]
    if std::env::var("AXIOMCLI_USE_INSTALLED_IMAGE_RUNTIME").as_deref() == Ok("1") {
        let mut found_any = false;
        for app_path in ["/Applications/Astrea.app", "/Applications/Axiom.app"] {
            match macos_dev_image_config(std::path::Path::new(app_path), relay) {
                Ok(Some(config)) => return Ok(Some(config)),
                Ok(None) => {}
                Err(error) => {
                    found_any = true;
                    tracing::warn!(app = app_path, %error, "Could not use the installed AstreaAI image runtime");
                }
            }
        }
        if !found_any {
            tracing::warn!(
                "No AstreaAI image runtime found in /Applications/Astrea.app or /Applications/Axiom.app"
            );
        }
    }
    Ok(None)
}

#[cfg(all(target_os = "macos", debug_assertions))]
fn macos_dev_image_config(app: &std::path::Path, relay: &url::Url) -> Result<Option<DirectConfig>> {
    // The Developer ID signature seals the public publisher pins and verifier.
    // Recheck the installed app at startup so upgrades supply their current pins.
    const REQUIREMENT: &str = concat!(
        "=anchor apple generic and identifier \"stream.axiom.desktop\"",
        " and certificate leaf[subject.OU] = \"TUYZ893FMJ\"",
        " and certificate leaf[field.1.2.840.113635.100.6.1.13] exists"
    );
    let Some(path) = bundled_config_in(&app.join("Contents/Resources"))? else {
        return Ok(None);
    };
    let signed = std::process::Command::new("/usr/bin/codesign")
        .args(["--verify", "--strict", "-R", REQUIREMENT])
        .arg(app)
        .env_clear()
        .output()
        .is_ok_and(|output| output.status.success());
    if !signed {
        return Err(SecureClientError::configuration(
            "the installed AstreaAI Desktop signature did not verify",
        ));
    }
    let config = load_macos_dev_bundled_config(&path, relay)?;
    Ok(config.image_generation.then_some(config))
}

#[cfg(all(target_os = "macos", debug_assertions))]
fn load_macos_dev_bundled_config(path: &std::path::Path, relay: &url::Url) -> Result<DirectConfig> {
    match load_bundled_config(path, relay) {
        Ok(config) => Ok(config),
        Err(original)
            if relay.as_str().trim_end_matches('/') == "https://api.ai.astrea.systems" =>
        {
            // A Developer-ID-signed pre-rebrand /Applications/Axiom.app pins the
            // legacy production origin; bridge it to the canonical Astrea API
            // origin in macOS debug builds only.
            let legacy = url::Url::parse("https://api.axiom.stream").expect("static origin");
            let mut config = load_config(path, true, &legacy).map_err(|_| original)?;
            if let Some(account) = config.account.as_mut() {
                account.origin = "https://api.ai.astrea.systems".into();
            }
            DirectClient::validate_config(&config)
                .map_err(|_| SecureClientError::configuration("invalid direct worker pins"))?;
            Ok(config)
        }
        Err(error) => Err(error),
    }
}

fn bundled_config(executable: &std::path::Path) -> Result<Option<PathBuf>> {
    // Unix may report the command symlink rather than its installed target.
    // The installer places its trust bundle beside the actual binary.
    #[cfg(unix)]
    let executable = executable
        .canonicalize()
        .map_err(|_| SecureClientError::configuration("native executable location unavailable"))?;
    let Some(directory) = executable.parent().and_then(std::path::Path::parent) else {
        return Ok(None);
    };
    bundled_config_in(directory)
}

fn bundled_config_in(directory: &std::path::Path) -> Result<Option<PathBuf>> {
    let target = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "darwin-arm64",
        ("macos", "x86_64") => "darwin-x64",
        ("windows", "aarch64") if directory.join("direct/win32-arm64/native.json").exists() => {
            "win32-arm64"
        }
        ("windows", "aarch64" | "x86_64") => "win32-x64",
        ("linux", "x86_64") => "linux-x64",
        _ => return Ok(None),
    };
    let path = directory.join("direct").join(target).join("native.json");
    if !path.exists() {
        return Ok(None);
    }
    let identity_path = directory.join("axiom-install.json");
    let metadata = std::fs::symlink_metadata(&identity_path).map_err(|_| {
        SecureClientError::configuration("bundled AstreaAI installation identity unavailable")
    })?;
    if !metadata.is_file() || metadata.len() > 16384 {
        return Err(SecureClientError::configuration(
            "invalid bundled AstreaAI installation identity",
        ));
    }
    let identity = std::fs::read(identity_path).map_err(|_| {
        SecureClientError::configuration("bundled AstreaAI installation identity unavailable")
    })?;
    let identity: serde_json::Value = serde_json::from_slice(&identity).map_err(|_| {
        SecureClientError::configuration("invalid bundled AstreaAI installation identity")
    })?;
    if identity["schemaVersion"] != 1
        || !matches!(identity["product"].as_str(), Some("cli" | "desktop"))
    {
        return Err(SecureClientError::configuration(
            "unrecognized bundled AstreaAI installation",
        ));
    }
    Ok(Some(path))
}

// The secondary bundle is an explicit legacy production deployment, never
// an exception to account equality for user-supplied operator files.
fn load_bundled_config(path: &std::path::Path, relay: &url::Url) -> Result<DirectConfig> {
    let legacy = path.with_file_name("native-legacy.json");
    if relay.as_str().trim_end_matches('/') == "https://api.axiom.stream" && legacy.exists() {
        let selected = load_config(&legacy, true, relay)?;
        let canonical = url::Url::parse("https://api.ai.astrea.systems").expect("static origin");
        let mut expected = load_config(path, true, &canonical)?;
        if let Some(account) = expected.account.as_mut() {
            account.origin = "https://api.axiom.stream".into();
        }
        if expected != selected {
            return Err(SecureClientError::configuration(
                "legacy Direct bundle does not match installed pins",
            ));
        }
        return Ok(selected);
    }
    load_config(path, true, relay)
}

fn load_config(path: &std::path::Path, bundled: bool, relay: &url::Url) -> Result<DirectConfig> {
    let metadata = std::fs::symlink_metadata(path).map_err(|_| {
        SecureClientError::configuration("direct operator configuration unavailable")
    })?;
    if !path.is_absolute() || !metadata.is_file() || metadata.len() > 64 * 1024 {
        return Err(SecureClientError::configuration(
            "ordinary absolute direct configuration required",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if !bundled && metadata.permissions().mode() & 0o077 != 0 {
            return Err(SecureClientError::configuration(
                "private direct configuration required",
            ));
        }
    }
    let raw = std::fs::read(path).map_err(|_| {
        SecureClientError::configuration("direct operator configuration unavailable")
    })?;
    let mut cfg: DirectConfig = axiom_pool_protocol::strict::decode(&raw)
        .map_err(|_| SecureClientError::configuration("invalid direct operator configuration"))?;
    if bundled {
        let binary = if cfg!(windows) {
            "runtime/axiom-direct-verify.exe"
        } else {
            "runtime/axiom-direct-verify"
        };
        if cfg.verifier.binary != std::path::Path::new(binary)
            || cfg.account.is_none()
            || !cfg.issuer_key_file.as_os_str().is_empty()
        {
            return Err(SecureClientError::configuration(
                "bundled AstreaAI requires a pinned verifier and account authorization",
            ));
        }
        cfg.verifier.binary = path
            .parent()
            .ok_or_else(|| SecureClientError::configuration("invalid AstreaAI bundle path"))?
            .join(binary);
    }
    if let Some(authority) = &cfg.account {
        if authority.origin != relay.as_str().trim_end_matches('/') {
            return Err(SecureClientError::configuration(
                "AstreaAI account authority must match the signed-in account API",
            ));
        }
    } else if !matches!(relay.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")) {
        return Err(SecureClientError::configuration(
            "direct operator configuration requires a local account API",
        ));
    }
    DirectClient::validate_config(&cfg)
        .map_err(|_| SecureClientError::configuration("invalid direct worker pins"))?;
    Ok(cfg)
}

fn capabilities_for_direct(model: &mut ModelInfo, direct: Option<&DirectConfig>) {
    model.supports_streaming = true;
    model.supports_tools = direct.is_some_and(|cfg| cfg.tools);
    model.supports_parallel_tools = false;
    model.supports_images = direct.is_some_and(|cfg| cfg.vision);
    model.file_mime_types.clear();
    model.reasoning_replay = false;
    // This measured worker tokenizes with its installed medium template.
    // Advertising another effort would let background titles select a
    // different prompt template and invalidate the exact token accounting.
    model.supported_reasoning_efforts = vec![ReasoningEffort::Medium];
    model.supported_thinking_modes = vec![ThinkingMode::ProviderDefault, ThinkingMode::Enabled];
    if model.supports_tools {
        model.supported_thinking_modes.push(ThinkingMode::Disabled);
    }
}

#[cfg(test)]
mod installed_bundle_tests {
    use super::*;

    fn installed_executable(directory: &std::path::Path) -> PathBuf {
        for target in [
            "darwin-arm64",
            "darwin-x64",
            "win32-x64",
            "win32-arm64",
            "linux-x64",
        ] {
            let path = directory.join("direct").join(target);
            std::fs::create_dir_all(&path).unwrap();
            installed_config(&path);
        }
        let executable = directory.join("bin/axiomcli");
        std::fs::create_dir_all(executable.parent().unwrap()).unwrap();
        std::fs::write(&executable, b"synthetic executable fixture").unwrap();
        executable
    }

    fn installed_config(directory: &std::path::Path) -> PathBuf {
        let mut value: serde_json::Value =
            serde_json::from_str(include_str!("../../../../deploy/astreaai-production.json"))
                .unwrap();
        if cfg!(windows) {
            value["verifier"]["binary"] = "runtime/axiom-direct-verify.exe".into();
        }
        let path = directory.join("native.json");
        std::fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
        path
    }

    #[test]
    fn legacy_override_requires_a_matching_pinned_bundle() {
        let directory = tempfile::tempdir().unwrap();
        let path = installed_config(directory.path());
        let legacy = path.with_file_name("native-legacy.json");
        let relay = url::Url::parse("https://api.axiom.stream").unwrap();
        let mut cfg: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        cfg["account"]["origin"] = "https://api.ai.astrea.systems".into();
        std::fs::write(&path, serde_json::to_vec(&cfg).unwrap()).unwrap();
        assert!(load_bundled_config(&path, &relay).is_err());
        cfg["account"]["origin"] = "https://api.axiom.stream".into();
        std::fs::write(&legacy, serde_json::to_vec(&cfg).unwrap()).unwrap();
        assert_eq!(
            load_bundled_config(&path, &relay)
                .unwrap()
                .account
                .unwrap()
                .origin,
            "https://api.axiom.stream"
        );
        cfg["account"]["issuer_key"] = "ab".repeat(32).into();
        std::fs::write(&legacy, serde_json::to_vec(&cfg).unwrap()).unwrap();
        assert!(load_bundled_config(&path, &relay).is_err());
        assert!(load_config(&path, true, &relay).is_err());
    }

    #[test]
    fn public_bundle_binds_its_account_origin_and_relative_verifier() {
        let directory = tempfile::tempdir().unwrap();
        let path = installed_config(directory.path());
        let origin = url::Url::parse("https://api.ai.astrea.systems").unwrap();
        let cfg = load_config(&path, true, &origin).unwrap();
        assert!(cfg.verifier.binary.is_absolute());
        assert!(cfg.issuer_key_file.as_os_str().is_empty());
        assert!(
            load_config(
                &path,
                true,
                &url::Url::parse("https://api-staging.ai.astrea.systems").unwrap()
            )
            .is_err()
        );
        assert!(
            load_config(
                &path,
                true,
                &url::Url::parse("https://api.axiom.stream").unwrap()
            )
            .is_err()
        );
        let mut value: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        value["verifier"]["binary"] = "../outside".into();
        std::fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
        assert!(load_config(&path, true, &origin).is_err());
        value["verifier"]["binary"] = if cfg!(windows) {
            "runtime/axiom-direct-verify.exe"
        } else {
            "runtime/axiom-direct-verify"
        }
        .into();
        value["issuer_key_file"] = "/private/operator.pem".into();
        std::fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
        assert!(load_config(&path, true, &origin).is_err());
    }

    #[test]
    fn bundle_discovery_requires_a_recognized_installation_identity() {
        let directory = tempfile::tempdir().unwrap();
        let executable = installed_executable(directory.path());
        assert!(bundled_config(&executable).is_err());
        let identity = directory.path().join("axiom-install.json");
        std::fs::write(&identity, br#"{"schemaVersion":1,"product":"unknown"}"#).unwrap();
        assert!(bundled_config(&executable).is_err());
        std::fs::write(&identity, br#"{"schemaVersion":1,"product":"desktop"}"#).unwrap();
        assert!(bundled_config(&executable).unwrap().is_some());
    }

    #[cfg(all(target_os = "macos", debug_assertions))]
    #[test]
    fn development_desktop_rejects_an_unsigned_installed_app_bundle() {
        let directory = tempfile::tempdir().unwrap();
        let app = directory.path().join("Astrea.app");
        let resources = app.join("Contents/Resources");
        installed_executable(&resources);
        std::fs::write(
            resources.join("axiom-install.json"),
            br#"{"schemaVersion":1,"product":"desktop"}"#,
        )
        .unwrap();
        let origin = url::Url::parse("https://api.ai.astrea.systems").unwrap();
        assert!(macos_dev_image_config(&app, &origin).is_err());
    }

    #[cfg(all(target_os = "macos", debug_assertions))]
    #[test]
    fn macos_dev_bundle_bridges_signed_legacy_production_origin_only_for_astrea() {
        let directory = tempfile::tempdir().unwrap();
        let path = installed_config(directory.path());
        let mut cfg: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        cfg["account"]["origin"] = "https://api.axiom.stream".into();
        std::fs::write(&path, serde_json::to_vec(&cfg).unwrap()).unwrap();

        let astrea = url::Url::parse("https://api.ai.astrea.systems").unwrap();
        let bridged = load_macos_dev_bundled_config(&path, &astrea).unwrap();
        assert_eq!(
            bridged.account.as_ref().unwrap().origin,
            "https://api.ai.astrea.systems"
        );
        assert!(bridged.image_generation);

        let staging = url::Url::parse("https://api-staging.ai.astrea.systems").unwrap();
        assert!(load_macos_dev_bundled_config(&path, &staging).is_err());
        // Strict production load_config still rejects the mismatched origin.
        assert!(load_config(&path, true, &astrea).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn command_symlink_discovers_the_actual_installation_bundle() {
        let directory = tempfile::tempdir().unwrap();
        let resources = directory.path().join("lib/axiom-cli");
        let executable = installed_executable(&resources);
        std::fs::write(
            resources.join("axiom-install.json"),
            br#"{"schemaVersion":1,"product":"cli"}"#,
        )
        .unwrap();
        let command = directory.path().join("bin/axiomcli");
        std::fs::create_dir_all(command.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink("../lib/axiom-cli/bin/axiomcli", &command).unwrap();
        let expected = bundled_config(&executable).unwrap().unwrap();
        assert_eq!(bundled_config(&command).unwrap(), Some(expected));

        let astrea_resources = directory.path().join("lib/astrea-cli");
        let astrea_exe = installed_executable(&astrea_resources);
        std::fs::write(
            astrea_resources.join("axiom-install.json"),
            br#"{"schemaVersion":1,"product":"cli"}"#,
        )
        .unwrap();
        let astrea_cmd = directory.path().join("bin/astrea");
        std::os::unix::fs::symlink("../lib/astrea-cli/bin/axiomcli", &astrea_cmd).unwrap();
        let expected_astrea = bundled_config(&astrea_exe).unwrap().unwrap();
        assert_eq!(bundled_config(&astrea_cmd).unwrap(), Some(expected_astrea));
    }

    #[test]
    fn installed_direct_config_accepts_astrea_and_legacy_production_origins() {
        for allowed in [
            "https://api.ai.astrea.systems",
            "https://api.ai.astrea.systems/",
            "https://api.axiom.stream",
            "https://api.axiom.stream/",
        ] {
            let url = url::Url::parse(allowed).unwrap();
            assert!(
                relay_supports_installed_direct_config(&url),
                "{allowed} should be allowed"
            );
        }
        for blocked in [
            "https://api-staging.ai.astrea.systems",
            "https://api-staging.axiom.stream",
            "https://example.com",
        ] {
            let url = url::Url::parse(blocked).unwrap();
            assert!(
                !relay_supports_installed_direct_config(&url),
                "{blocked} should not use installed production config"
            );
        }
    }
}
#[cfg(test)]
pub(crate) fn models(config: &crate::SecureClientConfig) -> Vec<ModelInfo> {
    config
        .direct
        .as_ref()
        .map_or_else(Vec::new, models_for_direct)
}

pub(crate) fn models_for_direct(direct: &DirectConfig) -> Vec<ModelInfo> {
    if !direct.chat {
        return vec![];
    }
    let chat_price = direct.account.as_ref().and_then(|a| a.chat_price.as_ref());
    let mut model = ModelInfo {
        id: MODEL.into(),
        label: "Qwen3.8 Uncensored · AstreaAI".into(),
        // Locally pinned offering: carries its own tags, sorted by position, so
        // image policy follows the same catalog-tag rule as relay offerings.
        tags: vec![
            axiom_inference::ModelTag {
                id: "fast".into(),
                label: "Fast".into(),
                tone: axiom_inference::ModelTagTone::Blue,
                position: 30,
            },
            axiom_inference::ModelTag {
                id: axiom_inference::UNCENSORED_MODEL_TAG.into(),
                label: "Uncensored".into(),
                tone: axiom_inference::ModelTagTone::Pink,
                position: 50,
            },
        ],
        short_label: "Qwen3.8 Uncensored".into(),
        provider_id: ID.into(),
        provider_label: "AstreaAI".into(),
        upstream_model: direct.model_manifest.clone(),
        provider_base_url: direct.origin.clone(),
        e2ee_protocol: axiom_pool_protocol::PROTOCOL.into(),
        e2ee_encryption_version: 1,
        attestation_protocol: PROFILE.into(),
        context_window_tokens: 32768,
        max_output_tokens: 4096,
        input_price_microusd_per_million_tokens: chat_price.map(|p| p.input_microusd_per_million),
        output_price_microusd_per_million_tokens: chat_price.map(|p| p.output_microusd_per_million),
        ..ModelInfo::default()
    };
    capabilities_for_direct(&mut model, Some(direct));
    vec![model]
}

fn media_model_info(direct: &DirectConfig, model_id: &str, label: &str) -> ModelInfo {
    ModelInfo {
        id: model_id.into(),
        label: label.into(),
        short_label: label.into(),
        provider_id: ID.into(),
        provider_label: "AstreaAI".into(),
        upstream_model: direct.model_manifest.clone(),
        provider_base_url: direct.origin.clone(),
        e2ee_protocol: axiom_pool_protocol::PROTOCOL.into(),
        e2ee_encryption_version: 1,
        attestation_protocol: PROFILE.into(),
        ..ModelInfo::default()
    }
}

fn build_direct_client(
    cfg: &DirectConfig,
    credential: &ApiCredential,
    client_kind: Option<crate::NativeClientKind>,
) -> Result<Arc<DirectClient>> {
    let client = if cfg.account.is_some() {
        DirectClient::new_account(
            cfg.clone(),
            secrecy::SecretString::from(credential.expose().to_owned()),
        )
    } else {
        DirectClient::new(cfg.clone())
    };
    let client =
        client.map_err(|_| SecureClientError::configuration("invalid direct installation"))?;
    let client = match client_kind {
        Some(kind) => client
            .with_account_client_kind(kind.as_header_value())
            .map_err(|_| SecureClientError::configuration("invalid direct client kind"))?,
        None => client,
    };
    Ok(Arc::new(match &credential.pool_source {
        Some(source) => client.with_account_credential_source(Arc::clone(source)),
        None => client,
    }))
}

pub(crate) fn provider(
    shared: Option<Arc<crate::SharedDirectConfig>>,
    credential: &Arc<ApiCredential>,
    client_kind: Option<crate::NativeClientKind>,
) -> Result<Option<Arc<dyn SecureProvider>>> {
    let Some(shared) = shared else {
        return Ok(None);
    };
    // A verified but expired journal still carries the rollback floor. Keep
    // Direct registered so the normal catalog refresh can reissue it.
    let initial = shared
        .current_if_fresh()?
        .map(|cfg| build_direct_client(&cfg, credential, client_kind).map(|client| (cfg, client)))
        .transpose()?;
    Ok(Some(Arc::new(DirectProvider {
        shared,
        credential: Arc::clone(credential),
        client_kind,
        active: Arc::new(tokio::sync::Mutex::new(initial)),
        warm_started: std::sync::atomic::AtomicBool::new(false),
        warm_cancel: CancellationToken::new(),
    })))
}

type ActiveClient = tokio::sync::Mutex<Option<(DirectConfig, Arc<DirectClient>)>>;

struct DirectProvider {
    shared: Arc<crate::SharedDirectConfig>,
    credential: Arc<ApiCredential>,
    client_kind: Option<crate::NativeClientKind>,
    active: Arc<ActiveClient>,
    warm_started: std::sync::atomic::AtomicBool,
    warm_cancel: CancellationToken,
}
impl Drop for DirectProvider {
    fn drop(&mut self) {
        self.warm_cancel.cancel();
    }
}
impl DirectProvider {
    fn require_model(cfg: &DirectConfig, model: &ModelInfo) -> Result<()> {
        if !models_for_direct(cfg).iter().any(|m| {
            m.id == model.id
                && m.provider_id == model.provider_id
                && m.upstream_model == model.upstream_model
                && m.provider_base_url == model.provider_base_url
                && m.attestation_protocol == model.attestation_protocol
                && m.e2ee_protocol == model.e2ee_protocol
                && m.e2ee_encryption_version == model.e2ee_encryption_version
                && m.context_window_tokens == model.context_window_tokens
                && m.max_output_tokens == model.max_output_tokens
                && m.supports_images == model.supports_images
                && m.supports_tools == model.supports_tools
        }) {
            return Err(SecureClientError::capability(
                "unconfigured direct worker contract",
            ));
        }
        Ok(())
    }

    async fn active_client(&self) -> Result<(DirectConfig, Arc<DirectClient>)> {
        Self::resolve_client(
            &self.active,
            &self.shared,
            &self.credential,
            self.client_kind,
        )
        .await
    }

    async fn resolve_client(
        active: &ActiveClient,
        shared: &crate::SharedDirectConfig,
        credential: &ApiCredential,
        client_kind: Option<crate::NativeClientKind>,
    ) -> Result<(DirectConfig, Arc<DirectClient>)> {
        let mut guard = active.lock().await;
        let cfg = shared.current()?;
        if let Some((cached, client)) = guard.as_ref()
            && *cached == cfg
        {
            return Ok((cfg, Arc::clone(client)));
        }
        let client = build_direct_client(&cfg, credential, client_kind)?;
        *guard = Some((cfg.clone(), Arc::clone(&client)));
        Ok((cfg, client))
    }

    fn keep_warm(&self) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let active_media_or_chat = self
            .shared
            .current()
            .is_ok_and(|cfg| cfg.chat || cfg.image_generation || cfg.video_generation);
        if !active_media_or_chat
            || self
                .warm_started
                .swap(true, std::sync::atomic::Ordering::AcqRel)
        {
            return;
        }
        let weak_active = Arc::downgrade(&self.active);
        let weak_shared = Arc::downgrade(&self.shared);
        let credential = Arc::clone(&self.credential);
        let client_kind = self.client_kind;
        let cancel = self.warm_cancel.clone();
        runtime.spawn(async move {
            loop {
                let (Some(active), Some(shared)) = (weak_active.upgrade(), weak_shared.upgrade())
                else {
                    break;
                };
                if let Ok((_, client)) =
                    Self::resolve_client(&active, &shared, &credential, client_kind).await
                    && let Err(error) = client.prewarm(&cancel).await
                {
                    if cancel.is_cancelled() {
                        break;
                    }
                    tracing::warn!(detail=%error,"direct background verification renewal failed");
                }
                drop(active);
                drop(shared);
                tokio::select! {
                    () = cancel.cancelled() => break,
                    () = tokio::time::sleep(std::time::Duration::from_secs(20)) => {}
                }
            }
        });
    }

    fn image_runtime(&self, policy: &TrustPolicy) -> Result<axiom_inference::ImageRuntimePolicy> {
        let cfg = self.shared.current()?;
        image_runtime_with_policy_for(&cfg, policy)
    }

    fn video_runtime(&self, policy: &TrustPolicy) -> Result<axiom_inference::VideoRuntimePolicy> {
        let cfg = self.shared.current()?;
        video_runtime_with_policy_for(&cfg, policy)
    }

    async fn prepare_image_worker(
        &self,
        client: &DirectClient,
        cancel: &CancellationToken,
    ) -> anyhow::Result<VerifiedWorker> {
        let worker = client.prepare(cancel).await.map_err(|e| {
            tracing::warn!(detail=%e,"direct image preflight failed");
            if e.is::<CapacityUnavailable>() {
                e
            } else {
                SecureClientError::attestation("AstreaAI image workload verification failed").into()
            }
        })?;
        self.keep_warm();
        if !worker.supports("image") {
            return Err(SecureClientError::capability(
                "signed release does not support image generation",
            )
            .into());
        }
        Ok(worker)
    }

    async fn prepare_video_worker(
        &self,
        client: &DirectClient,
        cancel: &CancellationToken,
    ) -> anyhow::Result<VerifiedWorker> {
        let worker = client.prepare(cancel).await.map_err(|e| {
            tracing::warn!(detail=%e,"direct video preflight failed");
            if e.is::<CapacityUnavailable>() {
                e
            } else {
                SecureClientError::attestation("AstreaAI video workload verification failed").into()
            }
        })?;
        self.keep_warm();
        if !worker.supports("video") {
            return Err(SecureClientError::capability(
                "signed release does not support video generation",
            )
            .into());
        }
        Ok(worker)
    }
    async fn generate(
        &self,
        policy: &TrustPolicy,
        request: axiom_inference::ImageGenerationRequest<'_>,
        _uncensored: bool,
        progress: Option<mpsc::Sender<axiom_inference::ImageGenerationProgress>>,
        cancel: CancellationToken,
    ) -> Result<crate::GeneratedImage> {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        if request.chat_model_id.trim().is_empty()
            || request.chat_model_id.len() > 256
            || request.chat_model_id.chars().any(char::is_control)
        {
            return Err(SecureClientError::capability(
                "Choose a valid chat model before generating an image",
            ));
        }
        if request.prompt.trim().is_empty()
            || request.prompt.len() > 8192
            || request.references.len() > axiom_pool_protocol::vision::MAX_REFERENCES
        {
            return Err(SecureClientError::capability(
                "Provide a prompt and at most five local reference images",
            ));
        }
        let started_at_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
            .to_string();
        if let Some(tx) = &progress {
            let queued = axiom_inference::ImageGenerationProgress::queued(None);
            tokio::select! {
                () = cancel.cancelled() => return Err(SecureClientError::cancelled()),
                _ = tx.send(queued) => {}
            }
        }
        let retry_until = Instant::now() + IMAGE_ADMISSION_WAIT;
        let wait_until = now() + IMAGE_ADMISSION_WAIT.as_secs();
        let (cfg, client) = self.active_client().await?;
        let runtime = image_runtime_with_policy_for(&cfg, policy)?;
        let quality = request
            .quality
            .unwrap_or(axiom_inference::ImageQuality::Fast);
        if matches!(
            quality,
            axiom_inference::ImageQuality::Quality | axiom_inference::ImageQuality::Ultra
        ) && !cfg.image_quality_modes
        {
            return Err(SecureClientError::capability(
                "High-quality image mode is not enabled on this worker",
            ));
        }
        if quality == axiom_inference::ImageQuality::Ultra && !image_ultra_allowed(&cfg) {
            return Err(SecureClientError::capability(
                "Ultra image quality is currently behind a feature flag on this worker",
            ));
        }
        let steps = if cfg.image_quality_modes {
            quality.steps()
        } else {
            8
        };
        let size = match request.dimensions {
            Some(dims) => dims,
            None if cfg.image_quality_modes => runtime
                .dimensions_for_quality(&runtime.image.default_aspect_ratio, quality)
                .map_err(SecureClientError::capability)?,
            None => runtime
                .generation_dimensions(&runtime.image.default_aspect_ratio)
                .map_err(SecureClientError::capability)?,
        };
        if size.validate().is_err()
            || u64::from(size.width) * u64::from(size.height) > runtime.image.max_pixels
        {
            return Err(SecureClientError::capability(
                "Image dimensions exceed the installed image runtime limits",
            ));
        }
        let mut source_image_ids = Vec::new();
        let mut identities = std::collections::BTreeSet::new();
        for (id, _) in request.references {
            if id.is_empty() || id.len() > 128 || !identities.insert(*id) {
                return Err(SecureClientError::capability(
                    "invalid or duplicate local image ID",
                ));
            }
            source_image_ids.push((*id).to_owned());
        }
        let reference_format = if cfg.reference_webp {
            ReferenceFormat::Webp
        } else {
            ReferenceFormat::Png
        };
        let mut references = Vec::with_capacity(request.references.len());
        for (_, image) in request.references {
            references.push(
                axiom_pool_protocol::vision::InlineImage::from_image_reference_upload(
                    &image.mime_type,
                    &image.data,
                    request.references.len(),
                    reference_format,
                )
                .map_err(|_| SecureClientError::capability("invalid image reference"))?,
            );
        }
        let input_image_pixels: u64 = references
            .iter()
            .map(axiom_pool_protocol::vision::InlineImage::pixels)
            .sum();
        let input = Input::Image {
            prompt: request.prompt.into(),
            references,
            uncensored: false,
            width: size.width,
            height: size.height,
            steps,
            seed: rand_core::RngCore::next_u32(&mut rand_core::OsRng),
        };
        let input_bytes = request_input_budget(&input)?;
        let logical_request_id = axiom_pool_protocol::random_id();
        let admission = MediaAdmission {
            kind: MediaKind::Image,
            shared: &self.shared,
            cfg: &cfg,
            policy,
        };
        let request_id = logical_request_id.as_str();
        let queue = || async {
            let status = tokio::time::timeout_at(
                retry_until,
                client.image_queue_status(request_id, wait_until, &cancel),
            )
            .await
            .map_err(|_| CapacityUnavailable::QueuedImage)?;
            if let Some(tx) = &progress {
                let queue = match &status {
                    Ok(QueueStatus::Waiting {
                        position: Some(position),
                        estimated_wait_seconds,
                        ..
                    }) => Some(axiom_inference::VideoQueueEstimate {
                        position: *position,
                        estimated_wait_seconds: *estimated_wait_seconds,
                    }),
                    _ => None,
                };
                let _ = tx
                    .send(axiom_inference::ImageGenerationProgress::queued(queue))
                    .await;
            }
            status
        };
        let execute = |image_queue_deadline| {
            let updates = progress.clone();
            let client = &client;
            let input = &input;
            let cancel = &cancel;
            async move {
                let mut previous_update = None;
                client
                    .execute_with_options(
                        input.clone(),
                        Limits {
                            context_tokens: 8192,
                            output_tokens: 1,
                            input_bytes,
                            output_bytes: 64 * 1024 * 1024,
                            image_pixels: u64::from(size.width) * u64::from(size.height),
                            image_steps: u64::from(steps),
                            input_image_pixels,
                            video: None,
                            deadline: now() + if steps > 8 { 300 } else { 180 },
                        },
                        ExecutionOptions {
                            pinned: None,
                            request_id: Some(request_id),
                            image_queue_deadline,
                            video_queue_deadline: None,
                        },
                        move |frame| {
                            let updates = updates.clone();
                            let update = image_progress(&frame, u64::from(steps), previous_update);
                            if let Ok(Some(update)) = &update {
                                previous_update = Some(*update);
                            }
                            async move {
                                if let Some(update) = update?
                                    && let Some(tx) = updates
                                {
                                    let _ = tx.send(update).await;
                                }
                                Ok(())
                            }
                        },
                        cancel.clone(),
                    )
                    .await
            }
        };
        let result = admission
            .run(
                request.allow_long_queue.then_some(retry_until),
                &cancel,
                queue,
                || self.prepare_image_worker(&client, &cancel),
                execute,
            )
            .await;
        if request.allow_long_queue && result.is_err() {
            client.cancel_image_queue(request_id).await;
        }
        let (worker, output) = result.map_err(|e| {
            tracing::warn!(detail=%e,"direct image exchange failed");
            image_error(e, cancel.is_cancelled())
        })?;
        if !policy.is_valid_at(now()) {
            return Err(SecureClientError::attestation(
                "trust policy expired before image completion",
            ));
        }
        let bytes = output
            .image
            .ok_or_else(|| SecureClientError::attestation("verified image missing"))?;
        let data = STANDARD.encode(&bytes);
        axiom_pool_protocol::vision::validate_generated_png(&bytes, size.width, size.height)
            .map_err(|_| {
                SecureClientError::attestation("generated PNG dimensions or bytes differ")
            })?;
        let key: [u8; 32] = axiom_pool_protocol::hex_bytes(&worker.identity().identity_key, 32)
            .map_err(|_| SecureClientError::attestation("image signing key invalid"))?
            .try_into()
            .map_err(|_| SecureClientError::attestation("image signing key invalid"))?;
        let receipt: axiom_pool_protocol::types::Receipt = axiom_pool_protocol::verify(
            &output.terminal.receipt,
            &ed25519_dalek::VerifyingKey::from_bytes(&key)
                .map_err(|_| SecureClientError::attestation("image signing key invalid"))?,
            axiom_pool_protocol::RECEIPT_DOMAIN,
        )
        .map_err(|_| SecureClientError::attestation("image receipt invalid"))?;
        let request_id = receipt.binding.request_id.clone();
        let model = media_model_info(&cfg, IMAGE_MODEL, "Image generation");
        if let Some(timings) = &output.direct_timings {
            tracing::info!(timings=?timings,"direct image timing");
        }
        Ok(crate::GeneratedImage {
            request_id: request_id.clone(),
            data,
            mime_type: "image/png".into(),
            width: size.width,
            height: size.height,
            sha256: axiom_pool_protocol::sha256(&bytes),
            source_image_ids,
            chat_model_id: Some(request.chat_model_id.into()),
            evidence: evidence(&model, policy, &worker, worker.public_evidence()),
            usage: axiom_inference::RequestUsage {
                request_id,
                model_id: if cfg.chat {
                    MODEL.into()
                } else {
                    IMAGE_MODEL.into()
                },
                provider_id: ID.into(),
                billing_model: Some(Box::new(axiom_inference::RequestBillingModel {
                    provider_id: ID.into(),
                    model_id: IMAGE_MODEL.into(),
                    model_name: "Image generation".into(),
                })),
                state: axiom_inference::InvocationState::Completed,
                completeness: axiom_inference::UsageCompleteness::Final,
                image_pixels: Some(receipt.usage.image_pixels.to_string()),
                image_steps: Some(receipt.usage.image_steps.to_string()),
                input_image_pixels: Some(receipt.usage.input_image_pixels.to_string()),
                cost_microusd: Some(output.billing.charge_microusd.to_string()),
                settled: output.billing.settled,
                response_verified: true,
                started_at_ms,
                finished_at_ms: Some(
                    SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_millis()
                        .to_string(),
                ),
                finish_reason: Some(output.terminal.finish_reason),
                ..Default::default()
            },
        })
    }

    async fn generate_video(
        &self,
        policy: &TrustPolicy,
        request: axiom_inference::VideoGenerationRequest<'_>,
        progress: Option<mpsc::Sender<axiom_inference::VideoGenerationProgress>>,
        cancel: CancellationToken,
    ) -> Result<crate::GeneratedVideo> {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        if request.chat_model_id.trim().is_empty()
            || request.chat_model_id.len() > 256
            || request.chat_model_id.chars().any(char::is_control)
        {
            return Err(SecureClientError::capability(
                "Choose a valid chat model before generating a video",
            ));
        }
        if request.prompt.trim().is_empty()
            || request.prompt.len() > 8192
            || request.references.is_empty()
            || request.references.len() > 2
            || request
                .opening_reference_index
                .is_some_and(|index| (index as usize) >= request.references.len())
        {
            return Err(SecureClientError::capability(
                "Provide a prompt and one or two local reference images",
            ));
        }
        let started_at_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
            .to_string();
        if let Some(tx) = &progress {
            let queued = axiom_inference::VideoGenerationProgress::queued(None);
            tokio::select! {
                () = cancel.cancelled() => return Err(SecureClientError::cancelled()),
                _ = tx.send(queued) => {}
            }
        }
        let (cfg, client) = self.active_client().await?;
        video_runtime_with_policy_for(&cfg, policy)?;
        let preset = video_preset(
            &cfg.effective_video_presets(),
            request.aspect_ratio,
            request.duration_seconds,
        )?;
        let reference_format = if cfg.reference_webp {
            ReferenceFormat::Webp
        } else {
            ReferenceFormat::Png
        };
        let mut references = Vec::with_capacity(request.references.len());
        let mut source_image_ids = Vec::with_capacity(request.references.len());
        for (id, image) in request.references {
            references.push(
                axiom_pool_protocol::vision::InlineImage::from_video_reference_upload(
                    &image.mime_type,
                    &image.data,
                    reference_format,
                )
                .map_err(|_| SecureClientError::capability("invalid video reference image"))?,
            );
            source_image_ids.push((*id).to_owned());
        }
        let opening_reference_id = request
            .opening_reference_index
            .and_then(|idx| source_image_ids.get(idx as usize).cloned());
        let input_image_pixels: u64 = references
            .iter()
            .map(axiom_pool_protocol::vision::InlineImage::pixels)
            .sum();
        let seed = request
            .seed
            .unwrap_or_else(|| rand_core::RngCore::next_u32(&mut rand_core::OsRng));
        let spec = preset.spec();
        let input = Input::Video {
            prompt: request.prompt.into(),
            references,
            opening_reference_index: request.opening_reference_index,
            preset,
            seed,
        };
        let input_bytes = request_input_budget(&input)?;
        let retry_until = Instant::now() + VIDEO_ADMISSION_WAIT;
        let wait_until = now() + VIDEO_ADMISSION_WAIT.as_secs();
        let logical_request_id = axiom_pool_protocol::random_id();
        let admission = MediaAdmission {
            kind: MediaKind::Video,
            shared: &self.shared,
            cfg: &cfg,
            policy,
        };
        let request_id = logical_request_id.as_str();
        let queue = || async {
            let status = tokio::time::timeout_at(
                retry_until,
                client.video_queue_status(request_id, wait_until, &cancel),
            )
            .await
            .map_err(|_| CapacityUnavailable::QueuedVideo)?;
            if let Some(tx) = &progress {
                let queue = match &status {
                    Ok(QueueStatus::Waiting {
                        position: Some(position),
                        estimated_wait_seconds,
                        ..
                    }) => Some(axiom_inference::VideoQueueEstimate {
                        position: *position,
                        estimated_wait_seconds: *estimated_wait_seconds,
                    }),
                    _ => None,
                };
                let _ = tx
                    .send(axiom_inference::VideoGenerationProgress::queued(queue))
                    .await;
            }
            status
        };
        let execute = |video_queue_deadline| {
            let updates = progress.clone();
            let client = &client;
            let input = &input;
            let cancel = &cancel;
            async move {
                let mut previous_update = None;
                client
                    .execute_with_options(
                        input.clone(),
                        Limits {
                            context_tokens: 8192,
                            output_tokens: 1,
                            input_bytes,
                            output_bytes: 96 * 1024 * 1024,
                            image_pixels: 0,
                            image_steps: 0,
                            input_image_pixels,
                            video: Some(spec),
                            deadline: now() + 480,
                        },
                        ExecutionOptions {
                            pinned: None,
                            request_id: Some(request_id),
                            image_queue_deadline: None,
                            video_queue_deadline,
                        },
                        move |frame| {
                            let updates = updates.clone();
                            let update = video_progress(&frame, preset.steps(), previous_update);
                            if let Ok(Some(update)) = &update {
                                previous_update = Some(*update);
                            }
                            async move {
                                if let Some(update) = update?
                                    && let Some(tx) = updates
                                {
                                    let _ = tx.send(update).await;
                                }
                                Ok(())
                            }
                        },
                        cancel.clone(),
                    )
                    .await
            }
        };
        let result = admission
            .run(
                request.allow_long_queue.then_some(retry_until),
                &cancel,
                queue,
                || self.prepare_video_worker(&client, &cancel),
                execute,
            )
            .await;
        if request.allow_long_queue && result.is_err() {
            client.cancel_video_queue(request_id).await;
        }
        let (worker, output) = result.map_err(|e| {
            tracing::warn!(detail=%e,"direct video exchange failed");
            video_error(e, cancel.is_cancelled())
        })?;
        if !policy.is_valid_at(now()) {
            return Err(SecureClientError::attestation(
                "trust policy expired before video completion",
            ));
        }
        let bytes = output
            .video
            .ok_or_else(|| SecureClientError::attestation("verified video missing"))?;
        validate_generated_mp4(&bytes)?;
        let data = STANDARD.encode(&bytes);
        let key: [u8; 32] = axiom_pool_protocol::hex_bytes(&worker.identity().identity_key, 32)
            .map_err(|_| SecureClientError::attestation("video signing key invalid"))?
            .try_into()
            .map_err(|_| SecureClientError::attestation("video signing key invalid"))?;
        let receipt: axiom_pool_protocol::types::Receipt = axiom_pool_protocol::verify(
            &output.terminal.receipt,
            &ed25519_dalek::VerifyingKey::from_bytes(&key)
                .map_err(|_| SecureClientError::attestation("video signing key invalid"))?,
            axiom_pool_protocol::RECEIPT_DOMAIN,
        )
        .map_err(|_| SecureClientError::attestation("video receipt invalid"))?;
        let request_id = receipt.binding.request_id.clone();
        let model = media_model_info(&cfg, VIDEO_MODEL, "Video generation");
        if let Some(timings) = &output.direct_timings {
            tracing::info!(timings=?timings,"direct video timing");
        }
        Ok(crate::GeneratedVideo {
            request_id: request_id.clone(),
            data,
            mime_type: "video/mp4".into(),
            width: spec.width,
            height: spec.height,
            frames: spec.frames,
            fps: spec.fps,
            seed,
            sha256: axiom_pool_protocol::sha256(&bytes),
            source_image_ids,
            opening_reference_id,
            chat_model_id: Some(request.chat_model_id.into()),
            evidence: evidence(&model, policy, &worker, worker.public_evidence()),
            usage: axiom_inference::RequestUsage {
                request_id,
                model_id: VIDEO_MODEL.into(),
                provider_id: ID.into(),
                billing_model: Some(Box::new(axiom_inference::RequestBillingModel {
                    provider_id: ID.into(),
                    model_id: VIDEO_MODEL.into(),
                    model_name: "Video generation".into(),
                })),
                state: axiom_inference::InvocationState::Completed,
                completeness: axiom_inference::UsageCompleteness::Final,
                input_image_pixels: Some(receipt.usage.input_image_pixels.to_string()),
                cost_microusd: Some(output.billing.charge_microusd.to_string()),
                settled: output.billing.settled,
                response_verified: true,
                started_at_ms,
                finished_at_ms: Some(
                    SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_millis()
                        .to_string(),
                ),
                finish_reason: Some(output.terminal.finish_reason),
                ..Default::default()
            },
        })
    }
}

fn validate_generated_mp4(bytes: &[u8]) -> Result<()> {
    if bytes.len() < 12
        || bytes.len() > axiom_inference::MAX_GENERATED_VIDEO_BYTES
        || &bytes[4..8] != b"ftyp"
    {
        return Err(SecureClientError::attestation(
            "generated video container is invalid",
        ));
    }
    Ok(())
}

fn video_progress(
    frame: &axiom_pool_protocol::frames::Frame,
    expected_steps: u64,
    previous: Option<axiom_inference::VideoGenerationProgress>,
) -> anyhow::Result<Option<axiom_inference::VideoGenerationProgress>> {
    use axiom_inference::{VideoGenerationProgress, VideoGenerationStage};
    let update = match frame.kind.as_str() {
        "video_progress" => {
            let step = frame.data["step"]
                .as_u64()
                .ok_or_else(|| anyhow::anyhow!("missing video sampling step"))?;
            let total = expected_steps;
            anyhow::ensure!(
                total > 0 && frame.data["steps"].as_u64() == Some(total) && step <= total,
                "invalid video sampling progress"
            );
            VideoGenerationProgress {
                stage: VideoGenerationStage::Generating,
                percent: u8::try_from(1 + step * 94 / total)?,
                queue: None,
            }
        }
        "video_manifest" => VideoGenerationProgress {
            stage: VideoGenerationStage::Finishing,
            percent: 99,
            queue: None,
        },
        _ => return Ok(None),
    };
    anyhow::ensure!(
        update.valid_after(previous),
        "video progress went backwards"
    );
    Ok(Some(update))
}

fn image_progress(
    frame: &axiom_pool_protocol::frames::Frame,
    expected_steps: u64,
    previous: Option<axiom_inference::ImageGenerationProgress>,
) -> anyhow::Result<Option<axiom_inference::ImageGenerationProgress>> {
    use axiom_inference::{ImageGenerationProgress, ImageGenerationStage};
    let update = match frame.kind.as_str() {
        // The worker acknowledges requests before acquiring GPU capacity. The
        // first usage frame arrives after dispatch and starts sampling progress.
        "usage" => {
            let usage: axiom_pool_protocol::types::Usage =
                serde_json::from_value(frame.data.clone())?;
            anyhow::ensure!(
                expected_steps > 0 && usage.image_steps <= expected_steps,
                "invalid image sampling progress"
            );
            ImageGenerationProgress {
                stage: ImageGenerationStage::Generating,
                percent: u8::try_from(1 + usage.image_steps * 94 / expected_steps)?,
                queue: None,
            }
        }
        "image_manifest" => ImageGenerationProgress {
            stage: ImageGenerationStage::Finishing,
            percent: 99,
            queue: None,
        },
        _ => return Ok(None),
    };
    anyhow::ensure!(
        update.valid_after(previous),
        "image progress went backwards"
    );
    Ok(Some(update))
}

pub(crate) fn image_ultra_allowed(cfg: &DirectConfig) -> bool {
    cfg.image_ultra_enabled
        || std::env::var("AXIOM_IMAGE_ULTRA_ENABLED")
            .is_ok_and(|v| matches!(v.trim(), "1" | "true" | "TRUE" | "yes"))
}

pub(crate) fn installed_image_policy_for(
    cfg: &DirectConfig,
) -> Result<axiom_inference::ImageRuntimePolicy> {
    if !cfg.image_generation {
        return Err(SecureClientError::capability(
            "Image generation is not enabled by this installed Direct configuration",
        ));
    }
    let runtime = direct_image_runtime_for(cfg);
    runtime.validate().map_err(SecureClientError::capability)?;
    Ok(runtime)
}

pub(crate) fn image_runtime_with_policy_for(
    cfg: &DirectConfig,
    policy: &TrustPolicy,
) -> Result<axiom_inference::ImageRuntimePolicy> {
    let runtime = installed_image_policy_for(cfg)?;
    if !policy.is_valid_at(now())
        || !policy.require_nvidia_verified
        || !policy.require_model_binding
        || !policy.require_live_tls_binding
    {
        return Err(SecureClientError::attestation(
            "strict image attestation policy required",
        ));
    }
    Ok(runtime)
}

pub(crate) fn aspect_ratio_for_preset(
    preset: axiom_pool_protocol::video::VideoPreset,
) -> axiom_inference::VideoAspectRatio {
    use axiom_inference::VideoAspectRatio;
    match preset.aspect_ratio() {
        "16:9" => VideoAspectRatio::Landscape,
        "9:16" => VideoAspectRatio::Portrait,
        "4:3" => VideoAspectRatio::FourThree,
        "3:4" => VideoAspectRatio::ThreeFour,
        "3:2" => VideoAspectRatio::ThreeTwo,
        "2:3" => VideoAspectRatio::TwoThree,
        _ => VideoAspectRatio::Square,
    }
}

pub(crate) fn video_aspect_ratios_for_config(
    cfg: &DirectConfig,
) -> Vec<axiom_inference::VideoAspectRatio> {
    let mut ratios = Vec::new();
    for preset in cfg.effective_video_presets() {
        let ratio = aspect_ratio_for_preset(preset);
        if !ratios.contains(&ratio) {
            ratios.push(ratio);
        }
    }
    ratios
}

pub(crate) fn video_durations_for_config(cfg: &DirectConfig) -> Vec<u32> {
    let mut durations = Vec::new();
    for preset in cfg.effective_video_presets() {
        if preset.is_exact_duration() {
            let secs = preset.duration_seconds();
            if !durations.contains(&secs) {
                durations.push(secs);
            }
        }
    }
    durations.sort_unstable();
    durations
}

fn video_preset(
    allowed_presets: &[axiom_pool_protocol::video::VideoPreset],
    ratio: axiom_inference::VideoAspectRatio,
    duration_seconds: Option<u32>,
) -> Result<axiom_pool_protocol::video::VideoPreset> {
    use axiom_inference::VideoAspectRatio::{
        FourThree, Landscape, Portrait, Square, ThreeFour, ThreeTwo, TwoThree,
    };
    use axiom_pool_protocol::video::VideoPreset;
    let has_v3 = allowed_presets.iter().any(|preset| preset.is_v3());
    if has_v3 {
        let requested_secs = duration_seconds.unwrap_or(5);
        let candidate = allowed_presets.iter().copied().find(|preset| {
            preset.is_v3()
                && aspect_ratio_for_preset(*preset) == ratio
                && preset.duration_seconds() == requested_secs
        });
        if let Some(preset) = candidate {
            return Ok(preset);
        }
        let has_ratio = allowed_presets
            .iter()
            .any(|preset| preset.is_v3() && aspect_ratio_for_preset(*preset) == ratio);
        return Err(SecureClientError::capability(if has_ratio {
            "The requested video duration is unavailable on this worker."
        } else {
            "The requested video aspect ratio is unavailable on this worker."
        }));
    }
    let five_second = allowed_presets.iter().any(|preset| preset.is_five_second());
    let preset = match (five_second, ratio) {
        (true, Square) => VideoPreset::Square5s,
        (true, Landscape) => VideoPreset::Landscape5s,
        (true, Portrait) => VideoPreset::Portrait5s,
        (true, FourThree) => VideoPreset::FourThree5s,
        (true, ThreeFour) => VideoPreset::ThreeFour5s,
        (true, ThreeTwo) => VideoPreset::ThreeTwo5s,
        (true, TwoThree) => VideoPreset::TwoThree5s,
        (false, Square) => VideoPreset::H3Ref2va768V1,
        (false, _) => {
            return Err(SecureClientError::capability(
                "This video worker supports only square clips.",
            ));
        }
    };
    if !allowed_presets.contains(&preset) {
        return Err(SecureClientError::capability(
            "The requested video aspect ratio is unavailable on this worker.",
        ));
    }
    let spec = preset.spec();
    if duration_seconds.is_some_and(|seconds| seconds.checked_mul(spec.fps) != Some(spec.frames)) {
        return Err(SecureClientError::capability(
            "The requested video duration is unavailable on this worker.",
        ));
    }
    Ok(preset)
}

pub(crate) fn installed_video_policy_for(
    cfg: &DirectConfig,
) -> Result<axiom_inference::VideoRuntimePolicy> {
    if !cfg.video_generation {
        return Err(SecureClientError::capability(
            "Video generation is not enabled by this installed Direct configuration",
        ));
    }
    let video_price = cfg.account.as_ref().and_then(|a| a.video_price.as_ref());
    let presets = cfg.effective_video_presets();
    let has_v3 = presets.iter().any(|p| p.is_v3());
    let aspect_ratios = video_aspect_ratios_for_config(cfg);
    let durations_seconds = video_durations_for_config(cfg);
    let per_second = video_price
        .filter(|p| p.video_microusd_per_second > 0)
        .map(|p| p.video_microusd_per_second);
    let default_price = per_second
        .map(|rate| rate.saturating_mul(5))
        .or_else(|| video_price.map(|p| p.request_microusd));
    let runtime = axiom_inference::VideoRuntimePolicy {
        aspect_ratios,
        durations_seconds,
        price_microusd: default_price,
        price_microusd_per_second: per_second,
        price_version: video_price.map(|p| p.version.clone()),
        ..if has_v3 {
            axiom_inference::VideoRuntimePolicy::v3_presets()
        } else if cfg.video_multi_aspect {
            axiom_inference::VideoRuntimePolicy::five_second_presets()
        } else {
            axiom_inference::VideoRuntimePolicy::default()
        }
    };
    runtime.validate().map_err(SecureClientError::capability)?;
    Ok(runtime)
}

pub(crate) fn video_runtime_with_policy_for(
    cfg: &DirectConfig,
    policy: &TrustPolicy,
) -> Result<axiom_inference::VideoRuntimePolicy> {
    let runtime = installed_video_policy_for(cfg)?;
    if !policy.is_valid_at(now())
        || !policy.require_nvidia_verified
        || !policy.require_model_binding
        || !policy.require_live_tls_binding
    {
        return Err(SecureClientError::attestation(
            "strict video attestation policy required",
        ));
    }
    Ok(runtime)
}

fn direct_image_runtime() -> axiom_inference::ImageRuntimePolicy {
    let mut runtime = axiom_inference::ImageRuntimePolicy::default();
    runtime.image.default_aspect_ratio = "1:1".into();
    runtime.extensions.insert(
        "reference_uses_default_size".into(),
        serde_json::json!(true),
    );
    runtime
}

fn direct_image_runtime_for(cfg: &DirectConfig) -> axiom_inference::ImageRuntimePolicy {
    let mut runtime = direct_image_runtime();
    if cfg.image_quality_modes {
        runtime
            .extensions
            .insert("image_quality_modes".into(), serde_json::json!(true));
        if image_ultra_allowed(cfg) {
            runtime
                .extensions
                .insert("image_ultra_enabled".into(), serde_json::json!(true));
        }
    }
    runtime
}
impl sealed::Provider for DirectProvider {}
#[async_trait]
impl SecureProvider for DirectProvider {
    fn prewarm_image(&self) {
        self.keep_warm();
    }

    async fn invalidate(&self, _model: &str) {
        let client = self
            .active
            .lock()
            .await
            .as_ref()
            .map(|(_, client)| Arc::clone(client));
        if let Some(client) = client {
            client.invalidate().await;
        }
    }
    async fn image_capabilities(
        &self,
        policy: &TrustPolicy,
        cancel: CancellationToken,
    ) -> Result<axiom_inference::ImageRuntimePolicy> {
        let runtime = self.image_runtime(policy)?;
        let (_, client) = self.active_client().await?;
        let _worker = self
            .prepare_image_worker(&client, &cancel)
            .await
            .map_err(|error| image_error(error, cancel.is_cancelled()))?;
        Ok(runtime)
    }
    async fn image_request(
        &self,
        policy: &TrustPolicy,
        request: axiom_inference::ImageGenerationRequest<'_>,
        uncensored: bool,
        progress: Option<mpsc::Sender<axiom_inference::ImageGenerationProgress>>,
        cancel: CancellationToken,
    ) -> Result<crate::GeneratedImage> {
        self.generate(policy, request, uncensored, progress, cancel)
            .await
    }
    async fn video_capabilities(
        &self,
        policy: &TrustPolicy,
        cancel: CancellationToken,
    ) -> Result<axiom_inference::VideoRuntimePolicy> {
        let runtime = self.video_runtime(policy)?;
        let (_, client) = self.active_client().await?;
        let _worker = self
            .prepare_video_worker(&client, &cancel)
            .await
            .map_err(|error| video_error(error, cancel.is_cancelled()))?;
        Ok(runtime)
    }
    async fn video_request(
        &self,
        policy: &TrustPolicy,
        request: axiom_inference::VideoGenerationRequest<'_>,
        progress: Option<mpsc::Sender<axiom_inference::VideoGenerationProgress>>,
        cancel: CancellationToken,
    ) -> Result<crate::GeneratedVideo> {
        self.generate_video(policy, request, progress, cancel).await
    }
    async fn verify_image_security(
        &self,
        policy: &TrustPolicy,
        refresh: bool,
        cancel: CancellationToken,
    ) -> Result<SecurityEvidence> {
        let _ = self.image_runtime(policy)?;
        let (cfg, client) = self.active_client().await?;
        if refresh {
            client.invalidate().await;
        }
        let worker = self
            .prepare_image_worker(&client, &cancel)
            .await
            .map_err(|error| image_error(error, cancel.is_cancelled()))?;
        let model = media_model_info(&cfg, IMAGE_MODEL, "Image generation");
        Ok(evidence(&model, policy, &worker, worker.public_evidence()))
    }
    async fn verify_video_security(
        &self,
        policy: &TrustPolicy,
        refresh: bool,
        cancel: CancellationToken,
    ) -> Result<SecurityEvidence> {
        let _ = self.video_runtime(policy)?;
        let (cfg, client) = self.active_client().await?;
        if refresh {
            client.invalidate().await;
        }
        let worker = self
            .prepare_video_worker(&client, &cancel)
            .await
            .map_err(|error| video_error(error, cancel.is_cancelled()))?;
        let model = media_model_info(&cfg, VIDEO_MODEL, "Video generation");
        Ok(evidence(&model, policy, &worker, worker.public_evidence()))
    }
    fn id(&self) -> &'static str {
        ID
    }
    fn supports(&self, model: &ModelInfo) -> Result<()> {
        Self::require_model(&self.shared.current()?, model)
    }
    fn supports_contract(&self, protocol: &str, version: u16, profile: &str) -> bool {
        protocol == axiom_pool_protocol::PROTOCOL && version == 1 && profile == PROFILE
    }
    fn populate_capabilities(&self, model: &mut ModelInfo) {
        let cfg = self.shared.current().ok();
        capabilities_for_direct(model, cfg.as_ref());
    }
    async fn establish(
        &self,
        model: &ModelInfo,
        policy: &TrustPolicy,
        cancel: CancellationToken,
    ) -> Result<Box<dyn VerifiedSession>> {
        self.supports(model)?;
        if !policy.is_valid_at(now())
            || !policy.require_nvidia_verified
            || !policy.require_model_binding
            || !policy.require_live_tls_binding
        {
            return Err(SecureClientError::attestation(
                "strict direct attestation policy required",
            ));
        }
        let (cfg, client) = self.active_client().await?;
        Self::require_model(&cfg, model)?;
        let started = std::time::Instant::now();
        let worker = client.prepare(&cancel).await.map_err(|error| {
            tracing::warn!(detail = %error, "direct attestation preflight failed");
            if cancel.is_cancelled() {
                SecureClientError::cancelled()
            } else if error
                .downcast_ref::<axiom_pool_client::direct::CapacityUnavailable>()
                .is_some()
            {
                exchange_error(&error, false, DirectOperation::Chat)
            } else {
                SecureClientError::attestation(
                    "AstreaAI workload attestation failed; no message was sent",
                )
            }
        })?;
        self.keep_warm();
        tracing::info!(
            elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            "direct session prepared"
        );
        let evidence = evidence(model, policy, &worker, worker.public_evidence());
        Ok(Box::new(Session {
            shared: Arc::clone(&self.shared),
            cfg,
            client,
            worker,
            evidence,
            model: model.clone(),
            policy: policy.clone(),
        }))
    }
}
struct Session {
    shared: Arc<crate::SharedDirectConfig>,
    cfg: DirectConfig,
    client: Arc<DirectClient>,
    worker: VerifiedWorker,
    evidence: SecurityEvidence,
    model: ModelInfo,
    policy: TrustPolicy,
}
impl sealed::Session for Session {}
#[async_trait]
impl VerifiedSession for Session {
    fn evidence(&self) -> &SecurityEvidence {
        &self.evidence
    }
    async fn complete(
        &mut self,
        request: InferenceRequest,
        cancel: CancellationToken,
    ) -> Result<InferenceResponse> {
        self.run(request, None, cancel).await
    }
    async fn stream(
        &mut self,
        request: InferenceRequest,
        events: mpsc::Sender<ProviderEvent>,
        cancel: CancellationToken,
    ) -> Result<InferenceResponse> {
        self.run(request, Some(events), cancel).await
    }
}
impl Session {
    async fn run(
        &mut self,
        request: InferenceRequest,
        events: Option<mpsc::Sender<ProviderEvent>>,
        cancel: CancellationToken,
    ) -> Result<InferenceResponse> {
        let started_at_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
            .to_string();
        request
            .validate()
            .map_err(|_| SecureClientError::capability("invalid direct request"))?;
        if request.model != self.model.id
            || !self.policy.is_valid_at(now())
            || (!request.tools.is_empty() && !self.model.supports_tools)
            || !self
                .model
                .supported_thinking_modes
                .contains(&request.thinking_mode)
            || request.sampling != SamplingParameters::default()
            || request.response_format != ResponseFormat::Text
            || request.reasoning_effort != ReasoningEffort::Medium
        {
            return Err(SecureClientError::capability(
                "direct worker request controls unsupported",
            ));
        }
        let mut messages = Vec::new();
        let mut input_image_pixels = 0u64;
        for m in request.messages {
            if (!m.images.is_empty() && !self.model.supports_images)
                || !m.files.is_empty()
                || ((!m.tool_calls.is_empty() || m.tool_call_id.is_some())
                    && !self.model.supports_tools)
                || (m.name.is_some() && m.role != ChatRole::Tool)
                || m.refusal.is_some()
                || m.reasoning_content.is_some()
            {
                return Err(SecureClientError::capability(
                    "direct worker request contains unsupported attachments or message fields",
                ));
            }
            let role = serde_json::to_value(m.role)
                .ok()
                .and_then(|v| v.as_str().map(str::to_owned))
                .ok_or_else(|| SecureClientError::capability("invalid direct message role"))?;
            let images = m
                .images
                .into_iter()
                .map(|image| {
                    axiom_pool_protocol::vision::InlineImage::from_upload(
                        &image.mime_type,
                        &image.data,
                    )
                    .map_err(|_| {
                        SecureClientError::capability(
                            "Image is invalid or exceeds the installed vision limits",
                        )
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            for image in &images {
                input_image_pixels = input_image_pixels
                    .checked_add(image.pixels())
                    .ok_or_else(|| SecureClientError::capability("Image pixel budget exceeded"))?;
            }
            messages.push(Message {
                role,
                content: m.content,
                images,
                tool_calls: m
                    .tool_calls
                    .into_iter()
                    .map(|call| axiom_pool_protocol::tools::ToolCall {
                        id: call.id,
                        kind: call.kind,
                        function: axiom_pool_protocol::tools::FunctionCall {
                            name: call.function.name,
                            arguments: call.function.arguments,
                        },
                    })
                    .collect(),
                tool_call_id: m.tool_call_id,
            });
        }
        let effort = if request.thinking_mode == ThinkingMode::Disabled {
            "none"
        } else {
            "medium"
        };
        let max_tokens = u64::from(request.max_output_tokens.unwrap_or(4096));
        if max_tokens > 4096 {
            return Err(SecureClientError::capability(
                "direct worker output limit is 4096 tokens",
            ));
        }
        let input = Input::Chat {
            messages,
            max_tokens,
            reasoning_effort: effort.into(),
            tools: request
                .tools
                .into_iter()
                .map(serde_json::to_value)
                .collect::<std::result::Result<_, _>>()
                .map_err(|_| SecureClientError::capability("invalid tool contract"))?,
        };
        let limits = Limits {
            context_tokens: 32768,
            output_tokens: max_tokens,
            input_bytes: request_input_budget(&input)?,
            output_bytes: 32 * 1024 * 1024,
            image_pixels: 0,
            image_steps: 0,
            input_image_pixels,
            video: None,
            deadline: now() + 180,
        };
        let subscribers = events.clone();
        let request_id = request.request_id.clone();
        if self.shared.current()? != self.cfg {
            return Err(SecureClientError::attestation(
                "direct configuration changed since attestation",
            ));
        }
        let (worker, output) = self
            .client
            .execute_with_options(
                input,
                limits,
                ExecutionOptions {
                    pinned: Some(&self.worker),
                    request_id: request_id.as_deref(),
                    ..ExecutionOptions::default()
                },
                move |frame| {
                    let events = subscribers.clone();
                    async move {
                        if let Some(events) = events {
                            let event = match frame.kind.as_str() {
                                "text_delta" => Some(ProviderEvent::TextDelta(
                                    frame.data["text"].as_str().unwrap_or_default().into(),
                                )),
                                "reasoning_delta" => Some(ProviderEvent::ReasoningDelta(
                                    frame.data["text"].as_str().unwrap_or_default().into(),
                                )),
                                _ => None,
                            };
                            if let Some(event) = event {
                                events
                                    .send(event)
                                    .await
                                    .map_err(|_| anyhow::anyhow!("subscriber closed"))?;
                            }
                        }
                        Ok(())
                    }
                },
                cancel.clone(),
            )
            .await
            .map_err(|error| {
                tracing::warn!(detail = %error, "direct attested exchange failed");
                exchange_error(&error, cancel.is_cancelled(), DirectOperation::Chat)
            })?;
        if !self.policy.is_valid_at(now()) {
            return Err(SecureClientError::attestation(
                "native trust policy expired before completion",
            ));
        }
        self.evidence = evidence(&self.model, &self.policy, &worker, worker.public_evidence());
        self.worker = worker;
        if let Some(timings) = &output.direct_timings {
            tracing::info!(timings=?timings,"direct request timing");
        }
        let tool_calls = output
            .tool_calls
            .into_iter()
            .map(|call| axiom_inference::ToolCall {
                id: call.id,
                kind: call.kind,
                function: axiom_inference::FunctionCall {
                    name: call.function.name,
                    arguments: call.function.arguments,
                },
            })
            .collect::<Vec<_>>();
        let receipt: axiom_pool_protocol::types::Receipt = axiom_pool_protocol::verify(
            &output.terminal.receipt,
            &ed25519_dalek::VerifyingKey::from_bytes(
                &axiom_pool_protocol::hex_bytes(&self.worker.identity().identity_key, 32)
                    .map_err(|_| SecureClientError::attestation("receipt signing key invalid"))?
                    .try_into()
                    .map_err(|_| SecureClientError::attestation("receipt signing key invalid"))?,
            )
            .map_err(|_| SecureClientError::attestation("receipt signing key invalid"))?,
            axiom_pool_protocol::RECEIPT_DOMAIN,
        )
        .map_err(|_| SecureClientError::attestation("chat receipt invalid"))?;
        let usage = output.terminal.usage;
        let accounting = axiom_inference::RequestUsage {
            request_id: receipt.binding.request_id,
            model_id: MODEL.into(),
            provider_id: ID.into(),
            context_window_tokens: Some(self.model.context_window_tokens),
            state: axiom_inference::InvocationState::Completed,
            completeness: axiom_inference::UsageCompleteness::Final,
            input_tokens: Some(usage.input_tokens.to_string()),
            cached_input_tokens: Some(usage.cached_input_tokens.to_string()),
            output_tokens: Some(usage.output_tokens.to_string()),
            reasoning_tokens: Some(usage.reasoning_tokens.to_string()),
            input_image_pixels: Some(usage.input_image_pixels.to_string()),
            cost_microusd: Some(output.billing.charge_microusd.to_string()),
            settled: output.billing.settled,
            response_verified: true,
            started_at_ms,
            finished_at_ms: Some(
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis()
                    .to_string(),
            ),
            finish_reason: Some(output.terminal.finish_reason.clone()),
            ..Default::default()
        };
        let finish = if output.terminal.finish_reason == "length" {
            FinishReason::Length
        } else if output.terminal.finish_reason == "tool_calls" {
            FinishReason::ToolCalls
        } else {
            FinishReason::Stop
        };
        if let Some(events) = events {
            for (index, call) in tool_calls.iter().enumerate() {
                events
                    .send(ProviderEvent::ToolCallDelta(
                        axiom_inference::ToolCallDelta {
                            index,
                            id: Some(call.id.clone()),
                            kind: Some(call.kind.clone()),
                            name: Some(call.function.name.clone()),
                            arguments: Some(call.function.arguments.clone()),
                        },
                    ))
                    .await
                    .map_err(|_| SecureClientError::cancelled())?;
            }
            for event in [
                ProviderEvent::SecurityEvidence(Box::new(self.evidence.clone())),
                ProviderEvent::Usage {
                    input_tokens: usage.input_tokens,
                    output_tokens: usage.output_tokens,
                },
                ProviderEvent::ResponseVerified,
                ProviderEvent::Accounting(Box::new(accounting)),
            ] {
                events
                    .send(event)
                    .await
                    .map_err(|_| SecureClientError::cancelled())?;
            }
        }
        let reasoning = if output.reasoning.is_empty() {
            None
        } else {
            Some(output.reasoning)
        };
        Ok(InferenceResponse {
            assistant: AssistantTurn {
                text: output.text,
                reasoning: reasoning.clone(),
                tool_calls,
            },
            reasoning,
            refusal: None,
            usage: Usage {
                input_tokens: usage.input_tokens,
                output_tokens: usage.output_tokens,
                total_tokens: usage.input_tokens + usage.output_tokens,
            },
            finish_reason: Some(finish),
        })
    }
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |v| v.as_secs())
}
fn evidence(
    model: &ModelInfo,
    policy: &TrustPolicy,
    worker: &VerifiedWorker,
    document: Option<serde_json::Value>,
) -> SecurityEvidence {
    SecurityEvidence {
        state: SecurityState::Verified,
        provider_id: ID.into(),
        model_id: model.id.clone(),
        attestation_protocol: PROFILE.into(),
        e2ee_protocol: axiom_pool_protocol::PROTOCOL.into(),
        e2ee_encryption_version: 1,
        trust_policy_version: format!(
            "{} / direct policy {}",
            policy.version,
            worker.policy_sequence()
        ),
        verified_at_unix_seconds: worker.verified_at(),
        attestation_generation: Some(worker.generation()),
        hard_expires_at_unix_seconds: Some(worker.expires_at().min(policy.expires_at_unix_seconds)),
        model_key_fingerprint: axiom_pool_protocol::sha256(
            hex::decode(&worker.identity().encryption_key).unwrap_or_default(),
        ),
        tls_spki_fingerprint: None,
        checks: [
            ("cpu_tee", "AMD SEV-SNP"),
            ("nvidia_gpu", "NVIDIA confidential GPU"),
            ("worker_binding", "Measured workload and worker keys"),
            ("model_binding", "Verified model inventory"),
            ("tls_binding", "CPU-bound TLS certificate"),
        ]
        .into_iter()
        .map(|(id, label)| EvidenceCheck {
            id: id.into(),
            label: label.into(),
            status: "verified".into(),
            passed: true,
        })
        .collect(),
        provider_claims: [
            ("worker_id", worker.identity().worker_id.clone()),
            ("worker_boot_id", worker.identity().boot_id.clone()),
            (
                "model_manifest_sha256",
                worker.identity().model_manifest.clone(),
            ),
            (
                "deployment_digest",
                worker.identity().deployment_digest.clone(),
            ),
        ]
        .into_iter()
        .map(|(name, value)| EvidenceClaim {
            name: name.into(),
            value,
        })
        .collect(),
        workload_manifest: document.map(|v| v.to_string()),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn qualified_video_ratios_select_exact_area_and_duration() {
        use axiom_inference::VideoAspectRatio::{
            FourThree, Landscape, Portrait, Square, ThreeFour, ThreeTwo, TwoThree,
        };
        use axiom_pool_protocol::video::VideoPreset;
        for (ratio, width, height) in [
            (Square, 768, 768),
            (Portrait, 576, 1024),
            (Landscape, 1024, 576),
            (FourThree, 896, 672),
            (ThreeFour, 672, 896),
            (ThreeTwo, 960, 640),
            (TwoThree, 640, 960),
        ] {
            let spec = super::video_preset(VideoPreset::ALL_FIVE_SECOND, ratio, Some(5))
                .unwrap()
                .spec();
            assert_eq!(
                (spec.width, spec.height, spec.frames, spec.fps),
                (width, height, 120, 24)
            );
            assert_eq!(width % 32, 0);
            assert_eq!(height % 32, 0);
            assert!((768 * 768..=960 * 640).contains(&(spec.width * spec.height)));
        }
        // A v2 worker (only 1:1, 16:9, 9:16) must reject v3 aspect ratios fail-closed.
        assert!(super::video_preset(VideoPreset::V2_MULTI_ASPECT, FourThree, Some(5)).is_err());
        assert!(super::video_preset(VideoPreset::V2_MULTI_ASPECT, ThreeTwo, Some(5)).is_err());
        assert_eq!(
            super::video_preset(&[VideoPreset::H3Ref2va768V1], Square, None)
                .unwrap()
                .spec()
                .frames,
            124
        );
        assert!(super::video_preset(&[VideoPreset::H3Ref2va768V1], Landscape, None).is_err());
        assert!(super::video_preset(&[VideoPreset::H3Ref2va768V1], Portrait, None).is_err());
        assert!(super::video_preset(&[VideoPreset::H3Ref2va768V1], Square, Some(5)).is_err());
        assert!(super::video_preset(VideoPreset::ALL_FIVE_SECOND, Portrait, Some(10)).is_err());
    }

    use super::*;
    use crate::SecureClientConfig;

    fn progress_frame(kind: &str, steps: u64) -> axiom_pool_protocol::frames::Frame {
        axiom_pool_protocol::frames::Frame {
            protocol: axiom_pool_protocol::PROTOCOL.into(),
            binding_sha256: "00".repeat(32),
            request_wire_sha256: "11".repeat(32),
            sequence: 0,
            kind: kind.into(),
            data: serde_json::to_value(axiom_pool_protocol::types::Usage {
                image_steps: steps,
                ..Default::default()
            })
            .unwrap(),
        }
    }

    #[test]
    fn authenticated_video_steps_advance_until_the_manifest() {
        use axiom_inference::{VideoGenerationProgress, VideoGenerationStage};
        let mut previous = Some(VideoGenerationProgress::queued(None));
        for (step, expected) in [(0, 1), (1, 12), (4, 48), (8, 95)] {
            let mut frame = progress_frame("video_progress", 0);
            frame.data = serde_json::json!({"provisional":true,"step":step,"steps":8});
            let update = video_progress(&frame, 8, previous).unwrap().unwrap();
            assert_eq!(update.stage, VideoGenerationStage::Generating);
            assert_eq!(update.percent, expected);
            previous = Some(update);
        }
        assert!(
            video_progress(&progress_frame("usage", 0), 8, previous)
                .unwrap()
                .is_none()
        );
        let finishing = video_progress(&progress_frame("video_manifest", 0), 8, previous)
            .unwrap()
            .unwrap();
        assert_eq!(finishing.stage, VideoGenerationStage::Finishing);
        assert_eq!(finishing.percent, 99);
        for (step, total) in [(5, 8), (9, 8), (8, 3)] {
            let mut frame = progress_frame("video_progress", 0);
            frame.data = serde_json::json!({"provisional":true,"step":step,"steps":total});
            assert!(video_progress(&frame, 8, previous).is_err());
        }
        // v3 2-pass video uses 11 total steps (8 base + 3 upscale).
        let mut prev_v3 = Some(VideoGenerationProgress::queued(None));
        for (step, expected) in [(0, 1), (8, 69), (11, 95)] {
            let mut frame = progress_frame("video_progress", 0);
            frame.data = serde_json::json!({"provisional":true,"step":step,"steps":11});
            let update = video_progress(&frame, 11, prev_v3).unwrap().unwrap();
            assert_eq!(update.percent, expected);
            prev_v3 = Some(update);
        }
    }

    #[test]
    fn image_step_usage_advances_without_claiming_completion() {
        use axiom_inference::{ImageGenerationProgress, ImageGenerationStage, VideoQueueEstimate};
        let mut previous = Some(ImageGenerationProgress::queued(Some(VideoQueueEstimate {
            position: 2,
            estimated_wait_seconds: Some(30),
        })));
        for kind in ["accepted", "heartbeat"] {
            assert!(
                image_progress(&progress_frame(kind, 0), 8, previous)
                    .unwrap()
                    .is_none()
            );
        }
        for (kind, steps, expected) in [
            ("usage", 0, 1),
            ("usage", 2, 24),
            ("usage", 2, 24),
            ("usage", 5, 59),
            ("usage", 8, 95),
            ("image_manifest", 0, 99),
        ] {
            let update = image_progress(&progress_frame(kind, steps), 8, previous)
                .unwrap()
                .unwrap();
            assert_eq!(update.percent, expected);
            assert!(update.queue.is_none());
            assert_eq!(
                update.stage,
                if expected == 99 {
                    ImageGenerationStage::Finishing
                } else {
                    ImageGenerationStage::Generating
                }
            );
            previous = Some(update);
        }
        assert!(
            image_progress(&progress_frame("heartbeat", 0), 8, previous)
                .unwrap()
                .is_none()
        );
        assert!(image_progress(&progress_frame("usage", 8), 8, previous).is_err());
        // 25-step Quality/Ultra image progress reaches 95% at step 25.
        let mut prev_hq = None;
        for (step, expected) in [(0, 1), (12, 46), (25, 95)] {
            let update = image_progress(&progress_frame("usage", step), 25, prev_hq)
                .unwrap()
                .unwrap();
            assert_eq!(update.percent, expected);
            prev_hq = Some(update);
        }
        assert!(image_progress(&progress_frame("usage", 26), 25, None).is_err());
    }

    #[test]
    fn image_step_usage_rejects_invalid_or_reversed_counters() {
        let previous = image_progress(&progress_frame("usage", 4), 8, None).unwrap();
        assert!(image_progress(&progress_frame("usage", 2), 8, previous).is_err());
        assert!(image_progress(&progress_frame("usage", 9), 8, None).is_err());
        let mut frame = progress_frame("usage", 0);
        frame.data["image_steps"] = serde_json::json!(1.5);
        assert!(image_progress(&frame, 8, None).is_err());
    }

    fn text_input(text: &str) -> Input {
        Input::Chat {
            messages: vec![Message::text("user", text)],
            max_tokens: 128,
            reasoning_effort: "medium".into(),
            tools: vec![],
        }
    }

    #[test]
    fn ordinary_direct_chat_fits_the_existing_account_api_byte_limit() {
        // Production's older reservation schema permits 36 MiB. The previous
        // unconditional 144 MiB grant was rejected even for this tiny request.
        let budget = request_input_budget(&text_input("Reply with just the word OK.")).unwrap();
        assert_eq!(budget, 1024 * 1024);
        assert!(budget <= 36 * 1024 * 1024);
    }

    #[test]
    fn direct_byte_budget_includes_nested_escaping_and_scales_below_the_protocol_ceiling() {
        let input = text_input(&"\"\\\n\0".repeat(250_000));
        let escaped_input = serde_json::to_vec(&serde_json::to_string(&input).unwrap()).unwrap();
        let budget = request_input_budget(&input).unwrap();
        assert!(budget > u64::try_from(escaped_input.len()).unwrap());
        assert!(budget <= 36 * 1024 * 1024);
        assert!(budget < u64::try_from(axiom_pool_protocol::MAX_REQUEST).unwrap());
        let mut bigger = Input::Chat {
            messages: (0..20)
                .map(|_| Message::text("user", "a".repeat(2 * 1024 * 1024)))
                .collect(),
            max_tokens: 128,
            reasoning_effort: "medium".into(),
            tools: vec![],
        };
        let budget = request_input_budget(&bigger).unwrap();
        assert!(budget > 36 * 1024 * 1024);
        assert!(budget <= u64::try_from(axiom_pool_protocol::MAX_REQUEST).unwrap());
        if let Input::Chat { messages, .. } = &mut bigger {
            for message in messages {
                message.content = "\\".repeat(2 * 1024 * 1024);
            }
        }
        assert!(request_input_budget(&bigger).is_err());
    }

    #[test]
    fn direct_budgets_cover_real_signed_envelopes_for_chat_vision_and_images() {
        use axiom_pool_protocol::{crypto::Identity, test_support::Fixture, types::Operation};
        let fixture = Fixture::new();
        let crypto = Identity::from_bytes(&[10; 32]).unwrap();
        let mut vision_message = Message::text("user", "Describe this image.");
        vision_message.images.push(fixture.image());
        let inputs = [
            text_input(&"\"\\\n\0".repeat(250_000)),
            Input::Chat {
                messages: vec![vision_message],
                max_tokens: 128,
                reasoning_effort: "medium".into(),
                tools: vec![],
            },
            Input::Image {
                prompt: "A blue square".into(),
                references: vec![fixture.image()],
                uncensored: true,
                width: 1536,
                height: 1536,
                steps: 8,
                seed: 1,
            },
        ];
        for input in inputs {
            let instant = now();
            let budget = request_input_budget(&input).unwrap();
            let mut grant = fixture.grant("synthetic-canary", instant);
            grant.binding.limits.input_bytes = budget;
            match &input {
                Input::Image {
                    references,
                    width,
                    height,
                    ..
                } => {
                    grant.binding.operation = Operation::Image;
                    grant.binding.limits.image_pixels = u64::from(*width) * u64::from(*height);
                    grant.binding.limits.input_image_pixels = references
                        .iter()
                        .map(axiom_pool_protocol::vision::InlineImage::pixels)
                        .sum();
                }
                Input::Chat { messages, .. } => {
                    grant.binding.limits.input_image_pixels = messages
                        .iter()
                        .flat_map(|message| &message.images)
                        .map(axiom_pool_protocol::vision::InlineImage::pixels)
                        .sum();
                }
                Input::Video {
                    references, preset, ..
                } => {
                    grant.binding.operation = Operation::Video;
                    grant.binding.limits.video = Some(preset.spec());
                    grant.binding.limits.input_image_pixels = references
                        .iter()
                        .map(axiom_pool_protocol::vision::InlineImage::pixels)
                        .sum();
                }
            }
            input.validate(&grant.binding).unwrap();
            grant
                .validate(&grant.issuer, &fixture.worker, instant, true)
                .unwrap();
            let (sealed, _, _) = fixture.request_input(&grant, input, instant);
            let (plaintext, _) = crypto.open(&sealed).unwrap();
            assert!(u64::try_from(plaintext.len()).unwrap() <= budget);
            assert!(budget <= 36 * 1024 * 1024);
        }
    }

    #[test]
    fn only_a_typed_authenticated_refusal_becomes_a_terminal_busy_error() {
        let error = anyhow::Error::new(axiom_pool_protocol::frames::Rejection {
            code: "WORKER_BUSY".into(),
            retry_after_secs: 2,
        });
        let busy = exchange_error(&error, false, DirectOperation::Chat);
        assert_eq!(busy.code(), crate::error::SecureErrorCode::RateLimited);
        assert!(!busy.retryable());
        assert!(busy.retry_at().is_some());
        let untrusted = exchange_error(
            &anyhow::anyhow!("WORKER_BUSY"),
            false,
            DirectOperation::Chat,
        );
        assert_eq!(
            untrusted.code(),
            crate::error::SecureErrorCode::AttestationRejected
        );
        let cancelled = exchange_error(&error, true, DirectOperation::Chat);
        assert_eq!(cancelled.code(), crate::error::SecureErrorCode::Cancelled);

        let context = anyhow::Error::new(axiom_pool_protocol::frames::Rejection {
            code: "CONTEXT_LENGTH_EXCEEDED".into(),
            retry_after_secs: 0,
        });
        let chat_ctx = exchange_error(&context, false, DirectOperation::Chat);
        assert_eq!(
            chat_ctx.kind(),
            axiom_inference::ProviderFailureKind::InvalidRequest
        );
        assert_eq!(
            chat_ctx.code(),
            crate::error::SecureErrorCode::ContextLengthExceeded
        );
        assert!(!chat_ctx.retryable());
        assert_eq!(chat_ctx.retry_at(), None);

        let image_ctx = exchange_error(&context, false, DirectOperation::Image);
        assert_ne!(
            image_ctx.kind(),
            axiom_inference::ProviderFailureKind::InvalidRequest
        );
    }

    #[test]
    fn free_tier_limit_maps_without_retryable_flag_before_capacity_unavailable() {
        for (kind, expected) in [
            (
                axiom_pool_client::FreeTierLimitKind::LifetimeImage,
                crate::error::SecureErrorCode::FreeLifetimeImageLimit,
            ),
            (
                axiom_pool_client::FreeTierLimitKind::LifetimeVideo,
                crate::error::SecureErrorCode::FreeLifetimeVideoLimit,
            ),
            (
                axiom_pool_client::FreeTierLimitKind::ConcurrentChat,
                crate::error::SecureErrorCode::FreeConcurrentChatLimit,
            ),
            (
                axiom_pool_client::FreeTierLimitKind::ConcurrentImage,
                crate::error::SecureErrorCode::FreeConcurrentImageLimit,
            ),
            (
                axiom_pool_client::FreeTierLimitKind::ConcurrentVideo,
                crate::error::SecureErrorCode::FreeConcurrentVideoLimit,
            ),
            (
                axiom_pool_client::FreeTierLimitKind::MediaTier,
                crate::error::SecureErrorCode::FreeMediaTierRequired,
            ),
        ] {
            let error = anyhow::Error::new(axiom_pool_client::FreeTierLimit {
                kind,
                retry_at: Some(1_791_849_600),
            });
            let mapped = exchange_error(&error, false, DirectOperation::Chat);
            assert_eq!(mapped.code(), expected);
            assert_eq!(mapped.retry_at(), None);
            assert!(!mapped.retryable());
        }
    }

    #[test]
    fn transport_backpressure_never_claims_the_request_was_not_dispatched() {
        let error = anyhow::Error::new(axiom_pool_client::direct::CapacityUnavailable::Exchange);
        let mapped = exchange_error(&error, false, DirectOperation::Chat);
        assert_eq!(mapped.code(), crate::error::SecureErrorCode::RateLimited);
        assert!(!mapped.retryable());
        assert!(mapped.safe_detail().contains("did not complete"));
        assert!(!mapped.safe_detail().contains("not started"));
    }

    #[test]
    fn worker_http_403_exchange_rejection_maps_to_model_unavailable_not_attestation_rejected() {
        let error = anyhow::Error::new(ExchangeRejected { status: 403 });
        for op in [
            DirectOperation::Chat,
            DirectOperation::Image,
            DirectOperation::Video,
        ] {
            let mapped = exchange_error(&error, false, op);
            assert_eq!(
                mapped.code(),
                crate::error::SecureErrorCode::ModelUnavailable
            );
            assert!(!mapped.retryable());
            assert!(mapped.safe_detail().contains("did not complete"));
            assert!(!mapped.safe_detail().contains("not started"));
        }
    }

    #[test]
    fn upload_expired_maps_to_stream_timeout_and_operation_messages_stay_distinct() {
        let expired = anyhow::Error::new(UploadExpired { elapsed_secs: 72 });
        for op in [
            DirectOperation::Chat,
            DirectOperation::Image,
            DirectOperation::Video,
        ] {
            let mapped = exchange_error(&expired, false, op);
            assert_eq!(mapped.code(), crate::error::SecureErrorCode::StreamTimeout);
            assert!(!mapped.retryable());
            assert!(mapped.safe_detail().contains("timed out"));
            assert!(mapped.safe_detail().contains("did not complete"));
            assert!(!mapped.safe_detail().contains("not started"));
        }

        let untrusted = anyhow::anyhow!("incomplete stream");
        let chat_msg = exchange_error(&untrusted, false, DirectOperation::Chat);
        assert!(
            chat_msg
                .safe_detail()
                .starts_with("AstreaAI response incomplete")
        );
        let image_msg = image_error(anyhow::anyhow!("incomplete stream"), false);
        assert!(image_msg.safe_detail().contains("AstreaAI image response"));
        let video_msg = video_error(anyhow::anyhow!("incomplete stream"), false);
        assert!(video_msg.safe_detail().contains("AstreaAI video response"));
        assert!(!video_msg.safe_detail().contains("image"));
    }

    #[tokio::test(start_paused = true)]
    async fn image_queue_waits_through_preparation_backpressure_and_worker_refusals() {
        let cancel = CancellationToken::new();
        let start = Instant::now();
        let mut attempts = 0;
        let result = wait_for_media_capacity(
            MediaKind::Image,
            start + IMAGE_ADMISSION_WAIT,
            &cancel,
            || {
                attempts += 1;
                std::future::ready(match attempts {
                    1 => Err(CapacityUnavailable::Preparation.into()),
                    2 => Err(Rejection {
                        code: "QUEUE_TIMEOUT".into(),
                        retry_after_secs: 3,
                    }
                    .into()),
                    _ => Ok("completed"),
                })
            },
        )
        .await;
        assert_eq!(result.unwrap(), "completed");
        assert_eq!(attempts, 3);
        assert_eq!(start.elapsed(), Duration::from_secs(5));
    }

    #[tokio::test(start_paused = true)]
    async fn image_queue_does_not_retry_an_exchange_or_untyped_failure() {
        for error in [
            CapacityUnavailable::Exchange.into(),
            anyhow::anyhow!("WORKER_BUSY"),
        ] {
            let cancel = CancellationToken::new();
            let mut first_error = Some(error);
            let result = wait_for_media_capacity(
                MediaKind::Image,
                Instant::now() + IMAGE_ADMISSION_WAIT,
                &cancel,
                || std::future::ready(Err::<(), _>(first_error.take().expect("single attempt"))),
            )
            .await;
            assert!(result.is_err());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn image_admission_wait_stops_on_cancellation_or_deadline() {
        let cancel = CancellationToken::new();
        let mut attempts = 0;
        let attempt = || {
            attempts += 1;
            std::future::ready(Err::<(), _>(CapacityUnavailable::Preparation.into()))
        };
        let (result, ()) = tokio::join!(
            wait_for_media_capacity(
                MediaKind::Image,
                Instant::now() + IMAGE_ADMISSION_WAIT,
                &cancel,
                attempt
            ),
            async {
                tokio::time::sleep(Duration::from_secs(1)).await;
                cancel.cancel();
            }
        );
        assert_eq!(result.unwrap_err().to_string(), "cancelled");
        assert_eq!(attempts, 1);

        let cancel = CancellationToken::new();
        let result = wait_for_media_capacity(
            MediaKind::Image,
            Instant::now() + Duration::from_secs(1),
            &cancel,
            || {
                attempts += 1;
                std::future::ready(Err::<(), _>(CapacityUnavailable::Preparation.into()))
            },
        )
        .await;
        assert!(result.unwrap_err().is::<CapacityUnavailable>());
        assert_eq!(attempts, 2);
    }

    #[test]
    fn paid_limit_codes_are_preserved_without_retrying() {
        use axiom_pool_client::{AccountConcurrencyLimit, ConcurrencyOperation};
        for (operation, expected) in [
            (ConcurrencyOperation::Chat, "CONCURRENT_CHAT_LIMIT"),
            (ConcurrencyOperation::Image, "CONCURRENT_IMAGE_LIMIT"),
            (ConcurrencyOperation::Video, "CONCURRENT_VIDEO_LIMIT"),
        ] {
            let error = anyhow::Error::new(AccountConcurrencyLimit {
                operation,
                tier: None,
                limit: None,
            });
            let failure = exchange_error(&error, false, DirectOperation::Chat);
            assert_eq!(failure.code().as_str(), expected);
            assert!(!failure.retryable());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn queue_position_is_polled_for_thirty_minutes() {
        let cancel = CancellationToken::new();
        let started = Instant::now();
        let mut polls = 0;
        let result = wait_for_media_capacity(
            MediaKind::Image,
            started + IMAGE_ADMISSION_WAIT,
            &cancel,
            || {
                polls += 1;
                std::future::ready(Err::<(), _>(CapacityUnavailable::QueuedImage.into()))
            },
        )
        .await;
        assert!(matches!(
            result.unwrap_err().downcast_ref::<CapacityUnavailable>(),
            Some(CapacityUnavailable::QueuedImage)
        ));
        assert_eq!(started.elapsed(), Duration::from_secs(1800));
        assert_eq!(polls, 360);
    }

    fn installed() -> SecureClientConfig {
        let fixture_root = std::env::temp_dir();
        let mut config = SecureClientConfig::new("https://127.0.0.1:9443").unwrap();
        config.direct = Some(
            serde_json::from_value(serde_json::json!({
                "origin":"https://worker.example:8443", "connect_ip":null,
                "model_manifest":"aa".repeat(32), "issuer_key_file":fixture_root.join("axiom-test-operator.pem"),
                "verifier":{"binary":fixture_root.join("axiom-test-verifier"), "binary_sha256":"bb".repeat(32),
                    "publisher_key":"cc".repeat(32), "minimum_policy_sequence":10}
            }))
            .unwrap(),
        );
        config
    }

    fn make_provider(config: &SecureClientConfig) -> Arc<dyn SecureProvider> {
        let shared = config.build_shared_direct_config().unwrap();
        provider(
            shared,
            &Arc::new(ApiCredential::new("synthetic")),
            config.client_kind,
        )
        .unwrap()
        .unwrap()
    }

    #[test]
    fn vendored_account_errors_match_the_shipped_identity() {
        assert_eq!(
            axiom_pool_client::AuthenticationRejected.to_string(),
            "Your Astrea AI session is no longer valid. Sign in again."
        );
        assert_eq!(
            axiom_pool_client::InsufficientCredit.to_string(),
            "Insufficient balance. Top up your Astrea AI balance to continue."
        );
    }

    #[test]
    fn installed_direct_contract_rejects_catalog_substitution() {
        let config = installed();
        let provider = make_provider(&config);
        let model = models(&config).remove(0);
        assert!(provider.supports(&model).is_ok());
        assert!(model.supports_streaming && !model.supports_tools && !model.supports_images);
        for altered in [
            ModelInfo {
                supports_images: true,
                ..model.clone()
            },
            ModelInfo {
                provider_base_url: "https://attacker.example".into(),
                ..model.clone()
            },
            ModelInfo {
                upstream_model: "dd".repeat(32),
                ..model.clone()
            },
            ModelInfo {
                attestation_protocol: "unqualified-gpu-v1".into(),
                ..model.clone()
            },
            ModelInfo {
                e2ee_encryption_version: 2,
                ..model.clone()
            },
            ModelInfo {
                max_output_tokens: 8192,
                ..model.clone()
            },
        ] {
            assert!(provider.supports(&altered).is_err());
        }
    }

    #[test]
    fn vision_requires_local_installation_and_never_advertises_tools_or_files() {
        let mut config = installed();
        assert!(!models(&config)[0].supports_images);
        config.direct.as_mut().unwrap().vision = true;
        let model = models(&config).remove(0);
        assert!(model.supports_images);
        assert!(!model.supports_tools && !model.supports_parallel_tools);
        assert!(model.file_mime_types.is_empty());
        assert!(make_provider(&config).supports(&model).is_ok());
    }

    #[test]
    fn tool_capability_requires_the_installed_contract() {
        let mut config = installed();
        let legacy = models(&config).remove(0);
        config.direct.as_mut().unwrap().tools = true;
        let model = models(&config).remove(0);
        assert!(model.supports_tools);
        let configured = make_provider(&config);
        assert!(configured.supports(&model).is_ok());
        assert!(configured.supports(&legacy).is_err());
    }

    #[test]
    fn media_only_direct_installation_hides_chat_while_enabling_image_and_video() {
        let mut config = installed();
        {
            let direct = config.direct.as_mut().unwrap();
            direct.chat = false;
            direct.vision = false;
            direct.tools = false;
            direct.image_generation = true;
            direct.video_generation = true;
        }
        assert!(models(&config).is_empty());
        let direct = config.direct.as_ref().unwrap();
        assert!(installed_image_policy_for(direct).is_ok());
        let video_policy = installed_video_policy_for(direct).unwrap();
        assert_eq!(video_policy.preset, "h3-ref2va-768-v1");
        assert_eq!(video_policy.max_references, 2);
        let configured = make_provider(&config);
        let stale_qwen = models(&installed()).remove(0);
        assert!(configured.supports(&stale_qwen).is_err());
    }

    #[test]
    fn direct_image_contract_defaults_to_1536_square_and_keeps_legacy_sizes() {
        let runtime = direct_image_runtime();
        runtime.validate().unwrap();
        assert!(runtime.image.lora.is_none());
        assert!(runtime.image.uncensored_models.is_empty());
        assert_eq!(runtime.image.max_references, 5);
        assert!(runtime.references_use_default_size());
        let size = runtime
            .generation_dimensions(&runtime.image.default_aspect_ratio)
            .unwrap();
        assert_eq!((size.width, size.height), (1536, 1536));
        assert_eq!(runtime.image.max_pixels, 2048 * 2048);
        assert!(runtime.image.aspect_ratios.contains(&"2:3".into()));
        let config = installed();
        assert!(
            models(&config)
                .iter()
                .all(|model| model.has_tag(axiom_inference::UNCENSORED_MODEL_TAG))
        );
        assert!(models(&config).iter().all(|model| {
            model.has_tag("fast")
                && model
                    .tags
                    .windows(2)
                    .all(|pair| (pair[0].position, &pair[0].id) < (pair[1].position, &pair[1].id))
        }));
    }

    #[tokio::test]
    async fn image_installation_flags_are_required_before_network_or_key_access() {
        let config = installed();
        let configured = make_provider(&config);
        assert!(
            configured
                .image_capabilities(&TrustPolicy::default(), CancellationToken::new())
                .await
                .unwrap_err()
                .safe_detail()
                .contains("not enabled")
        );
        assert!(
            configured
                .video_capabilities(&TrustPolicy::default(), CancellationToken::new())
                .await
                .unwrap_err()
                .safe_detail()
                .contains("not enabled")
        );
    }

    #[tokio::test]
    async fn image_requests_keep_chat_provider_independent_of_the_image_installation() {
        let config = installed();
        let configured = make_provider(&config);
        for chat_model_id in [MODEL, "tinfoil-deepseek-v4-1-flash", "glm-5-3-flash"] {
            let error = configured
                .image_request(
                    &TrustPolicy::default(),
                    axiom_inference::ImageGenerationRequest {
                        chat_model_id,
                        prompt: "A dog in a garden",
                        references: &[],
                        dimensions: None,
                        quality: None,
                        allow_long_queue: true,
                    },
                    false,
                    None,
                    CancellationToken::new(),
                )
                .await
                .unwrap_err();
            assert!(
                error.safe_detail().contains("not enabled"),
                "{chat_model_id} must reach image-installation validation: {}",
                error.safe_detail()
            );
        }
    }

    #[tokio::test]
    async fn image_requests_reject_invalid_chat_identity_before_key_access() {
        let config = installed();
        let configured = make_provider(&config);
        for chat_model_id in ["", " ", "near\nmodel", &"a".repeat(257)] {
            let error = configured
                .image_request(
                    &TrustPolicy::default(),
                    axiom_inference::ImageGenerationRequest {
                        chat_model_id,
                        prompt: "A dog",
                        references: &[],
                        dimensions: None,
                        quality: None,
                        allow_long_queue: true,
                    },
                    false,
                    None,
                    CancellationToken::new(),
                )
                .await
                .unwrap_err();
            assert!(error.safe_detail().contains("valid chat model"));
        }
    }

    #[tokio::test]
    async fn unchanged_media_admission_preserves_only_offered_queue_deadlines() {
        let dir = tempfile::tempdir().unwrap();
        let shared = crate::providers::direct_config::tests::media_fixture(
            &dir.path().join("direct.json"),
            now() + 600,
        );
        let cfg = shared.current().unwrap();
        let policy = TrustPolicy::default();
        for kind in [MediaKind::Image, MediaKind::Video] {
            let admission = MediaAdmission {
                kind,
                shared: &shared,
                cfg: &cfg,
                policy: &policy,
            };
            let until = Some(Instant::now() + IMAGE_ADMISSION_WAIT);
            for (deadline, ready) in [(None, false), (until, false), (until, true)] {
                let result = admission
                    .run(
                        deadline,
                        &CancellationToken::new(),
                        || async {
                            assert!(deadline.is_some());
                            Ok(if ready {
                                QueueStatus::Ready
                            } else {
                                QueueStatus::Disabled
                            })
                        },
                        || async { Ok(()) },
                        |offer| async move { Ok(offer) },
                    )
                    .await
                    .unwrap();
                assert_eq!(result, if ready { deadline } else { None });
            }
        }
    }

    async fn expired_in_queue(kind: MediaKind) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("direct.json");
        let expiry = now() + 3;
        let shared = crate::providers::direct_config::tests::media_fixture(&path, expiry);
        let cfg = shared.current().unwrap();
        let policy = TrustPolicy::default();
        let admission = MediaAdmission {
            kind,
            shared: &shared,
            cfg: &cfg,
            policy: &policy,
        };
        let queued = std::cell::Cell::new(false);
        let error = admission
            .run::<(), (), _, _, _>(
                Some(Instant::now() + IMAGE_ADMISSION_WAIT),
                &CancellationToken::new(),
                || async {
                    queued.set(true);
                    while now() < expiry {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                    Ok(QueueStatus::Ready)
                },
                || async { panic!("connected to an expired worker") },
                |_| async { panic!("dispatched after expiry") },
            )
            .await
            .unwrap_err();
        assert!(queued.get());
        assert!(
            error
                .downcast_ref::<SecureClientError>()
                .unwrap()
                .safe_detail()
                .contains("expired")
        );
    }

    #[tokio::test]
    async fn image_ready_after_signed_config_expiry() {
        expired_in_queue(MediaKind::Image).await;
    }

    #[tokio::test]
    async fn video_ready_after_signed_config_expiry() {
        expired_in_queue(MediaKind::Video).await;
    }

    async fn concurrent_floor_change(kind: MediaKind) {
        for during_prepare in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("direct.json");
            let shared = crate::providers::direct_config::tests::media_fixture(&path, now() + 600);
            let cfg = shared.current().unwrap();
            assert_eq!(cfg.verifier.minimum_policy_sequence, 25);
            let policy = TrustPolicy::default();
            let admission = MediaAdmission {
                kind,
                shared: &shared,
                cfg: &cfg,
                policy: &policy,
            };
            let advance = || {
                let mut raised = cfg.clone();
                raised.verifier.minimum_policy_sequence = 30;
                crate::SharedDirectConfig::new(raised, Some(path.clone()), 64 * 1024).unwrap();
            };
            let attempts = std::cell::Cell::new(0);
            let error = admission
                .run::<(), (), _, _, _>(
                    Some(Instant::now() + VIDEO_ADMISSION_WAIT),
                    &CancellationToken::new(),
                    || async {
                        attempts.set(attempts.get() + 1);
                        if attempts.get() == 1 {
                            return Ok(QueueStatus::Waiting {
                                recheck: false,
                                position: None,
                                estimated_wait_seconds: None,
                            });
                        }
                        if !during_prepare {
                            advance();
                        }
                        Ok(QueueStatus::Ready)
                    },
                    || async {
                        assert!(during_prepare, "prepared with superseded policy");
                        advance();
                        Ok(())
                    },
                    |_| async { panic!("dispatched with superseded policy") },
                )
                .await
                .unwrap_err();
            assert_eq!(attempts.get(), 2);
            assert!(
                error
                    .downcast_ref::<SecureClientError>()
                    .unwrap()
                    .safe_detail()
                    .contains("configuration changed")
            );
            assert_eq!(
                shared.current().unwrap().verifier.minimum_policy_sequence,
                30
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn head_of_line_recheck_polls_again_promptly_within_the_deadline() {
        for kind in [MediaKind::Image, MediaKind::Video] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("direct.json");
            let shared = crate::providers::direct_config::tests::media_fixture(&path, now() + 600);
            let cfg = shared.current().unwrap();
            let policy = TrustPolicy::default();
            let admission = MediaAdmission {
                kind,
                shared: &shared,
                cfg: &cfg,
                policy: &policy,
            };
            let waiting = |recheck| QueueStatus::Waiting {
                recheck,
                position: Some(1),
                estimated_wait_seconds: None,
            };

            let started = Instant::now();
            let polls = std::cell::RefCell::new(Vec::new());
            admission
                .run(
                    Some(started + IMAGE_ADMISSION_WAIT),
                    &CancellationToken::new(),
                    || async {
                        let mut polls = polls.borrow_mut();
                        polls.push(started.elapsed());
                        Ok(match polls.len() {
                            1 | 2 => waiting(true),
                            3 => waiting(false),
                            _ => QueueStatus::Ready,
                        })
                    },
                    || async { Ok(()) },
                    |_| async { Ok(()) },
                )
                .await
                .unwrap();
            assert_eq!(
                *polls.borrow(),
                [0, 100, 200, 5200].map(Duration::from_millis)
            );

            let started = Instant::now();
            let error = admission
                .run::<(), (), _, _, _>(
                    Some(started + Duration::from_secs(1)),
                    &CancellationToken::new(),
                    || async { Ok(waiting(true)) },
                    || async { panic!("prepared without a turn") },
                    |_| async { panic!("dispatched without a turn") },
                )
                .await
                .unwrap_err();
            assert_eq!(started.elapsed(), Duration::from_secs(1));
            assert!(matches!(
                (kind, error.downcast_ref()),
                (MediaKind::Image, Some(CapacityUnavailable::QueuedImage))
                    | (MediaKind::Video, Some(CapacityUnavailable::QueuedVideo))
            ));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn image_retry_observes_other_frontends_policy_floor() {
        concurrent_floor_change(MediaKind::Image).await;
    }

    #[tokio::test(start_paused = true)]
    async fn video_retry_observes_other_frontends_policy_floor() {
        concurrent_floor_change(MediaKind::Video).await;
    }

    #[tokio::test]
    async fn active_chat_client_reconciles_without_prior_discovery_or_supports() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("direct-config.json");
        let (config, revoke) = crate::providers::direct_config::tests::shared_chat_fixture(&path);
        let shared = config.build_shared_direct_config().unwrap().unwrap();
        let cfg = shared.current().unwrap();
        let credential = Arc::new(ApiCredential::new("synthetic"));
        let client = build_direct_client(&cfg, &credential, None).unwrap();
        let direct = DirectProvider {
            shared,
            credential,
            client_kind: None,
            active: Arc::new(tokio::sync::Mutex::new(Some((
                cfg.clone(),
                Arc::clone(&client),
            )))),
            warm_started: std::sync::atomic::AtomicBool::new(false),
            warm_cancel: CancellationToken::new(),
        };
        assert_eq!(cfg.verifier.minimum_policy_sequence, 20);
        revoke();
        let (active, next) = direct.active_client().await.unwrap();
        assert!(!Arc::ptr_eq(&next, &client));
        assert_eq!(active.verifier.minimum_policy_sequence, 25);
        assert!(!active.chat);
        assert!(direct.supports(&models_for_direct(&cfg)[0]).is_err());
    }

    #[tokio::test]
    async fn background_renewal_is_cancelled_when_its_account_provider_drops() {
        let mut config = installed();
        config.direct.as_mut().unwrap().image_generation = true;
        config.direct.as_mut().unwrap().chat = false;
        let shared = config.build_shared_direct_config().unwrap().unwrap();
        let direct = DirectProvider {
            shared,
            credential: Arc::new(ApiCredential::new("synthetic")),
            client_kind: None,
            active: Arc::default(),
            warm_started: std::sync::atomic::AtomicBool::new(false),
            warm_cancel: CancellationToken::new(),
        };
        let cancellation = direct.warm_cancel.clone();
        direct.keep_warm();
        assert!(
            direct
                .warm_started
                .load(std::sync::atomic::Ordering::Acquire)
        );
        drop(direct);
        assert!(cancellation.is_cancelled());
    }

    #[tokio::test]
    async fn relaxed_policy_is_rejected_before_any_worker_contact() {
        let config = installed();
        let provider = make_provider(&config);
        let model = models(&config).remove(0);
        for policy in [
            TrustPolicy {
                require_nvidia_verified: false,
                ..TrustPolicy::default()
            },
            TrustPolicy {
                require_model_binding: false,
                ..TrustPolicy::default()
            },
            TrustPolicy {
                require_live_tls_binding: false,
                ..TrustPolicy::default()
            },
            TrustPolicy {
                expires_at_unix_seconds: 1,
                ..TrustPolicy::default()
            },
        ] {
            let result = provider
                .establish(&model, &policy, CancellationToken::new())
                .await;
            assert!(result.is_err());
            assert!(
                result
                    .err()
                    .unwrap()
                    .safe_detail()
                    .contains("strict direct attestation policy")
            );
        }
    }

    #[test]
    fn v3_video_preset_selection_and_capability_deduplication() {
        use axiom_inference::VideoAspectRatio;
        use axiom_pool_protocol::video::VideoPreset;
        let all_v3 = VideoPreset::ALL_V3;
        assert_eq!(
            video_preset(all_v3, VideoAspectRatio::Square, None).unwrap(),
            VideoPreset::Square5sV3
        );
        assert_eq!(
            video_preset(all_v3, VideoAspectRatio::Landscape, Some(3)).unwrap(),
            VideoPreset::Landscape3sV3
        );
        assert_eq!(
            video_preset(all_v3, VideoAspectRatio::Portrait, Some(8)).unwrap(),
            VideoPreset::Portrait8sV3
        );
        assert_eq!(
            video_preset(all_v3, VideoAspectRatio::FourThree, Some(10)).unwrap(),
            VideoPreset::FourThree10sV3
        );
        assert!(video_preset(all_v3, VideoAspectRatio::Square, Some(7)).is_err());

        let mut cfg = installed().direct.unwrap();
        cfg.video_generation = true;
        cfg.video_presets = all_v3.to_vec();
        assert_eq!(
            video_aspect_ratios_for_config(&cfg),
            VideoAspectRatio::ALL_FIVE_SECOND.to_vec()
        );
        assert_eq!(video_durations_for_config(&cfg), vec![3, 5, 8, 10]);
        let policy = installed_video_policy_for(&cfg).unwrap();
        assert!(policy.is_v3());
        assert_eq!(policy.width, 1024);
        assert_eq!(policy.height, 1024);
        assert_eq!(policy.durations_seconds, vec![3, 5, 8, 10]);
    }
}
