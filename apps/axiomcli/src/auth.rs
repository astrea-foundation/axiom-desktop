//! Native account sessions and OS credential-store integration.
//!
//! Native login is approved in the system browser and bound to this process
//! with a loopback callback, a one-time device secret, and PKCE S256. The
//! durable credential contains a rotating refresh token and recovery attempt
//! kept only in the platform credential store. Access tokens are short-lived and memory-only. A manual
//! `AXIOM_API_KEY` is an explicit automation credential and never enters the
//! native-session persistence path.
//! Explicit debug-only loopback development can use an owner-only local file.

use std::{
    fs::{self, OpenOptions},
    io::Write as _,
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
    time::Duration,
};

use async_trait::async_trait;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{DateTime, Utc};
use fs2::FileExt as _;
use reqwest::{Client, StatusCode, Url};
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::{TcpListener, TcpStream},
    sync::Mutex as AsyncMutex,
};
use tokio_util::sync::CancellationToken;

use crate::{AxiomError, Result};

pub(crate) const KEYRING_SERVICE: &str = "stream.axiom.axiomcli";
const KEYRING_ACCOUNT_PREFIX: &str = "native-refresh-token-v1";
pub(crate) const ISOLATED_ACCOUNT_PREFIX: &str = "native-refresh-token-v1-isolated-";
const MAX_TOKEN_BYTES: usize = 8 * 1024;
const MAX_HTTP_REQUEST_BYTES: usize = 16 * 1024;
const CREDENTIAL_OPERATION_TIMEOUT: Duration = Duration::from_secs(3);
const CREDENTIAL_TIMEOUT_MARKER: &str =
    "timed out; the system credential store remains unavailable";
const AUTH_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const AUTH_REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
const DEFAULT_MINIMUM_ACCESS_LIFETIME: Duration = Duration::from_secs(120);
/// Session validation leases an access token with at least this much lifetime
/// left. The same short bound limits how long a completed validation may be
/// re-published without asking the server again.
const VALIDATION_ACCESS_LIFETIME: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CredentialSource {
    Environment,
    SystemKeyring,
    LocalDevelopmentFile,
}

impl CredentialSource {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Environment => "AXIOM_API_KEY",
            Self::SystemKeyring => "system credential store",
            Self::LocalDevelopmentFile => "local development credential file",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LoginMethod {
    Passkey,
    Google,
    Password,
    #[serde(rename = "ethereum")]
    EthereumWallet,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct AccountProfile {
    pub id: String,
    pub display_name: Option<String>,
    pub avatar_url: Option<String>,
    pub verified_email: Option<String>,
    pub linked_methods: Vec<LoginMethod>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeSessionStatus {
    pub id: Option<String>,
    pub expires_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountStatus {
    pub account: AccountProfile,
    pub session: NativeSessionStatus,
    pub source: CredentialSource,
    generation: u64,
    revision: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ValidationStatus {
    Missing,
    Valid(AccountStatus),
    Expired,
    Unavailable(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VersionedValidationStatus {
    pub status: ValidationStatus,
    pub revision: u64,
}

impl VersionedValidationStatus {
    /// A status published after local account preparation must describe the
    /// account whose store was prepared (`None` when the store was closed).
    /// Any other valid identity is reported as unavailable, so the client
    /// refreshes instead of pairing it with different local data.
    #[must_use]
    pub fn for_prepared_account(self, prepared_account_id: Option<&str>) -> Self {
        match &self.status {
            ValidationStatus::Valid(status)
                if prepared_account_id != Some(status.account.id.as_str()) =>
            {
                Self {
                    status: ValidationStatus::Unavailable(
                        "AstreaAI authorization changed while local chat storage was being prepared; refresh account status"
                            .into(),
                    ),
                    revision: self.revision,
                }
            }
            _ => self,
        }
    }
}

/// A bearer credential leased before a secure operation begins. Callers must
/// not log or serialize it. Obtaining a lease may rotate the native session;
/// once provider ciphertext may have been dispatched, callers must never retry
/// the inference merely because authorization subsequently fails.
pub struct AccessTokenLease {
    pub(crate) generation: u64,
    pub(crate) session_id: Option<String>,
    token: SecretString,
    pub expires_at: Option<DateTime<Utc>>,
}

pub(crate) struct AccountAccessTokenLease {
    access: AccessTokenLease,
    account_id: String,
    generation: u64,
}

impl AccountAccessTokenLease {
    pub(crate) fn expose_for_authorization(&self) -> &str {
        self.access.expose_for_authorization()
    }
}

impl std::fmt::Debug for AccountAccessTokenLease {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AccountAccessTokenLease")
            .field("access", &"[REDACTED]")
            .field("account_id", &self.account_id)
            .field("generation", &self.generation)
            .finish()
    }
}

impl std::fmt::Debug for AccessTokenLease {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AccessTokenLease")
            .field("token", &"[REDACTED]")
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

impl AccessTokenLease {
    #[must_use]
    pub fn expose_for_authorization(&self) -> &str {
        self.token.expose_secret()
    }
}

#[async_trait]
pub trait AccessTokenSource: Send + Sync {
    async fn access_token(
        &self,
        minimum_remaining: Duration,
        cancellation: &CancellationToken,
    ) -> Result<AccessTokenLease>;
}

enum InitialCredential {
    Loaded(Option<String>),
    /// A metadata lookup found an item; defer decrypting it until refresh owns
    /// the process-shared lock, rather than reading the password twice.
    #[cfg(target_os = "macos")]
    Deferred,
}

trait CredentialStore: Send + Sync {
    fn source(&self) -> CredentialSource;
    fn initial_credential(&self) -> std::result::Result<InitialCredential, String> {
        self.load().map(InitialCredential::Loaded)
    }
    fn load(&self) -> std::result::Result<Option<String>, String>;
    fn save(&self, credential: &str) -> std::result::Result<(), String>;
    fn delete(&self) -> std::result::Result<(), String>;
    fn client_id_path(&self) -> &Path;
    fn refresh_lock_path(&self) -> &Path;
    fn legacy_refresh_lock_path(&self) -> Option<&Path> {
        None
    }
    fn lock_paths(&self) -> Vec<PathBuf> {
        ordered_lock_paths(self.refresh_lock_path(), self.legacy_refresh_lock_path())
    }
}

fn ordered_lock_paths(primary: &Path, legacy: Option<&Path>) -> Vec<PathBuf> {
    let mut paths = vec![primary.to_owned()];
    if let Some(legacy_path) = legacy
        && legacy_path != primary
    {
        paths.push(legacy_path.to_owned());
    }
    paths.sort();
    paths.dedup();
    paths
}

fn load_with_legacy_migration(
    load_primary: impl FnOnce() -> std::result::Result<Option<String>, String>,
    load_legacy: impl FnOnce() -> std::result::Result<Option<String>, String>,
    save_primary: impl FnOnce(&str) -> std::result::Result<(), String>,
    delete_legacy: impl FnOnce() -> std::result::Result<(), String>,
) -> std::result::Result<Option<String>, String> {
    if let Some(primary) = load_primary()? {
        validate_saved_credential(&primary)?;
        // A prior write may have committed before legacy cleanup failed.
        cleanup_after_commit(delete_legacy);
        return Ok(Some(primary));
    }
    let Some(legacy) = load_legacy()? else {
        return Ok(None);
    };
    validate_saved_credential(&legacy)?;
    save_primary(&legacy)?;
    cleanup_after_commit(delete_legacy);
    Ok(Some(legacy))
}

pub(crate) fn validate_saved_credential(value: &str) -> std::result::Result<(), String> {
    validate_token_shape(value, "stored refresh token")
        .and_then(|()| decode_refresh_credential(value))
        .map(|_| ())
        .map_err(|_| "invalid saved native refresh credential".to_owned())
}

// Once the new credential has committed, replaying the old rotation is unsafe.
// Cleanup is retried on the next locked load/save. Explicit logout stays strict.
pub(crate) fn cleanup_after_commit(delete: impl FnOnce() -> std::result::Result<(), String>) {
    if delete().is_err() {
        tracing::warn!("Native session saved, but legacy credential cleanup needs a retry");
    }
}

fn delete_primary_and_legacy(
    delete_primary: impl FnOnce() -> std::result::Result<(), String>,
    delete_legacy: impl FnOnce() -> std::result::Result<(), String>,
) -> std::result::Result<(), String> {
    // If cleanup fails, retain the authoritative primary so a stale legacy
    // credential cannot be re-imported on the next start.
    delete_legacy().map_err(|error| format!("legacy credential deletion failed: {error}"))?;
    delete_primary().map_err(|error| format!("primary credential deletion failed: {error}"))
}

#[derive(Debug)]
struct KeyringStore {
    client_id_path: PathBuf,
    refresh_lock_path: PathBuf,
    legacy_refresh_lock_path: Option<PathBuf>,
    account_name: String,
    legacy_account_name: Option<String>,
    #[cfg(target_os = "macos")]
    data_root: PathBuf,
}

impl KeyringStore {
    #[cfg(not(target_os = "macos"))]
    fn entry_for(account: &str) -> std::result::Result<keyring::Entry, String> {
        keyring::Entry::new(KEYRING_SERVICE, account)
            .map_err(|error| format!("system credential store is unavailable: {error}"))
    }

    #[cfg(target_os = "macos")]
    fn contains_slot(&self, account: &str) -> std::result::Result<bool, String> {
        crate::native_secrets::revision_or_legacy_entry_exists(
            &self.data_root,
            KEYRING_SERVICE,
            account,
        )
    }

    #[cfg_attr(not(target_os = "macos"), allow(clippy::unused_self))]
    fn load_slot(&self, account: &str) -> std::result::Result<Option<String>, String> {
        #[cfg(target_os = "macos")]
        {
            crate::native_secrets::read(&self.data_root, KEYRING_SERVICE, account)?
                .map(|bytes| {
                    std::str::from_utf8(&bytes)
                        .map(str::to_owned)
                        .map_err(|_| "Saved sign-in credential has an invalid format".into())
                })
                .transpose()
        }
        #[cfg(not(target_os = "macos"))]
        match Self::entry_for(account)?.get_password() {
            Ok(value) => Ok(Some(value)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(error) => Err(format!(
                "could not read the system credential store: {error}"
            )),
        }
    }

    #[cfg_attr(not(target_os = "macos"), allow(clippy::unused_self))]
    fn save_slot(&self, account: &str, credential: &str) -> std::result::Result<(), String> {
        #[cfg(target_os = "macos")]
        {
            crate::native_secrets::write(
                &self.data_root,
                KEYRING_SERVICE,
                account,
                credential.as_bytes(),
            )
            .map_err(|error| format!("could not write the system credential store: {error}"))
        }
        #[cfg(not(target_os = "macos"))]
        Self::entry_for(account)?
            .set_password(credential)
            .map_err(|error| format!("could not write the system credential store: {error}"))
    }

    #[cfg_attr(not(target_os = "macos"), allow(clippy::unused_self))]
    fn delete_slot(&self, account: &str) -> std::result::Result<(), String> {
        #[cfg(target_os = "macos")]
        {
            crate::native_secrets::delete(&self.data_root, KEYRING_SERVICE, account)
        }
        #[cfg(not(target_os = "macos"))]
        match Self::entry_for(account)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(error) => Err(format!(
                "could not clear the system credential store: {error}"
            )),
        }
    }

    fn delete_legacy_slot(&self) -> std::result::Result<(), String> {
        match self.legacy_account_name.as_deref() {
            Some(account) => self.delete_slot(account),
            None => Ok(()),
        }
    }
}

impl CredentialStore for KeyringStore {
    fn source(&self) -> CredentialSource {
        CredentialSource::SystemKeyring
    }

    #[cfg(target_os = "macos")]
    fn initial_credential(&self) -> std::result::Result<InitialCredential, String> {
        let has_primary = self.contains_slot(&self.account_name)?;
        let has_legacy = match self.legacy_account_name.as_deref() {
            Some(legacy) => self.contains_slot(legacy)?,
            None => false,
        };
        if has_primary || has_legacy {
            Ok(InitialCredential::Deferred)
        } else {
            Ok(InitialCredential::Loaded(None))
        }
    }

    fn load(&self) -> std::result::Result<Option<String>, String> {
        load_with_legacy_migration(
            || self.load_slot(&self.account_name),
            || match self.legacy_account_name.as_deref() {
                Some(account) => self.load_slot(account),
                None => Ok(None),
            },
            |credential| self.save_slot(&self.account_name, credential),
            || self.delete_legacy_slot(),
        )
    }

    fn save(&self, credential: &str) -> std::result::Result<(), String> {
        validate_saved_credential(credential)?;
        self.save_slot(&self.account_name, credential)?;
        cleanup_after_commit(|| self.delete_legacy_slot());
        Ok(())
    }

    fn delete(&self) -> std::result::Result<(), String> {
        delete_primary_and_legacy(
            || self.delete_slot(&self.account_name),
            || self.delete_legacy_slot(),
        )
    }

    fn client_id_path(&self) -> &Path {
        &self.client_id_path
    }

    fn refresh_lock_path(&self) -> &Path {
        &self.refresh_lock_path
    }

    fn legacy_refresh_lock_path(&self) -> Option<&Path> {
        self.legacy_refresh_lock_path.as_deref()
    }
}

#[derive(Debug)]
struct EnvironmentStore {
    client_id_path: PathBuf,
    refresh_lock_path: PathBuf,
}

impl CredentialStore for EnvironmentStore {
    fn source(&self) -> CredentialSource {
        CredentialSource::Environment
    }

    fn load(&self) -> std::result::Result<Option<String>, String> {
        Ok(None)
    }

    fn save(&self, _credential: &str) -> std::result::Result<(), String> {
        Err("AXIOM_API_KEY is an environment-owned automation credential".into())
    }

    fn delete(&self) -> std::result::Result<(), String> {
        Err("unset AXIOM_API_KEY to remove the automation credential".into())
    }

    fn client_id_path(&self) -> &Path {
        &self.client_id_path
    }

    fn refresh_lock_path(&self) -> &Path {
        &self.refresh_lock_path
    }
}

#[derive(Debug)]
struct UnavailableStore {
    detail: String,
    client_id_path: PathBuf,
    refresh_lock_path: PathBuf,
}

/// Explicit local development storage, never selected as a Keychain fallback.
#[cfg(all(debug_assertions, unix))]
#[derive(Debug)]
struct LocalDevelopmentStore {
    path: PathBuf,
    legacy_path: Option<PathBuf>,
    client_id_path: PathBuf,
    refresh_lock_path: PathBuf,
    legacy_refresh_lock_path: Option<PathBuf>,
}

#[cfg(all(debug_assertions, unix))]
impl LocalDevelopmentStore {
    fn check_file_at(path: &Path) -> std::result::Result<bool, String> {
        use std::os::unix::fs::PermissionsExt as _;
        match fs::symlink_metadata(path) {
            Ok(meta)
                if meta.is_file()
                    && !meta.file_type().is_symlink()
                    && meta.permissions().mode().trailing_zeros() >= 6
                    && meta.len() <= MAX_TOKEN_BYTES as u64 =>
            {
                Ok(true)
            }
            Ok(_) => Err(
                "local development credential file must be a bounded owner-only regular file"
                    .into(),
            ),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(_) => Err("could not inspect local development credential file".into()),
        }
    }

    fn load_file_at(path: &Path) -> std::result::Result<Option<String>, String> {
        use std::io::Read as _;
        if !Self::check_file_at(path)? {
            return Ok(None);
        }
        let mut file =
            fs::File::open(path).map_err(|_| "could not open local development credential file")?;
        let mut token = String::new();
        std::io::Read::by_ref(&mut file)
            .take((MAX_TOKEN_BYTES + 1) as u64)
            .read_to_string(&mut token)
            .map_err(|_| "could not read local development credential file")?;
        if token.len() > MAX_TOKEN_BYTES {
            return Err("local development credential exceeds limit".into());
        }
        Ok(Some(token))
    }

    fn save_file_at(path: &Path, credential: &str) -> std::result::Result<(), String> {
        if validate_token_shape(credential, "local development refresh token").is_err() {
            return Err("invalid local development refresh token".into());
        }
        Self::check_file_at(path)?;
        let parent = path.parent().ok_or("missing local credential directory")?;
        let mut temporary = tempfile::NamedTempFile::new_in(parent)
            .map_err(|_| "could not create local development credential file")?;
        set_file_permissions(temporary.path())
            .map_err(|_| "could not protect local development credential file")?;
        temporary
            .write_all(credential.as_bytes())
            .map_err(|_| "could not write local development credential file")?;
        temporary
            .as_file()
            .sync_all()
            .map_err(|_| "could not sync local development credential file")?;
        temporary
            .persist(path)
            .map_err(|_| "could not commit local development credential file")?;
        fs::File::open(parent)
            .and_then(|f| f.sync_all())
            .map_err(|_| "could not sync local development credential directory")?;
        Ok(())
    }

    fn delete_file_at(path: &Path) -> std::result::Result<(), String> {
        if Self::check_file_at(path)? {
            fs::remove_file(path).map_err(|_| "could not remove local development credential")?;
        }
        Ok(())
    }
}

#[cfg(all(debug_assertions, unix))]
impl CredentialStore for LocalDevelopmentStore {
    fn source(&self) -> CredentialSource {
        CredentialSource::LocalDevelopmentFile
    }
    fn load(&self) -> std::result::Result<Option<String>, String> {
        load_with_legacy_migration(
            || Self::load_file_at(&self.path),
            || match &self.legacy_path {
                Some(legacy) => Self::load_file_at(legacy),
                None => Ok(None),
            },
            |credential| Self::save_file_at(&self.path, credential),
            || match &self.legacy_path {
                Some(legacy) => Self::delete_file_at(legacy),
                None => Ok(()),
            },
        )
    }
    fn save(&self, credential: &str) -> std::result::Result<(), String> {
        validate_saved_credential(credential)?;
        Self::save_file_at(&self.path, credential)?;
        if let Some(legacy) = &self.legacy_path {
            cleanup_after_commit(|| Self::delete_file_at(legacy));
        }
        Ok(())
    }
    fn delete(&self) -> std::result::Result<(), String> {
        delete_primary_and_legacy(
            || Self::delete_file_at(&self.path),
            || match &self.legacy_path {
                Some(legacy) => Self::delete_file_at(legacy),
                None => Ok(()),
            },
        )
    }
    fn client_id_path(&self) -> &Path {
        &self.client_id_path
    }
    fn refresh_lock_path(&self) -> &Path {
        &self.refresh_lock_path
    }
    fn legacy_refresh_lock_path(&self) -> Option<&Path> {
        self.legacy_refresh_lock_path.as_deref()
    }
}

fn local_development_credentials(
    api: &Url,
    auth: &Url,
    requested: Option<&std::ffi::OsStr>,
) -> Result<bool> {
    let Some(requested) = requested else {
        return Ok(false);
    };
    let loopback = |url: &Url| match url.host() {
        Some(url::Host::Domain("localhost")) => true,
        Some(url::Host::Ipv4(address)) => address.is_loopback(),
        Some(url::Host::Ipv6(address)) => address.is_loopback(),
        _ => false,
    };
    if requested != "1" || !cfg!(all(debug_assertions, unix)) || !loopback(api) || !loopback(auth) {
        return Err(AxiomError::Config("local development credentials require an explicit Unix debug build with loopback API and auth origins".into()));
    }
    Ok(true)
}

#[cfg(all(test, debug_assertions, unix))]
mod local_development_tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt as _, symlink};

    #[test]
    fn local_credential_mode_requires_opt_in_and_both_loopback_origins() {
        let local = Url::parse("https://127.0.0.1:9443").unwrap();
        let remote = Url::parse("https://api.ai.astrea.systems").unwrap();
        assert!(!local_development_credentials(&remote, &remote, None).unwrap());
        assert!(
            local_development_credentials(&local, &local, Some(std::ffi::OsStr::new("1"))).unwrap()
        );
        assert!(
            local_development_credentials(&remote, &local, Some(std::ffi::OsStr::new("1")))
                .is_err()
        );
        assert!(
            local_development_credentials(&local, &remote, Some(std::ffi::OsStr::new("1")))
                .is_err()
        );
        assert!(
            local_development_credentials(&local, &local, Some(std::ffi::OsStr::new("true")))
                .is_err()
        );
    }

    #[test]
    fn development_credentials_persist_privately_without_touching_keychain() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("development.token");
        let store = || LocalDevelopmentStore {
            path: path.clone(),
            legacy_path: None,
            client_id_path: temp.path().join("identity"),
            refresh_lock_path: temp.path().join("refresh.lock"),
            legacy_refresh_lock_path: None,
        };
        assert_eq!(store().load().unwrap(), None);
        let token = "development-refresh-token-with-enough-entropy";
        store().save(token).unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(store().load().unwrap().as_deref(), Some(token));
        assert_eq!(store().source(), CredentialSource::LocalDevelopmentFile);
        assert!(!format!("{:?}", store()).contains(token));
        store().delete().unwrap();
        assert_eq!(store().load().unwrap(), None);
    }

    #[test]
    fn development_credentials_reject_shared_files_and_symlinks() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("development.token");
        let store = LocalDevelopmentStore {
            path: path.clone(),
            legacy_path: None,
            client_id_path: temp.path().join("identity"),
            refresh_lock_path: temp.path().join("refresh.lock"),
            legacy_refresh_lock_path: None,
        };
        fs::write(&path, "development-refresh-token-with-enough-entropy").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(store.load().is_err());
        assert!(
            store
                .save("development-refresh-token-with-enough-entropy")
                .is_err()
        );
        fs::remove_file(&path).unwrap();
        let target = temp.path().join("unrelated");
        fs::write(&target, "unchanged").unwrap();
        symlink(&target, &path).unwrap();
        assert!(store.load().is_err());
        assert!(store.delete().is_err());
        assert_eq!(fs::read_to_string(target).unwrap(), "unchanged");
    }
}

/// Process-local credential storage used only by debug test runners. This
/// keeps PTY/process tests independent of the host keyring without ever
/// introducing a plaintext refresh-token file format.
#[cfg(debug_assertions)]
#[derive(Debug)]
struct EphemeralTestStore {
    credential: RwLock<Option<String>>,
    client_id_path: PathBuf,
    refresh_lock_path: PathBuf,
}

#[cfg(debug_assertions)]
impl CredentialStore for EphemeralTestStore {
    fn source(&self) -> CredentialSource {
        CredentialSource::SystemKeyring
    }

    fn load(&self) -> std::result::Result<Option<String>, String> {
        Ok(self
            .credential
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone())
    }

    fn save(&self, credential: &str) -> std::result::Result<(), String> {
        *self
            .credential
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(credential.to_owned());
        Ok(())
    }

    fn delete(&self) -> std::result::Result<(), String> {
        *self
            .credential
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        Ok(())
    }

    fn client_id_path(&self) -> &Path {
        &self.client_id_path
    }

    fn refresh_lock_path(&self) -> &Path {
        &self.refresh_lock_path
    }
}

impl CredentialStore for UnavailableStore {
    fn source(&self) -> CredentialSource {
        CredentialSource::SystemKeyring
    }

    fn load(&self) -> std::result::Result<Option<String>, String> {
        Err(self.detail.clone())
    }

    fn save(&self, _credential: &str) -> std::result::Result<(), String> {
        Err(self.detail.clone())
    }

    fn delete(&self) -> std::result::Result<(), String> {
        Err(self.detail.clone())
    }

    fn client_id_path(&self) -> &Path {
        &self.client_id_path
    }

    fn refresh_lock_path(&self) -> &Path {
        &self.refresh_lock_path
    }
}

#[derive(Clone)]
struct CachedAccessToken {
    token: SecretString,
    expires_at: DateTime<Utc>,
}

struct AuthState {
    automation_key: Option<SecretString>,
    refresh_token: Option<SecretString>,
    refresh_token_pending: bool,
    access_token: Option<CachedAccessToken>,
    account: Option<AccountProfile>,
    session: Option<NativeSessionStatus>,
    source: CredentialSource,
    generation: u64,
    revision: u64,
    unavailable_detail: Option<String>,
    external_change_pending: bool,
}

impl std::fmt::Debug for AuthState {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AuthState")
            .field(
                "automation_key",
                &self.automation_key.as_ref().map(|_| "[REDACTED]"),
            )
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("refresh_token_pending", &self.refresh_token_pending)
            .field(
                "access_token",
                &self.access_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("account", &self.account)
            .field("session", &self.session)
            .field("source", &self.source)
            .field("generation", &self.generation)
            .field("revision", &self.revision)
            .field("unavailable_detail", &self.unavailable_detail)
            .field("external_change_pending", &self.external_change_pending)
            .finish()
    }
}

struct AuthShared {
    state: RwLock<AuthState>,
    operations: Arc<AsyncMutex<()>>,
}

/// Coordinated file locks covering the active (and any legacy) session slots.
struct CredentialLock {
    files: Vec<fs::File>,
}

impl CredentialLock {
    fn try_clone(&self) -> std::io::Result<Self> {
        let files = self
            .files
            .iter()
            .map(fs::File::try_clone)
            .collect::<std::io::Result<Vec<_>>>()?;
        Ok(Self { files })
    }
}

/// The observed credential and the lock that keeps cooperating CLI/Desktop
/// processes from changing it until this rotation commits. Do not log it.
struct CredentialSnapshot {
    value: Option<String>,
    lock: CredentialLock,
}

#[derive(Clone)]
pub struct AuthManager {
    shared: Arc<AuthShared>,
    store: Arc<dyn CredentialStore>,
    client: Client,
    api_base_url: Url,
    auth_base_url: Url,
    launch_browser: bool,
    client_kind: Option<axiom_secure_client::NativeClientKind>,
}

impl std::fmt::Debug for AuthManager {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AuthManager")
            .field("state", &self.shared.state)
            .field("api_base_url", &self.api_base_url)
            .field("auth_base_url", &self.auth_base_url)
            .field("launch_browser", &self.launch_browser)
            .finish_non_exhaustive()
    }
}

impl AuthManager {
    pub fn new(api_base_url: &str, timeout: Duration) -> Result<Self> {
        let paths = crate::paths::AxiomPaths::discover()?;
        Self::new_with_paths(api_base_url, timeout, &paths)
    }

    pub async fn new_with_paths_async(
        api_base_url: &str,
        timeout: Duration,
        paths: &crate::paths::AxiomPaths,
    ) -> Result<Self> {
        let owned_api_base_url = api_base_url.to_owned();
        let owned_paths = paths.clone();
        let initialization = tokio::task::spawn_blocking(move || {
            Self::new_with_paths(&owned_api_base_url, timeout, &owned_paths)
        });
        initialization.await.map_err(|error| {
            AxiomError::Storage(format!("credential initialization task failed: {error}"))
        })?
    }

    /// Build a signed-out, process-local auth surface for the deterministic
    /// debug runners. Production builds cannot call this constructor.
    #[cfg(debug_assertions)]
    pub fn new_ephemeral_test(
        api_base_url: &str,
        timeout: Duration,
        paths: &crate::paths::AxiomPaths,
    ) -> Result<Self> {
        let (client, api_base_url, auth_base_url) = build_client(api_base_url, timeout)?;
        let (_, refresh_lock_path) = credential_scope(&api_base_url, &paths.identity_path());
        let store: Arc<dyn CredentialStore> = Arc::new(EphemeralTestStore {
            credential: RwLock::new(None),
            client_id_path: paths.identity_path(),
            refresh_lock_path,
        });
        let source = store.source();
        let mut manager = Self::from_parts(
            store,
            client,
            api_base_url,
            auth_base_url,
            AuthState {
                automation_key: None,
                refresh_token: None,
                refresh_token_pending: false,
                access_token: None,
                account: None,
                session: None,
                source,
                generation: 0,
                revision: 0,
                unavailable_detail: None,
                external_change_pending: false,
            },
        );
        manager.launch_browser = false;
        Ok(manager)
    }

    pub fn new_with_paths(
        api_base_url: &str,
        timeout: Duration,
        paths: &crate::paths::AxiomPaths,
    ) -> Result<Self> {
        let (client, api_base_url, auth_base_url) = build_client(api_base_url, timeout)?;
        let development_file = local_development_credentials(
            &api_base_url,
            &auth_base_url,
            std::env::var_os("AXIOMCLI_LOCAL_DEV_CREDENTIALS").as_deref(),
        )?;
        let deployment = DeploymentScope::resolve(&api_base_url, paths);
        let (keyring_account, refresh_lock_path) =
            deployment.credential(&api_base_url, &paths.identity_path());
        let legacy_scope = deployment.legacy(&api_base_url, &paths.identity_path());
        if let Ok(value) = std::env::var("AXIOM_API_KEY") {
            if development_file {
                return Err(AxiomError::Config(
                    "local development sessions cannot be combined with an automation key".into(),
                ));
            }
            validate_api_key_shape(&value)?;
            let store: Arc<dyn CredentialStore> = Arc::new(EnvironmentStore {
                client_id_path: paths.identity_path(),
                refresh_lock_path,
            });
            let source = store.source();
            return Ok(Self::from_parts(
                store,
                client,
                api_base_url,
                auth_base_url,
                AuthState {
                    automation_key: Some(SecretString::from(value)),
                    refresh_token: None,
                    refresh_token_pending: false,
                    access_token: None,
                    account: None,
                    session: None,
                    source,
                    generation: 0,
                    revision: 0,
                    unavailable_detail: None,
                    external_change_pending: false,
                },
            ));
        }

        if let Ok(requested) = std::env::var("AXIOMCLI_CREDENTIAL_STORE")
            && requested != "keyring"
        {
            return Err(AxiomError::Config(
                "native sessions require the system credential store; plaintext file storage is not supported"
                    .into(),
            ));
        }
        let keyring: Arc<dyn CredentialStore> = if development_file {
            #[cfg(all(debug_assertions, unix))]
            {
                let directory = paths
                    .data_root()
                    .join("shared")
                    .join("development-credentials");
                if let Ok(meta) = fs::symlink_metadata(&directory)
                    && (!meta.is_dir() || meta.file_type().is_symlink())
                {
                    return Err(AxiomError::Config(
                        "local development credential directory must not be a symlink".into(),
                    ));
                }
                fs::create_dir_all(&directory).map_err(|_| {
                    AxiomError::Storage("could not create local credential directory".into())
                })?;
                set_directory_permissions(&directory).map_err(|_| {
                    AxiomError::Storage("could not protect local credential directory".into())
                })?;
                let legacy_path = legacy_scope
                    .as_ref()
                    .map(|(account, _)| directory.join(format!("{account}.token")));
                let legacy_refresh_lock_path = legacy_scope
                    .as_ref()
                    .map(|(account, _)| directory.join(format!("{account}.lock")));
                Arc::new(LocalDevelopmentStore {
                    path: directory.join(format!("{keyring_account}.token")),
                    legacy_path,
                    client_id_path: paths.identity_path(),
                    refresh_lock_path: directory.join(format!("{keyring_account}.lock")),
                    legacy_refresh_lock_path,
                })
            }
            #[cfg(not(all(debug_assertions, unix)))]
            {
                return Err(AxiomError::Config(
                    "local development credential storage is unavailable".into(),
                ));
            }
        } else {
            let (legacy_account_name, legacy_refresh_lock_path) = match legacy_scope {
                Some((account, lock_path)) => (Some(account), Some(lock_path)),
                None => (None, None),
            };
            Arc::new(KeyringStore {
                client_id_path: paths.identity_path(),
                refresh_lock_path,
                legacy_refresh_lock_path,
                account_name: keyring_account,
                legacy_account_name,
                #[cfg(target_os = "macos")]
                data_root: paths.data_root().to_owned(),
            })
        };
        let _credential_lock = acquire_refresh_file_locks(&keyring.lock_paths())?;
        match keyring.initial_credential() {
            Ok(initial) => {
                let (token, refresh_token_pending) = match initial {
                    InitialCredential::Loaded(token) => (token, false),
                    #[cfg(target_os = "macos")]
                    InitialCredential::Deferred => (None, true),
                };
                let refresh_token = if let Some(value) = token {
                    if validate_token_shape(&value, "stored refresh token").is_ok() {
                        Some(SecretString::from(value))
                    } else {
                        if let Err(error) = keyring.delete() {
                            return Self::new_unavailable(
                                api_base_url.as_str(),
                                timeout,
                                paths,
                                &format!(
                                    "the system credential store contains an invalid native session and could not be cleared: {error}"
                                ),
                            );
                        }
                        None
                    }
                } else {
                    None
                };
                let source = keyring.source();
                Ok(Self::from_parts(
                    keyring,
                    client,
                    api_base_url,
                    auth_base_url,
                    AuthState {
                        automation_key: None,
                        refresh_token,
                        refresh_token_pending,
                        access_token: None,
                        account: None,
                        session: None,
                        source,
                        generation: 0,
                        revision: 0,
                        unavailable_detail: None,
                        external_change_pending: false,
                    },
                ))
            }
            Err(error) => Self::new_unavailable(
                api_base_url.as_str(),
                timeout,
                paths,
                &format!(
                    "the system credential store is unavailable: {error}; sign-in remains disabled until it is restored"
                ),
            ),
        }
    }

    fn new_unavailable(
        api_base_url: &str,
        timeout: Duration,
        paths: &crate::paths::AxiomPaths,
        detail: &str,
    ) -> Result<Self> {
        let (client, api_base_url, auth_base_url) = build_client(api_base_url, timeout)?;
        let (_, refresh_lock_path) = credential_scope(&api_base_url, &paths.identity_path());
        let store: Arc<dyn CredentialStore> = Arc::new(UnavailableStore {
            detail: detail.to_owned(),
            client_id_path: paths.identity_path(),
            refresh_lock_path,
        });
        let source = store.source();
        Ok(Self::from_parts(
            store,
            client,
            api_base_url,
            auth_base_url,
            AuthState {
                automation_key: None,
                refresh_token: None,
                refresh_token_pending: false,
                access_token: None,
                account: None,
                session: None,
                source,
                generation: 0,
                revision: 0,
                unavailable_detail: Some(detail.to_owned()),
                external_change_pending: false,
            },
        ))
    }

    fn from_parts(
        store: Arc<dyn CredentialStore>,
        client: Client,
        api_base_url: Url,
        auth_base_url: Url,
        state: AuthState,
    ) -> Self {
        Self {
            shared: Arc::new(AuthShared {
                state: RwLock::new(state),
                operations: Arc::new(AsyncMutex::new(())),
            }),
            store,
            client,
            api_base_url,
            auth_base_url,
            launch_browser: true,
            client_kind: None,
        }
    }

    /// Identify whether this native session belongs to Desktop or CLI.
    #[must_use]
    pub fn with_client_kind(mut self, client_kind: axiom_secure_client::NativeClientKind) -> Self {
        self.client_kind = Some(client_kind);
        self
    }

    #[must_use]
    pub const fn client_kind(&self) -> Option<axiom_secure_client::NativeClientKind> {
        self.client_kind
    }

    /// Let a desktop frontend open the validated URL using its own OS session.
    /// Native storage can use isolated XDG directories without changing which
    /// browser handles the authorization link.
    #[must_use]
    pub(crate) fn without_browser_launch(mut self) -> Self {
        self.launch_browser = false;
        self
    }

    /// Includes a stored credential awaiting its first protected read. Actual
    /// authorization still requires a successfully validated account session.
    #[must_use]
    pub fn has_credential(&self) -> bool {
        let state = self
            .shared
            .state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.automation_key.is_some()
            || state.refresh_token.is_some()
            || state.refresh_token_pending
    }

    #[must_use]
    pub fn credential_source(&self) -> CredentialSource {
        self.shared
            .state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .source
    }

    #[must_use]
    pub fn active_account_id(&self) -> Option<String> {
        self.shared
            .state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .account
            .as_ref()
            .map(|account| account.id.clone())
    }

    #[must_use]
    pub fn account_status_is_current(&self, status: &AccountStatus) -> bool {
        let state = self
            .shared
            .state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.generation == status.generation
            && state
                .account
                .as_ref()
                .is_some_and(|account| account.id == status.account.id)
    }

    #[must_use]
    pub const fn account_status_revision(status: &AccountStatus) -> u64 {
        status.revision
    }

    /// Reserve a monotonic publication revision for an in-progress account
    /// transition. The completed validation/logout publication will receive a
    /// later revision and therefore cannot be hidden by the switching reset.
    #[must_use]
    pub fn reserve_account_transition_revision(&self) -> u64 {
        self.next_revision()
    }

    /// Re-publish the validation that authorized local account preparation
    /// (opening that account's store) without contacting the server again.
    ///
    /// Preparation events reserve revisions later than the validation that
    /// started them, so its result needs a fresh revision before clients will
    /// apply it. `age` is the time since that validation completed.
    ///
    /// Returns `None`, and the caller must validate again, unless this manager
    /// still holds exactly the validated authorization: the same credential
    /// generation, source, account and session, no credential awaiting a
    /// protected read or external change, and an `age` no greater than
    /// `VALIDATION_ACCESS_LIFETIME`. Expired, missing and unavailable results
    /// are never re-published.
    #[must_use]
    pub fn republish_validation(
        &self,
        validation: &VersionedValidationStatus,
        age: Duration,
    ) -> Option<VersionedValidationStatus> {
        let ValidationStatus::Valid(status) = &validation.status else {
            return None;
        };
        if age > VALIDATION_ACCESS_LIFETIME {
            return None;
        }
        let mut state = self
            .shared
            .state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let has_credential = state.automation_key.is_some() || state.refresh_token.is_some();
        if !has_credential
            || state.refresh_token_pending
            || state.external_change_pending
            || state.unavailable_detail.is_some()
            || state.generation != status.generation
            || state.source != status.source
            || state.account.as_ref() != Some(&status.account)
            || state.session.as_ref() != Some(&status.session)
        {
            return None;
        }
        state.revision = state.revision.wrapping_add(1);
        let revision = state.revision;
        Some(VersionedValidationStatus {
            status: ValidationStatus::Valid(AccountStatus {
                revision,
                ..status.clone()
            }),
            revision,
        })
    }

    pub async fn access_token_for_secure_operation(
        &self,
        cancellation: &CancellationToken,
    ) -> Result<AccessTokenLease> {
        self.access_token(DEFAULT_MINIMUM_ACCESS_LIFETIME, cancellation)
            .await
    }

    /// Lease a native-account bearer for non-inference account APIs. Manual
    /// automation keys are intentionally excluded from Desktop billing.
    pub(crate) async fn access_token_for_account_operation(
        &self,
        cancellation: &CancellationToken,
    ) -> Result<AccountAccessTokenLease> {
        if self.credential_source() == CredentialSource::Environment {
            return Err(AxiomError::InvalidTransition(
                "this operation requires a native AstreaAI account session; AXIOM_API_KEY is automation-only"
                    .into(),
            ));
        }
        let access = self
            .access_token(Duration::from_secs(30), cancellation)
            .await?;
        let state = self
            .shared
            .state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let account_id = state
            .account
            .as_ref()
            .map(|account| account.id.clone())
            .ok_or_else(|| {
                AxiomError::InvalidTransition(
                    "refresh account status before using account services".into(),
                )
            })?;
        Ok(AccountAccessTokenLease {
            access,
            account_id,
            generation: state.generation,
        })
    }

    pub(crate) fn account_api_origin(&self) -> &Url {
        &self.api_base_url
    }

    pub(crate) fn account_access_is_current(&self, lease: &AccountAccessTokenLease) -> bool {
        let state = self
            .shared
            .state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.generation == lease.generation
            && state
                .account
                .as_ref()
                .is_some_and(|account| account.id == lease.account_id)
    }

    pub async fn validate(&self) -> ValidationStatus {
        self.validate_with_revision().await.status
    }

    pub async fn validate_with_revision(&self) -> VersionedValidationStatus {
        let revision = self.next_revision();
        if let Some(detail) = self.unavailable_detail() {
            return VersionedValidationStatus {
                status: ValidationStatus::Unavailable(detail),
                revision,
            };
        }
        if !self.has_credential() {
            return VersionedValidationStatus {
                status: ValidationStatus::Missing,
                revision,
            };
        }
        let had_pending_only = {
            let state = self
                .shared
                .state
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.refresh_token_pending
                && state.refresh_token.is_none()
                && state.automation_key.is_none()
        };
        let cancellation = CancellationToken::new();
        let (mut lease, mut from_cache) = match self
            .access_token_internal_tracked(VALIDATION_ACCESS_LIFETIME, &cancellation, true)
            .await
        {
            Ok(result) => result,
            Err(failure) => {
                let status = if let Some(detail) = self.unavailable_detail() {
                    ValidationStatus::Unavailable(detail)
                } else if !self.has_credential() {
                    if had_pending_only && failure.store_was_empty {
                        ValidationStatus::Missing
                    } else {
                        ValidationStatus::Expired
                    }
                } else {
                    ValidationStatus::Unavailable(failure.error.to_string())
                };
                return VersionedValidationStatus {
                    status,
                    revision: self.current_revision(),
                };
            }
        };
        let mut generation = self.generation();
        let mut retried_cached_unauthorized = false;
        let response = loop {
            let response = self
                .client
                .get(self.endpoint("/api/v1/auth/session"))
                .bearer_auth(lease.expose_for_authorization())
                .send()
                .await;
            let response = match response {
                Ok(response) => response,
                Err(error) => {
                    return VersionedValidationStatus {
                        status: ValidationStatus::Unavailable(format!(
                            "could not reach AstreaAI to validate this session: {error}"
                        )),
                        revision,
                    };
                }
            };
            if response.status() == StatusCode::UNAUTHORIZED
                && from_cache
                && !retried_cached_unauthorized
                && self.credential_source() != CredentialSource::Environment
            {
                retried_cached_unauthorized = true;
                self.invalidate_cached_access_token(generation, lease.expose_for_authorization());
                match self
                    .access_token_internal_tracked(VALIDATION_ACCESS_LIFETIME, &cancellation, true)
                    .await
                {
                    Ok((refreshed, refreshed_from_cache)) => {
                        lease = refreshed;
                        from_cache = refreshed_from_cache;
                        generation = self.generation();
                        continue;
                    }
                    Err(failure) => {
                        let status = if let Some(detail) = self.unavailable_detail() {
                            ValidationStatus::Unavailable(detail)
                        } else if !self.has_credential() {
                            ValidationStatus::Expired
                        } else {
                            ValidationStatus::Unavailable(failure.error.to_string())
                        };
                        return VersionedValidationStatus {
                            status,
                            revision: self.current_revision(),
                        };
                    }
                }
            }
            break response;
        };
        if response.status() == StatusCode::UNAUTHORIZED {
            let clear_revision = self
                .clear_if_generation(generation)
                .await
                .unwrap_or(revision);
            return VersionedValidationStatus {
                status: ValidationStatus::Expired,
                revision: clear_revision,
            };
        }
        if !response.status().is_success() {
            return VersionedValidationStatus {
                status: ValidationStatus::Unavailable(format!(
                    "AstreaAI session validation returned HTTP {}",
                    response.status()
                )),
                revision,
            };
        }
        let value = match response.json::<SessionResponse>().await {
            Ok(value) if value.authenticated => value,
            _ => {
                return VersionedValidationStatus {
                    status: ValidationStatus::Unavailable(
                        "AstreaAI returned an invalid session-validation response".into(),
                    ),
                    revision,
                };
            }
        };
        let Some(account) = value.account else {
            return VersionedValidationStatus {
                status: ValidationStatus::Unavailable(
                    "AstreaAI omitted the account from an authenticated session".into(),
                ),
                revision,
            };
        };
        if let Err(error) = validate_account(&account) {
            return VersionedValidationStatus {
                status: ValidationStatus::Unavailable(error.to_string()),
                revision,
            };
        }
        let session = value.session.map_or_else(
            || NativeSessionStatus {
                id: None,
                expires_at: lease
                    .expires_at
                    .map_or_else(|| Utc::now().to_rfc3339(), |value| value.to_rfc3339()),
            },
            Into::into,
        );
        if let Err(error) = validate_native_session(&session) {
            return VersionedValidationStatus {
                status: ValidationStatus::Unavailable(error.to_string()),
                revision,
            };
        }
        let source = {
            let mut state = self
                .shared
                .state
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.generation != generation {
                return VersionedValidationStatus {
                    status: ValidationStatus::Unavailable(
                        "AstreaAI account changed while validation was in progress; retry validation"
                            .into(),
                    ),
                    revision,
                };
            }
            if state
                .account
                .as_ref()
                .is_some_and(|current| current.id != account.id)
            {
                None
            } else {
                state.account = Some(account.clone());
                state.session = Some(session.clone());
                state.external_change_pending = false;
                Some(state.source)
            }
        };
        let Some(source) = source else {
            // A native session is permanently bound to one account. Treat an
            // identity change from the authoritative session endpoint as a
            // terminal session failure, not as an account switch that could
            // relabel the already-open local store.
            let clear_revision = self
                .clear_if_generation(generation)
                .await
                .unwrap_or(revision);
            return VersionedValidationStatus {
                status: ValidationStatus::Expired,
                revision: clear_revision,
            };
        };
        VersionedValidationStatus {
            status: ValidationStatus::Valid(AccountStatus {
                account,
                session,
                source,
                generation,
                revision,
            }),
            revision,
        }
    }

    pub async fn start_native_login(
        &self,
        method_hint: Option<LoginMethod>,
    ) -> Result<NativeLogin> {
        if self.credential_source() == CredentialSource::Environment {
            return Err(AxiomError::InvalidTransition(
                "AXIOM_API_KEY is active; unset it before starting an account session".into(),
            ));
        }
        if let Some(detail) = self.unavailable_detail() {
            return Err(AxiomError::Storage(detail));
        }
        {
            let credential_lock = self.acquire_credential_lock().await?;
            let persisted = match self.load_persisted_credential(&credential_lock).await {
                Ok(persisted) => persisted,
                Err(error) => {
                    self.clear_local_authorization(Some(error.to_string()));
                    return Err(error);
                }
            };
            self.resolve_pending_credential(persisted.as_deref());
            if persisted != self.refresh_token_value() {
                self.adopt_external_credential(persisted)?;
            }
        }
        if self.has_credential() {
            return Err(AxiomError::InvalidTransition(
                "sign out of the current AstreaAI account before starting another native login"
                    .into(),
            ));
        }
        let auth_generation = self.generation();
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let verifier = random_urlsafe(32)?;
        let code_challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        let callback_uri = format!("http://127.0.0.1:{port}/callback");
        let client_id_path = self.store.client_id_path().to_owned();
        let client_id = credential_task("client identity", move || {
            load_or_create_client_id(&client_id_path).map_err(|error| error.to_string())
        })
        .await?;
        let mut request = self
            .client
            .post(self.endpoint("/api/v1/auth/native/authorizations"))
            .json(&CreateAuthorizationRequest {
                code_challenge,
                callback_uri: callback_uri.clone(),
                client_id: client_id.clone(),
                client_name: client_name(&client_id),
                method_hint,
            });
        if let Some(kind) = self.client_kind {
            request = request.header("X-Axiom-Client-Kind", kind.as_header_value());
        }
        let response = request.send().await.map_err(|error| {
            // Keep transport causes (including TLS errors) visible across ACP,
            // without reflecting request URLs into Desktop's error banner.
            let error = anyhow::Error::new(error.without_url());
            AxiomError::Provider(format!("could not start login: {error:#}"))
        })?;
        if !response.status().is_success() {
            return Err(AxiomError::Provider(format!(
                "AstreaAI rejected the login request with HTTP {}",
                response.status()
            )));
        }
        let created = response.json::<CreatedAuthorization>().await.map_err(|_| {
            AxiomError::Protocol("invalid native login response from AstreaAI".into())
        })?;
        validate_created_authorization(&created, &self.auth_base_url, &callback_uri)?;
        let authorization_url = Url::parse(&created.authorization_url)
            .map_err(|_| AxiomError::Protocol("invalid authorization URL from AstreaAI".into()))?;
        let browser_opened =
            self.launch_browser && open::that_detached(authorization_url.as_str()).is_ok();
        Ok(NativeLogin {
            manager: self.clone(),
            listener,
            callback_host: format!("127.0.0.1:{port}"),
            authorization_id: created.id,
            device_code: SecretString::from(created.device_code),
            exchange_id: if created.exchange_recovery {
                Some(SecretString::from(random_urlsafe(32)?))
            } else {
                None
            },
            verifier: SecretString::from(verifier),
            state: SecretString::from(created.state),
            user_code: created.user_code,
            authorization_url,
            expires_at: created.expires_at,
            interval: Duration::from_secs(created.interval_seconds.clamp(1, 10)),
            browser_opened,
            auth_generation,
        })
    }

    /// Wait for any in-flight credential rotation or persistence task to
    /// finish before process shutdown so a committed server rotation is not
    /// abandoned before its rotated refresh token reaches the credential store.
    pub async fn drain_pending_operations(&self) {
        let _operation = Arc::clone(&self.shared.operations).lock_owned().await;
    }

    pub async fn logout_async(&self) -> Result<()> {
        self.logout_with_cancellation(&CancellationToken::new())
            .await
            .map(|_| ())
    }

    pub async fn logout_with_cancellation(&self, cancellation: &CancellationToken) -> Result<u64> {
        if self.credential_source() == CredentialSource::Environment {
            return Err(AxiomError::InvalidTransition(
                "AXIOM_API_KEY is controlled by the process environment; unset it to sign out"
                    .into(),
            ));
        }
        let bearer = if self.unavailable_detail().is_some() {
            None
        } else {
            match self.access_token(Duration::ZERO, cancellation).await {
                Ok(lease) => Some(lease),
                Err(AxiomError::Cancelled) => return Err(AxiomError::Cancelled),
                Err(_) => None,
            }
        };
        let operation_future = Arc::clone(&self.shared.operations).lock_owned();
        let _operation = tokio::select! {
            biased;
            () = cancellation.cancelled() => return Err(AxiomError::Cancelled),
            operation = operation_future => operation,
        };
        if let Some(bearer) = bearer {
            let _ = self
                .client
                .delete(self.endpoint("/api/v1/auth/session"))
                .bearer_auth(bearer.expose_for_authorization())
                .send()
                .await;
        }
        self.force_delete_persisted_and_clear().await
    }

    fn endpoint(&self, path: &str) -> Url {
        self.api_base_url
            .join(path)
            .expect("static API path is valid")
    }

    pub(crate) fn generation(&self) -> u64 {
        self.shared
            .state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .generation
    }

    fn next_revision(&self) -> u64 {
        let mut state = self
            .shared
            .state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.revision = state.revision.wrapping_add(1);
        state.revision
    }

    fn current_revision(&self) -> u64 {
        self.shared
            .state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .revision
    }

    fn unavailable_detail(&self) -> Option<String> {
        self.shared
            .state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .unavailable_detail
            .clone()
    }

    fn refresh_token_value(&self) -> Option<String> {
        self.shared
            .state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .refresh_token
            .as_ref()
            .map(|value| value.expose_secret().to_owned())
    }

    async fn acquire_credential_lock(&self) -> Result<CredentialLock> {
        let paths = self.store.lock_paths();
        let result = credential_task("native-session coordination", move || {
            acquire_refresh_file_locks(&paths).map_err(|error| error.to_string())
        })
        .await;
        if let Err(error) = &result {
            self.clear_local_authorization(Some(error.to_string()));
        }
        result
    }

    async fn load_persisted_credential(
        &self,
        credential_lock: &CredentialLock,
    ) -> Result<Option<String>> {
        let store = Arc::clone(&self.store);
        let lock = credential_lock.try_clone()?;
        let value = credential_task("credential read", move || {
            let _lock_keepalive = lock;
            store.load()
        })
        .await?;
        if let Some(value) = &value {
            validate_token_shape(value, "stored refresh token")?;
        }
        Ok(value)
    }

    async fn acquire_credential_snapshot(&self) -> Result<CredentialSnapshot> {
        let lock = self.acquire_credential_lock().await?;
        match self.load_persisted_credential(&lock).await {
            Ok(value) => Ok(CredentialSnapshot { value, lock }),
            Err(error) => {
                self.clear_local_authorization(Some(error.to_string()));
                Err(error)
            }
        }
    }

    fn resolve_pending_credential(&self, credential: Option<&str>) {
        let mut state = self
            .shared
            .state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.refresh_token_pending {
            state.refresh_token = credential.map(|value| SecretString::from(value.to_owned()));
            state.refresh_token_pending = false;
        }
    }

    fn invalidate_cached_access_token(&self, generation: u64, rejected_token: &str) {
        let mut state = self
            .shared
            .state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.generation == generation
            && state
                .access_token
                .as_ref()
                .is_some_and(|cached| cached.token.expose_secret() == rejected_token)
        {
            state.access_token = None;
        }
    }

    async fn save_persisted_credential(
        &self,
        credential: String,
        credential_lock: &CredentialLock,
    ) -> Result<()> {
        let store = Arc::clone(&self.store);
        let lock = credential_lock.try_clone()?;
        credential_task("credential persistence", move || {
            let _lock_keepalive = lock;
            store.save(&credential)
        })
        .await
    }

    async fn delete_persisted_credential(
        &self,
        credential_lock: &CredentialLock,
    ) -> std::result::Result<(), String> {
        let store = Arc::clone(&self.store);
        let lock = credential_lock.try_clone().map_err(|error| {
            format!("could not retain native-session coordination lock: {error}")
        })?;
        let mut task = tokio::task::spawn_blocking(move || (store.delete(), lock));
        match tokio::time::timeout(CREDENTIAL_OPERATION_TIMEOUT, &mut task).await {
            Ok(Ok((result, _lock))) => result,
            Ok(Err(_)) => Err("credential deletion task failed".into()),
            Err(_) => {
                // Keep the audience lock alive until the late deletion has
                // completed. A peer cannot save a replacement that this stale
                // task could subsequently remove.
                tokio::spawn(async move {
                    if let Ok((_result, lock)) = task.await {
                        drop(lock);
                    }
                });
                Err(credential_timeout_error("credential deletion").to_string())
            }
        }
    }

    fn adopt_external_credential(&self, credential: Option<String>) -> Result<()> {
        if let Some(value) = &credential {
            validate_token_shape(value, "stored refresh token")?;
        }
        let mut state = self
            .shared
            .state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.refresh_token = credential.map(SecretString::from);
        state.refresh_token_pending = false;
        state.access_token = None;
        state.account = None;
        state.session = None;
        state.unavailable_detail = None;
        state.external_change_pending = state.refresh_token.is_some();
        state.generation = state.generation.wrapping_add(1);
        state.revision = state.revision.wrapping_add(1);
        Ok(())
    }

    async fn exchange(
        &self,
        request: ExchangeRequest<'_>,
    ) -> std::result::Result<ExchangeResponse, ExchangePollError> {
        let response = self
            .client
            .post(self.endpoint("/api/v1/auth/native/exchange"))
            .json(&request)
            .send()
            .await
            .map_err(|error| {
                ExchangePollError::Transient(AxiomError::Provider(format!(
                    "login exchange failed: {error}"
                )))
            })?;
        let status = response.status();
        if !status.is_success() {
            if status == StatusCode::BAD_REQUEST {
                return Err(ExchangePollError::Terminal(AxiomError::Provider(
                    "This sign-in can no longer be completed. Sign in again to request a new browser approval.".into(),
                )));
            }
            let error = AxiomError::Provider(format!(
                "AstreaAI rejected the one-time login with HTTP {status}"
            ));
            return Err(
                if status == StatusCode::REQUEST_TIMEOUT
                    || status == StatusCode::TOO_MANY_REQUESTS
                    || status.is_server_error()
                {
                    ExchangePollError::Transient(error)
                } else {
                    ExchangePollError::Terminal(error)
                },
            );
        }
        let body = response.bytes().await.map_err(|_| {
            ExchangePollError::Transient(AxiomError::Protocol(
                "incomplete native login exchange response".into(),
            ))
        })?;
        serde_json::from_slice(&body).map_err(|error| {
            let wrapped = AxiomError::Protocol("invalid native login exchange response".into());
            if request.exchange_id.is_some() && error.is_eof() {
                ExchangePollError::Transient(wrapped)
            } else {
                ExchangePollError::Terminal(wrapped)
            }
        })
    }

    async fn finish_exchange(
        &self,
        response: ExchangeResponse,
        expected_generation: u64,
    ) -> Result<AccountStatus> {
        if response.status != "complete" {
            return Err(AxiomError::InvalidTransition(
                "authorization has not been approved yet".into(),
            ));
        }
        let bundle = response
            .bundle()
            .ok_or_else(|| AxiomError::Protocol("completed login omitted session tokens".into()))?;
        let _operation = Arc::clone(&self.shared.operations).lock_owned().await;
        if self.generation() != expected_generation {
            let _ = self
                .client
                .delete(self.endpoint("/api/v1/auth/session"))
                .bearer_auth(bundle.access_token.expose_secret())
                .send()
                .await;
            return Err(AxiomError::InvalidTransition(
                "AstreaAI authorization changed while browser sign-in was pending; start sign-in again"
                    .into(),
            ));
        }
        self.commit_bundle(bundle, true).await
    }

    async fn commit_bundle(
        &self,
        bundle: SessionBundle,
        force_identity_generation: bool,
    ) -> Result<AccountStatus> {
        let expected_refresh = self.refresh_token_value();
        let snapshot = match self.acquire_credential_snapshot().await {
            Ok(snapshot) => snapshot,
            Err(error) => {
                let _ = self
                    .client
                    .delete(self.endpoint("/api/v1/auth/session"))
                    .bearer_auth(bundle.access_token.expose_secret())
                    .send()
                    .await;
                return Err(error);
            }
        };
        self.commit_bundle_under_credential_lock(
            bundle,
            force_identity_generation,
            expected_refresh.as_deref(),
            &snapshot,
        )
        .await
    }

    async fn commit_bundle_under_credential_lock(
        &self,
        bundle: SessionBundle,
        force_identity_generation: bool,
        expected_refresh: Option<&str>,
        snapshot: &CredentialSnapshot,
    ) -> Result<AccountStatus> {
        let credential_lock = &snapshot.lock;
        if let Err(error) = validate_bundle(&bundle) {
            let _ = self
                .client
                .delete(self.endpoint("/api/v1/auth/session"))
                .bearer_auth(bundle.access_token.expose_secret())
                .send()
                .await;
            let _ = self
                .delete_if_matches_and_clear_under_credential_lock(
                    expected_refresh,
                    credential_lock,
                )
                .await;
            return Err(error);
        }
        let previous_account = self.active_account_id();
        if !force_identity_generation
            && previous_account
                .as_deref()
                .is_some_and(|id| id != bundle.account.id)
        {
            let _ = self
                .client
                .delete(self.endpoint("/api/v1/auth/session"))
                .bearer_auth(bundle.access_token.expose_secret())
                .send()
                .await;
            let _ = self
                .delete_if_matches_and_clear_under_credential_lock(
                    expected_refresh,
                    credential_lock,
                )
                .await;
            return Err(AxiomError::Protocol(
                "AstreaAI changed accounts during native-session rotation".into(),
            ));
        }
        // This exact value was read with the same lock held continuously
        // through the request. A second password read cannot discover a peer
        // rotation here and would ask macOS to approve the same secret again.
        let persisted = snapshot.value.clone();
        if persisted.as_deref() != expected_refresh {
            let _ = self
                .client
                .delete(self.endpoint("/api/v1/auth/session"))
                .bearer_auth(bundle.access_token.expose_secret())
                .send()
                .await;
            self.adopt_external_credential(persisted)?;
            return Err(account_changed());
        }
        let refresh = encode_refresh_credential(bundle.refresh_token.expose_secret())?;
        let persistence = self
            .save_persisted_credential(refresh.clone(), credential_lock)
            .await;
        if let Err(error) = persistence {
            let can_recover_rotation = !force_identity_generation
                && expected_refresh.is_some_and(|value| {
                    decode_refresh_credential(value)
                        .ok()
                        .and_then(|credential| credential.rotation_id)
                        .is_some()
                });
            if can_recover_rotation {
                // The prior refresh token and its matching rotation_id remain
                // persisted in the credential store. Keep the server session
                // and local recovery attempt intact so a later retry finishes
                // once the credential store is writable again.
                let mut state = self
                    .shared
                    .state
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                state.access_token = None;
                return Err(AxiomError::Storage(format!(
                    "could not persist the rotated native session in the system credential store; your saved recovery attempt was kept: {error}"
                )));
            }
            // Initial login (or a legacy token without a durable rotation_id)
            // cannot recover this rotation from the credential store. Revoke
            // the newly issued session and clear the unrecoverable credential.
            let _ = self
                .client
                .delete(self.endpoint("/api/v1/auth/session"))
                .bearer_auth(bundle.access_token.expose_secret())
                .send()
                .await;
            let detail = format!(
                "could not persist the rotated native session in the system credential store: {error}"
            );
            let _ = self
                .delete_if_matches_and_clear_under_credential_lock(
                    expected_refresh,
                    credential_lock,
                )
                .await;
            return Err(AxiomError::Storage(detail));
        }
        let mut state = self
            .shared
            .state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.refresh_token = Some(SecretString::from(refresh));
        state.refresh_token_pending = false;
        state.access_token = Some(CachedAccessToken {
            token: bundle.access_token,
            expires_at: bundle.access_expires_at,
        });
        state.account = Some(bundle.account.clone());
        state.session = Some(bundle.session.clone());
        state.unavailable_detail = None;
        if force_identity_generation {
            state.external_change_pending = false;
        }
        if force_identity_generation
            || previous_account.as_deref() != Some(bundle.account.id.as_str())
        {
            state.generation = state.generation.wrapping_add(1);
        }
        state.revision = state.revision.wrapping_add(1);
        Ok(AccountStatus {
            account: bundle.account,
            session: bundle.session,
            source: state.source,
            generation: state.generation,
            revision: state.revision,
        })
    }

    async fn clear_if_generation(&self, generation: u64) -> Result<u64> {
        let _operation = Arc::clone(&self.shared.operations).lock_owned().await;
        if self.generation() != generation {
            return Ok(self.current_revision());
        }
        self.delete_persisted_and_clear().await
    }

    async fn delete_persisted_and_clear(&self) -> Result<u64> {
        if self.credential_source() == CredentialSource::Environment {
            return Err(AxiomError::InvalidTransition(
                "AXIOM_API_KEY is controlled by the process environment; unset it to sign out"
                    .into(),
            ));
        }
        let expected_refresh = self.refresh_token_value();
        let credential_lock = self.acquire_credential_lock().await?;
        self.delete_if_matches_and_clear_under_credential_lock(
            expected_refresh.as_deref(),
            &credential_lock,
        )
        .await
    }

    /// Unconditionally remove the saved credential for this deployment scope on
    /// explicit user sign-out, even when the local state was still pending,
    /// rotated by a peer, or unavailable after an earlier validation or storage
    /// error.
    async fn force_delete_persisted_and_clear(&self) -> Result<u64> {
        if self.credential_source() == CredentialSource::Environment {
            return Err(AxiomError::InvalidTransition(
                "AXIOM_API_KEY is controlled by the process environment; unset it to sign out"
                    .into(),
            ));
        }
        let credential_lock = self.acquire_credential_lock().await?;
        let deletion = self.delete_persisted_credential(&credential_lock).await;
        let revision = self.clear_local_authorization(deletion.as_ref().err().cloned());
        deletion.map_err(AxiomError::Storage)?;
        Ok(revision)
    }

    async fn delete_if_matches_and_clear_under_credential_lock(
        &self,
        expected_refresh: Option<&str>,
        credential_lock: &CredentialLock,
    ) -> Result<u64> {
        let deletion = match self.load_persisted_credential(credential_lock).await {
            Ok(persisted)
                if expected_refresh.is_some() && persisted.as_deref() == expected_refresh =>
            {
                self.delete_persisted_credential(credential_lock).await
            }
            Ok(_) => Ok(()),
            Err(error) => Err(error.to_string()),
        };
        let revision = self.clear_local_authorization(deletion.as_ref().err().cloned());
        deletion.map_err(AxiomError::Storage)?;
        Ok(revision)
    }

    fn clear_local_authorization(&self, unavailable_detail: Option<String>) -> u64 {
        let mut state = self
            .shared
            .state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.refresh_token = None;
        state.refresh_token_pending = false;
        state.access_token = None;
        state.account = None;
        state.session = None;
        state.unavailable_detail = unavailable_detail;
        state.external_change_pending = false;
        state.generation = state.generation.wrapping_add(1);
        state.revision = state.revision.wrapping_add(1);
        state.revision
    }

    async fn refresh_under_lock(
        &self,
        allow_external_change: bool,
    ) -> std::result::Result<AccessTokenLease, AccessTokenFailure> {
        let mut snapshot = self
            .acquire_credential_snapshot()
            .await
            .map_err(AccessTokenFailure::other)?;
        let credential_lock = &snapshot.lock;
        let persisted = snapshot.value.clone();
        self.resolve_pending_credential(persisted.as_deref());
        let local_refresh = self.refresh_token_value();
        let changed_externally = persisted != local_refresh;
        let previous_account = self.active_account_id();
        // A peer normally changes the credential by rotating the same account's
        // session. Keep its identity until the server authenticates the new
        // bundle; changing the identity generation here invalidates live work.
        if changed_externally && (previous_account.is_none() || persisted.is_none()) {
            self.adopt_external_credential(persisted.clone())
                .map_err(AccessTokenFailure::other)?;
            if !allow_external_change {
                return Err(AccessTokenFailure::other(account_changed()));
            }
        }
        let Some(mut refresh) = persisted else {
            return Err(AccessTokenFailure::empty_store(authentication_required()));
        };
        let mut credential =
            decode_refresh_credential(&refresh).map_err(AccessTokenFailure::other)?;
        if credential.rotation_id.is_none() {
            // Upgrade a legacy credential before dispatch. The same keyring
            // entry and process-shared lock make retries survive process death.
            refresh = encode_refresh_credential(&credential.refresh_token)
                .map_err(AccessTokenFailure::other)?;
            self.save_persisted_credential(refresh.clone(), credential_lock)
                .await
                .map_err(AccessTokenFailure::other)?;
            credential = decode_refresh_credential(&refresh).map_err(AccessTokenFailure::other)?;
            snapshot.value = Some(refresh.clone());
            self.shared
                .state
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .refresh_token = Some(SecretString::from(refresh.clone()));
        }
        let response = self
            .client
            .post(self.endpoint("/api/v1/auth/token/refresh"))
            .json(&RefreshRequest {
                refresh_token: &credential.refresh_token,
                rotation_id: credential.rotation_id.as_deref(),
            })
            .send()
            .await;
        let response = match response {
            Ok(response) => response,
            Err(error) => {
                return Err(AccessTokenFailure::other(AxiomError::Provider(format!(
                    "session refresh is temporarily unavailable; your saved session was kept: {}",
                    error.without_url()
                ))));
            }
        };
        if response.status() == StatusCode::UNAUTHORIZED {
            let _ = self
                .delete_if_matches_and_clear_under_credential_lock(Some(&refresh), credential_lock)
                .await;
            return Err(AccessTokenFailure::other(authentication_required()));
        }
        if !response.status().is_success() {
            let status = response.status();
            return Err(AccessTokenFailure::other(AxiomError::Provider(format!(
                "AstreaAI session refresh returned HTTP {status}; your saved session was kept for retry"
            ))));
        }
        let response = response.json::<RefreshResponse>().await.map_err(|_| {
            AccessTokenFailure::other(AxiomError::Protocol(
                "invalid session refresh response; saved recovery attempt was kept".into(),
            ))
        })?;
        let bundle = response.bundle().ok_or_else(|| {
            AccessTokenFailure::other(AxiomError::Protocol(
                "session refresh omitted rotated tokens; saved recovery attempt was kept".into(),
            ))
        })?;
        let switched_account = changed_externally
            && previous_account.is_some()
            && previous_account.as_deref() != Some(bundle.account.id.as_str());
        if switched_account {
            // Preserve the peer's newly rotated credential, but never give it
            // to work registered against the previous account's local store.
            self.adopt_external_credential(Some(refresh.clone()))
                .map_err(AccessTokenFailure::other)?;
        }
        self.commit_bundle_under_credential_lock(bundle, false, Some(&refresh), &snapshot)
            .await
            .map_err(AccessTokenFailure::other)?;
        if switched_account && !allow_external_change {
            return Err(AccessTokenFailure::other(account_changed()));
        }
        let state = self
            .shared
            .state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let token = state
            .access_token
            .as_ref()
            .expect("committed bundle has access token");
        Ok(AccessTokenLease {
            generation: state.generation,
            session_id: state
                .session
                .as_ref()
                .and_then(|session| session.id.clone()),
            token: token.token.clone(),
            expires_at: Some(token.expires_at),
        })
    }
}

struct AccessTokenFailure {
    error: AxiomError,
    store_was_empty: bool,
}

impl AccessTokenFailure {
    fn other(error: AxiomError) -> Self {
        Self {
            error,
            store_was_empty: false,
        }
    }

    fn empty_store(error: AxiomError) -> Self {
        Self {
            error,
            store_was_empty: true,
        }
    }
}

#[async_trait]
impl AccessTokenSource for AuthManager {
    async fn access_token(
        &self,
        minimum_remaining: Duration,
        cancellation: &CancellationToken,
    ) -> Result<AccessTokenLease> {
        self.access_token_internal_tracked(minimum_remaining, cancellation, false)
            .await
            .map(|(lease, _)| lease)
            .map_err(|failure| failure.error)
    }
}

impl AuthManager {
    async fn access_token_internal_tracked(
        &self,
        minimum_remaining: Duration,
        cancellation: &CancellationToken,
        allow_external_change: bool,
    ) -> std::result::Result<(AccessTokenLease, bool), AccessTokenFailure> {
        {
            let state = self
                .shared
                .state
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(key) = &state.automation_key {
                return Ok((
                    AccessTokenLease {
                        generation: state.generation,
                        session_id: state
                            .session
                            .as_ref()
                            .and_then(|session| session.id.clone()),
                        token: key.clone(),
                        expires_at: None,
                    },
                    false,
                ));
            }
            if state.external_change_pending && !allow_external_change {
                return Err(AccessTokenFailure::other(account_changed()));
            }
            if let Some(token) = &state.access_token
                && token.expires_at > minimum_expiry(minimum_remaining)
            {
                return Ok((
                    AccessTokenLease {
                        generation: state.generation,
                        session_id: state
                            .session
                            .as_ref()
                            .and_then(|session| session.id.clone()),
                        token: token.token.clone(),
                        expires_at: Some(token.expires_at),
                    },
                    true,
                ));
            }
        }
        let operation_future = Arc::clone(&self.shared.operations).lock_owned();
        let operation = tokio::select! {
            biased;
            () = cancellation.cancelled() => return Err(AccessTokenFailure::other(AxiomError::Cancelled)),
            operation = operation_future => operation,
        };
        if cancellation.is_cancelled() {
            return Err(AccessTokenFailure::other(AxiomError::Cancelled));
        }
        {
            let state = self
                .shared
                .state
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.external_change_pending && !allow_external_change {
                return Err(AccessTokenFailure::other(account_changed()));
            }
            if let Some(token) = &state.access_token
                && token.expires_at > minimum_expiry(minimum_remaining)
            {
                return Ok((
                    AccessTokenLease {
                        generation: state.generation,
                        session_id: state
                            .session
                            .as_ref()
                            .and_then(|session| session.id.clone()),
                        token: token.token.clone(),
                        expires_at: Some(token.expires_at),
                    },
                    true,
                ));
            }
        }
        // Once this rotating request is dispatched it is intentionally not
        // raced against cancellation. Run it in an owned task as well, so an
        // outer provider/ACP future being dropped cannot lose the only current
        // refresh token. The HTTP client timeout remains the outer bound.
        let manager = self.clone();
        let lease = tokio::spawn(async move {
            let _operation = operation;
            manager.refresh_under_lock(allow_external_change).await
        })
        .await
        .map_err(|error| {
            AccessTokenFailure::other(AxiomError::Storage(format!(
                "session refresh task failed: {error}"
            )))
        })??;
        Ok((lease, false))
    }
}

enum ExchangePollError {
    Transient(AxiomError),
    Terminal(AxiomError),
}

struct LoopbackDropGuard(CancellationToken);

impl Drop for LoopbackDropGuard {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

fn minimum_expiry(minimum_remaining: Duration) -> DateTime<Utc> {
    Utc::now()
        + chrono::Duration::from_std(minimum_remaining)
            .unwrap_or_else(|_| chrono::Duration::minutes(2))
}

pub struct NativeLogin {
    manager: AuthManager,
    listener: TcpListener,
    callback_host: String,
    authorization_id: String,
    device_code: SecretString,
    exchange_id: Option<SecretString>,
    verifier: SecretString,
    state: SecretString,
    user_code: String,
    authorization_url: Url,
    expires_at: String,
    interval: Duration,
    browser_opened: bool,
    auth_generation: u64,
}

impl std::fmt::Debug for NativeLogin {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("NativeLogin")
            .field("authorization_id", &self.authorization_id)
            .field("device_code", &"[REDACTED]")
            .field("verifier", &"[REDACTED]")
            .field("state", &"[REDACTED]")
            .field("user_code", &self.user_code)
            // The launch URL embeds the one-time state nonce. Returning it
            // through the explicit login API is required, but Debug output
            // must never turn it into a diagnostic/logging side channel.
            .field("authorization_url", &"[REDACTED]")
            .field("expires_at", &self.expires_at)
            .field("browser_opened", &self.browser_opened)
            .finish_non_exhaustive()
    }
}

impl NativeLogin {
    #[must_use]
    pub fn user_code(&self) -> &str {
        &self.user_code
    }

    #[must_use]
    pub fn authorization_url(&self) -> &str {
        self.authorization_url.as_str()
    }

    #[must_use]
    pub fn expires_at(&self) -> &str {
        &self.expires_at
    }

    #[must_use]
    pub const fn browser_opened(&self) -> bool {
        self.browser_opened
    }

    pub async fn complete(self, cancellation: CancellationToken) -> Result<AccountStatus> {
        let deadline = DateTime::parse_from_rfc3339(&self.expires_at).map_or_else(
            |_| Utc::now() + chrono::Duration::minutes(10),
            |value| value.with_timezone(&Utc),
        );
        let mut ticker = tokio::time::interval(self.interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let (callback_tx, mut callback_rx) = tokio::sync::mpsc::channel::<()>(16);
        let permits = Arc::new(tokio::sync::Semaphore::new(16));
        let allowed_origin = Arc::new(self.manager.auth_base_url.origin().ascii_serialization());
        let callback_host = Arc::new(self.callback_host.clone());
        let authorization_id = Arc::new(self.authorization_id.clone());
        let expected_state = Arc::new(self.state.clone());
        let loopback_shutdown = CancellationToken::new();
        let _loopback_guard = LoopbackDropGuard(loopback_shutdown.clone());
        loop {
            let now = Utc::now();
            if now >= deadline {
                let _ = self.cancel_authorization().await;
                return Err(AxiomError::Provider(
                    "native authorization expired; start sign-in again".into(),
                ));
            }
            let remaining = (deadline - now)
                .to_std()
                .unwrap_or(Duration::from_millis(1));
            tokio::select! {
                () = cancellation.cancelled() => {
                    let _ = self.cancel_authorization().await;
                    return Err(AxiomError::Cancelled);
                }
                () = tokio::time::sleep(remaining) => {
                    let _ = self.cancel_authorization().await;
                    return Err(AxiomError::Provider(
                        "native authorization expired; start sign-in again".into(),
                    ));
                }
                _ = ticker.tick() => {
                    match self.poll_exchange().await {
                        Ok(Some(account)) => return Ok(account),
                        Ok(None) => {}
                        Err(ExchangePollError::Transient(error)) => {
                            tracing::debug!("transient native login poll error: {error}");
                        }
                        Err(ExchangePollError::Terminal(error)) => return Err(error),
                    }
                }
                Some(()) = callback_rx.recv() => {
                    match self.poll_exchange().await {
                        Ok(Some(account)) => return Ok(account),
                        Ok(None) => {}
                        Err(ExchangePollError::Transient(error)) => {
                            tracing::debug!("transient native login callback poll error: {error}");
                        }
                        Err(ExchangePollError::Terminal(error)) => return Err(error),
                    }
                }
                accepted = self.listener.accept() => {
                    match accepted {
                        Ok((mut socket, _)) => {
                            let Ok(permit) = Arc::clone(&permits).try_acquire_owned() else {
                                drop(socket);
                                continue;
                            };
                            let shutdown = loopback_shutdown.clone();
                            let origin = Arc::clone(&allowed_origin);
                            let host = Arc::clone(&callback_host);
                            let auth_id = Arc::clone(&authorization_id);
                            let state = Arc::clone(&expected_state);
                            let tx = callback_tx.clone();
                            tokio::spawn(async move {
                                let _permit = permit;
                                let valid = tokio::select! {
                                    () = shutdown.cancelled() => return,
                                    result = handle_loopback_request(
                                        &mut socket,
                                        &origin,
                                        &host,
                                        &auth_id,
                                        state.expose_secret(),
                                    ) => result.unwrap_or(false),
                                };
                                if valid {
                                    let _ = tx.send(()).await;
                                }
                            });
                        }
                        Err(error) if matches!(
                            error.kind(),
                            std::io::ErrorKind::WouldBlock
                                | std::io::ErrorKind::ConnectionReset
                                | std::io::ErrorKind::ConnectionAborted
                                | std::io::ErrorKind::Interrupted
                                | std::io::ErrorKind::TimedOut
                                | std::io::ErrorKind::BrokenPipe
                        ) => {}
                        Err(error) => return Err(error.into()),
                    }
                }
            }
        }
    }

    pub async fn cancel(self) -> Result<()> {
        self.cancel_authorization().await
    }

    async fn cancel_authorization(&self) -> Result<()> {
        let response = self
            .manager
            .client
            .delete(self.manager.endpoint(&format!(
                "/api/v1/auth/native/authorizations/{}",
                self.authorization_id
            )))
            .json(&CancelAuthorizationRequest {
                device_code: self.device_code.expose_secret(),
            })
            .send()
            .await
            .map_err(|error| AxiomError::Provider(format!("could not cancel login: {error}")))?;
        if response.status().is_success() || response.status() == StatusCode::NOT_FOUND {
            Ok(())
        } else {
            Err(AxiomError::Provider(format!(
                "AstreaAI rejected login cancellation with HTTP {}",
                response.status()
            )))
        }
    }

    async fn poll_exchange(&self) -> std::result::Result<Option<AccountStatus>, ExchangePollError> {
        let response = self
            .manager
            .exchange(ExchangeRequest {
                authorization_id: &self.authorization_id,
                device_code: self.device_code.expose_secret(),
                code_verifier: self.verifier.expose_secret(),
                exchange_id: self.exchange_id.as_ref().map(ExposeSecret::expose_secret),
            })
            .await?;
        if response.status == "pending" {
            return Ok(None);
        }
        // A complete exchange has issued a refresh-token family. From this
        // point cancellation must not discard the response: persist the
        // rotated refresh token first, then let the caller observe success.
        self.manager
            .finish_exchange(response, self.auth_generation)
            .await
            .map(Some)
            .map_err(ExchangePollError::Terminal)
    }
}

async fn callback_headers(reader: &mut (impl tokio::io::AsyncRead + Unpin)) -> Result<Vec<u8>> {
    tokio::time::timeout(Duration::from_secs(3), async {
        let mut bytes = vec![0; MAX_HTTP_REQUEST_BYTES];
        let mut size = 0;
        while size < bytes.len() {
            let read = reader.read(&mut bytes[size..]).await?;
            if read == 0 {
                break;
            }
            let start = size.saturating_sub(3);
            size += read;
            if let Some(end) = bytes[start..size].windows(4).position(|w| w == b"\r\n\r\n") {
                bytes.truncate(start + end + 4);
                return Ok(bytes);
            }
        }
        Ok(Vec::new())
    })
    .await
    .map_err(|_| AxiomError::Protocol("loopback callback timed out".into()))?
}

#[tokio::test(start_paused = true)]
async fn callback_headers_accept_split_input_and_bound_incomplete_reads() {
    let (mut writer, mut reader) = tokio::io::duplex(5);
    let expected = b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n";
    let (write, result) = tokio::join!(writer.write_all(expected), callback_headers(&mut reader));
    write.unwrap();
    assert_eq!(result.unwrap(), expected);
    writer.write_all(b"GET").await.unwrap();
    assert!(callback_headers(&mut reader).await.is_err());
}

async fn handle_loopback_request(
    socket: &mut TcpStream,
    allowed_origin: &str,
    expected_host: &str,
    authorization_id: &str,
    expected_state: &str,
) -> Result<bool> {
    let request = callback_headers(socket).await?;
    if request.is_empty() || request.len() >= MAX_HTTP_REQUEST_BYTES {
        write_loopback_response(socket, StatusCode::BAD_REQUEST, allowed_origin, false).await?;
        return Ok(false);
    }
    let request = String::from_utf8_lossy(&request);
    let mut lines = request.split("\r\n");
    let request_line = lines.next().unwrap_or_default();
    let mut origin = None;
    let mut host = None;
    let mut duplicate_security_header = false;
    for line in lines.take_while(|line| !line.is_empty()) {
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("origin") {
                duplicate_security_header |= origin.replace(value.trim()).is_some();
            } else if name.eq_ignore_ascii_case("host") {
                duplicate_security_header |= host.replace(value.trim()).is_some();
            }
        }
    }
    if request_line.starts_with("OPTIONS ") {
        let allowed = !duplicate_security_header
            && origin == Some(allowed_origin)
            && host == Some(expected_host);
        write_loopback_response(
            socket,
            if allowed {
                StatusCode::NO_CONTENT
            } else {
                StatusCode::FORBIDDEN
            },
            allowed_origin,
            allowed,
        )
        .await?;
        return Ok(false);
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default();
    let target = parts.next().unwrap_or_default();
    let parsed = Url::parse(&format!("http://127.0.0.1{target}"));
    let valid = method == "GET"
        && !duplicate_security_header
        && host == Some(expected_host)
        // Top-level browser navigation commonly omits Origin. The unguessable
        // state and exact loopback host/path remain the CSRF binding. If a
        // browser does send Origin, accept only the hosted auth origin.
        && origin.is_none_or(|origin| origin == allowed_origin)
        && parsed.as_ref().is_ok_and(|url| {
            url.path() == "/callback"
                && query_value_occurs_once(url, "authorization_id", authorization_id)
                && query_value_occurs_once(url, "state", expected_state)
        });
    write_loopback_response(
        socket,
        if valid {
            StatusCode::OK
        } else {
            StatusCode::BAD_REQUEST
        },
        allowed_origin,
        valid,
    )
    .await?;
    Ok(valid)
}

fn query_value_occurs_once(url: &Url, expected_name: &str, expected_value: &str) -> bool {
    let mut values = url
        .query_pairs()
        .filter(|(name, _)| name == expected_name)
        .map(|(_, value)| value);
    values.next().is_some_and(|value| value == expected_value) && values.next().is_none()
}

async fn write_loopback_response(
    socket: &mut TcpStream,
    status: StatusCode,
    allowed_origin: &str,
    include_cors: bool,
) -> Result<()> {
    let reason = status.canonical_reason().unwrap_or("Response");
    let (title, message, instruction) = if status.is_success() {
        (
            "Back to your space.",
            "AstreaAI received your approval. Return to the application to finish connecting.",
            "You can close this browser tab.",
        )
    } else {
        (
            "That didn’t connect.",
            "This AstreaAI callback was rejected.",
            "Return to AstreaAI and start a new sign-in.",
        )
    };
    // Static brand template; no credential, callback query, or user input is rendered.
    let body = include_str!("../../../packages/brand/templates/desktop-callback.html")
        .replace("{{title}}", title)
        .replace("{{message}}", message)
        .replace("{{instruction}}", instruction);
    let cors = if include_cors {
        format!(
            "Access-Control-Allow-Origin: {allowed_origin}\r\nAccess-Control-Allow-Methods: GET, OPTIONS\r\nAccess-Control-Allow-Private-Network: true\r\nVary: Origin\r\n"
        )
    } else {
        String::new()
    };
    let response = format!(
        "HTTP/1.1 {} {reason}\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\nContent-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; font-src data:; base-uri 'none'; frame-ancestors 'none'\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\n{cors}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        status.as_u16(),
        body.len()
    );
    socket.write_all(response.as_bytes()).await?;
    socket.shutdown().await?;
    Ok(())
}

pub(crate) fn default_auth_origin(api_base_url: &Url) -> &'static str {
    match api_base_url.origin().ascii_serialization().as_str() {
        "https://api-staging.ai.astrea.systems" => "https://auth-staging.ai.astrea.systems",
        "https://api.axiom.stream" => "https://auth.axiom.stream",
        "https://api-staging.axiom.stream" => "https://auth-staging.axiom.stream",
        _ => "https://auth.ai.astrea.systems",
    }
}

fn build_client(api_base_url: &str, timeout: Duration) -> Result<(Client, Url, Url)> {
    let api_base_url = parse_service_url(api_base_url, "API")?;
    let auth_url = std::env::var("AXIOM_AUTH_URL")
        .unwrap_or_else(|_| default_auth_origin(&api_base_url).to_owned());
    let auth_base_url = parse_service_url(&auth_url, "authentication website")?;
    let effective_timeout = effective_auth_timeout(timeout);
    let mut builder = Client::builder()
        .connect_timeout(effective_timeout.min(AUTH_CONNECT_TIMEOUT))
        .timeout(effective_timeout)
        .redirect(reqwest::redirect::Policy::none());
    if let Some(pem) = axiom_secure_client::local_relay_ca_pem(&api_base_url)
        .map_err(|error| AxiomError::Config(error.safe_detail().to_owned()))?
    {
        builder = builder.add_root_certificate(
            reqwest::Certificate::from_pem(&pem)
                .map_err(|_| AxiomError::Config("invalid local relay CA".into()))?,
        );
    }
    let client = builder
        .build()
        .map_err(|error| AxiomError::Config(format!("could not build auth client: {error}")))?;
    Ok((client, api_base_url, auth_base_url))
}

fn effective_auth_timeout(timeout: Duration) -> Duration {
    timeout.min(AUTH_REQUEST_TIMEOUT)
}

/// The stable production profile alone owns the historical origin-only
/// Keychain accounts. Portable profiles use the same scope for locks and journals.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum DeploymentScope {
    System,
    Staging,
    Isolated(String),
}

impl DeploymentScope {
    pub(crate) fn resolve(api: &Url, paths: &crate::paths::AxiomPaths) -> Self {
        let override_url = std::env::var("AXIOM_BASE_URL").ok();
        let development = [
            "AXIOM_DESKTOP_STAGING_PROFILE",
            "AXIOM_DESKTOP_LOCAL_PROFILE",
        ]
        .iter()
        .any(|key| std::env::var(key).as_deref() == Ok("1"));
        Self::select(api, paths, override_url.as_deref(), development)
    }

    pub(crate) fn select(
        api: &Url,
        paths: &crate::paths::AxiomPaths,
        override_url: Option<&str>,
        development: bool,
    ) -> Self {
        let origin = api.as_str().trim_end_matches('/');
        let base = directories::BaseDirs::new();
        let system = base.as_ref().is_some_and(|base| {
            #[cfg(target_os = "linux")]
            let (config, data) = (
                base.home_dir().join(".config"),
                base.home_dir().join(".local/share"),
            );
            #[cfg(not(target_os = "linux"))]
            let (config, data) = (
                base.config_dir().to_owned(),
                base.data_local_dir().to_owned(),
            );
            paths.config_root() == config.join("axiom") && paths.data_root() == data.join("axiom")
        });
        if !development
            && system
            && matches!(
                origin,
                "https://api.axiom.stream" | "https://api.ai.astrea.systems"
            )
            && override_url.is_none()
        {
            return Self::System;
        }
        if matches!(
            origin,
            "https://api-staging.axiom.stream" | "https://api-staging.ai.astrea.systems"
        ) && base.is_some_and(|base| {
            let staging = base.home_dir().join(".axiom-staging");
            let Some(profile) = paths.data_root().parent().and_then(Path::parent) else {
                return false;
            };
            (profile == staging || profile.parent() == Some(staging.join("profiles").as_path()))
                && paths.data_root() == profile.join("data/axiom")
                && paths.config_root() == profile.join("config/axiom")
        }) {
            return Self::Staging;
        }
        let root = Self::root_id(paths);
        let origin_id = URL_SAFE_NO_PAD.encode(Sha256::digest(origin.as_bytes()));
        Self::Isolated(format!("{root}-{origin_id}"))
    }

    pub(crate) fn root_id(paths: &crate::paths::AxiomPaths) -> String {
        let mut hash = Sha256::new();
        hash.update(paths.config_root().as_os_str().as_encoded_bytes());
        hash.update([0]);
        hash.update(paths.data_root().as_os_str().as_encoded_bytes());
        URL_SAFE_NO_PAD.encode(hash.finalize())
    }

    pub(crate) fn journal(&self, path: PathBuf) -> PathBuf {
        match self {
            Self::Isolated(id) => path.with_file_name(format!("direct-config-{id}.json")),
            _ => path,
        }
    }

    pub(crate) fn credential(&self, api: &Url, identity: &Path) -> (String, PathBuf) {
        match self {
            Self::Isolated(id) => {
                let (_, lock) = scoped_account(&format!("isolated-{id}"), identity);
                (format!("{ISOLATED_ACCOUNT_PREFIX}{id}"), lock)
            }
            _ => credential_scope(api, identity),
        }
    }

    pub(crate) fn legacy(&self, api: &Url, identity: &Path) -> Option<(String, PathBuf)> {
        match self {
            Self::Isolated(_) => None,
            _ => legacy_credential_scope(api, identity),
        }
    }
}

fn credential_scope(api_base_url: &Url, client_id_path: &Path) -> (String, PathBuf) {
    let audience = api_base_url.origin().ascii_serialization();
    let scope = if client_id_path.iter().any(|part| part == ".axiom-local")
        || (client_id_path.iter().any(|part| part == ".axiom-staging")
            && (!audience.starts_with("https://api-staging.")
                || client_id_path.iter().any(|part| part == "profiles")))
    {
        format!("{audience}\0{}", client_id_path.display())
    } else {
        audience
    };
    scoped_account(&scope, client_id_path)
}

fn scoped_account(scope: &str, client_id_path: &Path) -> (String, PathBuf) {
    let digest = URL_SAFE_NO_PAD.encode(Sha256::digest(scope.as_bytes()));
    let keyring_account = format!("{KEYRING_ACCOUNT_PREFIX}-{digest}");
    let lock_directory = client_id_path
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    (
        keyring_account,
        lock_directory.join(format!(".native-session-{digest}.lock")),
    )
}

pub(crate) fn legacy_credential_scope(
    api_base_url: &Url,
    client_id_path: &Path,
) -> Option<(String, PathBuf)> {
    let audience = api_base_url.origin().ascii_serialization();
    let legacy_origin = match audience.as_str() {
        "https://api.ai.astrea.systems" => "https://api.axiom.stream",
        "https://api-staging.ai.astrea.systems" => "https://api-staging.axiom.stream",
        _ => return None,
    };
    let legacy_url = Url::parse(legacy_origin).ok()?;
    Some(credential_scope(&legacy_url, client_id_path))
}

async fn credential_task<T, F>(label: &'static str, operation: F) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce() -> std::result::Result<T, String> + Send + 'static,
{
    let task = tokio::task::spawn_blocking(operation);
    match task.await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(error)) => Err(AxiomError::Storage(error)),
        Err(_) => Err(AxiomError::Storage(format!("{label} task failed"))),
    }
}

fn credential_timeout_error(label: &str) -> AxiomError {
    AxiomError::Storage(format!("{label} {CREDENTIAL_TIMEOUT_MARKER}"))
}

fn acquire_refresh_file_locks(paths: &[PathBuf]) -> Result<CredentialLock> {
    let mut ordered = paths.to_vec();
    ordered.sort();
    ordered.dedup();
    let mut files = Vec::with_capacity(ordered.len());
    for path in ordered {
        files.push(acquire_refresh_file_lock(&path)?);
    }
    Ok(CredentialLock { files })
}

fn acquire_refresh_file_lock(path: &Path) -> Result<fs::File> {
    let parent = path
        .parent()
        .ok_or_else(|| AxiomError::Storage("native-session coordination path is invalid".into()))?;
    fs::create_dir_all(parent)?;
    set_directory_permissions(parent)?;
    let mut options = OpenOptions::new();
    options.create(true).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let file = options.open(path)?;
    set_file_permissions(path)?;
    file.lock_exclusive().map_err(|error| {
        AxiomError::Storage(format!(
            "could not coordinate native-session refresh: {error}"
        ))
    })?;
    Ok(file)
}

fn random_urlsafe(size: usize) -> Result<String> {
    let mut bytes = vec![0_u8; size];
    getrandom::fill(&mut bytes)
        .map_err(|error| AxiomError::Storage(format!("secure randomness unavailable: {error}")))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

fn load_or_create_client_id(path: &Path) -> Result<String> {
    match read_client_id(path) {
        Ok(client_id) => return Ok(client_id),
        Err(AxiomError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let directory = path.parent().ok_or_else(|| {
        AxiomError::Storage("local AstreaAI installation identity path is invalid".into())
    })?;
    fs::create_dir_all(directory)?;
    set_directory_permissions(directory)?;
    let lock_path = directory.join(".client-id.lock");
    let mut lock_options = OpenOptions::new();
    lock_options.create(true).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        lock_options.mode(0o600);
    }
    let lock = lock_options.open(lock_path)?;
    lock.lock_exclusive().map_err(|error| {
        AxiomError::Storage(format!(
            "could not coordinate installation identity: {error}"
        ))
    })?;
    match read_client_id(path) {
        Ok(client_id) => return Ok(client_id),
        Err(AxiomError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let client_id = random_urlsafe(32)?;
    let temporary = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    let mut options = OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let result = (|| -> Result<()> {
        let mut file = options.open(&temporary)?;
        file.write_all(client_id.as_bytes())?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        set_file_permissions(&temporary)?;
        fs::rename(&temporary, path)?;
        #[cfg(unix)]
        fs::File::open(directory)?.sync_all()?;
        Ok(())
    })();
    if let Err(error) = result {
        let _ = fs::remove_file(temporary);
        return Err(error);
    }
    Ok(client_id)
}

fn read_client_id(path: &Path) -> Result<String> {
    let client_id = fs::read_to_string(path)?;
    set_file_permissions(path)?;
    let client_id = client_id.trim();
    if !(32..=128).contains(&client_id.len())
        || !client_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    {
        return Err(AxiomError::Storage(format!(
            "local AstreaAI installation identity at {} is invalid",
            path.display()
        )));
    }
    Ok(client_id.to_owned())
}

fn client_name(client_id: &str) -> String {
    let hostname = std::env::var("HOSTNAME")
        .ok()
        .or_else(|| std::env::var("COMPUTERNAME").ok())
        .or_else(|| fs::read_to_string("/etc/hostname").ok())
        .and_then(|value| sanitize_device_label(&value))
        .unwrap_or_else(|| format!("{} device", std::env::consts::OS));
    let suffix = &client_id[client_id.len() - 6..];
    format!("{hostname} ({suffix})")
}

fn sanitize_device_label(value: &str) -> Option<String> {
    let normalized = value
        .chars()
        .filter(|character| !character.is_control())
        .take(71)
        .collect::<String>();
    let normalized = normalized.trim();
    (!normalized.is_empty()).then(|| normalized.to_owned())
}

fn validate_api_key_shape(value: &str) -> Result<()> {
    if !value.starts_with("axm_")
        || !(16..=MAX_TOKEN_BYTES).contains(&value.len())
        || !value.bytes().all(|byte| byte.is_ascii_graphic())
    {
        return Err(AxiomError::Config(
            "invalid AXIOM_API_KEY automation credential".into(),
        ));
    }
    Ok(())
}

// The envelope remains one protected credential-store value. Neither the bearer
// nor the independently random retry capability is written into ordinary files.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RefreshCredential {
    refresh_token: String,
    rotation_id: Option<String>,
}

fn decode_refresh_credential(value: &str) -> Result<RefreshCredential> {
    let Some(encoded) = value.strip_prefix("axc1_") else {
        return Ok(RefreshCredential {
            refresh_token: value.to_owned(),
            rotation_id: None,
        });
    };
    let invalid = || AxiomError::Protocol("invalid saved native refresh credential".into());
    let bytes = URL_SAFE_NO_PAD.decode(encoded).map_err(|_| invalid())?;
    let credential: RefreshCredential = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    validate_token_shape(&credential.refresh_token, "saved refresh token")?;
    let attempt = credential.rotation_id.as_deref().ok_or_else(invalid)?;
    if attempt.len() != 43
        || URL_SAFE_NO_PAD
            .decode(attempt)
            .map_err(|_| invalid())?
            .len()
            != 32
    {
        return Err(invalid());
    }
    Ok(credential)
}

fn encode_refresh_credential(refresh_token: &str) -> Result<String> {
    let credential = RefreshCredential {
        refresh_token: refresh_token.to_owned(),
        rotation_id: Some(random_urlsafe(32)?),
    };
    let bytes = serde_json::to_vec(&credential)
        .map_err(|_| AxiomError::Protocol("could not encode native refresh credential".into()))?;
    Ok(format!("axc1_{}", URL_SAFE_NO_PAD.encode(bytes)))
}

fn validate_token_shape(value: &str, label: &str) -> Result<()> {
    if !(32..=MAX_TOKEN_BYTES).contains(&value.len())
        || !value.bytes().all(|byte| byte.is_ascii_graphic())
    {
        return Err(AxiomError::Protocol(format!(
            "AstreaAI returned an invalid {label}"
        )));
    }
    Ok(())
}

fn validate_account(account: &AccountProfile) -> Result<()> {
    if account.id.is_empty()
        || account.id.len() > 128
        || !account
            .id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        || account.linked_methods.len() > 16
    {
        return Err(AxiomError::Protocol(
            "AstreaAI returned an invalid account profile".into(),
        ));
    }
    for value in [
        account.display_name.as_deref(),
        account.verified_email.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        if value.len() > 320 || value.chars().any(char::is_control) {
            return Err(AxiomError::Protocol(
                "AstreaAI returned invalid account metadata".into(),
            ));
        }
    }
    if let Some(avatar_url) = &account.avatar_url {
        let url = Url::parse(avatar_url)
            .map_err(|_| AxiomError::Protocol("AstreaAI returned an invalid avatar URL".into()))?;
        let loopback_http = crate::auth::local_http_origin(&url);
        if avatar_url.len() > 2_048
            || (url.scheme() != "https" && !loopback_http)
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(AxiomError::Protocol(
                "AstreaAI returned an untrusted avatar URL".into(),
            ));
        }
    }
    Ok(())
}

fn validate_native_session(session: &NativeSessionStatus) -> Result<()> {
    if session.id.as_ref().is_some_and(|id| {
        id.is_empty()
            || id.len() > 128
            || !id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    }) {
        return Err(AxiomError::Protocol(
            "AstreaAI returned an invalid session identifier".into(),
        ));
    }
    let expires_at = DateTime::parse_from_rfc3339(&session.expires_at)
        .map_err(|_| {
            AxiomError::Protocol("AstreaAI returned invalid session expiry metadata".into())
        })?
        .with_timezone(&Utc);
    if expires_at <= Utc::now() {
        return Err(AxiomError::Protocol(
            "AstreaAI returned an expired native session".into(),
        ));
    }
    Ok(())
}

fn validate_bundle(bundle: &SessionBundle) -> Result<()> {
    validate_token_shape(bundle.access_token.expose_secret(), "access token")?;
    validate_token_shape(bundle.refresh_token.expose_secret(), "refresh token")?;
    validate_account(&bundle.account)?;
    validate_native_session(&bundle.session)?;
    if bundle.access_expires_at <= Utc::now() {
        return Err(AxiomError::Protocol(
            "AstreaAI returned invalid session expiry metadata".into(),
        ));
    }
    Ok(())
}

fn validate_created_authorization(
    created: &CreatedAuthorization,
    auth_base_url: &Url,
    callback_uri: &str,
) -> Result<()> {
    validate_token_shape(&created.device_code, "device secret")?;
    validate_token_shape(&created.state, "authorization state")?;
    if created.id.is_empty()
        || created.id.len() > 128
        || !created
            .id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        || created.user_code.is_empty()
        || created.user_code.len() > 32
        || !created
            .user_code
            .bytes()
            .all(|byte| byte.is_ascii_graphic())
        || created.callback_uri != callback_uri
    {
        return Err(AxiomError::Protocol(
            "AstreaAI returned invalid authorization metadata".into(),
        ));
    }
    let expires_at = DateTime::parse_from_rfc3339(&created.expires_at).map_err(|_| {
        AxiomError::Protocol("AstreaAI returned invalid authorization metadata".into())
    })?;
    if expires_at <= Utc::now() {
        return Err(AxiomError::ClockAhead);
    }
    let url = Url::parse(&created.authorization_url).map_err(|_| {
        AxiomError::Protocol("AstreaAI returned an invalid authorization URL".into())
    })?;
    if created.authorization_url.len() > 4_096
        || url.origin() != auth_base_url.origin()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/native/authorize"
        || url.fragment().is_some()
        || url.query_pairs().count() != 2
        || !query_value_occurs_once(&url, "authorization_id", &created.id)
        || !query_value_occurs_once(&url, "state", &created.state)
    {
        return Err(AxiomError::Protocol(
            "AstreaAI returned an untrusted authorization URL".into(),
        ));
    }
    Ok(())
}

pub(crate) fn local_http_origin(url: &Url) -> bool {
    url.scheme() == "http"
        && match url.host() {
            Some(url::Host::Domain("localhost")) => true,
            Some(url::Host::Ipv4(ip)) => ip == std::net::Ipv4Addr::LOCALHOST,
            Some(url::Host::Ipv6(ip)) => ip == std::net::Ipv6Addr::LOCALHOST,
            _ => false,
        }
}

#[test]
fn local_http_origin_accepts_both_loopback_literals() {
    for host in ["127.0.0.1", "[::1]", "localhost"] {
        assert!(local_http_origin(
            &Url::parse(&format!("http://{host}:9000")).unwrap()
        ));
    }
    assert!(!local_http_origin(
        &Url::parse("http://example.org").unwrap()
    ));
}

fn parse_service_url(value: &str, label: &str) -> Result<Url> {
    let url = Url::parse(value)
        .map_err(|error| AxiomError::Config(format!("invalid {label} URL: {error}")))?;
    let loopback_http = crate::auth::local_http_origin(&url);
    if (url.scheme() != "https" && !loopback_http)
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(AxiomError::Config(format!(
            "{label} URL must be an HTTPS origin (or loopback HTTP origin) with no credentials, path, query, or fragment"
        )));
    }
    Ok(url)
}

fn account_changed() -> AxiomError {
    AxiomError::SecureProvider {
        kind: axiom_inference::ProviderFailureKind::LocalAuthentication,
        code: "ACCOUNT_CHANGED",
        message: "the native account changed in another AstreaAI process; refresh account status",
    }
}

fn authentication_required() -> AxiomError {
    AxiomError::SecureProvider {
        kind: axiom_inference::ProviderFailureKind::LocalAuthentication,
        code: "AUTHENTICATION_REQUIRED",
        message: "authentication required; sign in to your AstreaAI account",
    }
}

pub(crate) fn is_authoritative_auth_loss(error: &AxiomError) -> bool {
    matches!(
        error,
        AxiomError::SecureProvider {
            kind: axiom_inference::ProviderFailureKind::LocalAuthentication,
            ..
        }
    )
}

#[cfg(unix)]
fn set_directory_permissions(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
}

#[cfg(not(unix))]
fn set_directory_permissions(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

#[cfg(unix)]
fn set_file_permissions(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))
}

#[cfg(not(unix))]
fn set_file_permissions(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

#[derive(Serialize)]
struct CreateAuthorizationRequest {
    code_challenge: String,
    callback_uri: String,
    client_id: String,
    client_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    method_hint: Option<LoginMethod>,
}

#[derive(Clone, Deserialize)]
struct CreatedAuthorization {
    #[serde(default)]
    exchange_recovery: bool,
    id: String,
    device_code: String,
    user_code: String,
    state: String,
    authorization_url: String,
    callback_uri: String,
    expires_at: String,
    interval_seconds: u64,
}

#[derive(Serialize)]
struct ExchangeRequest<'a> {
    authorization_id: &'a str,
    device_code: &'a str,
    code_verifier: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    exchange_id: Option<&'a str>,
}

#[derive(Serialize)]
struct CancelAuthorizationRequest<'a> {
    device_code: &'a str,
}

#[derive(Serialize)]
struct RefreshRequest<'a> {
    refresh_token: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    rotation_id: Option<&'a str>,
}

#[derive(Deserialize)]
struct ExchangeResponse {
    status: String,
    token_type: Option<String>,
    access_token: Option<String>,
    access_expires_at: Option<String>,
    refresh_token: Option<String>,
    refresh_expires_at: Option<String>,
    account: Option<AccountProfile>,
    session: Option<WireSession>,
}

impl ExchangeResponse {
    fn bundle(self) -> Option<SessionBundle> {
        let Self {
            token_type,
            access_token,
            access_expires_at,
            refresh_token,
            refresh_expires_at,
            account,
            session,
            ..
        } = self;
        let token_type = token_type?;
        let access_expires_at = access_expires_at?;
        let refresh_expires_at = refresh_expires_at?;
        session_bundle(
            &token_type,
            access_token?,
            &access_expires_at,
            refresh_token?,
            &refresh_expires_at,
            account?,
            session?,
        )
    }
}

#[derive(Deserialize)]
struct RefreshResponse {
    token_type: String,
    access_token: String,
    access_expires_at: String,
    refresh_token: String,
    refresh_expires_at: String,
    account: AccountProfile,
    session: WireSession,
}

impl RefreshResponse {
    fn bundle(self) -> Option<SessionBundle> {
        let Self {
            token_type,
            access_token,
            access_expires_at,
            refresh_token,
            refresh_expires_at,
            account,
            session,
        } = self;
        session_bundle(
            &token_type,
            access_token,
            &access_expires_at,
            refresh_token,
            &refresh_expires_at,
            account,
            session,
        )
    }
}

#[derive(Clone, Deserialize)]
struct WireSession {
    id: Option<String>,
    expires_at: String,
}

impl From<WireSession> for NativeSessionStatus {
    fn from(value: WireSession) -> Self {
        Self {
            id: value.id,
            expires_at: value.expires_at,
        }
    }
}

#[derive(Deserialize)]
struct SessionResponse {
    authenticated: bool,
    account: Option<AccountProfile>,
    session: Option<WireSession>,
}

struct SessionBundle {
    access_token: SecretString,
    access_expires_at: DateTime<Utc>,
    refresh_token: SecretString,
    account: AccountProfile,
    session: NativeSessionStatus,
}

fn session_bundle(
    token_type: &str,
    access_token: String,
    access_expires_at: &str,
    refresh_token: String,
    refresh_expires_at: &str,
    account: AccountProfile,
    session: WireSession,
) -> Option<SessionBundle> {
    let refresh_expires_at = DateTime::parse_from_rfc3339(refresh_expires_at)
        .ok()?
        .with_timezone(&Utc);
    let session_expires_at = DateTime::parse_from_rfc3339(&session.expires_at)
        .ok()?
        .with_timezone(&Utc);
    if !token_type.eq_ignore_ascii_case("bearer") || refresh_expires_at != session_expires_at {
        return None;
    }
    Some(SessionBundle {
        access_token: SecretString::from(access_token),
        access_expires_at: DateTime::parse_from_rfc3339(access_expires_at)
            .ok()?
            .with_timezone(&Utc),
        refresh_token: SecretString::from(refresh_token),
        account,
        session: session.into(),
    })
}

#[cfg(test)]
pub(crate) struct TestSignedInAuth {
    pub(crate) auth: AuthManager,
    state: Arc<tests::MockState>,
}

#[cfg(test)]
impl TestSignedInAuth {
    pub(crate) fn set_refresh_failure(&self, mode: usize) {
        self.state
            .refresh_failure
            .store(mode, std::sync::atomic::Ordering::Release);
    }

    pub(crate) fn age_cached_access_token(&self) {
        self.auth
            .shared
            .state
            .write()
            .unwrap()
            .access_token
            .as_mut()
            .unwrap()
            .expires_at = Utc::now() + chrono::Duration::seconds(119);
    }

    pub(crate) fn clear_cached_access_token(&self) {
        self.auth
            .shared
            .state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .access_token = None;
    }

    pub(crate) fn account_id(&self) -> String {
        self.auth.active_account_id().expect("signed-in account")
    }
}

#[cfg(test)]
impl AuthManager {
    pub(crate) async fn test_signed_in() -> TestSignedInAuth {
        let (auth, state) = tests::saved_test_session().await;
        assert!(matches!(auth.validate().await, ValidationStatus::Valid(_)));
        TestSignedInAuth { auth, state }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    };

    use axum::{
        Json, Router,
        extract::{Path as AxumPath, State},
        http::StatusCode as AxumStatus,
        response::{IntoResponse as _, Response},
        routing::{delete, get, post},
    };
    use serde_json::{Value, json};

    use super::*;

    #[derive(Debug)]
    struct MemoryStore {
        credential: Mutex<Option<String>>,
        legacy_credential: Option<Mutex<Option<String>>>,
        client_id_path: PathBuf,
        refresh_lock_path: PathBuf,
        legacy_refresh_lock_path: Option<PathBuf>,
        loads: AtomicUsize,
        saves: AtomicUsize,
        deletes: AtomicUsize,
        fail_load: AtomicBool,
        fail_save: AtomicBool,
        fail_delete: AtomicBool,
        load_delay_ms: AtomicU64,
        save_delay_ms: AtomicU64,
        delete_delay_ms: AtomicU64,
    }

    impl CredentialStore for MemoryStore {
        fn source(&self) -> CredentialSource {
            CredentialSource::SystemKeyring
        }

        fn load(&self) -> std::result::Result<Option<String>, String> {
            self.loads.fetch_add(1, Ordering::AcqRel);
            std::thread::sleep(Duration::from_millis(
                self.load_delay_ms.load(Ordering::Acquire),
            ));
            if self.fail_load.load(Ordering::Acquire) {
                return Err("simulated locked keyring read failure".into());
            }
            load_with_legacy_migration(
                || Ok(self.credential.lock().expect("credential lock").clone()),
                || {
                    Ok(self
                        .legacy_credential
                        .as_ref()
                        .and_then(|slot| slot.lock().expect("legacy credential lock").clone()))
                },
                |value| {
                    self.saves.fetch_add(1, Ordering::AcqRel);
                    if self.fail_save.load(Ordering::Acquire) {
                        return Err("simulated keyring write failure".into());
                    }
                    *self.credential.lock().expect("credential lock") = Some(value.to_owned());
                    Ok(())
                },
                || {
                    if let Some(slot) = &self.legacy_credential {
                        *slot.lock().expect("legacy credential lock") = None;
                    }
                    Ok(())
                },
            )
        }

        fn save(&self, value: &str) -> std::result::Result<(), String> {
            std::thread::sleep(Duration::from_millis(
                self.save_delay_ms.load(Ordering::Acquire),
            ));
            self.saves.fetch_add(1, Ordering::AcqRel);
            if self.fail_save.load(Ordering::Acquire) {
                return Err("simulated keyring write failure".into());
            }
            *self.credential.lock().expect("credential lock") = Some(value.to_owned());
            if let Some(slot) = &self.legacy_credential {
                *slot.lock().expect("legacy credential lock") = None;
            }
            Ok(())
        }

        fn delete(&self) -> std::result::Result<(), String> {
            std::thread::sleep(Duration::from_millis(
                self.delete_delay_ms.load(Ordering::Acquire),
            ));
            self.deletes.fetch_add(1, Ordering::AcqRel);
            if self.fail_delete.load(Ordering::Acquire) {
                return Err("simulated keyring delete failure".into());
            }
            delete_primary_and_legacy(
                || {
                    *self.credential.lock().expect("credential lock") = None;
                    Ok(())
                },
                || {
                    if let Some(slot) = &self.legacy_credential {
                        *slot.lock().expect("legacy credential lock") = None;
                    }
                    Ok(())
                },
            )
        }

        fn client_id_path(&self) -> &Path {
            &self.client_id_path
        }

        fn refresh_lock_path(&self) -> &Path {
            &self.refresh_lock_path
        }

        fn legacy_refresh_lock_path(&self) -> Option<&Path> {
            self.legacy_refresh_lock_path.as_deref()
        }
    }

    pub(super) struct MockState {
        challenge: Mutex<Option<String>>,
        method_hint: Mutex<Option<String>>,
        client_kind_header: Mutex<Option<String>>,
        auth_origin: Mutex<String>,
        approved: AtomicBool,
        exchange_attempts: Mutex<Vec<Option<String>>>,
        exchange_transient_failures: AtomicUsize,
        exchange_terminal_error: AtomicBool,
        truncate_exchange: AtomicBool,
        refreshes: AtomicUsize,
        refresh_inputs: Mutex<Vec<String>>,
        refresh_attempts: Mutex<Vec<String>>,
        pub(super) refresh_failure: AtomicUsize,
        hold_refresh: AtomicBool,
        refresh_started: tokio::sync::Notify,
        refresh_release: tokio::sync::Notify,
        session_account_id: Mutex<Option<String>>,
        sessions: AtomicUsize,
        session_unauthorized: AtomicBool,
        session_reject_token: Mutex<Option<String>>,
        cancelled: AtomicBool,
        revocations: AtomicUsize,
        searches: AtomicUsize,
        search_mode: AtomicUsize,
        search_started: tokio::sync::Notify,
        gift_mode: AtomicUsize,
        gift_calls: AtomicUsize,
        gift_started: tokio::sync::Notify,
        gift_release: tokio::sync::Notify,
    }

    fn account_json() -> Value {
        json!({
            "id": "acct_test-123",
            "display_name": "Ada",
            "avatar_url": null,
            "verified_email": "ada@example.test",
            "linked_methods": ["passkey", "google"]
        })
    }

    fn bundle_json(access: &str, refresh: &str) -> Value {
        let access_expiry = (Utc::now() + chrono::Duration::minutes(15)).to_rfc3339();
        let refresh_expiry = (Utc::now() + chrono::Duration::days(30)).to_rfc3339();
        json!({
            "token_type": "bearer",
            "access_token": access,
            "access_expires_at": access_expiry,
            "refresh_token": refresh,
            "refresh_expires_at": refresh_expiry,
            "account": account_json(),
            "session": {"id": "session-1", "expires_at": refresh_expiry}
        })
    }

    async fn create_authorization(
        State(state): State<Arc<MockState>>,
        headers: axum::http::HeaderMap,
        Json(body): Json<Value>,
    ) -> Json<Value> {
        *state.challenge.lock().expect("challenge lock") =
            body["code_challenge"].as_str().map(str::to_owned);
        *state.method_hint.lock().expect("method lock") =
            body["method_hint"].as_str().map(str::to_owned);
        *state
            .client_kind_header
            .lock()
            .expect("client_kind_header lock") = headers
            .get("x-axiom-client-kind")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let callback = body["callback_uri"].as_str().expect("callback");
        let authorization_url = format!(
            "{}/native/authorize?authorization_id=authorization-123&state=state-with-enough-entropy-123456789012345",
            state.auth_origin.lock().expect("auth origin lock")
        );
        Json(json!({
            "id": "authorization-123",
            "device_code": "device-code-with-enough-entropy-123456789",
            "user_code": "AXIOM-12",
            "state": "state-with-enough-entropy-123456789012345",
            "authorization_url": authorization_url,
            "callback_uri": callback,
            "expires_at": (Utc::now() + chrono::Duration::minutes(5)).to_rfc3339(),
            "interval_seconds": 1,
            "exchange_recovery": true
        }))
    }

    async fn exchange_authorization(
        State(state): State<Arc<MockState>>,
        Json(body): Json<Value>,
    ) -> Response {
        state.exchange_attempts.lock().unwrap().push(
            body.get("exchange_id")
                .and_then(Value::as_str)
                .map(str::to_owned),
        );
        let verifier = body["code_verifier"].as_str().expect("verifier");
        let actual = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        assert_eq!(
            state.challenge.lock().expect("challenge lock").as_deref(),
            Some(actual.as_str())
        );
        if state.exchange_terminal_error.load(Ordering::Acquire) {
            return AxumStatus::GONE.into_response();
        }
        let remaining = state.exchange_transient_failures.fetch_update(
            Ordering::AcqRel,
            Ordering::Acquire,
            |n| {
                if n > 0 { Some(n - 1) } else { None }
            },
        );
        if remaining.is_ok() {
            return AxumStatus::SERVICE_UNAVAILABLE.into_response();
        }
        if !state.approved.load(Ordering::Acquire) {
            return Json(json!({"status": "pending"})).into_response();
        }
        if state.truncate_exchange.swap(false, Ordering::AcqRel) {
            return r#"{"status":"complete","account":"#.into_response();
        }
        let mut result = bundle_json(
            "access-token-with-enough-entropy-123456789",
            "refresh-token-with-enough-entropy-12345678",
        );
        result["status"] = json!("complete");
        Json(result).into_response()
    }

    async fn refresh(State(state): State<Arc<MockState>>, Json(body): Json<Value>) -> Response {
        state
            .refresh_inputs
            .lock()
            .expect("refresh inputs lock")
            .push(
                body["refresh_token"]
                    .as_str()
                    .expect("refresh token")
                    .to_owned(),
            );
        state.refresh_attempts.lock().unwrap().push(
            body["rotation_id"]
                .as_str()
                .expect("persisted attempt")
                .to_owned(),
        );
        let count = state.refreshes.fetch_add(1, Ordering::AcqRel) + 1;
        state.refresh_started.notify_one();
        if state.hold_refresh.load(Ordering::Acquire) {
            state.refresh_release.notified().await;
        }
        match state.refresh_failure.load(Ordering::Acquire) {
            1 => {
                return (
                    AxumStatus::INTERNAL_SERVER_ERROR,
                    Json(json!({"detail": "simulated response loss"})),
                )
                    .into_response();
            }
            2 => return Json(json!({"unexpected": true})).into_response(),
            3 => tokio::time::sleep(Duration::from_millis(75)).await,
            4 => return AxumStatus::UNAUTHORIZED.into_response(),
            _ => {}
        }
        Json(bundle_json(
            &format!("access-token-with-enough-entropy-{count:08}"),
            &format!("refresh-token-with-enough-entropy-{count:08}"),
        ))
        .into_response()
    }

    async fn session(
        State(state): State<Arc<MockState>>,
        headers: axum::http::HeaderMap,
    ) -> Response {
        state.sessions.fetch_add(1, Ordering::AcqRel);
        if state.session_unauthorized.load(Ordering::Acquire) {
            return AxumStatus::UNAUTHORIZED.into_response();
        }
        if let Some(rejected) = state
            .session_reject_token
            .lock()
            .expect("reject token lock")
            .as_deref()
            && headers
                .get(axum::http::header::AUTHORIZATION)
                .and_then(|value| value.to_str().ok())
                == Some(format!("Bearer {rejected}").as_str())
        {
            return AxumStatus::UNAUTHORIZED.into_response();
        }
        let mut account = account_json();
        if let Some(id) = state
            .session_account_id
            .lock()
            .expect("session account lock")
            .as_ref()
        {
            account["id"] = json!(id);
        }
        Json(json!({
            "authenticated": true,
            "account": account,
            "session": {
                "id": "session-1",
                "expires_at": (Utc::now() + chrono::Duration::days(30)).to_rfc3339()
            }
        }))
        .into_response()
    }

    async fn revoke_session(State(state): State<Arc<MockState>>) -> AxumStatus {
        state.revocations.fetch_add(1, Ordering::AcqRel);
        AxumStatus::NO_CONTENT
    }

    async fn cancel(
        State(state): State<Arc<MockState>>,
        AxumPath(_id): AxumPath<String>,
    ) -> AxumStatus {
        state.cancelled.store(true, Ordering::Release);
        AxumStatus::NO_CONTENT
    }

    async fn hosted_search(
        State(state): State<Arc<MockState>>,
        headers: axum::http::HeaderMap,
        Json(body): Json<Value>,
    ) -> Response {
        assert!(
            headers
                .get("authorization")
                .expect("bearer")
                .to_str()
                .expect("header")
                .starts_with("Bearer access-token-")
        );
        assert_eq!(body, json!({"query": "a concise query"}));
        state.searches.fetch_add(1, Ordering::AcqRel);
        state.search_started.notify_one();
        match state.search_mode.load(Ordering::Acquire) {
            1 => {
                return (
                    AxumStatus::TOO_MANY_REQUESTS,
                    [("retry-after", "17")],
                    "private body must never be displayed",
                )
                    .into_response();
            }
            2 => {
                return (
                    AxumStatus::FOUND,
                    [("location", "http://127.0.0.1:9/never-follow")],
                )
                    .into_response();
            }
            3 => return (AxumStatus::OK, "invalid response with private data").into_response(),
            4 => tokio::time::sleep(Duration::from_millis(150)).await,
            _ => {}
        }
        Json(json!({"provider": "decodo", "results": [{
            "title": "A result", "url": "https://example.com/", "snippet": "A snippet", "source": "decodo", "score": null
        }], "warnings": []})).into_response()
    }

    async fn api_key_control(request: axum::extract::Request) -> Response {
        assert!(
            request
                .headers()
                .get("authorization")
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("Bearer access-token-")
        );
        let method = request.method().clone();
        if method == axum::http::Method::DELETE {
            return AxumStatus::NO_CONTENT.into_response();
        }
        let key = json!({"id": "key-1", "name": "Coding tools", "scopes": ["inference"],
            "created_at": "2026-09-10T12:00:00Z", "last_used_at": null, "expires_at": null,
            "revoked_at": null, "usage_started_at": "2026-09-10T12:00:00Z",
            "usage": {"request_count": "1", "input_tokens": "12345", "cached_input_tokens": "1000",
                "output_tokens": "4000", "cost_microusd": "123456"}});
        if method == axum::http::Method::GET {
            return Json(json!({"keys": [key]})).into_response();
        }
        let body = axum::body::to_bytes(request.into_body(), 4096)
            .await
            .unwrap();
        let input: Value = serde_json::from_slice(&body).unwrap();
        if input["name"] == "Needs sign-in" {
            return (AxumStatus::FORBIDDEN, "private response details").into_response();
        }
        assert_eq!(input, json!({"name": "Coding tools"}));
        let mut created = key;
        created["token"] = "axm_once_only_fixture_1234567890".into();
        (AxumStatus::CREATED, Json(created)).into_response()
    }

    async fn manager() -> (AuthManager, Arc<MockState>, Arc<MemoryStore>) {
        let state = Arc::new(MockState {
            challenge: Mutex::new(None),
            method_hint: Mutex::new(None),
            client_kind_header: Mutex::new(None),
            auth_origin: Mutex::new(String::new()),
            approved: AtomicBool::new(false),
            exchange_attempts: Mutex::new(Vec::new()),
            exchange_transient_failures: AtomicUsize::new(0),
            exchange_terminal_error: AtomicBool::new(false),
            truncate_exchange: AtomicBool::new(false),
            refreshes: AtomicUsize::new(0),
            refresh_inputs: Mutex::new(Vec::new()),
            refresh_attempts: Mutex::new(Vec::new()),
            refresh_failure: AtomicUsize::new(0),
            hold_refresh: AtomicBool::new(false),
            refresh_started: tokio::sync::Notify::new(),
            refresh_release: tokio::sync::Notify::new(),
            session_account_id: Mutex::new(None),
            sessions: AtomicUsize::new(0),
            session_unauthorized: AtomicBool::new(false),
            session_reject_token: Mutex::new(None),
            cancelled: AtomicBool::new(false),
            revocations: AtomicUsize::new(0),
            searches: AtomicUsize::new(0),
            search_mode: AtomicUsize::new(0),
            search_started: tokio::sync::Notify::new(),
            gift_mode: AtomicUsize::new(0),
            gift_calls: AtomicUsize::new(0),
            gift_started: tokio::sync::Notify::new(),
            gift_release: tokio::sync::Notify::new(),
        });
        let app = Router::new()
            .route(
                "/api/v1/auth/native/authorizations",
                post(create_authorization),
            )
            .route("/api/v1/auth/native/authorizations/{id}", delete(cancel))
            .route("/api/v1/auth/native/exchange", post(exchange_authorization))
            .route("/api/v1/auth/token/refresh", post(refresh))
            .route("/api/v1/auth/session", get(session).delete(revoke_session))
            .route("/api/v1/search", post(hosted_search))
            .route("/api/v1/billing/gift-codes/redeem", post(gift_redeem_test))
            .route(
                "/api/v1/auth/api-keys",
                get(api_key_control).post(api_key_control),
            )
            .route("/api/v1/auth/api-keys/{id}", delete(api_key_control))
            .with_state(state.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("listener");
        let base = format!("http://{}", listener.local_addr().expect("address"));
        base.clone_into(&mut state.auth_origin.lock().expect("auth origin lock"));
        tokio::spawn(async move { axum::serve(listener, app).await.expect("server") });
        let directory = tempfile::tempdir().expect("identity directory").keep();
        let store = Arc::new(MemoryStore {
            credential: Mutex::new(None),
            legacy_credential: None,
            client_id_path: directory.join("client-id"),
            refresh_lock_path: directory.join("native-session.lock"),
            legacy_refresh_lock_path: None,
            loads: AtomicUsize::new(0),
            saves: AtomicUsize::new(0),
            deletes: AtomicUsize::new(0),
            fail_load: AtomicBool::new(false),
            fail_save: AtomicBool::new(false),
            fail_delete: AtomicBool::new(false),
            load_delay_ms: AtomicU64::new(0),
            save_delay_ms: AtomicU64::new(0),
            delete_delay_ms: AtomicU64::new(0),
        });
        let (client, api, _) = build_client(&base, Duration::from_secs(2)).expect("client");
        let mut auth = AuthManager::from_parts(
            store.clone(),
            client,
            api,
            Url::parse(&base).expect("auth URL"),
            AuthState {
                automation_key: None,
                refresh_token: None,
                refresh_token_pending: false,
                access_token: None,
                account: None,
                session: None,
                source: store.source(),
                generation: 0,
                revision: 0,
                unavailable_detail: None,
                external_change_pending: false,
            },
        );
        auth.launch_browser = false;
        (auth, state, store)
    }

    #[tokio::test]
    async fn api_keys_use_native_auth_without_replacing_the_sign_in_credential() {
        let (auth, state, store) = manager().await;
        let login = auth.start_native_login(None).await.unwrap();
        state.approved.store(true, Ordering::Release);
        login.complete(CancellationToken::new()).await.unwrap();
        let credential = store.load().unwrap();
        let client = crate::billing::BillingClient::new(
            auth.api_base_url.as_str(),
            auth.clone(),
            Duration::from_secs(2),
        )
        .unwrap();
        let cancellation = CancellationToken::new();
        let created = client
            .create_api_key("Coding tools", &cancellation)
            .await
            .unwrap();
        assert_eq!(created.token, "axm_once_only_fixture_1234567890");
        let listed = client.api_keys(&cancellation).await.unwrap();
        assert_eq!(listed.keys[0].usage.cost_microusd, "123456");
        assert!(!serde_json::to_string(&listed).unwrap().contains("axm_"));
        client
            .revoke_api_key(&created.key.id, &cancellation)
            .await
            .unwrap();
        let error = client
            .create_api_key("Needs sign-in", &cancellation)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("Sign in again"));
        assert!(!error.contains("private response details"));
        assert_eq!(store.load().unwrap(), credential);
    }

    #[tokio::test]
    async fn hosted_search_uses_native_auth_with_bounded_queries_and_no_retry_or_redirect() {
        use crate::web::{HostedSearchClient, SearchProvider as _};
        let (auth, state, _) = manager().await;
        let search = HostedSearchClient::new(auth.clone()).expect("search client");
        assert!(
            search
                .search("a concise query", CancellationToken::new())
                .await
                .is_err()
        );
        assert_eq!(state.searches.load(Ordering::Acquire), 0);
        let login = auth.start_native_login(None).await.expect("login");
        state.approved.store(true, Ordering::Release);
        login
            .complete(CancellationToken::new())
            .await
            .expect("signed in");
        assert!(
            search
                .search(&"x".repeat(2049), CancellationToken::new())
                .await
                .is_err()
        );
        assert_eq!(state.searches.load(Ordering::Acquire), 0);
        let report = search
            .search(" a concise query ", CancellationToken::new())
            .await
            .expect("results");
        assert_eq!(report.results[0].url.as_str(), "https://example.com/");
        assert_eq!(report.results[0].source, "decodo");
        for mode in 1..=3 {
            state.search_mode.store(mode, Ordering::Release);
            let error = search
                .search("a concise query", CancellationToken::new())
                .await
                .expect_err("failure")
                .to_string();
            assert!(!error.contains("private"));
            assert!(!error.contains("access-token"));
            if mode == 1 {
                assert!(error.contains("17 seconds"));
            }
        }
        assert_eq!(
            state.searches.load(Ordering::Acquire),
            4,
            "one request per call, no paid retries"
        );
    }

    #[tokio::test]
    async fn hosted_search_discards_results_after_account_change_and_supports_cancellation() {
        use crate::web::{HostedSearchClient, SearchProvider as _};
        let (auth, state, _) = manager().await;
        let login = auth.start_native_login(None).await.expect("login");
        state.approved.store(true, Ordering::Release);
        login
            .complete(CancellationToken::new())
            .await
            .expect("signed in");
        let search = HostedSearchClient::new(auth.clone()).expect("client");
        state.search_mode.store(4, Ordering::Release);
        let pending = search.search("a concise query", CancellationToken::new());
        let change_account = async {
            state.search_started.notified().await;
            auth.shared.state.write().expect("state").generation += 1;
        };
        let (result, ()) = tokio::join!(pending, change_account);
        assert!(matches!(result, Err(AxiomError::Cancelled)));
        let cancellation = CancellationToken::new();
        let pending = search.search("a concise query", cancellation.clone());
        let cancel = async {
            state.search_started.notified().await;
            cancellation.cancel();
        };
        let (result, ()) = tokio::join!(pending, cancel);
        assert!(matches!(result, Err(AxiomError::Cancelled)));
    }

    fn peer_manager(
        manager: &AuthManager,
        store: &Arc<MemoryStore>,
        refresh_token: &str,
    ) -> AuthManager {
        let mut peer = AuthManager::from_parts(
            store.clone(),
            manager.client.clone(),
            manager.api_base_url.clone(),
            manager.auth_base_url.clone(),
            AuthState {
                automation_key: None,
                refresh_token: Some(SecretString::from(refresh_token.to_owned())),
                refresh_token_pending: false,
                access_token: None,
                account: None,
                session: None,
                source: store.source(),
                generation: 0,
                revision: 0,
                unavailable_detail: None,
                external_change_pending: false,
            },
        );
        peer.launch_browser = false;
        peer
    }

    fn stalled_credential_delay_ms() -> u64 {
        u64::try_from((CREDENTIAL_OPERATION_TIMEOUT * 3).as_millis())
            .expect("credential test timeout fits in milliseconds")
    }

    #[test]
    fn secrets_are_redacted_from_debug() {
        let state = AuthState {
            automation_key: None,
            refresh_token: Some(SecretString::from("refresh-super-secret".to_owned())),
            refresh_token_pending: false,
            access_token: Some(CachedAccessToken {
                token: SecretString::from("access-super-secret".to_owned()),
                expires_at: Utc::now(),
            }),
            account: None,
            session: None,
            source: CredentialSource::SystemKeyring,
            generation: 0,
            revision: 0,
            unavailable_detail: None,
            external_change_pending: false,
        };
        let text = format!("{state:?}");
        assert!(!text.contains("super-secret"));
        assert!(text.contains("REDACTED"));
    }

    #[tokio::test]
    async fn desktop_login_delegates_browser_launch_and_preserves_native_authorization() {
        let (mut standalone, state, store) = manager().await;
        standalone.launch_browser = true;
        let desktop = standalone.clone().without_browser_launch();
        assert!(standalone.launch_browser);
        assert!(!desktop.launch_browser);
        let login = desktop
            .start_native_login(Some(LoginMethod::Google))
            .await
            .expect("start desktop login");
        assert!(!login.browser_opened());
        assert!(store.load().expect("load").is_none());
        assert_eq!(
            state.method_hint.lock().expect("method lock").as_deref(),
            Some("google")
        );
        state.approved.store(true, Ordering::Release);
        let account = tokio::time::timeout(
            Duration::from_secs(2),
            login.complete(CancellationToken::new()),
        )
        .await
        .expect("login timeout")
        .expect("complete desktop login");
        assert_eq!(account.account.id, "acct_test-123");
        assert!(store.load().expect("load").is_some());
    }

    #[tokio::test]
    async fn native_login_preserves_tls_failure_cause_without_request_url() {
        let (mut auth, _, store) = manager().await;
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("listener");
        let base = format!("https://{}", listener.local_addr().expect("address"));
        auth.api_base_url = Url::parse(&base).expect("API URL");
        auth.client = Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(2))
            .build()
            .expect("client");
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.expect("connection");
            let mut hello = [0; 8192];
            assert!(socket.read(&mut hello).await.expect("TLS client hello") > 0);
            // Reproduce a network intermediary answering TLS with plaintext.
            socket
                .write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n")
                .await
                .expect("plaintext reply");
        });
        let error = auth
            .start_native_login(None)
            .await
            .expect_err("plaintext is not a TLS response")
            .to_string();
        server.await.expect("server task");
        assert!(error.contains("could not start login"), "{error}");
        assert!(error.contains("InvalidContentType"), "{error}");
        assert!(!error.contains(&base), "request URL must not be reflected");
        assert!(store.load().expect("load").is_none());
    }

    #[tokio::test]
    async fn native_login_uses_pkce_and_persists_only_the_refresh_token() {
        let (auth, state, store) = manager().await;
        let login = auth
            .start_native_login(Some(LoginMethod::Passkey))
            .await
            .expect("start login");
        assert!(!login.browser_opened());
        assert_eq!(login.user_code(), "AXIOM-12");
        let login_debug = format!("{login:?}");
        assert!(login_debug.contains("authorization_url: \"[REDACTED]\""));
        assert!(!login_debug.contains("state-with-enough-entropy"));
        assert!(!login_debug.contains("device-code-with-enough-entropy"));
        assert_eq!(
            state.method_hint.lock().expect("method lock").as_deref(),
            Some("passkey")
        );
        assert!(store.load().expect("load").is_none());
        state.approved.store(true, Ordering::Release);
        let account = tokio::time::timeout(
            Duration::from_secs(2),
            login.complete(CancellationToken::new()),
        )
        .await
        .expect("login timeout")
        .expect("login");
        assert_eq!(account.account.id, "acct_test-123");
        assert_eq!(
            stored_refresh_token(&store).as_deref(),
            Some("refresh-token-with-enough-entropy-12345678")
        );
        let debug = format!("{auth:?}");
        assert!(!debug.contains("refresh-token"));
        assert!(!debug.contains("access-token"));
    }

    #[tokio::test]
    async fn saved_session_restore_reads_the_password_once_and_keeps_the_rotation_lock() {
        let (auth, server, store) = manager().await;
        *store.credential.lock().unwrap() = Some("saved-refresh-token-with-enough-entropy".into());
        // macOS initialization found the item reference without decrypting it.
        auth.shared.state.write().unwrap().refresh_token_pending = true;
        assert!(auth.has_credential());
        server.hold_refresh.store(true, Ordering::Release);
        let pending = tokio::spawn({
            let auth = auth.clone();
            async move { auth.validate().await }
        });
        tokio::time::timeout(Duration::from_secs(2), server.refresh_started.notified())
            .await
            .unwrap();
        let peer_lock = OpenOptions::new()
            .read(true)
            .write(true)
            .open(store.refresh_lock_path())
            .unwrap();
        assert!(
            fs2::FileExt::try_lock_exclusive(&peer_lock).is_err(),
            "a peer must not rotate the observed credential while refresh is in flight"
        );
        server.refresh_release.notify_one();
        assert!(matches!(pending.await.unwrap(), ValidationStatus::Valid(_)));
        assert_eq!(store.loads.load(Ordering::Acquire), 1);
        assert_eq!(store.saves.load(Ordering::Acquire), 2);
        assert_eq!(server.refreshes.load(Ordering::Acquire), 1);
        assert!(fs2::FileExt::try_lock_exclusive(&peer_lock).is_ok());
        drop(peer_lock);
        assert!(!auth.shared.state.read().unwrap().refresh_token_pending);
        assert!(matches!(auth.validate().await, ValidationStatus::Valid(_)));
        assert_eq!(
            store.loads.load(Ordering::Acquire),
            1,
            "cached account validation must not ask for the same password again"
        );
    }

    /// A cold start with a saved session, as the Desktop account-status
    /// handler performs it: validate, open the local store (which publishes
    /// preparation events under reserved revisions), then publish the result.
    pub(super) async fn saved_test_session() -> (AuthManager, Arc<MockState>) {
        let (auth, server, _store) = saved_session().await;
        (auth, server)
    }

    async fn saved_session() -> (AuthManager, Arc<MockState>, Arc<MemoryStore>) {
        let (auth, server, store) = manager().await;
        *store.credential.lock().unwrap() = Some("saved-refresh-token-with-enough-entropy".into());
        auth.shared.state.write().unwrap().refresh_token_pending = true;
        (auth, server, store)
    }

    #[tokio::test]
    async fn cold_start_validates_the_session_once_and_publishes_after_preparation_events() {
        let (auth, server, _store) = saved_session().await;
        let first = auth.validate_with_revision().await;
        let ValidationStatus::Valid(validated) = &first.status else {
            panic!("saved session: {first:?}")
        };
        assert_eq!(server.refreshes.load(Ordering::Acquire), 1);
        assert_eq!(server.sessions.load(Ordering::Acquire), 1);

        // Switching, opening and decrypting the account store.
        let preparation = [
            auth.reserve_account_transition_revision(),
            auth.reserve_account_transition_revision(),
            auth.reserve_account_transition_revision(),
        ];
        assert!(
            preparation
                .iter()
                .all(|revision| *revision > first.revision),
            "the original result is older than every preparation event and would be dropped"
        );

        let published = auth
            .republish_validation(&first, Duration::from_millis(5))
            .expect("unchanged authorization is re-published");
        assert!(published.revision > preparation[2]);
        let ValidationStatus::Valid(status) = &published.status else {
            panic!("published: {published:?}")
        };
        assert_eq!(
            AuthManager::account_status_revision(status),
            published.revision
        );
        assert_eq!(status.account, validated.account);
        assert_eq!(status.session, validated.session);
        assert_eq!(status.source, validated.source);
        assert!(auth.account_status_is_current(status));
        assert_eq!(
            published
                .clone()
                .for_prepared_account(Some("acct_test-123")),
            published
        );
        assert_eq!(
            server.sessions.load(Ordering::Acquire),
            1,
            "local chats must not wait behind a second session request"
        );
        assert_eq!(server.refreshes.load(Ordering::Acquire), 1);

        // Later publications stay monotonic, and the replaced behavior (a
        // second validation) cost one more round trip.
        let again = auth.validate_with_revision().await;
        assert!(again.revision > published.revision);
        assert!(matches!(again.status, ValidationStatus::Valid(_)));
        assert_eq!(server.sessions.load(Ordering::Acquire), 2);
    }

    #[tokio::test]
    async fn changed_authorization_is_never_republished_and_is_validated_again() {
        let (auth, server, store) = saved_session().await;
        let first = auth.validate_with_revision().await;
        assert!(matches!(first.status, ValidationStatus::Valid(_)));
        let fresh = Duration::from_millis(5);

        // Only a fresh result is reused; the boundary is the lifetime the
        // validating access token was required to have.
        assert!(
            auth.republish_validation(&first, VALIDATION_ACCESS_LIFETIME)
                .is_some()
        );
        assert!(
            auth.republish_validation(
                &first,
                VALIDATION_ACCESS_LIFETIME + Duration::from_millis(1)
            )
            .is_none()
        );

        // A rotated session for the same account is new server state.
        let session = auth.shared.state.read().unwrap().session.clone();
        auth.shared.state.write().unwrap().session = Some(NativeSessionStatus {
            id: Some("session-2".into()),
            expires_at: (Utc::now() + chrono::Duration::days(1)).to_rfc3339(),
        });
        assert!(auth.republish_validation(&first, fresh).is_none());
        auth.shared.state.write().unwrap().session = session;
        assert!(auth.republish_validation(&first, fresh).is_some());

        // A relabelled account must not inherit the validated identity.
        auth.shared
            .state
            .write()
            .unwrap()
            .account
            .as_mut()
            .unwrap()
            .id = "other-account".into();
        assert!(auth.republish_validation(&first, fresh).is_none());
        auth.shared
            .state
            .write()
            .unwrap()
            .account
            .as_mut()
            .unwrap()
            .id = "acct_test-123".into();

        // A credential awaiting its protected read is not an authorization.
        auth.shared.state.write().unwrap().refresh_token_pending = true;
        assert!(auth.republish_validation(&first, fresh).is_none());
        auth.shared.state.write().unwrap().refresh_token_pending = false;
        assert!(auth.republish_validation(&first, fresh).is_some());

        // Another process replaced the credential while the store was opening.
        let sessions = server.sessions.load(Ordering::Acquire);
        let replacement = "peer-login-refresh-token-with-enough-entropy";
        store.save(replacement).unwrap();
        auth.adopt_external_credential(Some(replacement.into()))
            .unwrap();
        assert!(auth.republish_validation(&first, fresh).is_none());
        let revalidated = auth.validate_with_revision().await;
        assert!(matches!(revalidated.status, ValidationStatus::Valid(_)));
        assert!(revalidated.revision > first.revision);
        assert_eq!(server.sessions.load(Ordering::Acquire), sessions + 1);
        assert!(
            auth.republish_validation(&first, fresh).is_none(),
            "a result from the replaced credential stays unusable"
        );
        assert!(auth.republish_validation(&revalidated, fresh).is_some());

        // Signing out clears the authorization entirely.
        let _ = auth.clear_local_authorization(None);
        assert!(auth.republish_validation(&revalidated, fresh).is_none());
        assert!(matches!(auth.validate().await, ValidationStatus::Missing));
    }

    #[tokio::test]
    async fn expiry_is_still_reported_around_local_preparation() {
        // Revoked before the first check: the store is never opened for it, and
        // nothing can be re-published.
        let (auth, server, store) = saved_session().await;
        server.session_unauthorized.store(true, Ordering::Release);
        let first = auth.validate_with_revision().await;
        assert!(matches!(first.status, ValidationStatus::Expired));
        assert!(!auth.has_credential());
        assert!(store.load().unwrap().is_none());
        assert!(auth.republish_validation(&first, Duration::ZERO).is_none());
        let sessions = server.sessions.load(Ordering::Acquire);
        let after = auth.validate_with_revision().await;
        assert!(matches!(after.status, ValidationStatus::Missing));
        assert!(after.revision > first.revision);
        assert_eq!(
            server.sessions.load(Ordering::Acquire),
            sessions,
            "a cleared credential is reported without another request"
        );

        // Revoked while a long preparation ran: the stale result is not
        // reused, and the second check clears the credential.
        let (auth, server, store) = saved_session().await;
        let first = auth.validate_with_revision().await;
        assert!(matches!(first.status, ValidationStatus::Valid(_)));
        server.session_unauthorized.store(true, Ordering::Release);
        assert!(
            auth.republish_validation(&first, VALIDATION_ACCESS_LIFETIME + Duration::from_secs(1))
                .is_none()
        );
        let after = auth.validate_with_revision().await;
        assert!(matches!(after.status, ValidationStatus::Expired));
        assert!(after.revision > first.revision);
        assert!(!auth.has_credential());
        assert!(store.load().unwrap().is_none());
        // Initial valid check, cached-token 401, then one forced refresh + session recheck.
        assert_eq!(server.sessions.load(Ordering::Acquire), 3);
        assert_eq!(server.refreshes.load(Ordering::Acquire), 2);
    }

    #[tokio::test]
    async fn a_published_identity_must_match_the_prepared_local_store() {
        let (auth, _server, _store) = saved_session().await;
        let valid = auth.validate_with_revision().await;
        assert!(matches!(valid.status, ValidationStatus::Valid(_)));
        assert_eq!(
            valid.clone().for_prepared_account(Some("acct_test-123")),
            valid
        );
        for prepared in [Some("another-account"), None] {
            let mismatched = valid.clone().for_prepared_account(prepared);
            assert_eq!(mismatched.revision, valid.revision);
            let ValidationStatus::Unavailable(detail) = mismatched.status else {
                panic!("a mismatched identity was published")
            };
            assert!(detail.contains("refresh account status"));
        }
        for status in [
            ValidationStatus::Missing,
            ValidationStatus::Expired,
            ValidationStatus::Unavailable("offline".into()),
        ] {
            let other = VersionedValidationStatus {
                status,
                revision: 9,
            };
            assert_eq!(other.clone().for_prepared_account(None), other);
            assert_eq!(
                other.clone().for_prepared_account(Some("acct_test-123")),
                other
            );
            assert!(auth.republish_validation(&other, Duration::ZERO).is_none());
        }
    }

    #[tokio::test]
    async fn denied_initial_restore_stays_unavailable_without_retrying_or_deleting() {
        let (auth, server, store) = manager().await;
        *store.credential.lock().unwrap() = Some("saved-refresh-token-with-enough-entropy".into());
        auth.shared.state.write().unwrap().refresh_token_pending = true;
        store.fail_load.store(true, Ordering::Release);
        for _ in 0..2 {
            let ValidationStatus::Unavailable(detail) = auth.validate().await else {
                panic!("a denied keychain read must retain its failure reason");
            };
            assert!(detail.contains("locked keyring read failure"));
        }
        assert_eq!(store.loads.load(Ordering::Acquire), 1);
        assert_eq!(store.saves.load(Ordering::Acquire), 0);
        assert_eq!(store.deletes.load(Ordering::Acquire), 0);
        assert_eq!(server.refreshes.load(Ordering::Acquire), 0);
        assert!(!auth.has_credential());
    }

    #[tokio::test]
    async fn a_session_removed_after_metadata_lookup_is_not_refreshed_or_recreated() {
        let (auth, server, store) = manager().await;
        auth.shared.state.write().unwrap().refresh_token_pending = true;
        assert!(matches!(auth.validate().await, ValidationStatus::Missing));
        assert_eq!(store.loads.load(Ordering::Acquire), 1);
        assert_eq!(store.saves.load(Ordering::Acquire), 0);
        assert_eq!(server.refreshes.load(Ordering::Acquire), 0);
        assert!(!auth.has_credential());
    }

    #[tokio::test]
    async fn a_revoked_deferred_credential_still_reports_expired() {
        let (auth, server, store) = manager().await;
        let refresh = "revoked-deferred-refresh-token-with-enough-entropy";
        let wrapped = encode_refresh_credential(refresh).unwrap();
        *store.credential.lock().unwrap() = Some(wrapped);
        auth.shared.state.write().unwrap().refresh_token_pending = true;
        server.refresh_failure.store(4, Ordering::Release);

        assert!(matches!(auth.validate().await, ValidationStatus::Expired));
        assert_eq!(server.refreshes.load(Ordering::Acquire), 1);
        assert!(store.load().unwrap().is_none());
        assert!(!auth.has_credential());
    }

    #[tokio::test]
    async fn native_login_cannot_replace_a_credential_awaiting_its_first_read() {
        let (auth, _, store) = manager().await;
        *store.credential.lock().unwrap() = Some("saved-refresh-token-with-enough-entropy".into());
        auth.shared.state.write().unwrap().refresh_token_pending = true;
        let error = auth.start_native_login(None).await.unwrap_err();
        assert!(
            error
                .to_string()
                .contains("sign out of the current AstreaAI account")
        );
        assert_eq!(store.loads.load(Ordering::Acquire), 1);
        assert_eq!(store.saves.load(Ordering::Acquire), 0);
    }

    #[tokio::test]
    async fn concurrent_access_requests_rotate_the_refresh_token_once() {
        let (auth, state, store) = manager().await;
        let refresh_token = "initial-refresh-token-with-enough-entropy";
        *store.credential.lock().expect("credential lock") = Some(refresh_token.into());
        auth.shared.state.write().expect("state lock").refresh_token =
            Some(SecretString::from(refresh_token.to_owned()));
        let one = auth.clone();
        let two = auth.clone();
        let first_cancel = CancellationToken::new();
        let second_cancel = CancellationToken::new();
        let (first, second) = tokio::join!(
            one.access_token(Duration::from_secs(60), &first_cancel),
            two.access_token(Duration::from_secs(60), &second_cancel),
        );
        assert!(first.is_ok());
        assert!(second.is_ok());
        assert_eq!(state.refreshes.load(Ordering::Acquire), 1);
        assert_eq!(store.saves.load(Ordering::Acquire), 2);
    }

    #[tokio::test]
    async fn independent_managers_serialize_rotation_and_adopt_the_replacement() {
        let (first, server, store) = manager().await;
        let initial_refresh = "initial-refresh-token-with-enough-entropy";
        *store.credential.lock().expect("credential lock") = Some(initial_refresh.into());
        first
            .shared
            .state
            .write()
            .expect("state lock")
            .refresh_token = Some(SecretString::from(initial_refresh.to_owned()));
        let second = peer_manager(&first, &store, initial_refresh);

        let (first_status, second_status) = tokio::join!(first.validate(), second.validate());

        assert!(matches!(first_status, ValidationStatus::Valid(_)));
        assert!(matches!(second_status, ValidationStatus::Valid(_)));
        assert_eq!(server.refreshes.load(Ordering::Acquire), 2);
        assert_eq!(
            *server.refresh_inputs.lock().expect("refresh inputs lock"),
            vec![
                initial_refresh.to_owned(),
                "refresh-token-with-enough-entropy-00000001".to_owned(),
            ],
            "the second manager must reload the rotated token under the process-shared lock",
        );
        assert_eq!(
            stored_refresh_token(&store).as_deref(),
            Some("refresh-token-with-enough-entropy-00000002")
        );
    }

    #[tokio::test]
    async fn peer_rotation_preserves_account_identity_and_live_operation_leases() {
        let (first, server, store) = manager().await;
        let initial = "initial-refresh-token-with-enough-entropy";
        store.save(initial).unwrap();
        first.shared.state.write().unwrap().refresh_token = Some(initial.to_owned().into());
        let second = peer_manager(&first, &store, initial);
        let ValidationStatus::Valid(status) = first.validate().await else {
            panic!("first account")
        };
        assert!(matches!(
            second.validate().await,
            ValidationStatus::Valid(_)
        ));
        first.shared.state.write().unwrap().access_token = None;
        let generation = first.generation();
        let first_cancel = CancellationToken::new();
        let second_cancel = CancellationToken::new();
        let (one, two) = tokio::join!(
            first.access_token_for_secure_operation(&first_cancel),
            first.access_token_for_secure_operation(&second_cancel),
        );
        assert!(one.is_ok() && two.is_ok());
        assert_eq!(server.refreshes.load(Ordering::Acquire), 3);
        assert_eq!(first.generation(), generation);
        assert!(first.account_status_is_current(&status));
        assert_eq!(server.revocations.load(Ordering::Acquire), 0);
        second.shared.state.write().unwrap().access_token = None;
        assert!(matches!(
            second.validate().await,
            ValidationStatus::Valid(_)
        ));
        first.shared.state.write().unwrap().access_token = None;
        assert!(matches!(first.validate().await, ValidationStatus::Valid(_)));
        assert_eq!(
            first.generation(),
            generation,
            "account refresh also preserves identity"
        );
        assert!(first.account_status_is_current(&status));
    }

    #[tokio::test]
    async fn peer_account_switch_preserves_credential_but_blocks_existing_work() {
        let (auth, server, store) = manager().await;
        let initial = "initial-refresh-token-with-enough-entropy";
        store.save(initial).unwrap();
        auth.shared.state.write().unwrap().refresh_token = Some(initial.to_owned().into());
        assert!(matches!(auth.validate().await, ValidationStatus::Valid(_)));
        {
            let mut state = auth.shared.state.write().unwrap();
            state.account.as_mut().unwrap().id = "previous-account".into();
            state.access_token = None;
        }
        let generation = auth.generation();
        store
            .save("peer-login-refresh-token-with-enough-entropy")
            .unwrap();
        let error = auth
            .access_token_for_secure_operation(&CancellationToken::new())
            .await
            .unwrap_err();
        assert!(error.to_string().contains("account changed"));
        assert!(auth.generation() > generation);
        assert_eq!(server.revocations.load(Ordering::Acquire), 0);
        assert_eq!(
            stored_refresh_token(&store).as_deref(),
            Some("refresh-token-with-enough-entropy-00000002")
        );
        assert!(
            auth.access_token_for_secure_operation(&CancellationToken::new())
                .await
                .is_err()
        );
        assert!(matches!(auth.validate().await, ValidationStatus::Valid(_)));
    }

    #[tokio::test]
    async fn stale_manager_never_deletes_a_newer_persisted_refresh_token() {
        let (auth, _server, store) = manager().await;
        let stale_refresh = "stale-refresh-token-with-enough-entropy";
        let replacement = "replacement-refresh-token-with-enough-entropy";
        auth.shared.state.write().expect("state lock").refresh_token =
            Some(SecretString::from(stale_refresh.to_owned()));
        *store.credential.lock().expect("credential lock") = Some(replacement.to_owned());

        auth.delete_persisted_and_clear()
            .await
            .expect("stale local state can be cleared");

        assert_eq!(store.load().expect("load").as_deref(), Some(replacement));
        assert_eq!(store.deletes.load(Ordering::Acquire), 0);
        assert!(!auth.has_credential());
    }

    #[test]
    fn named_staging_profiles_never_use_the_default_keychain_entry() {
        let api = Url::parse("https://api-staging.ai.astrea.systems").unwrap();
        let first = Path::new(
            "/home/test/.axiom-staging/profiles/qa-a/data/axiom/shared/identity/client-id",
        );
        let second = Path::new(
            "/home/test/.axiom-staging/profiles/qa-b/data/axiom/shared/identity/client-id",
        );
        let default = Path::new("/home/test/.axiom-staging/data/axiom/shared/identity/client-id");
        let (a, _) = credential_scope(&api, first);
        let (b, _) = credential_scope(&api, second);
        let (original, _) = credential_scope(&api, default);
        assert_ne!(a, b);
        assert_ne!(a, original);
        assert_ne!(b, original);
        let production = Url::parse("https://api.ai.astrea.systems").unwrap();
        assert_ne!(
            credential_scope(&production, first).0,
            credential_scope(&production, default).0
        );
    }

    #[tokio::test]
    async fn distinct_api_origins_never_share_send_or_delete_refresh_credentials() {
        let (first, first_server, first_store) = manager().await;
        let (second, second_server, second_store) = manager().await;
        let first_refresh = "first-origin-refresh-token-with-enough-entropy";
        let second_refresh = "second-origin-refresh-token-with-enough-entropy";
        *first_store.credential.lock().expect("credential lock") = Some(first_refresh.into());
        *second_store.credential.lock().expect("credential lock") = Some(second_refresh.into());
        first
            .shared
            .state
            .write()
            .expect("state lock")
            .refresh_token = Some(SecretString::from(first_refresh.to_owned()));
        second
            .shared
            .state
            .write()
            .expect("state lock")
            .refresh_token = Some(SecretString::from(second_refresh.to_owned()));

        let common_identity = PathBuf::from("platform-data/axiom/client-id");
        let (first_account, first_lock) = credential_scope(&first.api_base_url, &common_identity);
        let (second_account, second_lock) =
            credential_scope(&second.api_base_url, &common_identity);
        assert_ne!(first_account, second_account);
        assert_ne!(first_lock, second_lock);
        assert!(!first_account.contains(first.api_base_url.host_str().expect("host")));
        assert!(!first_lock.to_string_lossy().contains(':'));

        let first_cancellation = CancellationToken::new();
        let second_cancellation = CancellationToken::new();
        let (first_lease, second_lease) = tokio::join!(
            first.access_token(Duration::ZERO, &first_cancellation),
            second.access_token(Duration::ZERO, &second_cancellation),
        );
        assert!(first_lease.is_ok());
        assert!(second_lease.is_ok());
        assert_eq!(
            *first_server
                .refresh_inputs
                .lock()
                .expect("first refresh inputs"),
            vec![first_refresh.to_owned()]
        );
        assert_eq!(
            *second_server
                .refresh_inputs
                .lock()
                .expect("second refresh inputs"),
            vec![second_refresh.to_owned()]
        );
        let second_persisted = second_store.load().expect("second load");
        first
            .delete_persisted_and_clear()
            .await
            .expect("delete first audience");
        assert_eq!(second_store.load().expect("second load"), second_persisted);
        assert_eq!(second_store.deletes.load(Ordering::Acquire), 0);
    }

    fn stored_refresh_token(store: &MemoryStore) -> Option<String> {
        store
            .load()
            .expect("load")
            .map(|value| decode_refresh_credential(&value).unwrap().refresh_token)
    }

    #[tokio::test]
    async fn transient_refresh_failures_keep_the_durable_attempt_for_another_process() {
        for failure in [1, 2] {
            let (auth, state, store) = manager().await;
            let refresh_token = "initial-refresh-token-with-enough-entropy";
            *store.credential.lock().unwrap() = Some(refresh_token.into());
            auth.shared.state.write().unwrap().refresh_token =
                Some(SecretString::from(refresh_token.to_owned()));
            state.refresh_failure.store(failure, Ordering::Release);
            let error = auth
                .access_token(Duration::ZERO, &CancellationToken::new())
                .await
                .expect_err("transient refresh must fail without losing saved credentials");
            assert!(!error.to_string().contains(refresh_token));
            assert!(auth.has_credential());
            let persisted = store.load().unwrap().unwrap();
            assert_eq!(
                decode_refresh_credential(&persisted).unwrap().refresh_token,
                refresh_token
            );
            assert_eq!(store.deletes.load(Ordering::Acquire), 0);
            state.refresh_failure.store(0, Ordering::Release);
            let peer = peer_manager(&auth, &store, &persisted);
            peer.access_token(Duration::ZERO, &CancellationToken::new())
                .await
                .expect("same attempt recovers");
            let attempts = state.refresh_attempts.lock().unwrap();
            assert_eq!(attempts.len(), 2);
            assert_eq!(attempts[0], attempts[1]);
            assert_eq!(
                state.refresh_inputs.lock().unwrap().as_slice(),
                &[refresh_token, refresh_token]
            );
            assert_ne!(stored_refresh_token(&store).as_deref(), Some(refresh_token));
        }
    }

    #[tokio::test]
    async fn transport_timeout_keeps_the_same_refresh_attempt_for_retry() {
        let (mut auth, state, store) = manager().await;
        let token = "initial-refresh-token-with-enough-entropy";
        *store.credential.lock().unwrap() = Some(token.into());
        auth.shared.state.write().unwrap().refresh_token =
            Some(SecretString::from(token.to_owned()));
        auth.client = Client::builder()
            .timeout(Duration::from_millis(50))
            .build()
            .unwrap();
        state.hold_refresh.store(true, Ordering::Release);
        assert!(
            auth.access_token(Duration::ZERO, &CancellationToken::new())
                .await
                .is_err()
        );
        assert!(auth.has_credential());
        assert_eq!(store.deletes.load(Ordering::Acquire), 0);
        state.hold_refresh.store(false, Ordering::Release);
        state.refresh_release.notify_one();
        auth.client = Client::new();
        auth.access_token(Duration::ZERO, &CancellationToken::new())
            .await
            .unwrap();
        let attempts = state.refresh_attempts.lock().unwrap();
        assert_eq!(attempts.len(), 2);
        assert_eq!(attempts[0], attempts[1]);
    }

    #[tokio::test]
    async fn unauthorized_refresh_still_clears_the_matching_protected_attempt() {
        let (auth, state, store) = manager().await;
        let credential =
            encode_refresh_credential("initial-refresh-token-with-enough-entropy").unwrap();
        *store.credential.lock().unwrap() = Some(credential.clone());
        auth.shared.state.write().unwrap().refresh_token = Some(SecretString::from(credential));
        state.refresh_failure.store(4, Ordering::Release);
        assert!(
            auth.access_token(Duration::ZERO, &CancellationToken::new())
                .await
                .is_err()
        );
        assert!(!auth.has_credential());
        assert!(store.load().unwrap().is_none());
        assert_eq!(store.deletes.load(Ordering::Acquire), 1);
    }

    #[tokio::test]
    async fn legacy_refresh_is_not_dispatched_without_a_durable_recovery_attempt() {
        let (auth, state, store) = manager().await;
        let token = "initial-refresh-token-with-enough-entropy";
        *store.credential.lock().unwrap() = Some(token.into());
        auth.shared.state.write().unwrap().refresh_token =
            Some(SecretString::from(token.to_owned()));
        store.fail_save.store(true, Ordering::Release);
        assert!(
            auth.access_token(Duration::ZERO, &CancellationToken::new())
                .await
                .is_err()
        );
        assert_eq!(state.refreshes.load(Ordering::Acquire), 0);
        assert_eq!(store.load().unwrap().as_deref(), Some(token));
        assert_eq!(store.deletes.load(Ordering::Acquire), 0);
    }

    #[tokio::test]
    async fn dropping_a_caller_after_refresh_dispatch_still_commits_the_rotation() {
        let (auth, state, store) = manager().await;
        let refresh_token = "initial-refresh-token-with-enough-entropy";
        *store.credential.lock().expect("credential lock") = Some(refresh_token.into());
        auth.shared.state.write().expect("state lock").refresh_token =
            Some(SecretString::from(refresh_token.to_owned()));
        state.refresh_failure.store(3, Ordering::Release);

        let caller_auth = auth.clone();
        let caller = tokio::spawn(async move {
            caller_auth
                .access_token(Duration::ZERO, &CancellationToken::new())
                .await
        });
        tokio::time::timeout(Duration::from_secs(1), async {
            while state.refreshes.load(Ordering::Acquire) == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("refresh was dispatched");
        caller.abort();
        let _ = caller.await;

        tokio::time::timeout(Duration::from_secs(1), async {
            while store.load().expect("load").is_none_or(|token| {
                decode_refresh_credential(&token).unwrap().refresh_token == refresh_token
            }) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("detached rotation committed to the credential store");
        assert_eq!(state.refreshes.load(Ordering::Acquire), 1);
        assert_eq!(store.saves.load(Ordering::Acquire), 2);
        assert!(
            store
                .load()
                .expect("load")
                .is_some_and(|token| token != refresh_token)
        );
        assert!(auth.has_credential());
    }

    #[tokio::test]
    async fn refresh_persistence_failure_keeps_recovery_attempt_without_revoking_session() {
        let (auth, state, store) = manager().await;
        let refresh_token = "initial-refresh-token-with-enough-entropy";
        let wrapped = encode_refresh_credential(refresh_token).unwrap();
        *store.credential.lock().unwrap() = Some(wrapped.clone());
        auth.shared.state.write().unwrap().refresh_token =
            Some(SecretString::from(wrapped.clone()));
        store.fail_save.store(true, Ordering::Release);

        let error = auth
            .access_token(Duration::ZERO, &CancellationToken::new())
            .await
            .expect_err("a rotated token that cannot reach the keyring must fail closed");
        assert!(error.to_string().contains("recovery attempt was kept"));
        assert!(auth.has_credential());
        assert!(auth.unavailable_detail().is_none());
        assert_eq!(
            store.load().expect("load").as_deref(),
            Some(wrapped.as_str())
        );
        assert_eq!(store.deletes.load(Ordering::Acquire), 0);
        assert_eq!(state.revocations.load(Ordering::Acquire), 0);

        // Once the credential store is writable again, retry recovers cleanly.
        store.fail_save.store(false, Ordering::Release);
        assert!(matches!(auth.validate().await, ValidationStatus::Valid(_)));
        assert_eq!(state.refreshes.load(Ordering::Acquire), 2);
        let attempts = state.refresh_attempts.lock().unwrap().clone();
        assert_eq!(attempts[0], attempts[1]);
        assert_ne!(
            store.load().expect("load").as_deref(),
            Some(wrapped.as_str())
        );
    }

    #[tokio::test]
    async fn initial_login_persistence_failure_still_revokes_unpersisted_session() {
        let (auth, state, store) = manager().await;
        let login = auth.start_native_login(None).await.expect("start login");
        state.approved.store(true, Ordering::Release);
        store.fail_save.store(true, Ordering::Release);

        let error = login
            .complete(CancellationToken::new())
            .await
            .expect_err("unpersisted initial login must fail");
        assert!(error.to_string().contains("system credential store"));
        assert!(!auth.has_credential());
        assert!(store.load().expect("load").is_none());
        assert_eq!(state.revocations.load(Ordering::Acquire), 1);
    }

    #[tokio::test]
    async fn logout_refreshes_before_server_revocation_when_access_is_not_cached() {
        let (auth, state, store) = manager().await;
        let refresh_token = "initial-refresh-token-with-enough-entropy";
        *store.credential.lock().expect("credential lock") = Some(refresh_token.into());
        auth.shared.state.write().expect("state lock").refresh_token =
            Some(SecretString::from(refresh_token.to_owned()));

        auth.logout_async().await.expect("logout");

        assert_eq!(state.refreshes.load(Ordering::Acquire), 1);
        assert_eq!(state.revocations.load(Ordering::Acquire), 1);
        assert!(!auth.has_credential());
        assert!(store.load().expect("load").is_none());
    }

    #[tokio::test]
    async fn keyring_delete_failure_still_clears_in_memory_authorization() {
        let (auth, _state, store) = manager().await;
        let refresh_token = "initial-refresh-token-with-enough-entropy";
        *store.credential.lock().expect("credential lock") = Some(refresh_token.into());
        auth.shared.state.write().expect("state lock").refresh_token =
            Some(SecretString::from(refresh_token.to_owned()));
        store.fail_delete.store(true, Ordering::Release);

        let error = auth
            .logout_async()
            .await
            .expect_err("keyring deletion must be reported");

        assert!(error.to_string().contains("keyring delete failure"));
        assert!(!auth.has_credential());
        assert!(auth.active_account_id().is_none());
        assert!(auth.unavailable_detail().is_some());
        assert!(!format!("{auth:?}").contains("refresh-token-with-enough-entropy"));
    }

    #[tokio::test]
    async fn logout_clears_unavailable_broken_refresh_session_and_allows_fresh_login() {
        let (auth, state, store) = manager().await;
        let refresh = "broken-session-refresh-token-with-enough-entropy";
        *store.credential.lock().expect("credential lock") = Some(refresh.into());
        auth.shared
            .state
            .write()
            .expect("state lock")
            .refresh_token_pending = true;
        state.refresh_failure.store(2, Ordering::Release);

        assert!(matches!(
            auth.validate().await,
            ValidationStatus::Unavailable(_)
        ));
        assert!(auth.has_credential());
        let login_error = auth
            .start_native_login(None)
            .await
            .expect_err("cannot start login while broken credential remains");
        assert!(
            login_error
                .to_string()
                .contains("sign out of the current AstreaAI account")
        );

        auth.logout_async()
            .await
            .expect("explicit logout clears broken session");
        assert!(!auth.has_credential());
        assert!(auth.unavailable_detail().is_none());
        assert!(store.load().expect("load").is_none());
        assert!(matches!(auth.validate().await, ValidationStatus::Missing));

        let login = auth
            .start_native_login(None)
            .await
            .expect("fresh login starts cleanly after logout");
        login.cancel().await.expect("cancel login");
    }

    #[tokio::test]
    async fn logout_clears_peer_rotated_and_pending_credential_so_native_login_can_start() {
        let (auth, state, store) = manager().await;
        let local_refresh = "stale-local-refresh-token-with-enough-entropy";
        let peer_rotated = "peer-rotated-refresh-token-with-enough-entropy";
        *store.credential.lock().expect("credential lock") = Some(peer_rotated.into());
        auth.shared.state.write().expect("state lock").refresh_token =
            Some(SecretString::from(local_refresh.to_owned()));
        state.refresh_failure.store(2, Ordering::Release);

        auth.logout_async()
            .await
            .expect("explicit logout removes peer-rotated persisted token");
        assert!(!auth.has_credential());
        assert!(store.load().expect("load").is_none());
        let login = auth
            .start_native_login(None)
            .await
            .expect("native login succeeds after explicit logout");
        login.cancel().await.expect("cancel login");
    }

    #[tokio::test]
    async fn logout_clears_unreadable_credential_and_unavailable_detail_once_deletable() {
        let (auth, _state, store) = manager().await;
        *store.credential.lock().expect("credential lock") =
            Some("corrupt-unreadable-refresh-token-with-enough-entropy".into());
        auth.shared
            .state
            .write()
            .expect("state lock")
            .refresh_token_pending = true;
        store.fail_load.store(true, Ordering::Release);

        assert!(matches!(
            auth.validate().await,
            ValidationStatus::Unavailable(_)
        ));
        assert!(auth.unavailable_detail().is_some());

        // Even while load() fails (e.g. corrupt stored value), explicit logout
        // deletes the persisted credential and clears unavailable_detail.
        auth.logout_async()
            .await
            .expect("explicit logout deletes unreadable credential");
        assert!(!auth.has_credential());
        assert!(auth.unavailable_detail().is_none());
        assert_eq!(store.deletes.load(Ordering::Acquire), 1);

        store.fail_load.store(false, Ordering::Release);
        assert!(store.load().expect("load").is_none());
        assert!(matches!(auth.validate().await, ValidationStatus::Missing));
        let login = auth
            .start_native_login(None)
            .await
            .expect("fresh login works after clearing unreadable credential");
        login.cancel().await.expect("cancel login");
    }

    #[tokio::test]
    async fn locked_credential_coordination_waits_without_disabling_local_auth() {
        let (auth, _state, store) = manager().await;
        let held = acquire_refresh_file_lock(store.refresh_lock_path())
            .expect("hold audience coordination lock");
        let pending = auth.acquire_credential_lock();
        tokio::pin!(pending);
        assert!(
            tokio::time::timeout(
                CREDENTIAL_OPERATION_TIMEOUT + Duration::from_millis(100),
                &mut pending
            )
            .await
            .is_err()
        );
        assert!(auth.unavailable_detail().is_none());
        drop(held);
        let lock = tokio::time::timeout(Duration::from_secs(2), pending)
            .await
            .expect("released coordination completes")
            .expect("credential lock");
        drop(lock);
        assert!(auth.unavailable_detail().is_none());
    }

    #[tokio::test]
    async fn locked_keyring_read_fails_closed_without_deleting_an_uncompared_token() {
        let (auth, state, store) = manager().await;
        let refresh = "locked-keyring-refresh-token-with-enough-entropy";
        *store.credential.lock().expect("credential lock") = Some(refresh.into());
        auth.shared.state.write().expect("state lock").refresh_token =
            Some(SecretString::from(refresh.to_owned()));
        store.fail_load.store(true, Ordering::Release);

        let error = auth
            .access_token(Duration::ZERO, &CancellationToken::new())
            .await
            .expect_err("a denied keyring read must fail closed");
        assert!(error.to_string().contains("locked keyring read failure"));
        assert!(!auth.has_credential());
        assert!(auth.unavailable_detail().is_some());
        assert_eq!(state.refreshes.load(Ordering::Acquire), 0);
        assert_eq!(store.deletes.load(Ordering::Acquire), 0);

        store.fail_load.store(false, Ordering::Release);
        assert_eq!(store.load().expect("persisted token"), Some(refresh.into()));
    }

    #[tokio::test]
    async fn credential_read_waits_for_the_store_and_keeps_the_session() {
        let (auth, _state, store) = manager().await;
        let refresh = "slow-read-refresh-token-with-enough-entropy";
        *store.credential.lock().expect("credential lock") = Some(refresh.into());
        auth.shared.state.write().expect("state lock").refresh_token =
            Some(SecretString::from(refresh.to_owned()));
        store
            .load_delay_ms
            .store(stalled_credential_delay_ms(), Ordering::Release);
        let cancellation = CancellationToken::new();
        let pending = auth.access_token(Duration::ZERO, &cancellation);
        tokio::pin!(pending);
        assert!(
            tokio::time::timeout(
                CREDENTIAL_OPERATION_TIMEOUT + Duration::from_millis(100),
                &mut pending
            )
            .await
            .is_err()
        );
        assert!(auth.has_credential());
        assert!(auth.unavailable_detail().is_none());
        store.load_delay_ms.store(0, Ordering::Release);
        tokio::time::timeout(Duration::from_secs(12), pending)
            .await
            .expect("slow read eventually completes")
            .expect("valid access token");
        assert!(auth.has_credential());
        assert!(auth.unavailable_detail().is_none());
        assert_eq!(store.deletes.load(Ordering::Acquire), 0);
    }

    #[tokio::test]
    async fn credential_save_waits_for_the_store_and_keeps_the_session() {
        let (auth, state, store) = manager().await;
        let refresh = "save-timeout-refresh-token-with-enough-entropy";
        let wrapped = encode_refresh_credential(refresh).unwrap();
        *store.credential.lock().unwrap() = Some(wrapped.clone());
        auth.shared.state.write().unwrap().refresh_token =
            Some(SecretString::from(wrapped.clone()));
        store
            .save_delay_ms
            .store(stalled_credential_delay_ms(), Ordering::Release);

        let cancellation = CancellationToken::new();
        let pending = auth.access_token(Duration::ZERO, &cancellation);
        tokio::pin!(pending);
        assert!(
            tokio::time::timeout(
                CREDENTIAL_OPERATION_TIMEOUT + Duration::from_millis(100),
                &mut pending
            )
            .await
            .is_err()
        );
        assert!(auth.has_credential());
        assert!(auth.unavailable_detail().is_none());
        assert_eq!(state.revocations.load(Ordering::Acquire), 0);

        store.save_delay_ms.store(0, Ordering::Release);
        tokio::time::timeout(Duration::from_secs(12), pending)
            .await
            .expect("slow save eventually completes")
            .expect("valid access token");
        assert!(auth.has_credential());
        assert!(auth.unavailable_detail().is_none());
        assert_eq!(state.revocations.load(Ordering::Acquire), 0);
        assert_eq!(store.deletes.load(Ordering::Acquire), 0);
        assert_ne!(
            store.load().expect("persisted rotated token").as_deref(),
            Some(wrapped.as_str())
        );
    }

    #[tokio::test]
    async fn validate_refreshes_once_when_cached_access_token_is_rejected() {
        let (auth, state, store) = manager().await;
        let refresh = "cached-401-refresh-token-with-enough-entropy";
        let wrapped = encode_refresh_credential(refresh).unwrap();
        let stale_access = "stale-cached-access-token-with-enough-entropy";
        *store.credential.lock().unwrap() = Some(wrapped.clone());
        {
            let mut local = auth.shared.state.write().unwrap();
            local.refresh_token = Some(SecretString::from(wrapped));
            local.access_token = Some(CachedAccessToken {
                token: SecretString::from(stale_access.to_owned()),
                expires_at: Utc::now() + chrono::Duration::minutes(5),
            });
        }
        *state.session_reject_token.lock().unwrap() = Some(stale_access.to_owned());

        let result = auth.validate().await;
        assert!(matches!(result, ValidationStatus::Valid(_)));
        assert_eq!(state.sessions.load(Ordering::Acquire), 2);
        assert_eq!(state.refreshes.load(Ordering::Acquire), 1);
        assert!(auth.has_credential());
        assert_eq!(store.deletes.load(Ordering::Acquire), 0);
    }

    #[tokio::test]
    async fn validate_marks_expired_when_refresh_after_cached_401_also_returns_401() {
        let (auth, state, store) = manager().await;
        let refresh = "cached-401-revoked-refresh-token-with-enough-entropy";
        let wrapped = encode_refresh_credential(refresh).unwrap();
        let stale_access = "stale-cached-access-token-with-enough-entropy";
        *store.credential.lock().unwrap() = Some(wrapped.clone());
        {
            let mut local = auth.shared.state.write().unwrap();
            local.refresh_token = Some(SecretString::from(wrapped));
            local.access_token = Some(CachedAccessToken {
                token: SecretString::from(stale_access.to_owned()),
                expires_at: Utc::now() + chrono::Duration::minutes(5),
            });
        }
        *state.session_reject_token.lock().unwrap() = Some(stale_access.to_owned());
        state.refresh_failure.store(4, Ordering::Release);

        let result = auth.validate().await;
        assert!(matches!(result, ValidationStatus::Expired));
        assert_eq!(state.sessions.load(Ordering::Acquire), 1);
        assert_eq!(state.refreshes.load(Ordering::Acquire), 1);
        assert!(!auth.has_credential());
        assert!(store.load().unwrap().is_none());
    }

    #[tokio::test]
    async fn drain_pending_operations_waits_for_in_flight_refresh_persistence() {
        let (auth, state, store) = manager().await;
        let refresh = "drain-refresh-token-with-enough-entropy-1234";
        let wrapped = encode_refresh_credential(refresh).unwrap();
        *store.credential.lock().unwrap() = Some(wrapped.clone());
        auth.shared.state.write().unwrap().refresh_token =
            Some(SecretString::from(wrapped.clone()));
        state.hold_refresh.store(true, Ordering::Release);

        let refresh_auth = auth.clone();
        let refresh_task = tokio::spawn(async move {
            refresh_auth
                .access_token(Duration::ZERO, &CancellationToken::new())
                .await
        });
        state.refresh_started.notified().await;

        let drain = auth.drain_pending_operations();
        tokio::pin!(drain);
        assert!(
            tokio::time::timeout(Duration::from_millis(50), &mut drain)
                .await
                .is_err(),
            "shutdown drain must wait while a rotation is in flight"
        );

        state.hold_refresh.store(false, Ordering::Release);
        state.refresh_release.notify_one();
        tokio::time::timeout(Duration::from_secs(2), drain)
            .await
            .expect("drain completes once rotation finishes");
        refresh_task
            .await
            .expect("refresh task")
            .expect("refresh succeeds");
        assert_ne!(
            store.load().expect("load").as_deref(),
            Some(wrapped.as_str())
        );
    }

    #[test]
    fn auth_http_timeout_is_capped_independently_of_inference_timeout() {
        assert_eq!(
            effective_auth_timeout(Duration::from_secs(120)),
            AUTH_REQUEST_TIMEOUT
        );
        assert_eq!(
            effective_auth_timeout(Duration::from_secs(600)),
            AUTH_REQUEST_TIMEOUT
        );
        assert_eq!(
            effective_auth_timeout(Duration::from_secs(5)),
            Duration::from_secs(5)
        );
    }

    #[tokio::test]
    async fn credential_delete_timeout_clears_memory_and_finishes_under_the_audience_lock() {
        let (auth, state, store) = manager().await;
        let refresh = "delete-timeout-refresh-token-with-enough-entropy";
        *store.credential.lock().expect("credential lock") = Some(refresh.into());
        {
            let mut local = auth.shared.state.write().expect("state lock");
            local.refresh_token = Some(SecretString::from(refresh.to_owned()));
            local.access_token = Some(CachedAccessToken {
                token: SecretString::from("cached-access-token-with-enough-entropy".to_owned()),
                expires_at: Utc::now() + chrono::Duration::minutes(5),
            });
        }
        store
            .delete_delay_ms
            .store(stalled_credential_delay_ms(), Ordering::Release);

        let error = auth
            .logout_async()
            .await
            .expect_err("stalled credential deletion must be reported");
        assert!(error.to_string().contains(CREDENTIAL_TIMEOUT_MARKER));
        assert!(!auth.has_credential());
        assert!(auth.unavailable_detail().is_some());
        assert_eq!(state.revocations.load(Ordering::Acquire), 1);

        let peer = auth.acquire_credential_lock();
        tokio::pin!(peer);
        assert!(
            tokio::time::timeout(Duration::from_secs(1), &mut peer)
                .await
                .is_err(),
            "late delete must retain the audience lock"
        );
        store.delete_delay_ms.store(0, Ordering::Release);
        let peer_lock = tokio::time::timeout(Duration::from_secs(12), peer)
            .await
            .expect("late delete releases the lock")
            .expect("peer credential lock");
        drop(peer_lock);
        assert!(store.load().expect("late delete").is_none());
        let replacement = "replacement-after-delete-with-enough-entropy";
        // A fresh owner can safely save only after the supervised late delete
        // has released the audience lock.
        *store.credential.lock().expect("credential lock") = Some(replacement.into());
        tokio::time::sleep(CREDENTIAL_OPERATION_TIMEOUT).await;
        assert_eq!(store.load().expect("replacement"), Some(replacement.into()));
    }

    #[tokio::test]
    async fn refresh_cannot_silently_switch_the_account_bound_to_local_storage() {
        let (auth, state, store) = manager().await;
        let old_refresh = "initial-refresh-token-with-enough-entropy";
        *store.credential.lock().expect("credential lock") = Some(old_refresh.into());
        {
            let mut auth_state = auth.shared.state.write().expect("state lock");
            auth_state.refresh_token = Some(SecretString::from(old_refresh.to_owned()));
            auth_state.account =
                Some(serde_json::from_value(account_json()).expect("existing account profile"));
        }
        let mut rotated = bundle_json(
            "new-access-token-with-enough-entropy-12345",
            "new-refresh-token-with-enough-entropy-1234",
        );
        rotated["account"]["id"] = json!("different-account");
        let bundle = serde_json::from_value::<RefreshResponse>(rotated)
            .expect("refresh response")
            .bundle()
            .expect("session bundle");

        let error = auth
            .commit_bundle(bundle, false)
            .await
            .expect_err("refresh must remain bound to one account");

        assert!(error.to_string().contains("changed accounts"));
        assert!(!auth.has_credential());
        assert!(store.load().expect("load").is_none());
        assert_eq!(state.revocations.load(Ordering::Acquire), 1);
    }

    #[tokio::test]
    async fn session_validation_cannot_relabel_an_existing_account() {
        let (auth, state, store) = manager().await;
        let refresh_token = "initial-refresh-token-with-enough-entropy";
        *store.credential.lock().expect("credential lock") = Some(refresh_token.into());
        {
            let mut auth_state = auth.shared.state.write().expect("state lock");
            auth_state.refresh_token = Some(SecretString::from(refresh_token.to_owned()));
            auth_state.access_token = Some(CachedAccessToken {
                token: SecretString::from("existing-access-token-with-enough-entropy".to_owned()),
                expires_at: Utc::now() + chrono::Duration::minutes(15),
            });
            auth_state.account =
                Some(serde_json::from_value(account_json()).expect("existing account profile"));
        }
        *state
            .session_account_id
            .lock()
            .expect("session account lock") = Some("different-account".into());

        let result = auth.validate().await;

        assert!(matches!(result, ValidationStatus::Expired));
        assert!(!auth.has_credential());
        assert!(auth.active_account_id().is_none());
        assert!(store.load().expect("load").is_none());
    }

    #[tokio::test]
    async fn cancellation_is_headless_and_uses_the_one_time_device_secret() {
        let (auth, state, _) = manager().await;
        let login = auth.start_native_login(None).await.expect("start login");
        login.cancel().await.expect("cancel login");
        assert!(state.cancelled.load(Ordering::Acquire));
    }

    #[tokio::test]
    async fn cancelling_completion_cancels_the_server_authorization_without_launching_ui() {
        let (auth, state, _) = manager().await;
        let login = auth.start_native_login(None).await.expect("start login");
        let cancellation = CancellationToken::new();
        cancellation.cancel();
        assert!(matches!(
            login.complete(cancellation).await,
            Err(AxiomError::Cancelled)
        ));
        assert!(state.cancelled.load(Ordering::Acquire));
    }

    async fn send_loopback_request(request: &str) -> bool {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("listener");
        let address = listener.local_addr().expect("address");
        let expected_host = address.to_string();
        let request = request.replace("EXPECTED_HOST", &expected_host);
        let client = tokio::spawn(async move {
            let mut stream = TcpStream::connect(address).await.expect("connect");
            stream.write_all(request.as_bytes()).await.expect("write");
            stream.shutdown().await.expect("shutdown");
            let mut response = String::new();
            stream.read_to_string(&mut response).await.expect("read");
            response
        });
        let (mut socket, _) = listener.accept().await.expect("accept");
        let accepted = handle_loopback_request(
            &mut socket,
            "https://auth.ai.astrea.systems",
            &expected_host,
            "authorization-123",
            "expected-state-with-enough-entropy",
        )
        .await
        .expect("callback");
        drop(socket);
        let response = client.await.expect("client");
        assert!(response.contains("Content-Type: text/html; charset=utf-8"));
        assert!(response.contains("Content-Security-Policy: default-src 'none'"));
        assert!(!response.contains("authorization-123"));
        assert!(!response.contains("expected-state-with-enough-entropy"));
        if accepted {
            assert!(response.contains("Back to your space."));
            assert!(response.contains("AstreaAI received your approval."));
        } else {
            assert!(response.contains("This AstreaAI callback was rejected."));
            assert!(response.contains("Return to AstreaAI and start a new sign-in."));
        }
        accepted
    }

    #[tokio::test]
    async fn loopback_requires_exact_method_host_origin_id_and_state() {
        let valid = concat!(
            "GET /callback?authorization_id=authorization-123&state=expected-state-with-enough-entropy HTTP/1.1\r\n",
            "Host: EXPECTED_HOST\r\n",
            "Origin: https://auth.ai.astrea.systems\r\n\r\n",
        );
        assert!(send_loopback_request(valid).await);
        assert!(
            send_loopback_request(
                &valid.replace("Origin: https://auth.ai.astrea.systems\r\n", "",)
            )
            .await,
            "top-level system-browser navigation may omit Origin"
        );
        for invalid in [
            valid.replacen("GET", "POST", 1),
            valid.replace("EXPECTED_HOST", "127.0.0.1:1"),
            valid.replace("auth.ai.astrea.systems", "evil.example"),
            valid.replace("expected-state-with-enough-entropy", "wrong-state"),
            valid.replace(
                "state=expected-state-with-enough-entropy",
                "state=expected-state-with-enough-entropy&state=expected-state-with-enough-entropy",
            ),
            valid.replace(
                "Origin: https://auth.ai.astrea.systems\r\n",
                "Origin: https://evil.example\r\nOrigin: https://auth.ai.astrea.systems\r\n",
            ),
        ] {
            assert!(!send_loopback_request(&invalid).await);
        }
    }

    #[tokio::test]
    async fn native_login_ignores_loopback_probes_and_transient_poll_errors() {
        let (auth, state, _store) = manager().await;
        let mut login = auth.start_native_login(None).await.expect("start login");
        login.interval = Duration::from_millis(25);
        let addr = login.listener.local_addr().expect("listener addr");
        let host = login.callback_host.clone();
        let auth_id = login.authorization_id.clone();
        let secret_state = login.state.expose_secret().to_owned();
        state
            .exchange_transient_failures
            .store(2, Ordering::Release);

        let task = tokio::spawn(async move { login.complete(CancellationToken::new()).await });

        // 1. Speculative preconnect that immediately closes (0 bytes).
        let empty = TcpStream::connect(addr).await.expect("empty connect");
        drop(empty);

        // 2. Stalled connection that never sends bytes (hits read timeout in background task).
        let _stalled = TcpStream::connect(addr).await.expect("stalled connect");

        // 3. Browser /favicon.ico probe.
        let mut favicon = TcpStream::connect(addr).await.expect("favicon connect");
        favicon
            .write_all(format!("GET /favicon.ico HTTP/1.1\r\nHost: {host}\r\n\r\n").as_bytes())
            .await
            .expect("write favicon");
        let mut buf = String::new();
        let _ = favicon.read_to_string(&mut buf).await;

        // Wait deterministically for both 503 poll attempts to happen and confirm task stays alive.
        let poll_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while state.exchange_transient_failures.load(Ordering::Acquire) > 0 {
            assert!(
                tokio::time::Instant::now() < poll_deadline,
                "timed out waiting for transient 503 poll attempts"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            !task.is_finished(),
            "login must survive probes and 503 poll responses"
        );

        // Deliver the valid loopback callback before approving so the 25ms poll
        // loop cannot complete login and drop the loopback listener before 200 OK flushes.
        let mut valid = TcpStream::connect(addr).await.expect("valid connect");
        valid
            .write_all(
                format!(
                    "GET /callback?authorization_id={auth_id}&state={secret_state} HTTP/1.1\r\nHost: {host}\r\n\r\n"
                )
                .as_bytes(),
            )
            .await
            .expect("write callback");
        let mut reply = String::new();
        let _ = valid.read_to_string(&mut reply).await;
        assert!(reply.contains("200 OK"));

        // Now approve and verify login completes cleanly.
        state.approved.store(true, Ordering::Release);

        let account = tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .expect("login finishes promptly")
            .expect("task ok")
            .expect("login succeeds");
        assert_eq!(account.account.id, "acct_test-123");
        let attempts = state.exchange_attempts.lock().unwrap();
        assert!(attempts.len() >= 3);
        assert_eq!(attempts[0].as_deref().unwrap().len(), 43);
        assert!(attempts.iter().all(|id| id == &attempts[0]));
    }

    #[tokio::test]
    async fn interrupted_success_retries_the_original_exchange() {
        let (auth, state, _store) = manager().await;
        let mut login = auth.start_native_login(None).await.unwrap();
        login.interval = Duration::from_millis(20);
        state.truncate_exchange.store(true, Ordering::Release);
        state.approved.store(true, Ordering::Release);
        let account = tokio::time::timeout(
            Duration::from_secs(2),
            login.complete(CancellationToken::new()),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(account.account.id, "acct_test-123");
        let attempts = state.exchange_attempts.lock().unwrap();
        assert_eq!(attempts.len(), 2);
        assert!(attempts[0].is_some());
        assert_eq!(attempts[0], attempts[1]);
    }

    #[tokio::test]
    async fn legacy_login_omits_new_fields_and_delivery_secret_stays_private() {
        let (auth, state, _store) = manager().await;
        let mut login = auth.start_native_login(None).await.unwrap();
        let debug = format!("{login:?}");
        let secret = login.exchange_id.take().unwrap();
        assert!(!debug.contains(secret.expose_secret()));
        state.approved.store(true, Ordering::Release);
        login.complete(CancellationToken::new()).await.unwrap();
        assert_eq!(*state.exchange_attempts.lock().unwrap(), [None]);
    }

    #[tokio::test]
    async fn native_login_stops_on_terminal_exchange_error() {
        let (auth, state, _store) = manager().await;
        let mut login = auth.start_native_login(None).await.expect("start login");
        login.interval = Duration::from_millis(20);
        state.exchange_terminal_error.store(true, Ordering::Release);

        let err = tokio::time::timeout(
            Duration::from_secs(2),
            login.complete(CancellationToken::new()),
        )
        .await
        .expect("terminal error returns promptly")
        .unwrap_err();
        assert!(err.to_string().contains("410"));
    }

    #[test]
    fn service_urls_and_automation_keys_are_bounded() {
        assert!(validate_api_key_shape("axm_1234567890123456").is_ok());
        assert!(validate_api_key_shape("not-a-key").is_err());
        assert!(parse_service_url("https://api.ai.astrea.systems", "API").is_ok());
        assert!(parse_service_url("https://api.axiom.stream", "API").is_ok());
        assert!(parse_service_url("http://127.0.0.1:8000", "API").is_ok());
        assert!(parse_service_url("http://example.com", "API").is_err());
        for unsafe_url in [
            "https://api.ai.astrea.systems/v1",
            "https://api.ai.astrea.systems/?query=value",
            "https://api.ai.astrea.systems/#fragment",
            "https://user@api.ai.astrea.systems",
            "https://user:password@api.ai.astrea.systems",
        ] {
            assert!(parse_service_url(unsafe_url, "API").is_err());
        }
        assert_eq!(
            serde_json::to_value(LoginMethod::EthereumWallet).expect("serialize login method"),
            json!("ethereum")
        );
        assert_eq!(
            serde_json::from_value::<LoginMethod>(json!("ethereum"))
                .expect("deserialize login method"),
            LoginMethod::EthereumWallet
        );
        assert!(
            serde_json::from_value::<LoginMethod>(json!("ethereum_wallet")).is_err(),
            "the removed backend wire alias must not remain accepted"
        );
    }

    #[test]
    fn authorization_and_account_metadata_cannot_inject_paths_or_unsafe_urls() {
        let expiry = (Utc::now() + chrono::Duration::minutes(5)).to_rfc3339();
        let valid = CreatedAuthorization {
            exchange_recovery: false,
            id: "authorization-123".into(),
            device_code: "device-code-with-enough-entropy-123456789".into(),
            user_code: "AXIOM-12".into(),
            state: "state-with-enough-entropy-123456789012345".into(),
            authorization_url: concat!(
                "https://auth.ai.astrea.systems/native/authorize?authorization_id=authorization-123&",
                "state=state-with-enough-entropy-123456789012345"
            )
            .into(),
            callback_uri: "http://127.0.0.1:32123/callback".into(),
            expires_at: expiry,
            interval_seconds: 1,
        };
        let auth_origin = Url::parse("https://auth.ai.astrea.systems").expect("URL");
        assert!(
            validate_created_authorization(
                &valid,
                &auth_origin,
                "http://127.0.0.1:32123/callback",
            )
            .is_ok()
        );

        let mut invalid_id = valid.clone();
        invalid_id.id = "../session".into();
        invalid_id.authorization_url = concat!(
            "https://auth.ai.astrea.systems/native/authorize?authorization_id=../session&",
            "state=state-with-enough-entropy-123456789012345"
        )
        .into();
        assert!(
            validate_created_authorization(
                &invalid_id,
                &auth_origin,
                "http://127.0.0.1:32123/callback",
            )
            .is_err()
        );

        for unsafe_url in [
            concat!(
                "https://auth.ai.astrea.systems/native/other?authorization_id=authorization-123&",
                "state=state-with-enough-entropy-123456789012345"
            ),
            concat!(
                "https://auth.ai.astrea.systems:444/native/authorize?authorization_id=authorization-123&",
                "state=state-with-enough-entropy-123456789012345"
            ),
            concat!(
                "https://user@auth.ai.astrea.systems/native/authorize?authorization_id=authorization-123&",
                "state=state-with-enough-entropy-123456789012345"
            ),
            concat!(
                "https://auth.ai.astrea.systems/native/authorize?authorization_id=authorization-123&",
                "state=state-with-enough-entropy-123456789012345#fragment"
            ),
            concat!(
                "https://auth.ai.astrea.systems/native/authorize?authorization_id=authorization-123&",
                "state=state-with-enough-entropy-123456789012345&next=https://evil.example"
            ),
            concat!(
                "https://auth.ai.astrea.systems/native/authorize?authorization_id=authorization-123&",
                "authorization_id=authorization-123&state=state-with-enough-entropy-123456789012345"
            ),
        ] {
            let mut created = valid.clone();
            created.authorization_url = unsafe_url.into();
            assert!(
                validate_created_authorization(
                    &created,
                    &auth_origin,
                    "http://127.0.0.1:32123/callback",
                )
                .is_err(),
                "unsafe authorization URL was accepted: {unsafe_url}"
            );
        }
        for (expires_at, clock_ahead) in [
            ((Utc::now() - chrono::Duration::hours(8)).to_rfc3339(), true),
            ("soon".into(), false),
        ] {
            let mut created = valid.clone();
            created.expires_at = expires_at;
            let error = validate_created_authorization(
                &created,
                &auth_origin,
                "http://127.0.0.1:32123/callback",
            )
            .unwrap_err();
            assert_eq!(matches!(error, AxiomError::ClockAhead), clock_ahead);
        }
        let mut account: AccountProfile = serde_json::from_value(account_json()).expect("account");
        account.avatar_url = Some("file:///tmp/tracking-pixel".into());
        assert!(validate_account(&account).is_err());
    }

    #[tokio::test]
    async fn start_native_login_attaches_client_kind_header() {
        let (auth, state, _) = manager().await;
        let auth = auth.with_client_kind(axiom_secure_client::NativeClientKind::Desktop);
        let login = auth.start_native_login(None).await.unwrap();
        drop(login);
        assert_eq!(
            state
                .client_kind_header
                .lock()
                .expect("client_kind_header lock")
                .as_deref(),
            Some("desktop")
        );
    }

    #[test]
    fn explicit_overrides_are_separate_from_both_system_credential_slots() {
        let base = directories::BaseDirs::new().unwrap();
        #[cfg(target_os = "linux")]
        let (config, data) = (
            base.home_dir().join(".config"),
            base.home_dir().join(".local/share"),
        );
        #[cfg(not(target_os = "linux"))]
        let (config, data) = (
            base.config_dir().to_owned(),
            base.data_local_dir().to_owned(),
        );
        let paths = crate::paths::AxiomPaths::from_roots(config.join("axiom"), data.join("axiom"));
        let canonical = Url::parse("https://api.ai.astrea.systems").unwrap();
        let legacy = Url::parse("https://api.axiom.stream").unwrap();
        let system = DeploymentScope::select(&canonical, &paths, None, false);
        assert_eq!(system, DeploymentScope::System);
        let explicit = DeploymentScope::select(&canonical, &paths, Some(canonical.as_str()), false);
        assert!(matches!(explicit, DeploymentScope::Isolated(_)));
        assert_ne!(
            explicit.credential(&canonical, &paths.identity_path()),
            system.credential(&canonical, &paths.identity_path())
        );
        assert_ne!(
            explicit.journal("direct-config.json".into()),
            system.journal("direct-config.json".into())
        );
        assert!(
            explicit
                .legacy(&canonical, &paths.identity_path())
                .is_none()
        );
        let isolated = DeploymentScope::select(&legacy, &paths, Some(legacy.as_str()), false);
        assert!(matches!(isolated, DeploymentScope::Isolated(_)));
        assert_ne!(isolated, explicit);
        let id = paths.identity_path();
        assert!(isolated.legacy(&legacy, &id).is_none());
        let alternate = isolated.credential(&legacy, &id);
        assert_ne!(alternate, system.credential(&canonical, &id));
        assert_ne!(alternate, system.legacy(&canonical, &id).unwrap());
        assert_ne!(
            isolated.journal("direct-config.json".into()),
            system.journal("direct-config.json".into())
        );
    }

    #[test]
    fn isolated_deployments_never_share_credentials_or_direct_journals() {
        let api = Url::parse("https://api.ai.astrea.systems").unwrap();
        let a = crate::paths::AxiomPaths::from_roots("/tmp/a".into(), "/tmp/shared".into());
        let b = crate::paths::AxiomPaths::from_roots("/tmp/b".into(), "/tmp/shared".into());
        let first = DeploymentScope::select(&api, &a, None, false);
        let second = DeploymentScope::select(&api, &b, None, false);
        assert_ne!(
            first.credential(&api, &a.identity_path()),
            second.credential(&api, &b.identity_path())
        );
        assert_ne!(
            first.journal(a.direct_config_cache_path()),
            second.journal(b.direct_config_cache_path())
        );
        assert!(first.legacy(&api, &a.identity_path()).is_none());
        assert_ne!(
            first.credential(&api, &a.identity_path()).0,
            credential_scope(&api, &a.identity_path()).0
        );
    }

    #[test]
    fn migration_validates_before_copy_and_keeps_committed_rotation_after_delete_failure() {
        for bad in ["axc1_".to_owned()+&"x".repeat(42), format!("axc1_{}",URL_SAFE_NO_PAD.encode(br#"{"refresh_token":"short","rotation_id":"bad"}"#)),
            format!("axc1_{}", URL_SAFE_NO_PAD.encode(br#"{"refresh_token":"refresh-token-long-enough-for-validation","rotation_id":"bad"}"#))] {
            assert!(load_with_legacy_migration(||Ok(None),||Ok(Some(bad)), |_|panic!("unexpected write"),||panic!("unexpected deletion")).is_err());
        }
        let rotated =
            encode_refresh_credential("refresh-token-long-enough-for-validation").unwrap();
        let mut primary = None;
        let loaded = load_with_legacy_migration(
            || Ok(None),
            || Ok(Some(rotated.clone())),
            |v| {
                primary = Some(v.to_owned());
                Ok(())
            },
            || Err("locked".into()),
        )
        .unwrap();
        assert_eq!(loaded, primary);
        let recovered = load_with_legacy_migration(
            || Ok(primary),
            || panic!("stale legacy read"),
            |_| panic!("already saved"),
            || Ok(()),
        )
        .unwrap();
        assert_eq!(recovered.as_deref(), Some(rotated.as_str()));
    }

    #[test]
    fn legacy_credential_scope_and_deterministic_lock_ordering() {
        let client_id = Path::new("/tmp/axiom/shared/identity/client-id");
        let astrea_prod = Url::parse("https://api.ai.astrea.systems").unwrap();
        let axiom_prod = Url::parse("https://api.axiom.stream").unwrap();
        let astrea_staging = Url::parse("https://api-staging.ai.astrea.systems").unwrap();
        let axiom_staging = Url::parse("https://api-staging.axiom.stream").unwrap();

        let (new_acct, new_lock) = credential_scope(&astrea_prod, client_id);
        let (old_acct, old_lock) = credential_scope(&axiom_prod, client_id);
        assert_ne!(new_acct, old_acct);
        assert_ne!(new_lock, old_lock);
        assert_eq!(
            legacy_credential_scope(&astrea_prod, client_id),
            Some((old_acct.clone(), old_lock.clone()))
        );
        assert_eq!(legacy_credential_scope(&axiom_prod, client_id), None);
        assert_eq!(
            legacy_credential_scope(&astrea_staging, client_id),
            Some(credential_scope(&axiom_staging, client_id))
        );

        let ordered_ab = ordered_lock_paths(&new_lock, Some(&old_lock));
        let ordered_ba = ordered_lock_paths(&old_lock, Some(&new_lock));
        assert_eq!(ordered_ab, ordered_ba);
        assert_eq!(ordered_ab.len(), 2);
        assert!(ordered_ab[0] < ordered_ab[1]);
        assert_eq!(ordered_lock_paths(&old_lock, Some(&old_lock)).len(), 1);
    }

    #[test]
    fn ordered_dual_locks_prevent_concurrent_inversion_deadlock() {
        let temp = tempfile::tempdir().unwrap();
        let client_id = temp.path().join("shared/identity/client-id");
        let (_, new_lock) = credential_scope(
            &Url::parse("https://api.ai.astrea.systems").unwrap(),
            &client_id,
        );
        let (_, old_lock) =
            credential_scope(&Url::parse("https://api.axiom.stream").unwrap(), &client_id);

        let a_first = vec![new_lock.clone(), old_lock.clone()];
        let b_first = vec![old_lock, new_lock];
        let t1 = std::thread::spawn(move || {
            for _ in 0..30 {
                let guard = acquire_refresh_file_locks(&a_first).unwrap();
                drop(guard);
            }
        });
        let t2 = std::thread::spawn(move || {
            for _ in 0..30 {
                let guard = acquire_refresh_file_locks(&b_first).unwrap();
                drop(guard);
            }
        });
        t1.join().unwrap();
        t2.join().unwrap();
    }

    #[cfg(all(debug_assertions, unix))]
    #[test]
    fn local_development_store_migrates_legacy_token_and_cleans_up_on_logout() {
        let temp = tempfile::tempdir().unwrap();
        let new_path = temp.path().join("new.token");
        let legacy_path = temp.path().join("legacy.token");
        let new_lock = temp.path().join("new.lock");
        let legacy_lock = temp.path().join("legacy.lock");

        let legacy_token = "legacy-refresh-token-with-enough-entropy";
        LocalDevelopmentStore::save_file_at(&legacy_path, legacy_token).unwrap();

        let store = LocalDevelopmentStore {
            path: new_path.clone(),
            legacy_path: Some(legacy_path.clone()),
            client_id_path: temp.path().join("client-id"),
            refresh_lock_path: new_lock.clone(),
            legacy_refresh_lock_path: Some(legacy_lock.clone()),
        };
        assert_eq!(
            store.lock_paths(),
            ordered_lock_paths(&new_lock, Some(&legacy_lock))
        );

        // Load migrates legacy token to new slot and deletes legacy slot.
        assert_eq!(store.load().unwrap().as_deref(), Some(legacy_token));
        assert_eq!(
            LocalDevelopmentStore::load_file_at(&new_path)
                .unwrap()
                .as_deref(),
            Some(legacy_token)
        );
        assert!(!legacy_path.exists());

        // Saving a rotated token or recreating a legacy token cleans legacy slot on save/delete.
        let rotated = "rotated-refresh-token-with-enough-entropy";
        LocalDevelopmentStore::save_file_at(&legacy_path, "stale-legacy-token-with-enough-entropy")
            .unwrap();
        store.save(rotated).unwrap();
        assert!(!legacy_path.exists());

        LocalDevelopmentStore::save_file_at(&legacy_path, "stale-legacy-token-with-enough-entropy")
            .unwrap();
        store.delete().unwrap();
        assert!(!new_path.exists());
        assert!(!legacy_path.exists());
    }

    #[tokio::test]
    async fn manager_migrates_legacy_slot_locks_both_and_clears_legacy_on_logout() {
        let (base_auth, state, _) = manager().await;
        let temp = tempfile::tempdir().unwrap();
        let client_id_path = temp.path().join("shared/identity/client-id");
        let (new_acct, new_lock) = credential_scope(
            &Url::parse("https://api.ai.astrea.systems").unwrap(),
            &client_id_path,
        );
        let (old_acct, old_lock) = credential_scope(
            &Url::parse("https://api.axiom.stream").unwrap(),
            &client_id_path,
        );
        assert_ne!(new_acct, old_acct);

        let legacy_refresh = "legacy-origin-refresh-token-with-enough-entropy";
        let store = Arc::new(MemoryStore {
            credential: Mutex::new(None),
            legacy_credential: Some(Mutex::new(Some(legacy_refresh.into()))),
            client_id_path: client_id_path.clone(),
            refresh_lock_path: new_lock.clone(),
            legacy_refresh_lock_path: Some(old_lock.clone()),
            loads: AtomicUsize::new(0),
            saves: AtomicUsize::new(0),
            deletes: AtomicUsize::new(0),
            fail_load: AtomicBool::new(false),
            fail_save: AtomicBool::new(false),
            fail_delete: AtomicBool::new(false),
            load_delay_ms: AtomicU64::new(0),
            save_delay_ms: AtomicU64::new(0),
            delete_delay_ms: AtomicU64::new(0),
        });
        let auth_origin = Url::parse(&state.auth_origin.lock().unwrap()).unwrap();
        let make_pending_auth = || {
            AuthManager::from_parts(
                store.clone(),
                base_auth.client.clone(),
                auth_origin.clone(),
                auth_origin.clone(),
                AuthState {
                    automation_key: None,
                    refresh_token: None,
                    refresh_token_pending: true,
                    access_token: None,
                    account: None,
                    session: None,
                    source: CredentialSource::SystemKeyring,
                    generation: 0,
                    revision: 0,
                    unavailable_detail: None,
                    external_change_pending: false,
                },
            )
        };
        let auth = make_pending_auth();

        // Holding legacy lock blocks acquire_credential_lock until released.
        let held_legacy = acquire_refresh_file_lock(&old_lock).unwrap();
        let pending_lock = auth.acquire_credential_lock();
        tokio::pin!(pending_lock);
        assert!(
            tokio::time::timeout(Duration::from_millis(120), &mut pending_lock)
                .await
                .is_err()
        );
        drop(held_legacy);
        let guard = pending_lock.await.unwrap();
        drop(guard);

        // If migration save fails, legacy credential MUST remain intact.
        store.fail_save.store(true, Ordering::Release);
        assert!(
            auth.access_token(Duration::ZERO, &CancellationToken::new())
                .await
                .is_err()
        );
        assert_eq!(
            store
                .legacy_credential
                .as_ref()
                .unwrap()
                .lock()
                .unwrap()
                .as_deref(),
            Some(legacy_refresh)
        );
        assert!(store.credential.lock().unwrap().is_none());

        // On next restart/retry once writable, migration succeeds, deletes legacy, and refreshes!
        store.fail_save.store(false, Ordering::Release);
        let auth = make_pending_auth();
        assert!(matches!(auth.validate().await, ValidationStatus::Valid(_)));
        let lease = auth
            .access_token(Duration::ZERO, &CancellationToken::new())
            .await
            .unwrap();
        assert!(!lease.expose_for_authorization().is_empty());
        assert!(store.credential.lock().unwrap().is_some());
        assert!(
            store
                .legacy_credential
                .as_ref()
                .unwrap()
                .lock()
                .unwrap()
                .is_none()
        );

        // If a stale legacy entry lingered before logout, logout clears BOTH slots cleanly.
        *store.legacy_credential.as_ref().unwrap().lock().unwrap() =
            Some("stale-legacy-refresh-token-with-enough-entropy".into());
        auth.logout_async().await.unwrap();
        assert!(store.credential.lock().unwrap().is_none());
        assert!(
            store
                .legacy_credential
                .as_ref()
                .unwrap()
                .lock()
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn default_auth_origin_pairs_with_astrea_and_legacy_api_origins() {
        for (api, expected_auth) in [
            (
                "https://api.ai.astrea.systems",
                "https://auth.ai.astrea.systems",
            ),
            (
                "https://api-staging.ai.astrea.systems",
                "https://auth-staging.ai.astrea.systems",
            ),
            ("https://api.axiom.stream", "https://auth.axiom.stream"),
            (
                "https://api-staging.axiom.stream",
                "https://auth-staging.axiom.stream",
            ),
        ] {
            let api_url = Url::parse(api).unwrap();
            assert_eq!(default_auth_origin(&api_url), expected_auth);
        }
    }

    #[tokio::test]
    async fn m25_desktop_and_cli_share_canonicalized_origin_keychain_direct_config_and_logout_in_both_orders()
     {
        use crate::{
            config::Config,
            paths::{AxiomPaths, FrontendKind},
        };
        use axiom_secure_client::SecureClientConfig;

        for desktop_first in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let paths = AxiomPaths::from_roots(
                dir.path().join("config/axiom"),
                dir.path().join("data/axiom"),
            );
            paths.prepare().unwrap();
            std::fs::write(
                paths.shared_config_path(),
                "base_url = \"https://api.axiom.stream\"\n",
            )
            .unwrap();

            let order = if desktop_first {
                [FrontendKind::DesktopChat, FrontendKind::Cli]
            } else {
                [FrontendKind::Cli, FrontendKind::DesktopChat]
            };

            let (base_auth, state, _) = manager().await;
            let client_id_path = paths.identity_path();
            let (_, new_lock) = credential_scope(
                &Url::parse("https://api.ai.astrea.systems").unwrap(),
                &client_id_path,
            );
            let (_, old_lock) = credential_scope(
                &Url::parse("https://api.axiom.stream").unwrap(),
                &client_id_path,
            );
            let shared_store = Arc::new(MemoryStore {
                credential: Mutex::new(None),
                legacy_credential: Some(Mutex::new(Some(
                    "legacy-origin-refresh-token-with-enough-entropy".into(),
                ))),
                client_id_path: client_id_path.clone(),
                refresh_lock_path: new_lock,
                legacy_refresh_lock_path: Some(old_lock),
                loads: AtomicUsize::new(0),
                saves: AtomicUsize::new(0),
                deletes: AtomicUsize::new(0),
                fail_load: AtomicBool::new(false),
                fail_save: AtomicBool::new(false),
                fail_delete: AtomicBool::new(false),
                load_delay_ms: AtomicU64::new(0),
                save_delay_ms: AtomicU64::new(0),
                delete_delay_ms: AtomicU64::new(0),
            });
            let auth_origin = Url::parse(&state.auth_origin.lock().unwrap()).unwrap();
            let make_auth = |kind: FrontendKind| {
                AuthManager::from_parts(
                    shared_store.clone(),
                    base_auth.client.clone(),
                    auth_origin.clone(),
                    auth_origin.clone(),
                    AuthState {
                        automation_key: None,
                        refresh_token: None,
                        refresh_token_pending: true,
                        access_token: None,
                        account: None,
                        session: None,
                        source: CredentialSource::SystemKeyring,
                        generation: 0,
                        revision: 0,
                        unavailable_detail: None,
                        external_change_pending: false,
                    },
                )
                .with_client_kind(match kind {
                    FrontendKind::DesktopChat => axiom_secure_client::NativeClientKind::Desktop,
                    FrontendKind::Cli => axiom_secure_client::NativeClientKind::Cli,
                })
            };

            let build_journal = |base_url: &str| {
                let mut sec_cfg = SecureClientConfig::new(base_url).unwrap();
                sec_cfg.direct = Some(
                    serde_json::from_str(include_str!("../../../deploy/astreaai-production.json"))
                        .unwrap(),
                );
                sec_cfg.direct_config_cache_path = Some(paths.direct_config_cache_path());
                sec_cfg.build_shared_direct_config().unwrap().unwrap()
            };

            // First frontend loads canonicalized origin, migrates shared Keychain slot, and opens shared direct-config journal.
            let first_cfg = Config::load_for_with_env(order[0], &paths, |_| None).unwrap();
            assert_eq!(first_cfg.base_url, "https://api.ai.astrea.systems");
            assert!(first_cfg.legacy_origin_notice.is_some());
            assert_eq!(
                default_auth_origin(&Url::parse(&first_cfg.base_url).unwrap()),
                "https://auth.ai.astrea.systems"
            );
            let first_auth = make_auth(order[0]);
            assert!(matches!(
                first_auth.validate().await,
                ValidationStatus::Valid(_)
            ));
            assert!(shared_store.credential.lock().unwrap().is_some());
            assert!(
                shared_store
                    .legacy_credential
                    .as_ref()
                    .unwrap()
                    .lock()
                    .unwrap()
                    .is_none()
            );
            let first_journal = build_journal(&first_cfg.base_url);
            assert_eq!(
                first_journal.current().unwrap().account.unwrap().origin,
                "https://api.ai.astrea.systems"
            );

            // Second frontend sees the same canonicalized origin, shared Keychain slot, and shared direct-config journal.
            let second_cfg = Config::load_for_with_env(order[1], &paths, |_| None).unwrap();
            assert_eq!(second_cfg.base_url, "https://api.ai.astrea.systems");
            assert!(second_cfg.legacy_origin_notice.is_some());
            let second_auth = make_auth(order[1]);
            assert!(matches!(
                second_auth.validate().await,
                ValidationStatus::Valid(_)
            ));
            let second_journal = build_journal(&second_cfg.base_url);
            assert_eq!(second_journal.sequence(), first_journal.sequence());

            // Logout from second frontend removes shared credential and legacy slot for both frontends.
            *shared_store
                .legacy_credential
                .as_ref()
                .unwrap()
                .lock()
                .unwrap() = Some("stale-legacy-refresh-token-with-enough-entropy".into());
            second_auth.logout_async().await.unwrap();
            assert!(shared_store.credential.lock().unwrap().is_none());
            assert!(
                shared_store
                    .legacy_credential
                    .as_ref()
                    .unwrap()
                    .lock()
                    .unwrap()
                    .is_none()
            );
            // A fresh relaunch of the first frontend sees no remaining Keychain session,
            // and an already-running process expires cleanly once its cached access token rejects.
            assert!(matches!(
                make_auth(order[0]).validate().await,
                ValidationStatus::Missing
            ));
            state.session_unauthorized.store(true, Ordering::Release);
            assert!(matches!(
                first_auth.validate().await,
                ValidationStatus::Expired
            ));
            state.session_unauthorized.store(false, Ordering::Release);
        }
    }
    include!("auth/gift_code_tests.rs");
}
