//! Rollback-protected, publisher-signed dynamic Direct worker configuration.
//!
//! Clients install an immutable baseline (`astreaai-production.json`) containing
//! the offline Ed25519 `publisher_key`, verifier executable digest, account
//! authority (`account.origin` + `account.issuer_key`), and minimum policy
//! sequence floor. This store fetches signed `axiom-direct-client-config-v1`
//! updates from `GET /api/v1/pool/direct-config`, verifies them strictly under
//! the installed `publisher_key`, enforces monotonic sequence rollback and
//! equivocation protection, and exposes the live effective `DirectConfig` to
//! Desktop, CLI, and Web Gateway without shipping a separate client release.

use std::{
    fs::{self, OpenOptions},
    io::Write as _,
    path::{Path, PathBuf},
    sync::RwLock,
    time::{Instant, SystemTime, UNIX_EPOCH},
};

use axiom_inference::DirectMediaCapabilities;
use axiom_pool_client::direct::DirectConfig;
use axiom_pool_protocol::{SignedDocument, direct_config::DirectClientConfigDocument, strict};
use fs2::FileExt as _;
use rand_core::{OsRng, RngCore as _};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use crate::{ApiCredential, Result, SecureClientConfig, SecureClientError};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct PersistedDirectConfig {
    highest_sequence: u64,
    signed_config: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    policy_floor: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    migrated_origin: Option<String>,
}

struct DirectConfigState {
    effective: DirectConfig,
    sequence: u64,
    document: Option<DirectClientConfigDocument>,
    refreshed_at: Option<Instant>,
}

/// Shared, rollback-protected live Direct worker configuration.
///
/// Desktop passes a disk journal path so sequence floors survive restarts.
/// The read-only Web Gateway container shares one `Arc<SharedDirectConfig>` in
/// memory across all browser sessions.
pub struct SharedDirectConfig {
    base: DirectConfig,
    cache_path: Option<PathBuf>,
    limit_bytes: usize,
    state: RwLock<DirectConfigState>,
    refresh_lock: Mutex<()>,
}

impl std::fmt::Debug for SharedDirectConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = self.state.read().ok();
        formatter
            .debug_struct("SharedDirectConfig")
            .field(
                "origin",
                &state.as_ref().map(|s| s.effective.origin.as_str()),
            )
            .field("sequence", &state.as_ref().map(|s| s.sequence))
            .finish_non_exhaustive()
    }
}

impl SharedDirectConfig {
    pub fn new(
        base: DirectConfig,
        cache_path: Option<PathBuf>,
        limit_bytes: usize,
    ) -> Result<Self> {
        let initial = load_initial(&base, cache_path.as_deref(), limit_bytes)?;
        Ok(Self {
            base,
            cache_path,
            limit_bytes,
            state: RwLock::new(initial),
            refresh_lock: Mutex::new(()),
        })
    }

    /// Return the currently active verified `DirectConfig`. Fails closed if a
    /// previously accepted timed signed configuration has expired.
    pub fn current(&self) -> Result<DirectConfig> {
        self.current_if_fresh()?.ok_or_else(|| {
            SecureClientError::attestation(
                "signed direct configuration has expired; refresh required",
            )
        })
    }

    // Registration may wait for a refresh. Invalid journals still fail startup.
    pub(super) fn current_if_fresh(&self) -> Result<Option<DirectConfig>> {
        // All admission paths, including pre-resolved chat models and warm
        // sessions, must observe other frontends' durable policy changes.
        self.reconcile_journal()?;
        let now = now_unix();
        let state = self
            .state
            .read()
            .map_err(|_| SecureClientError::configuration("direct config state unavailable"))?;
        if let Some(doc) = &state.document
            && !doc.is_valid_at(now)
        {
            return Ok(None);
        }
        Ok(Some(state.effective.clone()))
    }

    #[must_use]
    pub fn capabilities(&self) -> DirectMediaCapabilities {
        let Ok(cfg) = self.current() else {
            return DirectMediaCapabilities::default();
        };
        capabilities_of(&cfg)
    }

    #[must_use]
    pub fn sequence(&self) -> u64 {
        self.state.read().map_or(0, |s| s.sequence)
    }

    /// Fetch and verify the latest publisher-signed Direct worker configuration
    /// from the account API when the refresh interval has elapsed or the active
    /// configuration has expired.
    pub async fn refresh(
        &self,
        config: &SecureClientConfig,
        credential: &ApiCredential,
        cancellation: &CancellationToken,
    ) -> Result<DirectConfig> {
        // Only account-mode Direct configurations pull updates from the API.
        if self.base.account.is_none() {
            return self.current();
        }
        let _guard = tokio::select! {
            () = cancellation.cancelled() => return Err(SecureClientError::cancelled()),
            guard = self.refresh_lock.lock() => guard,
        };
        let now = now_unix();
        // The TTL bounds network traffic only. A second frontend can raise
        // the durable policy floor or advance the signed document at any time.
        if self.fresh_cached(now, config.direct_config_refresh_interval) {
            return self.current();
        }
        let fetched = crate::relay::client::RelayClient::new(config, credential)
            .signed_direct_config(cancellation)
            .await;

        self.reconcile_journal()?;
        let now = now_unix();
        let (current_sequence, current_doc, current_effective) = {
            let state = self
                .state
                .read()
                .map_err(|_| SecureClientError::configuration("direct config state unavailable"))?;
            (
                state.sequence,
                state.document.clone(),
                state.effective.clone(),
            )
        };

        let refresh_result: Result<DirectConfig> = (|| match fetched? {
            None => {
                // Endpoint not published on API yet (HTTP 404). Keep active
                // valid config (installed baseline or unexpired signed update).
                if let Some(doc) = &current_doc
                    && !doc.is_valid_at(now)
                {
                    return Err(SecureClientError::attestation(
                        "signed direct configuration has expired",
                    ));
                }
                if let Ok(mut state) = self.state.write() {
                    state.refreshed_at = Some(Instant::now());
                }
                Ok(current_effective.clone())
            }
            Some(bytes) => {
                let raw = String::from_utf8(bytes).map_err(|_| {
                    SecureClientError::configuration("signed direct configuration is not UTF-8")
                })?;
                let signed: SignedDocument = strict::decode(raw.as_bytes()).map_err(|_| {
                    SecureClientError::configuration(
                        "signed direct configuration schema is invalid",
                    )
                })?;
                let (candidate_doc, effective) = current_effective
                    .apply_signed_update(&signed, current_sequence.max(1), now_unix(), false)
                    .map_err(|_| {
                        SecureClientError::attestation(
                            "signed direct configuration verification failed",
                        )
                    })?;
                check_successor(current_doc.as_ref(), &candidate_doc)?;
                if let Some(path) = &self.cache_path {
                    persist_config(path, &raw, &candidate_doc, &self.base, self.limit_bytes)?;
                }
                let mut state = self.state.write().map_err(|_| {
                    SecureClientError::configuration("direct config state unavailable")
                })?;
                state.effective = effective.clone();
                state.sequence = candidate_doc.sequence;
                state.document = Some(candidate_doc);
                state.refreshed_at = Some(Instant::now());
                Ok(effective)
            }
        })();

        match refresh_result {
            Ok(_) => self.current(),
            Err(error) if !cancellation.is_cancelled() => {
                // A competing process may have advanced the signed sequence or
                // the installed policy floor while we attempted persistence.
                if let Ok(active) = self.current() {
                    tracing::warn!(
                        detail = error.safe_detail(),
                        sequence = current_sequence,
                        "using last-known-good Direct configuration after refresh failure"
                    );
                    if let Ok(mut state) = self.state.write() {
                        state.refreshed_at = Some(Instant::now());
                    }
                    return Ok(active);
                }
                Err(error)
            }
            Err(_) => Err(SecureClientError::cancelled()),
        }
    }

    fn reconcile_journal(&self) -> Result<()> {
        let Some(path) = &self.cache_path else {
            return Ok(());
        };
        let disk = load_initial(&self.base, Some(path), self.limit_bytes)?;
        let mut state = self
            .state
            .write()
            .map_err(|_| SecureClientError::configuration("direct config state unavailable"))?;
        if let Some(doc) = &disk.document {
            check_successor(state.document.as_ref(), doc)?;
        }
        if disk.sequence < state.sequence
            || disk.effective.verifier.minimum_policy_sequence
                < state.effective.verifier.minimum_policy_sequence
        {
            return Err(SecureClientError::attestation(
                "direct config rollback was rejected",
            ));
        }
        let refreshed_at = state.refreshed_at;
        *state = disk;
        state.refreshed_at = refreshed_at;
        Ok(())
    }

    fn fresh_cached(&self, now: u64, interval: std::time::Duration) -> bool {
        self.state.read().is_ok_and(|state| {
            state
                .document
                .as_ref()
                .is_none_or(|doc| doc.is_valid_at(now))
                && state.refreshed_at.is_some_and(|at| at.elapsed() < interval)
        })
    }
}

#[must_use]
pub fn capabilities_of(cfg: &DirectConfig) -> DirectMediaCapabilities {
    let image_price_obj = cfg
        .account
        .as_ref()
        .map(|a| &a.image_price)
        .filter(|p| p.currency == "USD");
    let flat_image_price = image_price_obj
        .filter(|p| p.image_microusd_per_megapixel_step == 0 && p.request_microusd > 0)
        .map(|p| p.request_microusd);
    let image_mp_step_rate = image_price_obj
        .filter(|p| p.image_microusd_per_megapixel_step > 0)
        .map(|p| p.image_microusd_per_megapixel_step);
    let video_price = cfg.account.as_ref().and_then(|a| a.video_price.as_ref());
    let video_per_second = video_price
        .filter(|p| p.video_microusd_per_second > 0)
        .map(|p| p.video_microusd_per_second);
    let video_default_price = video_per_second
        .map(|rate| rate.saturating_mul(5))
        .or_else(|| {
            video_price
                .filter(|p| p.request_microusd > 0)
                .map(|p| p.request_microusd)
        });
    let ultra_enabled = cfg.image_quality_modes && super::direct::image_ultra_allowed(cfg);
    DirectMediaCapabilities {
        chat: cfg.chat,
        image_generation: cfg.image_generation,
        image_price_microusd: cfg.image_generation.then_some(flat_image_price).flatten(),
        image_quality_modes: cfg.image_generation && cfg.image_quality_modes,
        image_ultra_enabled: cfg.image_generation && ultra_enabled,
        image_microusd_per_megapixel_step: cfg
            .image_generation
            .then_some(image_mp_step_rate)
            .flatten(),
        video_generation: cfg.video_generation,
        video_aspect_ratios: super::direct::video_aspect_ratios_for_config(cfg),
        video_durations_seconds: super::direct::video_durations_for_config(cfg),
        video_price_microusd: cfg
            .video_generation
            .then_some(video_default_price)
            .flatten(),
        video_price_microusd_per_second: cfg.video_generation.then_some(video_per_second).flatten(),
        video_price_version: cfg
            .video_generation
            .then(|| video_price.map(|p| p.version.clone()))
            .flatten(),
    }
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

fn load_initial(
    base: &DirectConfig,
    cache_path: Option<&Path>,
    limit_bytes: usize,
) -> Result<DirectConfigState> {
    let baseline = DirectConfigState {
        effective: base.clone(),
        sequence: 0,
        document: None,
        refreshed_at: None,
    };
    if base.account.is_none() {
        return Ok(baseline);
    }
    let Some(path) = cache_path else {
        return Ok(baseline);
    };
    let _lock = journal_lock(path)?;
    let Some(mut persisted) = read_persisted(path, limit_bytes)? else {
        return Ok(baseline);
    };
    let state = recover(base, &persisted)?;
    let floor = state.effective.verifier.minimum_policy_sequence;
    let doc = state.document.as_ref().expect("verified journal");
    let origin = &base.account.as_ref().expect("account mode").origin;
    let migrating = doc.account_origin != *origin && persisted.migrated_origin.is_none();
    if migrating
        || floor
            > persisted
                .policy_floor
                .unwrap_or(doc.minimum_policy_sequence)
    {
        if migrating {
            persisted.migrated_origin = Some(origin.clone());
        }
        persisted.policy_floor = Some(floor);
        write_journal(path, &persisted, limit_bytes)?;
    }
    Ok(state)
}

fn legacy_transition(from: &str, to: &str) -> bool {
    from == "https://api.axiom.stream" && to == "https://api.ai.astrea.systems"
}

// An equal sequence may be reissued once for the canonical audience. Only the
// audience and forward-moving validity window can change, never worker pins,
// prices, capabilities, issuer or policy. A canonical document closes this path.
fn check_successor(
    previous: Option<&DirectClientConfigDocument>,
    next: &DirectClientConfigDocument,
) -> Result<()> {
    let Some(old) = previous else { return Ok(()) };
    let mut expected = old.clone();
    if legacy_transition(&old.account_origin, &next.account_origin)
        && next.issued_at >= old.issued_at
        && next.expires_at >= old.expires_at
    {
        expected.account_origin.clone_from(&next.account_origin);
        expected.issued_at = next.issued_at;
        expected.expires_at = next.expires_at;
    }
    if next.sequence < old.sequence
        || next.minimum_policy_sequence < old.minimum_policy_sequence
        || (next.sequence == old.sequence && *next != expected)
    {
        return Err(SecureClientError::attestation(
            "direct configuration rollback or equivocation was rejected",
        ));
    }
    Ok(())
}

fn recover(base: &DirectConfig, persisted: &PersistedDirectConfig) -> Result<DirectConfigState> {
    let invalid = || SecureClientError::configuration("direct config rollback journal is invalid");
    let signed: SignedDocument =
        strict::decode(persisted.signed_config.as_bytes()).map_err(|_| invalid())?;
    let doc = axiom_pool_protocol::direct_config::verify_direct_client_config(
        &signed,
        &base.verifier.publisher_key,
        persisted.highest_sequence.max(1),
        now_unix(),
        true,
    )
    .map_err(|_| invalid())?;
    let installed = base.account.as_ref().ok_or_else(invalid)?;
    let transition = legacy_transition(&doc.account_origin, &installed.origin);
    if doc.sequence != persisted.highest_sequence
        || doc.account_issuer_key != installed.issuer_key
        || !(doc.account_origin == installed.origin || transition)
        || persisted
            .migrated_origin
            .as_ref()
            .is_some_and(|origin| !transition || *origin != installed.origin)
    {
        return Err(invalid());
    }
    let floor = base
        .verifier
        .minimum_policy_sequence
        .max(doc.minimum_policy_sequence)
        .max(persisted.policy_floor.unwrap_or_default());
    // Retain signed identity even when only the installed endpoints qualify.
    let mut effective = if doc.minimum_policy_sequence < floor {
        base.clone()
    } else {
        let mut pinned = base.clone();
        pinned
            .account
            .as_mut()
            .ok_or_else(invalid)?
            .origin
            .clone_from(&doc.account_origin);
        let (_, mut updated) = pinned
            .apply_signed_update(&signed, doc.sequence, now_unix(), true)
            .map_err(|_| invalid())?;
        updated
            .account
            .as_mut()
            .ok_or_else(invalid)?
            .origin
            .clone_from(&installed.origin);
        updated
    };
    effective.verifier.minimum_policy_sequence = floor;
    Ok(DirectConfigState {
        effective,
        sequence: doc.sequence,
        document: Some(doc),
        refreshed_at: None,
    })
}

fn read_persisted(path: &Path, limit: usize) -> Result<Option<PersistedDirectConfig>> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => {
            return Err(SecureClientError::configuration(
                "direct config rollback journal is unavailable",
            ));
        }
    };
    if metadata.file_type().is_symlink() || !metadata.is_file() || metadata.len() > limit as u64 {
        return Err(SecureClientError::configuration(
            "direct config rollback journal is invalid",
        ));
    }
    let bytes = fs::read(path).map_err(|_| {
        SecureClientError::configuration("direct config rollback journal is unavailable")
    })?;
    let persisted = serde_json::from_slice(&bytes).map_err(|_| {
        SecureClientError::configuration("direct config rollback journal is invalid")
    })?;
    Ok(Some(persisted))
}

fn persist_config(
    path: &Path,
    raw: &str,
    candidate: &DirectClientConfigDocument,
    base: &DirectConfig,
    limit: usize,
) -> Result<()> {
    let _lock = journal_lock(path)?;
    if let Some(existing) = read_persisted(path, limit)? {
        let prior = recover(base, &existing)?;
        check_successor(prior.document.as_ref(), candidate)?;
        if candidate.minimum_policy_sequence < prior.effective.verifier.minimum_policy_sequence {
            return Err(SecureClientError::attestation(
                "direct config policy rollback was rejected",
            ));
        }
        if prior.document.as_ref() == Some(candidate) {
            return Ok(());
        }
    }
    write_journal(
        path,
        &PersistedDirectConfig {
            highest_sequence: candidate.sequence,
            signed_config: raw.to_owned(),
            policy_floor: None,
            migrated_origin: None,
        },
        limit,
    )
}

fn journal_lock(path: &Path) -> Result<fs::File> {
    let parent = path
        .parent()
        .ok_or_else(|| SecureClientError::configuration("direct config cache path is invalid"))?;
    fs::create_dir_all(parent).map_err(|_| {
        SecureClientError::configuration("direct config cache directory is unavailable")
    })?;
    let parent_metadata = fs::symlink_metadata(parent).map_err(|_| {
        SecureClientError::configuration("direct config cache directory is unavailable")
    })?;
    if parent_metadata.file_type().is_symlink() || !parent_metadata.is_dir() {
        return Err(SecureClientError::configuration(
            "direct config cache directory is invalid",
        ));
    }
    let lock_path = path.with_extension("lock");
    if let Ok(lock_metadata) = fs::symlink_metadata(&lock_path)
        && (lock_metadata.file_type().is_symlink() || !lock_metadata.is_file())
    {
        return Err(SecureClientError::configuration(
            "direct config rollback lock is invalid",
        ));
    }
    let lock_file = open_private(&lock_path)?;
    lock_file.lock_exclusive().map_err(|_| {
        SecureClientError::configuration("direct config rollback lock is unavailable")
    })?;
    Ok(lock_file)
}

fn write_journal(path: &Path, persisted: &PersistedDirectConfig, limit: usize) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| SecureClientError::configuration("invalid cache path"))?;
    let encoded = serde_json::to_vec(persisted)
        .map_err(|_| SecureClientError::configuration("direct config cache encoding failed"))?;
    if encoded.len() > limit {
        return Err(SecureClientError::configuration(
            "direct config cache exceeds limit",
        ));
    }
    let mut suffix = [0u8; 8];
    OsRng.fill_bytes(&mut suffix);
    let temp_name = format!(
        ".{}.tmp-{}",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("direct-config"),
        hex::encode(suffix)
    );
    let temp_path = parent.join(temp_name);
    let mut file = create_new_private(&temp_path)?;
    file.write_all(&encoded)
        .and_then(|()| file.sync_all())
        .map_err(|_| {
            let _ = fs::remove_file(&temp_path);
            SecureClientError::configuration("direct config cache write failed")
        })?;
    drop(file);
    fs::rename(&temp_path, path).map_err(|_| {
        let _ = fs::remove_file(&temp_path);
        SecureClientError::configuration("direct config cache rename failed")
    })?;
    #[cfg(unix)]
    fs::File::open(parent)
        .and_then(|dir| dir.sync_all())
        .map_err(|_| SecureClientError::configuration("direct config journal sync failed"))?;
    Ok(())
}

fn open_private(path: &Path) -> Result<fs::File> {
    let mut options = OpenOptions::new();
    options.create(true).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options
        .open(path)
        .map_err(|_| SecureClientError::configuration("direct config rollback lock is unavailable"))
}

fn create_new_private(path: &Path) -> Result<fs::File> {
    let mut options = OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options
        .open(path)
        .map_err(|_| SecureClientError::configuration("direct config cache write failed"))
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::SecureClient;
    use axiom_pool_protocol::{
        DIRECT_CONFIG_DOMAIN, direct_config::DirectClientConfigDocument, pricing::Price, sign,
    };
    use ed25519_dalek::SigningKey;
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    fn test_publisher() -> (SigningKey, String) {
        let key = SigningKey::from_bytes(&[0x42; 32]);
        let hex_pub = hex::encode(key.verifying_key().to_bytes());
        (key, hex_pub)
    }

    fn base_account_config(relay: &str, publisher_hex: &str) -> SecureClientConfig {
        let fixture_root = std::env::temp_dir();
        let mut config = SecureClientConfig::new("https://api.axiom.stream").unwrap();
        config.relay_base_url = url::Url::parse(relay).unwrap();
        config.endpoint_policy.require_https = false;
        config.endpoint_policy.reject_local_addresses = false;
        config.request_timeout = std::time::Duration::from_secs(2);
        config.direct_config_refresh_interval = std::time::Duration::ZERO;
        config.direct = Some(
            serde_json::from_value(serde_json::json!({
                "origin": "https://old-worker.example:8443",
                "connect_ip": null,
                "model_manifest": "aa".repeat(32),
                "chat": true,
                "vision": true,
                "tools": true,
                "image_generation": true,
                "video_generation": false,
                "account": {
                    "origin": "https://api.axiom.stream",
                    "issuer_key": "11".repeat(32),
                    "chat_price": {
                        "version": "chat-v1",
                        "currency": "USD",
                        "input_microusd_per_million": 100_000,
                        "cached_input_microusd_per_million": 25_000,
                        "output_microusd_per_million": 300_000,
                        "image_microusd_per_megapixel_step": 0,
                        "request_microusd": 0
                    },
                    "image_price": {
                        "version": "img-v1",
                        "currency": "USD",
                        "input_microusd_per_million": 0,
                        "cached_input_microusd_per_million": 0,
                        "output_microusd_per_million": 0,
                        "image_microusd_per_megapixel_step": 1000,
                        "request_microusd": 0
                    },
                    "maximum_charge_microusd": 5_000_000
                },
                "verifier": {
                    "binary": fixture_root.join("axiom-test-verifier"),
                    "binary_sha256": "bb".repeat(32),
                    "publisher_key": publisher_hex,
                    "minimum_policy_sequence": 20
                }
            }))
            .unwrap(),
        );
        config
    }

    fn signed_media_doc_with(
        key: &SigningKey,
        sequence: u64,
        origin: &str,
        expires_at: u64,
        reference_webp: bool,
        binary_exchange: bool,
    ) -> String {
        let now = now_unix();
        let doc = DirectClientConfigDocument {
            schema: DIRECT_CONFIG_DOMAIN.into(),
            sequence,
            issued_at: now.saturating_sub(60),
            expires_at: Some(expires_at),
            origin: origin.into(),
            connect_ip: None,
            model_manifest: "dd".repeat(32),
            minimum_policy_sequence: 25,
            account_origin: "https://api.axiom.stream".into(),
            account_issuer_key: "11".repeat(32),
            chat_price: None,
            image_price: Price {
                version: "img-v2".into(),
                currency: "USD".into(),
                input_microusd_per_million: 0,
                cached_input_microusd_per_million: 0,
                output_microusd_per_million: 0,
                image_microusd_per_megapixel_step: 1500,
                request_microusd: 0,
                video_microusd_per_second: 0,
            },
            video_price: Some(Price {
                version: "vid-v1".into(),
                currency: "USD".into(),
                input_microusd_per_million: 0,
                cached_input_microusd_per_million: 0,
                output_microusd_per_million: 0,
                image_microusd_per_megapixel_step: 0,
                request_microusd: 250_000,
                video_microusd_per_second: 0,
            }),
            maximum_charge_microusd: 5_000_000,
            chat: false,
            vision: false,
            tools: false,
            image_generation: true,
            image_quality_modes: false,
            image_ultra_enabled: false,
            video_generation: true,
            video_multi_aspect: true,
            video_presets: axiom_pool_protocol::video::VideoPreset::ALL_FIVE_SECOND.to_vec(),
            reference_webp,
            binary_exchange,
        };
        let signed = sign(&doc, key, DIRECT_CONFIG_DOMAIN).unwrap();
        serde_json::to_string(&signed).unwrap()
    }

    fn signed_media_doc(key: &SigningKey, sequence: u64, origin: &str, expires_at: u64) -> String {
        signed_media_doc_with(key, sequence, origin, expires_at, false, false)
    }

    async fn mock_api(
        direct_response: Arc<std::sync::Mutex<Option<(String, String)>>>,
        models_body: String,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let direct_response = Arc::clone(&direct_response);
                let models_body = models_body.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        let mut chunk = [0u8; 1024];
                        let n = socket.read(&mut chunk).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                    }
                    let req = String::from_utf8_lossy(&buf);
                    let (status, body) = if req.starts_with("GET /api/v1/pool/direct-config ") {
                        let lower = req.to_ascii_lowercase();
                        assert!(
                            lower.contains("axiom-video-presets: 4")
                                && lower.contains("axiom-direct-config-version: 4"),
                            "expected v4 video preset and v4 direct config headers, got: {req}"
                        );
                        direct_response
                            .lock()
                            .unwrap()
                            .clone()
                            .unwrap_or_else(|| ("404 Not Found".into(), "{}".into()))
                    } else if req.starts_with("GET /api/v1/relay/models") {
                        ("200 OK".into(), models_body)
                    } else {
                        ("404 Not Found".into(), "{}".into())
                    };
                    let resp = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = socket.write_all(resp.as_bytes()).await;
                });
            }
        });
        (origin, handle)
    }

    fn near_catalog() -> String {
        serde_json::json!([{
            "relay_contract_version": 2, "id": "near-model", "label": "NEAR model",
            "short_label": "NEAR model", "model": "model/upstream",
            "base_url": "https://worker.near.ai/v1", "provider": "near",
            "provider_label": "NEAR AI", "e2ee_protocol": "near-v3",
            "e2ee_encryption_version": 2, "attestation_protocol": "near-tdx-nvidia-v2",
            "context_window_tokens": 32768, "max_output_tokens": 4096,
            "input_price_microusd_per_million_tokens": 250_000,
            "output_price_microusd_per_million_tokens": 1_500_000
        }])
        .to_string()
    }

    #[tokio::test]
    async fn live_signed_direct_config_rotates_client_to_media_worker_and_protects_rollback() {
        let (publisher_key, publisher_hex) = test_publisher();
        let dir = tempfile::tempdir().unwrap();
        let cache_path = dir.path().join("direct-config.json");
        let direct_response: Arc<std::sync::Mutex<Option<(String, String)>>> =
            Arc::new(std::sync::Mutex::new(None));
        let (relay, server) = mock_api(Arc::clone(&direct_response), near_catalog()).await;

        let mut config = base_account_config(&relay, &publisher_hex);
        config.direct_config_cache_path = Some(cache_path.clone());
        let client = SecureClient::new(config.clone(), ApiCredential::new("test")).unwrap();

        // 1. Before API publishes direct-config (404), baseline Qwen+Image stays active.
        let models = client.models(CancellationToken::new()).await.unwrap();
        assert_eq!(
            models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["near-model", "direct:qwen3.8-27b"]
        );
        let caps = client.current_direct_capabilities();
        assert!(caps.chat && caps.image_generation && !caps.video_generation);

        // 2. API publishes publisher-signed Media CVM config (sequence = 1).
        let seq1 = signed_media_doc(
            &publisher_key,
            1,
            "https://media.axiom.stream:8443",
            now_unix() + 86_400,
        );
        *direct_response.lock().unwrap() = Some(("200 OK".into(), seq1));

        let models = client.models(CancellationToken::new()).await.unwrap();
        assert_eq!(
            models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["near-model"]
        );
        let caps = client.current_direct_capabilities();
        assert!(!caps.chat && caps.image_generation && caps.video_generation);
        assert_eq!(
            caps.video_aspect_ratios,
            axiom_inference::VideoAspectRatio::ALL_FIVE_SECOND
        );
        assert_eq!(caps.video_price_microusd, Some(250_000));
        let video_policy = client.video_planning_policy().unwrap();
        assert_eq!(video_policy.frames, 120);
        assert_eq!(video_policy.aspect_ratios().len(), 7);
        assert_eq!(video_policy.price_microusd, Some(250_000));

        // 3. Restarting a client recovers persisted sequence=1 without network contact.
        let restarted = SecureClient::new(config.clone(), ApiCredential::new("test")).unwrap();
        let restarted_caps = restarted.current_direct_capabilities();
        assert!(!restarted_caps.chat && restarted_caps.video_generation);
        assert_eq!(restarted_caps.video_price_microusd, Some(250_000));

        // 4. Equivocation at same sequence=1 with a different worker origin is rejected;
        // last-known-good config remains active while unexpired.
        let equivocated = signed_media_doc(
            &publisher_key,
            1,
            "https://evil-worker.example:8443",
            now_unix() + 86_400,
        );
        *direct_response.lock().unwrap() = Some(("200 OK".into(), equivocated));
        let shared = config.build_shared_direct_config().unwrap().unwrap();
        let active = shared
            .refresh(
                &config,
                &ApiCredential::new("test"),
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(active.origin, "https://media.axiom.stream:8443");

        // 5. Wrong publisher key is rejected.
        let wrong_key = SigningKey::from_bytes(&[0x99; 32]);
        let forged = signed_media_doc(
            &wrong_key,
            2,
            "https://forged.example:8443",
            now_unix() + 86_400,
        );
        *direct_response.lock().unwrap() = Some(("200 OK".into(), forged));
        let active = shared
            .refresh(
                &config,
                &ApiCredential::new("test"),
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(active.origin, "https://media.axiom.stream:8443");
        assert_eq!(shared.sequence(), 1);
        assert!(!active.reference_webp && !active.binary_exchange);

        // 6. Publisher-signed v3 config enables reference_webp and binary_exchange.
        let v3_doc = signed_media_doc_with(
            &publisher_key,
            2,
            "https://media.axiom.stream:8443",
            now_unix() + 86_400,
            true,
            true,
        );
        *direct_response.lock().unwrap() = Some(("200 OK".into(), v3_doc));
        let active_v3 = shared
            .refresh(
                &config,
                &ApiCredential::new("test"),
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(shared.sequence(), 2);
        assert!(active_v3.reference_webp && active_v3.binary_exchange);

        server.abort();
    }

    #[test]
    fn direct_config_migrates_legacy_origin_only_with_matching_keys_and_monotonic_floors() {
        let (publisher_key, pub_hex) = test_publisher();
        let temp = tempfile::tempdir().unwrap();
        let cache_path = temp.path().join("shared/direct-config.json");
        let limit = 64 * 1024;

        // Persist a legacy api.axiom.stream journal at sequence=7, min_policy=25.
        let legacy_signed = signed_media_doc(
            &publisher_key,
            7,
            "https://rotated-worker.example:8443",
            now_unix() + 86_400,
        );
        fs::create_dir_all(cache_path.parent().unwrap()).unwrap();
        fs::write(
            &cache_path,
            serde_json::to_vec(&PersistedDirectConfig {
                highest_sequence: 7,
                policy_floor: None,
                migrated_origin: None,
                signed_config: legacy_signed,
            })
            .unwrap(),
        )
        .unwrap();

        let mut base = base_account_config("http://127.0.0.1:8080", &pub_hex)
            .direct
            .unwrap();
        base.account.as_mut().unwrap().origin = "https://api.ai.astrea.systems".into();
        base.verifier.minimum_policy_sequence = 20;

        // 1. Matching issuer_key + publisher_key + api.axiom.stream -> api.ai.astrea.systems migrates cleanly.
        let migrated = load_initial(&base, Some(&cache_path), limit).unwrap();
        assert_eq!(migrated.sequence, 7);
        assert_eq!(
            migrated.effective.origin,
            "https://rotated-worker.example:8443"
        );
        assert_eq!(
            migrated.effective.account.as_ref().unwrap().origin,
            "https://api.ai.astrea.systems"
        );
        assert_eq!(migrated.effective.verifier.minimum_policy_sequence, 25);

        // 2. Installed bundle raising minimum_policy_sequence keeps higher floor AND preserves persisted sequence floor.
        let mut stricter = base.clone();
        stricter.verifier.minimum_policy_sequence = 30;
        let bumped = load_initial(&stricter, Some(&cache_path), limit).unwrap();
        assert_eq!(
            bumped.sequence, 7,
            "sequence rollback floor must stay >= persisted"
        );
        assert_eq!(bumped.effective.origin, base.origin);
        assert_eq!(bumped.effective.verifier.minimum_policy_sequence, 30);

        // 3. Mismatched issuer_key is rejected even when bundled minimum_policy_sequence is higher.
        let mut wrong_issuer = stricter.clone();
        wrong_issuer.account.as_mut().unwrap().issuer_key = "22".repeat(32);
        assert!(load_initial(&wrong_issuer, Some(&cache_path), limit).is_err());

        // 4. Mismatched publisher_key fails closed.
        let other_publisher = SigningKey::from_bytes(&[0x44; 32]);
        let mut wrong_pub = base.clone();
        wrong_pub.verifier.publisher_key = hex::encode(other_publisher.verifying_key().to_bytes());
        assert!(load_initial(&wrong_pub, Some(&cache_path), limit).is_err());

        // 5. Reverse or arbitrary origin transitions are rejected.
        let mut downgrade = base.clone();
        downgrade.account.as_mut().unwrap().origin = "https://other.example".into();
        assert!(load_initial(&downgrade, Some(&cache_path), limit).is_err());

        let mut reverse_base = base_account_config("http://127.0.0.1:8080", &pub_hex)
            .direct
            .unwrap();
        let astrea_journal = temp.path().join("shared/astrea-direct-config.json");
        let astrea_doc = DirectClientConfigDocument {
            schema: DIRECT_CONFIG_DOMAIN.into(),
            sequence: 9,
            issued_at: now_unix().saturating_sub(60),
            expires_at: Some(now_unix() + 86_400),
            origin: "https://media.ai.astrea.systems:8443".into(),
            connect_ip: None,
            model_manifest: "dd".repeat(32),
            minimum_policy_sequence: 25,
            account_origin: "https://api.ai.astrea.systems".into(),
            account_issuer_key: "11".repeat(32),
            chat_price: None,
            image_price: Price {
                version: "img-v2".into(),
                currency: "USD".into(),
                input_microusd_per_million: 0,
                cached_input_microusd_per_million: 0,
                output_microusd_per_million: 0,
                image_microusd_per_megapixel_step: 1500,
                request_microusd: 0,
                video_microusd_per_second: 0,
            },
            video_price: None,
            maximum_charge_microusd: 5_000_000,
            chat: false,
            vision: false,
            tools: false,
            image_generation: true,
            image_quality_modes: false,
            image_ultra_enabled: false,
            video_generation: false,
            video_multi_aspect: false,
            video_presets: vec![],
            reference_webp: false,
            binary_exchange: false,
        };
        let signed_astrea = sign(&astrea_doc, &publisher_key, DIRECT_CONFIG_DOMAIN).unwrap();
        fs::write(
            &astrea_journal,
            serde_json::to_vec(&PersistedDirectConfig {
                highest_sequence: 9,
                policy_floor: None,
                migrated_origin: None,
                signed_config: serde_json::to_string(&signed_astrea).unwrap(),
            })
            .unwrap(),
        )
        .unwrap();
        reverse_base.account.as_mut().unwrap().origin = "https://api.axiom.stream".into();
        assert!(
            load_initial(&reverse_base, Some(&astrea_journal), limit).is_err(),
            "downgrade from api.ai.astrea.systems back to api.axiom.stream must fail"
        );
    }

    pub(in crate::providers) fn media_fixture(path: &Path, expiry: u64) -> SharedDirectConfig {
        let (key, publisher) = test_publisher();
        let base = base_account_config("http://127.0.0.1:8080", &publisher)
            .direct
            .unwrap();
        let persisted = PersistedDirectConfig {
            highest_sequence: 7,
            signed_config: signed_media_doc(&key, 7, "https://media.example:8443", expiry),
            policy_floor: None,
            migrated_origin: None,
        };
        write_journal(path, &persisted, 64 * 1024).unwrap();
        SharedDirectConfig::new(base, Some(path.to_owned()), 64 * 1024).unwrap()
    }

    pub(in crate::providers) fn shared_chat_fixture(
        path: &Path,
    ) -> (SecureClientConfig, impl FnOnce()) {
        let (key, publisher) = test_publisher();
        let mut config = base_account_config("http://127.0.0.1:8080", &publisher);
        config.direct_config_cache_path = Some(path.to_owned());
        let revoke = move || {
            let raw = signed_media_doc(&key, 7, "https://media.example:8443", now_unix() + 600);
            fs::write(
                path,
                serde_json::to_vec(&serde_json::json!({
                    "highest_sequence":7, "signed_config":raw
                }))
                .unwrap(),
            )
            .unwrap();
        };
        (config, revoke)
    }

    #[tokio::test]
    async fn cached_and_pre_resolved_chat_observe_another_clients_revocation() {
        let (key, publisher) = test_publisher();
        let dir = tempfile::tempdir().unwrap();
        let response = Arc::new(std::sync::Mutex::new(None));
        let (relay, server) = mock_api(Arc::clone(&response), "[]".into()).await;
        let mut config = base_account_config(&relay, &publisher);
        config.direct_config_cache_path = Some(dir.path().join("direct-config.json"));
        config.direct_config_refresh_interval = std::time::Duration::from_secs(300);
        let a = SecureClient::new(config.clone(), ApiCredential::new("a")).unwrap();
        let b = SecureClient::new(config, ApiCredential::new("b")).unwrap();
        let cancel = CancellationToken::new();
        let model = a
            .models_for_inference(cancel.clone())
            .await
            .unwrap()
            .remove(0);
        assert_eq!(model.id, "direct:qwen3.8-27b");
        assert_eq!(
            a.refresh_direct_config(&cancel)
                .await
                .unwrap()
                .unwrap()
                .verifier
                .minimum_policy_sequence,
            20
        );
        let raw = signed_media_doc(&key, 7, "https://media.example:8443", now_unix() + 600);
        *response.lock().unwrap() = Some(("200 OK".into(), raw));
        b.refresh_direct_config(&cancel).await.unwrap();
        server.abort();
        let error = a
            .establish(&model, &crate::TrustPolicy::default(), cancel.clone())
            .await
            .err()
            .expect("stale model admitted");
        assert!(
            error
                .safe_detail()
                .contains("unconfigured direct worker contract")
        );
        assert!(
            a.models_for_inference(cancel.clone())
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            a.refresh_direct_config(&cancel)
                .await
                .unwrap()
                .unwrap()
                .verifier
                .minimum_policy_sequence,
            25
        );
    }

    #[tokio::test]
    async fn fresh_network_cache_observes_other_frontends_policy_floor() {
        let (key, publisher) = test_publisher();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("direct-config.json");
        let raw = signed_media_doc(&key, 7, "https://media.example:8443", now_unix() + 600);
        let response = Arc::new(std::sync::Mutex::new(Some(("200 OK".into(), raw))));
        let (relay, server) = mock_api(response, "[]".into()).await;
        let mut config = base_account_config(&relay, &publisher);
        config.direct_config_refresh_interval = std::time::Duration::from_secs(300);
        let mut base = config.direct.clone().unwrap();
        let first = SharedDirectConfig::new(base.clone(), Some(path.clone()), 64 * 1024).unwrap();
        let credential = ApiCredential::new("test");
        let cancel = CancellationToken::new();
        let before = first.refresh(&config, &credential, &cancel).await.unwrap();
        assert_eq!(before.verifier.minimum_policy_sequence, 25);
        assert!(first.fresh_cached(now_unix(), config.direct_config_refresh_interval));
        base.verifier.minimum_policy_sequence = 30;
        let second = SharedDirectConfig::new(base, Some(path.clone()), 64 * 1024).unwrap();
        assert_eq!(
            second.current().unwrap().verifier.minimum_policy_sequence,
            30
        );
        for _ in 0..2 {
            let active = first.refresh(&config, &credential, &cancel).await.unwrap();
            assert_eq!(active.verifier.minimum_policy_sequence, 30);
            assert!(first.fresh_cached(now_unix(), config.direct_config_refresh_interval));
        }
        fs::write(path, "corrupt").unwrap();
        assert!(first.refresh(&config, &credential, &cancel).await.is_err());
        server.abort();
    }

    #[tokio::test]
    async fn expired_migration_reissues_once_and_resists_concurrent_and_policy_rollback() {
        let (key, publisher) = test_publisher();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("direct-config.json");
        let response = Arc::new(std::sync::Mutex::new(None));
        let (relay, server) = mock_api(Arc::clone(&response), near_catalog()).await;
        let mut config = base_account_config(&relay, &publisher);
        let legacy = config.direct.clone().unwrap();
        let base = config.direct.as_mut().unwrap();
        base.account.as_mut().unwrap().origin = "https://api.ai.astrea.systems".into();
        let raw = signed_media_doc(&key, 7, "https://media.example:8443", now_unix() - 1);
        fs::write(
            &path,
            serde_json::to_vec(&serde_json::json!({"highest_sequence":7,"signed_config":raw}))
                .unwrap(),
        )
        .unwrap();
        let limit = 64 * 1024;
        let shared = SharedDirectConfig::new(base.clone(), Some(path.clone()), limit).unwrap();
        assert!(shared.current().is_err());
        assert!(load_initial(&legacy, Some(&path), limit).is_err());
        let mut candidate = recover(base, &read_persisted(&path, limit).unwrap().unwrap())
            .unwrap()
            .document
            .unwrap();
        candidate.account_origin = base.account.as_ref().unwrap().origin.clone();
        candidate.expires_at = Some(now_unix() + 600);
        let encode = |doc: &DirectClientConfigDocument| {
            serde_json::to_string(&sign(doc, &key, DIRECT_CONFIG_DOMAIN).unwrap()).unwrap()
        };
        let publish = |doc: &DirectClientConfigDocument| {
            *response.lock().unwrap() = Some(("200 OK".into(), encode(doc)));
        };
        let credential = ApiCredential::new("test");
        let cancel = CancellationToken::new();
        // Construct the actual production registry before any raw refresh.
        // Expiry must neither unlock the installed baseline nor strand startup.
        config.direct_config_cache_path = Some(path.clone());
        config.shared_direct_config = config.build_shared_direct_config().unwrap();
        let client = SecureClient::new(config.clone(), ApiCredential::new("test")).unwrap();
        assert!(client.refresh_direct_config(&cancel).await.is_err());
        let models = client.models_for_inference(cancel.clone()).await.unwrap();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "near-model");
        assert_eq!(
            client.current_direct_capabilities(),
            DirectMediaCapabilities::default()
        );
        assert!(shared.current().is_err());
        publish(&candidate);
        let reissued = client
            .refresh_direct_config(&cancel)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(reissued.verifier.minimum_policy_sequence, 25);
        assert_eq!(shared.current().unwrap(), reissued);
        assert_eq!(
            client.current_direct_capabilities(),
            capabilities_of(&reissued)
        );
        let base = config.direct.as_ref().unwrap();
        assert_eq!(
            load_initial(base, Some(&path), limit)
                .unwrap()
                .document
                .as_ref(),
            Some(&candidate)
        );
        let mut other = candidate.clone();
        other.origin = "https://different.example:8443".into();
        // Competing writer also started at sequence 7. Recheck under the lock.
        assert!(persist_config(&path, &encode(&other), &other, base, limit).is_err());
        candidate.sequence = 8;
        candidate.minimum_policy_sequence = 24;
        publish(&candidate);
        let active = shared.refresh(&config, &credential, &cancel).await.unwrap();
        assert_eq!(active.verifier.minimum_policy_sequence, 25);
        assert_eq!(shared.sequence(), 7);
        let mut stricter = base.clone();
        stricter.verifier.minimum_policy_sequence = 30;
        assert!(
            load_initial(&stricter, Some(&path), limit)
                .unwrap()
                .document
                .is_some()
        );
        assert_eq!(
            load_initial(base, Some(&path), limit)
                .unwrap()
                .effective
                .verifier
                .minimum_policy_sequence,
            30
        );
        candidate.minimum_policy_sequence = 26;
        assert!(persist_config(&path, &encode(&candidate), &candidate, base, limit).is_err());
        publish(&candidate);
        let after_race = shared.refresh(&config, &credential, &cancel).await.unwrap();
        assert_eq!(after_race.verifier.minimum_policy_sequence, 30);
        assert_eq!(shared.sequence(), 7);
        server.abort();
    }
}
