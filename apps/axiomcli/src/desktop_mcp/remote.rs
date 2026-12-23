//! Remote MCP credentials and browser authorization remain in the native client.
use super::{credential_entry, credential_task};
use crate::{AxiomError, Result, config::McpServerConfig, session::SessionStore};
use async_trait::async_trait;
use axiom_acp_extension::{DesktopMcpServer, McpAuthentication, McpRemoteConnection};
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use rmcp::transport::auth::{
    AuthError, AuthorizationManager, AuthorizationRequest, CredentialStore, OAuthState,
    StoredCredentials, WWWAuthenticateParams,
};
use std::{
    collections::BTreeMap,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};
use tokio_util::sync::CancellationToken;
use url::Url;

pub(crate) const BEARER_KEY: &str = "bearer_token";
const PROXY_ENV_VARS: [&str; 6] = [
    "HTTP_PROXY",
    "http_proxy",
    "HTTPS_PROXY",
    "https_proxy",
    "ALL_PROXY",
    "all_proxy",
];

type PendingAuthorizations = std::sync::Mutex<BTreeMap<String, CancellationToken>>;
static AUTHORIZATIONS: std::sync::OnceLock<PendingAuthorizations> = std::sync::OnceLock::new();

pub(crate) struct AuthorizationGuard(String);
impl Drop for AuthorizationGuard {
    fn drop(&mut self) {
        if let Some(token) = AUTHORIZATIONS
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.0)
        {
            token.cancel();
        }
    }
}
fn authorization_key(store: &SessionStore, name: &str) -> Result<String> {
    Ok(format!("{}:{name}", store.active_desktop_cwd()?.display()))
}
pub(crate) fn begin_authorization(
    store: &SessionStore,
    name: &str,
) -> Result<(CancellationToken, AuthorizationGuard)> {
    let key = authorization_key(store, name)?;
    let token = CancellationToken::new();
    let mut pending = AUTHORIZATIONS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if pending.contains_key(&key) {
        return Err(AxiomError::InvalidTransition(
            "MCP sign-in is already pending".into(),
        ));
    }
    pending.insert(key.clone(), token.clone());
    Ok((token, AuthorizationGuard(key)))
}
pub(crate) fn cancel_authorization(store: &SessionStore, name: &str) -> Result<()> {
    let key = authorization_key(store, name)?;
    if let Some(token) = AUTHORIZATIONS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&key)
    {
        token.cancel();
    }
    Ok(())
}

pub(crate) fn is_loopback_url(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Domain(host)) => host.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

fn is_private_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_private_v4(v4),
        IpAddr::V6(v6) => v6
            .to_ipv4_mapped()
            .map_or_else(|| is_private_v6(v6), is_private_v4),
    }
}

fn is_private_v4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    ip.is_private() || (octets[0] == 100 && (64..=127).contains(&octets[1]))
}

const fn is_private_v6(ip: Ipv6Addr) -> bool {
    (ip.segments()[0] & 0xfe00) == 0xfc00
}

fn is_private_literal_ip(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Ipv4(ip)) => is_private_ip(IpAddr::V4(ip)),
        Some(url::Host::Ipv6(ip)) => is_private_ip(IpAddr::V6(ip)),
        _ => false,
    }
}

pub(crate) fn validate_connection(remote: &McpRemoteConnection) -> Result<()> {
    let base_url = validate_endpoint(&remote.url)?;
    crate::mcp::validate_custom_headers(&remote.http_headers)?;
    if remote.client_id.as_ref().is_some_and(|s| {
        s.is_empty() || s != s.trim() || s.len() > 2048 || s.chars().any(char::is_control)
    }) {
        return Err(AxiomError::Config("invalid MCP OAuth client ID".into()));
    }
    if let Some(metadata) = &remote.client_metadata_url {
        let url = validate_oauth_endpoint(&base_url, metadata).map_err(|_| {
            AxiomError::Config("MCP client metadata must be an HTTPS document URL".into())
        })?;
        if url.scheme() != "https" || url.path() == "/" {
            return Err(AxiomError::Config(
                "MCP client metadata must be an HTTPS document URL".into(),
            ));
        }
    }
    if remote.auth != McpAuthentication::Oauth
        && (remote.client_id.is_some() || remote.client_metadata_url.is_some())
    {
        return Err(AxiomError::Config(
            "OAuth client settings require browser sign-in".into(),
        ));
    }
    Ok(())
}

pub(crate) fn validate_endpoint(value: &str) -> Result<Url> {
    if value != value.trim() || value.len() > 4096 || value.chars().any(char::is_control) {
        return Err(AxiomError::Config(
            "remote MCP URLs must use HTTPS (or loopback HTTP), without whitespace, credentials, query strings or fragments".into(),
        ));
    }
    let url = Url::parse(value).map_err(|_| AxiomError::Config("invalid remote MCP URL".into()))?;
    let loopback = is_loopback_url(&url);
    if url.host().is_none()
        || !(url.scheme() == "https" || (url.scheme() == "http" && loopback))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(AxiomError::Config(
            "remote MCP URLs must use HTTPS (or loopback HTTP), without credentials, query strings or fragments".into(),
        ));
    }
    Ok(url)
}

pub(crate) fn validate_oauth_endpoint(remote_base: &Url, target: &str) -> Result<Url> {
    let url = validate_endpoint(target)?;
    let base_is_loopback = is_loopback_url(remote_base);
    let base_is_private = is_private_literal_ip(remote_base);
    if !base_is_loopback && (url.scheme() != "https" || is_loopback_url(&url)) {
        return Err(AxiomError::Config(
            "MCP authorization endpoint must use HTTPS on a non-loopback host".into(),
        ));
    }
    let ip_allowed = match url.host() {
        Some(url::Host::Ipv4(v4)) => {
            let ip = IpAddr::V4(v4);
            crate::web::is_public_ip(ip)
                || (ip.is_loopback() && base_is_loopback)
                || (is_private_ip(ip) && base_is_private)
        }
        Some(url::Host::Ipv6(v6)) => {
            let ip = IpAddr::V6(v6);
            crate::web::is_public_ip(ip)
                || (ip.is_loopback() && base_is_loopback)
                || (is_private_ip(ip) && base_is_private)
        }
        Some(url::Host::Domain(_)) => true,
        None => false,
    };
    if !ip_allowed {
        return Err(AxiomError::Config(
            "MCP authorization endpoint uses a disallowed local or reserved IP address".into(),
        ));
    }
    Ok(url)
}

struct OAuthAddressResolver {
    base_is_loopback: bool,
    base_is_private_literal: bool,
    proxy_hosts: Arc<[String]>,
}

impl OAuthAddressResolver {
    fn new(base_url: &Url) -> Self {
        let proxy_hosts = PROXY_ENV_VARS
            .iter()
            .filter_map(|var| std::env::var(var).ok())
            .filter_map(|proxy| {
                let candidate = if proxy.contains("://") {
                    proxy
                } else {
                    format!("http://{proxy}")
                };
                Url::parse(&candidate)
                    .ok()?
                    .host_str()
                    .map(|host| host.trim_matches(['[', ']']).to_ascii_lowercase())
            })
            .collect();
        Self {
            base_is_loopback: is_loopback_url(base_url),
            base_is_private_literal: is_private_literal_ip(base_url),
            proxy_hosts,
        }
    }

    fn address_allowed(&self, ip: IpAddr) -> bool {
        let ip = match ip {
            IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(IpAddr::V6(v6), IpAddr::V4),
            v4 @ IpAddr::V4(_) => v4,
        };
        if crate::web::is_public_ip(ip) {
            return true;
        }
        if ip.is_loopback() {
            return self.base_is_loopback;
        }
        if is_private_ip(ip) {
            return self.base_is_private_literal;
        }
        false
    }
}

impl Resolve for OAuthAddressResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_owned();
        let normalized = host.trim_matches(['[', ']']).to_ascii_lowercase();
        let proxy_exempt = self
            .proxy_hosts
            .iter()
            .any(|proxy_host| proxy_host == &normalized);
        let base_is_loopback = self.base_is_loopback;
        let base_is_private_literal = self.base_is_private_literal;
        Box::pin(async move {
            let addrs: Vec<SocketAddr> =
                tokio::task::spawn_blocking(move || (host.as_str(), 0).to_socket_addrs())
                    .await
                    .map_err(|error| std::io::Error::other(format!("DNS task failed: {error}")))??
                    .collect();
            if proxy_exempt {
                return Ok(Box::new(addrs.into_iter()) as Addrs);
            }
            let checker = OAuthAddressResolver {
                base_is_loopback,
                base_is_private_literal,
                proxy_hosts: Arc::from([]),
            };
            let filtered: Vec<SocketAddr> = addrs
                .into_iter()
                .filter(|addr| checker.address_allowed(addr.ip()))
                .collect();
            if filtered.is_empty() {
                return Err(Box::new(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "OAuth endpoint resolved only to disallowed local or reserved addresses",
                ))
                    as Box<dyn std::error::Error + Send + Sync>);
            }
            Ok(Box::new(filtered.into_iter()) as Addrs)
        })
    }
}

/// Separate clients never inherit Axiom sign-in headers or follow credential redirects.
pub(crate) fn http_client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .connect_timeout(Duration::from_secs(10))
        .build()
        .map_err(|_| AxiomError::Config("could not create the remote MCP HTTP client".into()))
}

fn oauth_http_client(base_url: &Url) -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(20))
        .dns_resolver(Arc::new(OAuthAddressResolver::new(base_url)))
        .build()
        .map_err(|_| AxiomError::Config("could not create the MCP OAuth HTTP client".into()))
}

fn validated_challenge(base_url: &Url, raw: &str) -> Option<String> {
    if raw.len() > 4096 || raw.chars().any(char::is_control) {
        return None;
    }
    let params = WWWAuthenticateParams::parse(raw, base_url);
    if let Some(rm_url) = &params.resource_metadata_url
        && validate_oauth_endpoint(base_url, rm_url.as_str()).is_err()
    {
        return None;
    }
    Some(raw.to_owned())
}

async fn probe_www_authenticate(remote: &McpRemoteConnection, base_url: &Url) -> Option<String> {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(5))
        .dns_resolver(Arc::new(OAuthAddressResolver::new(base_url)))
        .build()
        .ok()?;
    if let Ok(response) = client
        .get(&remote.url)
        .header("accept", "text/event-stream, application/json")
        .send()
        .await
        && response.status() == reqwest::StatusCode::UNAUTHORIZED
        && let Some(header) = response
            .headers()
            .get(reqwest::header::WWW_AUTHENTICATE)
            .and_then(|value| value.to_str().ok())
        && let Some(valid) = validated_challenge(base_url, header)
    {
        return Some(valid);
    }
    let discover_probe = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "server/discover",
        "params": {}
    });
    if let Ok(response) = client
        .post(&remote.url)
        .header("accept", "application/json, text/event-stream")
        .json(&discover_probe)
        .send()
        .await
        && response.status() == reqwest::StatusCode::UNAUTHORIZED
        && let Some(header) = response
            .headers()
            .get(reqwest::header::WWW_AUTHENTICATE)
            .and_then(|value| value.to_str().ok())
    {
        return validated_challenge(base_url, header);
    }
    None
}

fn classify_oauth_discovery_error(error: &AuthError) -> AxiomError {
    match error {
        AuthError::DiscoveryRequestFailed { .. } | AuthError::HttpError(_) => AxiomError::Config(
            "could not reach the MCP server for OAuth discovery; check its URL and availability"
                .into(),
        ),
        AuthError::ProtectedResourceMetadataInvalid { .. }
        | AuthError::AuthorizationServersUnavailable { .. }
        | AuthError::MetadataError(_) => {
            AxiomError::Config("this MCP server published invalid OAuth discovery metadata".into())
        }
        AuthError::AuthorizationServerMismatch { .. }
        | AuthError::AuthorizationServerMissingIssuer { .. } => {
            AxiomError::Config("MCP authorization server issuer could not be verified".into())
        }
        AuthError::NoAuthorizationSupport => {
            AxiomError::Config("this MCP server does not publish OAuth discovery metadata".into())
        }
        _ => AxiomError::Config("could not discover MCP authorization metadata".into()),
    }
}

fn classify_start_authorization_error(error: &AuthError) -> AxiomError {
    match error {
        AuthError::PkceUnsupported => AxiomError::Config(
            "this MCP authorization server does not support PKCE (S256)".into(),
        ),
        AuthError::RegistrationFailed(_) => AxiomError::Config(
            "could not register with this MCP authorization server; supply a registered client ID or client metadata URL in Advanced sign-in settings".into(),
        ),
        AuthError::AuthorizationServerMismatch { .. }
        | AuthError::AuthorizationServerMissingIssuer { .. } => AxiomError::Config(
            "MCP authorization server issuer could not be verified".into(),
        ),
        AuthError::DiscoveryRequestFailed { .. } | AuthError::HttpError(_) => AxiomError::Config(
            "could not reach the MCP authorization server during sign-in setup".into(),
        ),
        _ => AxiomError::Config(
            "could not start MCP sign-in; check the service's OAuth client registration".into(),
        ),
    }
}

fn classify_callback_error(error: &AuthError) -> AxiomError {
    match error {
        AuthError::AuthorizationServerMismatch { .. }
        | AuthError::AuthorizationServerMissingIssuer { .. } => {
            AxiomError::Config("MCP sign-in authorization issuer mismatch; connect again".into())
        }
        AuthError::TokenExchangeFailed(_) | AuthError::HttpError(_) => AxiomError::Config(
            "MCP sign-in token exchange failed; check the service's OAuth client settings".into(),
        ),
        AuthError::CredentialStoreError(message) => AxiomError::Storage(message.clone()),
        _ => AxiomError::Config(
            "MCP sign-in callback or token exchange could not be verified".into(),
        ),
    }
}

fn classify_oauth_redirect_error_code(code: &str) -> AxiomError {
    let message = match code {
        "access_denied" => "MCP sign-in was declined",
        "invalid_scope" => "MCP sign-in requested an unsupported scope",
        "unauthorized_client" | "invalid_client" => {
            "MCP client is not authorized for sign-in; check client ID or metadata URL"
        }
        "server_error" | "temporarily_unavailable" => {
            "MCP authorization server is temporarily unavailable; try again"
        }
        _ => "MCP sign-in was denied by the authorization server",
    };
    AxiomError::Config(message.into())
}

pub(crate) async fn auth_manager_with_challenge(
    remote: &McpRemoteConnection,
) -> Result<(AuthorizationManager, Option<String>)> {
    let base_url = validate_endpoint(&remote.url)?;
    let mut manager = AuthorizationManager::new(&remote.url)
        .await
        .map_err(|_| AxiomError::Config("could not prepare MCP authorization".into()))?;
    manager
        .with_client(oauth_http_client(&base_url)?)
        .map_err(|_| AxiomError::Config("could not prepare MCP authorization transport".into()))?;
    let challenge = probe_www_authenticate(remote, &base_url).await;
    // A configured URL does not authorize guessed /authorize or /token endpoints.
    let resolution = tokio::time::timeout(
        Duration::from_secs(25),
        manager.resolve_metadata_from_challenge(challenge.as_deref()),
    )
    .await
    .map_err(|_| AxiomError::Config("MCP authorization discovery timed out".into()))?
    .map_err(|error| classify_oauth_discovery_error(&error))?;
    if !resolution.source.is_discovered() {
        return Err(AxiomError::Config(
            "this MCP server does not publish OAuth discovery metadata".into(),
        ));
    }
    validate_oauth_endpoint(&base_url, &resolution.metadata.authorization_endpoint).map_err(
        |_| {
            AxiomError::Config(
                "MCP authorization server advertised an invalid authorization endpoint".into(),
            )
        },
    )?;
    validate_oauth_endpoint(&base_url, &resolution.metadata.token_endpoint).map_err(|_| {
        AxiomError::Config("MCP authorization server advertised an invalid token endpoint".into())
    })?;
    if let Some(registration) = &resolution.metadata.registration_endpoint {
        validate_oauth_endpoint(&base_url, registration).map_err(|_| {
            AxiomError::Config(
                "MCP authorization server advertised an invalid registration endpoint".into(),
            )
        })?;
    }
    manager.set_metadata(resolution.metadata);
    Ok((manager, challenge))
}

#[allow(dead_code)]
pub(crate) async fn auth_manager(remote: &McpRemoteConnection) -> Result<AuthorizationManager> {
    Ok(auth_manager_with_challenge(remote).await?.0)
}

#[derive(Clone)]
struct KeychainOAuthStore {
    store: SessionStore,
    name: String,
    credential_id: String,
    remote: McpRemoteConnection,
    staging: bool,
}

impl KeychainOAuthStore {
    fn ensure_current(&self) -> Result<()> {
        if !self.staging
            && !self
                .store
                .desktop_mcp_snapshot(None)?
                .servers
                .iter()
                .any(|s| {
                    s.name == self.name
                        && s.credential_id.as_ref() == Some(&self.credential_id)
                        && s.remote.as_ref() == Some(&self.remote)
                })
        {
            return Err(AxiomError::Storage(
                "MCP connection changed during authorization".into(),
            ));
        }
        Ok(())
    }

    fn entry(&self) -> Result<keyring::Entry> {
        credential_entry(
            &self.store,
            &format!("{}:{}", self.name, self.credential_id),
        )
    }
}

fn credential_error(error: &AxiomError) -> AuthError {
    AuthError::CredentialStoreError(error.to_string())
}

#[async_trait]
impl CredentialStore for KeychainOAuthStore {
    async fn load(&self) -> std::result::Result<Option<StoredCredentials>, AuthError> {
        let bound = self.clone();
        credential_task(move || {
            bound.ensure_current()?;
            match bound.entry()?.get_password() {
                Ok(secret) => serde_json::from_str(&secret)
                    .map(Some)
                    .map_err(|_| AxiomError::Storage("invalid MCP OAuth credentials".into())),
                Err(keyring::Error::NoEntry) => Ok(None),
                Err(_) => Err(AxiomError::Storage(
                    "MCP credentials are missing or locked".into(),
                )),
            }
        })
        .await
        .map_err(|error| credential_error(&error))
    }

    async fn save(&self, credentials: StoredCredentials) -> std::result::Result<(), AuthError> {
        let bound = self.clone();
        credential_task(move || {
            bound.ensure_current()?;
            if !bound.staging {
                let previous: StoredCredentials =
                    serde_json::from_str(&bound.entry()?.get_password().map_err(|_| {
                        AxiomError::Storage("MCP credentials are missing or locked".into())
                    })?)?;
                let old_scopes: std::collections::BTreeSet<_> =
                    previous.granted_scopes.iter().collect();
                let new_scopes: std::collections::BTreeSet<_> =
                    credentials.granted_scopes.iter().collect();
                if previous.issuer != credentials.issuer
                    || previous.client_id != credentials.client_id
                    || old_scopes != new_scopes
                {
                    return Err(AxiomError::Storage(
                        "MCP authorization changed; reconnect and review its tools".into(),
                    ));
                }
            }
            bound
                .entry()?
                .set_password(&serde_json::to_string(&credentials)?)
                .map_err(|_| AxiomError::Storage("could not save MCP OAuth credentials".into()))
        })
        .await
        .map_err(|error| credential_error(&error))
    }

    async fn clear(&self) -> std::result::Result<(), AuthError> {
        let bound = self.clone();
        credential_task(move || {
            bound.ensure_current()?;
            match super::delete_credential_entry(&bound.entry()?) {
                Ok(()) => Ok(()),
                Err(_) => Err(AxiomError::Storage(
                    "could not remove MCP credentials".into(),
                )),
            }
        })
        .await
        .map_err(|error| credential_error(&error))
    }
}

pub(crate) struct OAuthRefreshLock {
    file: std::fs::File,
}

impl Drop for OAuthRefreshLock {
    fn drop(&mut self) {
        let _ = fs2::FileExt::unlock(&self.file);
    }
}

/// Cross-process advisory lock serializing OAuth refresh-token rotation across
/// simultaneous Desktop and CLI processes sharing an MCP credential identity.
pub(crate) async fn acquire_oauth_refresh_lock(identity: &str) -> Result<OAuthRefreshLock> {
    use sha2::{Digest as _, Sha256};
    let digest = format!("{:x}", Sha256::digest(identity.as_bytes()));
    let lock_dir = crate::paths::AxiomPaths::discover().map_or_else(
        |_| std::env::temp_dir().join("axiom-mcp-oauth-locks"),
        |paths| paths.data_root().join("shared").join("mcp-oauth-locks"),
    );
    std::fs::create_dir_all(&lock_dir)?;
    let file = std::fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(lock_dir.join(format!("{digest}.lock")))?;
    // Poll here instead of on a blocking thread: an abandoned wait then stops
    // with its caller and cannot hold up shutdown.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        match fs2::FileExt::try_lock_exclusive(&file) {
            Ok(()) => return Ok(OAuthRefreshLock { file }),
            Err(error) if error.raw_os_error() != fs2::lock_contended_error().raw_os_error() => {
                return Err(AxiomError::Storage(
                    "MCP OAuth refresh lock is unavailable".into(),
                ));
            }
            Err(_) if tokio::time::Instant::now() >= deadline => {
                return Err(AxiomError::Storage(
                    "timed out waiting for MCP OAuth refresh lock".into(),
                ));
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(25)).await,
        }
    }
}

#[derive(Clone)]
struct CliKeychainOAuthStore {
    key: String,
    staging: bool,
}

impl CliKeychainOAuthStore {
    fn entry(&self) -> Result<keyring::Entry> {
        keyring::Entry::new(super::KEYRING_SERVICE, &self.key)
            .map_err(|_| AxiomError::Storage("MCP system credential store is unavailable".into()))
    }
}

#[async_trait]
impl CredentialStore for CliKeychainOAuthStore {
    async fn load(&self) -> std::result::Result<Option<StoredCredentials>, AuthError> {
        let bound = self.clone();
        credential_task(move || match bound.entry()?.get_password() {
            Ok(secret) => serde_json::from_str(&secret)
                .map(Some)
                .map_err(|_| AxiomError::Storage("invalid MCP OAuth credentials".into())),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(_) => Err(AxiomError::Storage(
                "MCP credentials are missing or locked".into(),
            )),
        })
        .await
        .map_err(|error| credential_error(&error))
    }

    async fn save(&self, credentials: StoredCredentials) -> std::result::Result<(), AuthError> {
        let bound = self.clone();
        credential_task(move || {
            if !bound.staging {
                let previous: StoredCredentials =
                    serde_json::from_str(&bound.entry()?.get_password().map_err(|_| {
                        AxiomError::Storage("MCP credentials are missing or locked".into())
                    })?)?;
                let old_scopes: std::collections::BTreeSet<_> =
                    previous.granted_scopes.iter().collect();
                let new_scopes: std::collections::BTreeSet<_> =
                    credentials.granted_scopes.iter().collect();
                if previous.issuer != credentials.issuer
                    || previous.client_id != credentials.client_id
                    || old_scopes != new_scopes
                {
                    return Err(AxiomError::Storage(
                        "MCP authorization changed; run `astrea mcp login` again".into(),
                    ));
                }
            }
            bound
                .entry()?
                .set_password(&serde_json::to_string(&credentials)?)
                .map_err(|_| AxiomError::Storage("could not save MCP OAuth credentials".into()))
        })
        .await
        .map_err(|error| credential_error(&error))
    }

    async fn clear(&self) -> std::result::Result<(), AuthError> {
        let bound = self.clone();
        credential_task(move || {
            super::delete_credential_entry(&bound.entry()?)
                .map_err(|_| AxiomError::Storage("could not remove MCP credentials".into()))
        })
        .await
        .map_err(|error| credential_error(&error))
    }
}

pub(crate) fn cli_oauth_scope_prefix(paths: &crate::paths::AxiomPaths) -> String {
    use sha2::{Digest as _, Sha256};
    let root = paths.frontend_config_dir(crate::paths::FrontendKind::Cli);
    let digest = Sha256::digest(root.as_os_str().to_string_lossy().as_bytes());
    format!("cli:{digest:x}:")
}

fn cli_oauth_key(name: &str, remote: &McpRemoteConnection) -> Result<String> {
    use sha2::{Digest as _, Sha256};
    let paths = crate::paths::AxiomPaths::discover()?;
    let prefix = cli_oauth_scope_prefix(&paths);
    let url_hash = Sha256::digest(remote.url.as_bytes());
    Ok(format!("{prefix}{name}:{url_hash:x}"))
}

pub(crate) fn cli_oauth_store(
    name: &str,
    remote: &McpRemoteConnection,
) -> Result<(Arc<dyn CredentialStore>, String)> {
    let key = cli_oauth_key(name, remote)?;
    let store: Arc<dyn CredentialStore> = Arc::new(CliKeychainOAuthStore {
        key: key.clone(),
        staging: false,
    });
    Ok((store, key))
}

pub async fn cli_authorize(
    name: &str,
    remote: &McpRemoteConnection,
    cancellation: CancellationToken,
) -> Result<()> {
    let key = cli_oauth_key(name, remote)?;
    let store: Arc<dyn CredentialStore> = Arc::new(CliKeychainOAuthStore { key, staging: true });
    authorize_with_store_and_opener(remote, store, cancellation, |url| {
        open::that(url).map_err(|error| error.to_string())
    })
    .await
}

pub async fn cli_logout(name: &str, remote: &McpRemoteConnection) -> Result<()> {
    let key = cli_oauth_key(name, remote)?;
    let store = CliKeychainOAuthStore { key, staging: true };
    store
        .clear()
        .await
        .map_err(|error| AxiomError::Storage(error.to_string()))
}

pub(crate) fn launch_config(
    store: &SessionStore,
    server: &DesktopMcpServer,
) -> Result<McpServerConfig> {
    let remote = server.remote.as_ref().expect("remote connection");
    validate_connection(remote)?;
    let mut env = BTreeMap::new();
    let mut secret_headers = BTreeMap::new();
    let mut oauth_credentials: Option<Arc<dyn CredentialStore>> = None;
    match remote.auth {
        McpAuthentication::None => {}
        McpAuthentication::Bearer => {
            let id = server.credential_id.as_ref().ok_or_else(|| {
                AxiomError::Config("save an API token for this connection".into())
            })?;
            let secret = credential_entry(store, &format!("{}:{id}", server.name))?
                .get_password()
                .map_err(|_| AxiomError::Storage("MCP credentials are missing or locked".into()))?;
            env = serde_json::from_str(&secret)
                .map_err(|_| AxiomError::Storage("invalid MCP bearer credentials".into()))?;
            if env.get(BEARER_KEY).is_none_or(String::is_empty) {
                return Err(AxiomError::Storage("MCP bearer token is missing".into()));
            }
        }
        McpAuthentication::Oauth => {
            let id = server.credential_id.as_ref().ok_or_else(|| {
                AxiomError::Config("sign in to this MCP service in Settings".into())
            })?;
            oauth_credentials = Some(Arc::new(KeychainOAuthStore {
                store: store.clone(),
                name: server.name.clone(),
                credential_id: id.clone(),
                remote: remote.clone(),
                staging: false,
            }));
        }
    }
    if !server.secret_header_keys.is_empty() {
        let id = server
            .secret_headers_credential_id
            .as_ref()
            .ok_or_else(|| AxiomError::Storage("MCP secret header reference is missing".into()))?;
        let secret = credential_entry(store, &format!("{}:headers:{id}", server.name))?
            .get_password()
            .map_err(|_| {
                AxiomError::Storage(
                    "MCP secret headers are missing or locked; edit the connection and save them again"
                        .into(),
                )
            })?;
        secret_headers = serde_json::from_str(&secret).map_err(|_| {
            AxiomError::Storage("invalid MCP secret headers in the system credential store".into())
        })?;
        if secret_headers.keys().cloned().collect::<Vec<_>>() != server.secret_header_keys {
            return Err(AxiomError::Storage(
                "MCP secret headers changed; save the connection again".into(),
            ));
        }
        crate::mcp::validate_custom_headers(&secret_headers)?;
    }
    let tool_timeout_secs = if (1..=86_400).contains(&server.tool_timeout_secs) {
        server.tool_timeout_secs
    } else {
        crate::config::default_mcp_tool_timeout_secs()
    };
    let startup_timeout_secs = if (1..=120).contains(&server.startup_timeout_secs) {
        server.startup_timeout_secs
    } else {
        crate::config::default_mcp_startup_timeout_secs()
    };
    Ok(McpServerConfig {
        name: server.name.clone(),
        display_name: server.display_name.clone(),
        command: String::new(),
        args: vec![],
        env_vars: vec![],
        env,
        remote: Some(remote.clone()),
        http_headers: BTreeMap::new(),
        env_http_headers: BTreeMap::new(),
        secret_headers,
        oauth_credentials,
        oauth_identity: server.credential_id.clone(),
        bearer_token_env: None,
        enabled_tools: vec![],
        disabled_tools: vec![],
        read_only_tools: server.read_only_tools.clone(),
        tool_timeout_secs,
        startup_timeout_secs,
        required: server.required,
        cwd: None,
    })
}

/// Stage a new immutable grant; the caller commits its reference only after success.
pub(crate) async fn authorize(
    store: &SessionStore,
    server: &DesktopMcpServer,
    cancellation: CancellationToken,
) -> Result<String> {
    authorize_with_opener(store, server, cancellation, |url| {
        open::that(url).map_err(|error| error.to_string())
    })
    .await
}

#[derive(Clone)]
struct BoxedCredentialStore(Arc<dyn CredentialStore>);

#[async_trait]
impl CredentialStore for BoxedCredentialStore {
    async fn load(&self) -> std::result::Result<Option<StoredCredentials>, AuthError> {
        self.0.load().await
    }
    async fn save(&self, value: StoredCredentials) -> std::result::Result<(), AuthError> {
        self.0.save(value).await
    }
    async fn clear(&self) -> std::result::Result<(), AuthError> {
        self.0.clear().await
    }
}

/// Stage a new immutable grant using a caller-supplied browser opener.
pub async fn authorize_with_opener<F>(
    store: &SessionStore,
    server: &DesktopMcpServer,
    cancellation: CancellationToken,
    open_browser: F,
) -> Result<String>
where
    F: FnOnce(String) -> std::result::Result<(), String> + Send + 'static,
{
    let remote = server
        .remote
        .as_ref()
        .filter(|r| r.auth == McpAuthentication::Oauth)
        .ok_or_else(|| {
            AxiomError::Config("browser sign-in requires an OAuth remote connection".into())
        })?;
    let credential_id = uuid::Uuid::new_v4().to_string();
    let credentials = Arc::new(KeychainOAuthStore {
        store: store.clone(),
        name: server.name.clone(),
        credential_id: credential_id.clone(),
        remote: remote.clone(),
        staging: true,
    });
    authorize_with_store_and_opener(remote, credentials, cancellation, open_browser).await?;
    Ok(credential_id)
}

/// Stage OAuth authorization against any `CredentialStore` (used by Desktop Keychain and loopback tests).
pub async fn authorize_with_store_and_opener<F>(
    remote: &McpRemoteConnection,
    credentials: Arc<dyn CredentialStore>,
    cancellation: CancellationToken,
    open_browser: F,
) -> Result<()>
where
    F: FnOnce(String) -> std::result::Result<(), String> + Send + 'static,
{
    if remote.auth != McpAuthentication::Oauth {
        return Err(AxiomError::Config(
            "browser sign-in requires an OAuth remote connection".into(),
        ));
    }
    validate_connection(remote)?;
    let base_url = validate_endpoint(&remote.url)?;
    let store_adapter = BoxedCredentialStore(credentials.clone());
    let work = async move {
        let (mut manager, challenge) = auth_manager_with_challenge(remote).await?;
        manager.set_credential_store(store_adapter);
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let callback_path = "/mcp/oauth/callback".to_owned();
        let redirect = format!("http://{address}{callback_path}");
        let mut request = AuthorizationRequest::new(&redirect)
            .with_client_name("AstreaAI")
            .with_application_type("native")
            .with_initial_scope_selection();
        if let Some(challenge) = challenge {
            request = request.with_challenge(challenge);
        }
        if let Some(client_id) = &remote.client_id {
            request = request.with_preregistered_client(client_id);
        }
        if let Some(metadata) = &remote.client_metadata_url {
            request = request.with_client_metadata_url(metadata);
        }
        let mut state = OAuthState::Unauthorized(manager);
        state
            .start_authorization(request)
            .await
            .map_err(|error| classify_start_authorization_error(&error))?;
        let authorization = state
            .get_authorization_url()
            .await
            .map_err(|_| AxiomError::Config("MCP sign-in URL is unavailable".into()))?;
        let authorization_url = Url::parse(&authorization)
            .map_err(|_| AxiomError::Config("invalid MCP sign-in URL".into()))?;
        let mut endpoint = authorization_url.clone();
        endpoint.set_query(None);
        endpoint.set_fragment(None);
        validate_oauth_endpoint(&base_url, endpoint.as_str()).map_err(|_| {
            AxiomError::Config(
                "MCP authorization server advertised an invalid authorization URL".into(),
            )
        })?;
        let expected_state = authorization_url
            .query_pairs()
            .find(|(k, _)| k == "state")
            .map(|(_, v)| v.into_owned())
            .ok_or_else(|| AxiomError::Config("MCP sign-in state is missing".into()))?;
        tokio::task::spawn_blocking(move || open_browser(authorization))
            .await
            .map_err(|_| AxiomError::Config("could not open the sign-in browser".into()))?
            .map_err(|_| AxiomError::Config("could not open the sign-in browser".into()))?;
        loop {
            let (mut socket, _) = listener.accept().await?;
            let mut bytes = Vec::new();
            let read = tokio::time::timeout(Duration::from_secs(5), async {
                let mut chunk = [0; 1024];
                while bytes.len() < 16 * 1024 {
                    let count = socket.read(&mut chunk).await?;
                    if count == 0 {
                        break;
                    }
                    bytes.extend_from_slice(&chunk[..count]);
                    if bytes.windows(4).any(|s| s == b"\r\n\r\n") {
                        break;
                    }
                }
                std::io::Result::Ok(())
            })
            .await;
            let callback = if matches!(read, Ok(Ok(()))) {
                parse_callback(
                    &bytes,
                    &address.to_string(),
                    &callback_path,
                    &expected_state,
                )
            } else {
                None
            };
            let Some(callback) = callback else {
                let _ = socket
                    .write_all(
                        b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .await;
                continue;
            };
            let result = if let Some(code) = callback.get("code") {
                state
                    .handle_callback_with_issuer(
                        code,
                        &expected_state,
                        callback.get("iss").map(String::as_str),
                    )
                    .await
                    .map_err(|error| classify_callback_error(&error))
            } else {
                let code = callback.get("error").map_or("", String::as_str);
                Err(classify_oauth_redirect_error_code(code))
            };
            let body = if result.is_ok() {
                "Connection authorized. You can return to AstreaAI."
            } else {
                "Connection was not authorized. Return to AstreaAI and try again."
            };
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(response.as_bytes()).await;
            result?;
            return Ok(());
        }
    };
    let outcome = tokio::select! {
        () = cancellation.cancelled() => Err(AxiomError::Cancelled),
        result = tokio::time::timeout(Duration::from_secs(180), work) => result
            .unwrap_or_else(|_| Err(AxiomError::Config("MCP sign-in timed out; connect again when ready".into()))),
    };
    if outcome.is_err() {
        let _ = credentials.clear().await;
    }
    outcome
}

fn parse_callback(
    bytes: &[u8],
    authority: &str,
    path: &str,
    expected_state: &str,
) -> Option<BTreeMap<String, String>> {
    if bytes.len() >= 16 * 1024 {
        return None;
    }
    let request = std::str::from_utf8(bytes).ok()?;
    let header_end = request.find("\r\n\r\n")?;
    let header_block = &request[..header_end];
    let mut lines = header_block.split("\r\n");
    let first: Vec<_> = lines.next()?.split(' ').collect();
    if first.len() != 3
        || first[0] != "GET"
        || !matches!(first[2], "HTTP/1.1" | "HTTP/1.0")
        || !first[1].starts_with('/')
    {
        return None;
    }
    let mut hosts = lines
        .filter_map(|line| line.split_once(':'))
        .filter(|(k, _)| k.eq_ignore_ascii_case("host"));
    if hosts.next()?.1.trim() != authority || hosts.next().is_some() {
        return None;
    }
    let url = Url::parse(&format!("http://{authority}{}", first[1])).ok()?;
    if url.path() != path || url.fragment().is_some() {
        return None;
    }
    let mut values = BTreeMap::new();
    for (key, value) in url.query_pairs() {
        if values
            .insert(key.into_owned(), value.into_owned())
            .is_some()
        {
            return None;
        }
    }
    if values.get("state")?.as_str() != expected_state
        || (values.contains_key("code") == values.contains_key("error"))
    {
        return None;
    }
    Some(values)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn endpoints_and_callbacks_bind_to_explicit_destinations() {
        for url in [
            "https://mcp.example/mcp",
            "http://127.0.0.1:1234/mcp",
            "http://[::1]:1234/mcp",
        ] {
            validate_endpoint(url).unwrap();
        }
        for url in [
            "http://example.com/mcp",
            " https://example.com/mcp",
            "https://example.com/mcp ",
            "file:///mcp",
            "https://user:secret@example.com/mcp",
            "https://example.com/mcp?token=secret",
            "https://example.com/mcp#fragment",
        ] {
            assert!(validate_endpoint(url).is_err(), "{url} should fail");
        }
        let valid = b"GET /callback?code=one&state=secret HTTP/1.1\r\nHost: 127.0.0.1:1234\r\n\r\n";
        assert!(parse_callback(valid, "127.0.0.1:1234", "/callback", "secret").is_some());
        let http10_with_trailing =
            b"GET /callback?code=one&state=secret HTTP/1.0\r\nHost: 127.0.0.1:1234\r\n\r\nextra";
        assert!(
            parse_callback(
                http10_with_trailing,
                "127.0.0.1:1234",
                "/callback",
                "secret"
            )
            .is_some()
        );
        for bad in [
            "POST /callback?code=one&state=secret HTTP/1.1\r\nHost: 127.0.0.1:1234\r\n\r\n",
            "GET /callback?code=one&state=wrong HTTP/1.1\r\nHost: 127.0.0.1:1234\r\n\r\n",
            "GET /callback?code=one&state=secret&state=secret HTTP/1.1\r\nHost: 127.0.0.1:1234\r\n\r\n",
            "GET /other?code=one&state=secret HTTP/1.1\r\nHost: 127.0.0.1:1234\r\n\r\n",
            "GET /callback?code=one&state=secret HTTP/1.1\r\nHost: evil.example\r\n\r\n",
            "GET /callback?code=one&error=access_denied&state=secret HTTP/1.1\r\nHost: 127.0.0.1:1234\r\n\r\n",
        ] {
            assert!(
                parse_callback(bad.as_bytes(), "127.0.0.1:1234", "/callback", "secret").is_none(),
                "{bad} should be rejected"
            );
        }
    }

    #[test]
    fn oauth_endpoints_reject_non_https_and_link_local_for_remote_servers() {
        let remote_base = Url::parse("https://mcp.example.com/mcp").unwrap();
        assert!(
            validate_oauth_endpoint(&remote_base, "https://auth.example.com/authorize").is_ok()
        );
        for bad in [
            "http://127.0.0.1:8080/authorize",
            "http://localhost:8080/token",
            "https://127.0.0.1/authorize",
            "https://169.254.169.254/latest",
            "https://10.0.0.5/token",
            "http://auth.example.com/token",
        ] {
            assert!(
                validate_oauth_endpoint(&remote_base, bad).is_err(),
                "{bad} should fail for HTTPS remote base"
            );
        }
        let loopback_base = Url::parse("http://127.0.0.1:9000/mcp").unwrap();
        assert!(validate_oauth_endpoint(&loopback_base, "http://127.0.0.1:9000/authorize").is_ok());
        assert!(validate_oauth_endpoint(&loopback_base, "https://169.254.169.254/latest").is_err());
    }

    #[test]
    fn abandoned_oauth_refresh_lock_wait_does_not_block_shutdown() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let identity = format!("test-oauth-lock-{}", uuid::Uuid::new_v4());
        let held = runtime
            .block_on(acquire_oauth_refresh_lock(&identity))
            .expect("lock acquired");
        let abandoned = runtime.block_on(async {
            tokio::time::timeout(
                Duration::from_millis(80),
                acquire_oauth_refresh_lock(&identity),
            )
            .await
        });
        assert!(abandoned.is_err(), "a held lock must not be acquired");
        // Dropping a runtime waits for its blocking tasks.
        let (done, stopped) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            drop(runtime);
            let _ = done.send(());
        });
        let stopped = stopped.recv_timeout(Duration::from_secs(2));
        drop(held);
        stopped.expect("runtime stops while another process holds the lock");
    }

    #[tokio::test]
    async fn oauth_refresh_advisory_file_lock_serializes_concurrent_holders() {
        let identity = format!("test-oauth-lock-{}", uuid::Uuid::new_v4());
        let first = acquire_oauth_refresh_lock(&identity)
            .await
            .expect("first lock acquired");
        let id2 = identity.clone();
        let acquired = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let acquired_flag = Arc::clone(&acquired);
        let waiter = tokio::spawn(async move {
            let _second = acquire_oauth_refresh_lock(&id2)
                .await
                .expect("second lock acquired after release");
            acquired_flag.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(
            !acquired.load(std::sync::atomic::Ordering::SeqCst),
            "second holder must wait while first advisory lock is held"
        );
        drop(first);
        tokio::time::timeout(Duration::from_secs(2), waiter)
            .await
            .expect("waiter acquires lock promptly")
            .unwrap();
        assert!(acquired.load(std::sync::atomic::Ordering::SeqCst));
    }
}
