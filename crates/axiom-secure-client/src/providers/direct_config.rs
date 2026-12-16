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
        let now = now_unix();
        let state = self
            .state
            .read()
            .map_err(|_| SecureClientError::configuration("direct config state unavailable"))?;
        if let Some(doc) = &state.document
            && !doc.is_valid_at(now)
        {
            return Err(SecureClientError::attestation(
                "signed direct configuration has expired; refresh required",
            ));
        }
        Ok(state.effective.clone())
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
        let now = now_unix();
        if let Some(cached) = self.fresh_cached(now, config.direct_config_refresh_interval) {
            return Ok(cached);
        }
        let _guard = tokio::select! {
            () = cancellation.cancelled() => return Err(SecureClientError::cancelled()),
            guard = self.refresh_lock.lock() => guard,
        };
        let now = now_unix();
        if let Some(cached) = self.fresh_cached(now, config.direct_config_refresh_interval) {
            return Ok(cached);
        }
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

        let fetched = crate::relay::client::RelayClient::new(config, credential)
            .signed_direct_config(cancellation)
            .await;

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
                let (candidate_doc, effective) = self
                    .base
                    .apply_signed_update(&signed, current_sequence.max(1), now, false)
                    .map_err(|_| {
                        SecureClientError::attestation(
                            "signed direct configuration verification failed",
                        )
                    })?;
                if candidate_doc.sequence == current_sequence
                    && current_doc
                        .as_ref()
                        .is_some_and(|existing| existing != &candidate_doc)
                {
                    return Err(SecureClientError::attestation(
                        "direct configuration sequence equivocation was rejected",
                    ));
                }
                if candidate_doc.sequence > current_sequence
                    && let Some(path) = &self.cache_path
                {
                    persist_config(path, &raw, candidate_doc.sequence, self.limit_bytes)?;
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
            Ok(effective) => Ok(effective),
            Err(error) if !cancellation.is_cancelled() => {
                let still_valid = current_doc.as_ref().is_none_or(|doc| doc.is_valid_at(now));
                if still_valid {
                    tracing::warn!(
                        detail = error.safe_detail(),
                        sequence = current_sequence,
                        "using last-known-good Direct configuration after refresh failure"
                    );
                    if let Ok(mut state) = self.state.write() {
                        state.refreshed_at = Some(Instant::now());
                    }
                    return Ok(current_effective);
                }
                Err(error)
            }
            Err(_) => Err(SecureClientError::cancelled()),
        }
    }

    fn fresh_cached(&self, now: u64, interval: std::time::Duration) -> Option<DirectConfig> {
        let state = self.state.read().ok()?;
        let valid = state
            .document
            .as_ref()
            .is_none_or(|doc| doc.is_valid_at(now));
        if valid && state.refreshed_at.is_some_and(|at| at.elapsed() < interval) {
            Some(state.effective.clone())
        } else {
            None
        }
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
    let Some(persisted) = read_persisted(path, limit_bytes)? else {
        return Ok(baseline);
    };
    let signed: SignedDocument =
        strict::decode(persisted.signed_config.as_bytes()).map_err(|_| {
            SecureClientError::configuration("direct config rollback journal is invalid")
        })?;
    // Allow recovering an expired signed update so its sequence floor cannot
    // be rolled back to the bundled baseline. If the user upgraded to a newer
    // app installation with a higher minimum_policy_sequence or rotated
    // account/publisher pins, ignore the incompatible prior journal.
    if let Ok((doc, effective)) =
        base.apply_signed_update(&signed, persisted.highest_sequence.max(1), now_unix(), true)
    {
        if doc.sequence != persisted.highest_sequence {
            return Err(SecureClientError::configuration(
                "direct config rollback journal is inconsistent",
            ));
        }
        Ok(DirectConfigState {
            effective,
            sequence: doc.sequence,
            document: Some(doc),
            refreshed_at: None,
        })
    } else {
        // If the bundled install raised minimum_policy_sequence above the
        // cached update, fall back cleanly to the newer bundled install
        // while refusing corrupted signatures when pins still match.
        let Ok(unpinned) = axiom_pool_protocol::direct_config::verify_direct_client_config(
            &signed,
            &base.verifier.publisher_key,
            persisted.highest_sequence.max(1),
            now_unix(),
            true,
        ) else {
            return Err(SecureClientError::configuration(
                "direct config rollback journal signature is invalid",
            ));
        };
        if unpinned.minimum_policy_sequence < base.verifier.minimum_policy_sequence {
            return Ok(baseline);
        }
        Err(SecureClientError::configuration(
            "direct config rollback journal does not match installed authority",
        ))
    }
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

fn persist_config(path: &Path, signed_config: &str, sequence: u64, limit: usize) -> Result<()> {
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
    let result = (|| {
        if let Some(existing) = read_persisted(path, limit)?
            && existing.highest_sequence > sequence
        {
            return Err(SecureClientError::attestation(
                "direct config rollback was rejected",
            ));
        }
        let encoded = serde_json::to_vec(&PersistedDirectConfig {
            highest_sequence: sequence,
            signed_config: signed_config.to_owned(),
        })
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
        if let Ok(dir) = fs::File::open(parent) {
            let _ = dir.sync_all();
        }
        Ok(())
    })();
    let _ = lock_file.unlock();
    result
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
mod tests {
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

    #[tokio::test]
    async fn live_signed_direct_config_rotates_client_to_media_worker_and_protects_rollback() {
        let (publisher_key, publisher_hex) = test_publisher();
        let dir = tempfile::tempdir().unwrap();
        let cache_path = dir.path().join("direct-config.json");
        let direct_response: Arc<std::sync::Mutex<Option<(String, String)>>> =
            Arc::new(std::sync::Mutex::new(None));
        let near_model = serde_json::json!([{
            "relay_contract_version": 2, "id": "near-model", "label": "NEAR model",
            "short_label": "NEAR model", "model": "model/upstream",
            "base_url": "https://worker.near.ai/v1", "provider": "near",
            "provider_label": "NEAR AI", "e2ee_protocol": "near-v3",
            "e2ee_encryption_version": 2, "attestation_protocol": "near-tdx-nvidia-v2",
            "context_window_tokens": 32768, "max_output_tokens": 4096,
            "input_price_microusd_per_million_tokens": 250_000,
            "output_price_microusd_per_million_tokens": 1_500_000
        }]);
        let (relay, server) = mock_api(Arc::clone(&direct_response), near_model.to_string()).await;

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
}
