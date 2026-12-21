//! Bound remote bodies before parsing; never replay POSTs or follow redirects.
use futures::{StreamExt, stream::BoxStream};
use reqwest::{
    StatusCode,
    header::{HeaderMap, HeaderName, HeaderValue, RETRY_AFTER, WWW_AUTHENTICATE},
};
use rmcp::{
    model::{ClientJsonRpcMessage, ClientRequest, ErrorData, ServerJsonRpcMessage},
    transport::{
        auth::{AuthError, AuthorizationManager},
        streamable_http_client::{
            AuthRequiredError, HttpStatusError, InsufficientScopeError, StreamableHttpClient,
            StreamableHttpError, StreamableHttpPostResponse,
        },
    },
};
use sse_stream::{Sse, SseStream};
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};
use tokio::sync::Mutex;

pub(super) const MAX_BODY: usize = 1024 * 1024;
pub(super) const MAX_ERROR_BODY: usize = 64 * 1024;
const MAX_RETRY_AFTER_BYTES: usize = 128;
pub(crate) const RESERVED_HEADERS: &[&str] = &[
    "accept",
    "mcp-session-id",
    "mcp-protocol-version",
    "last-event-id",
    "authorization",
    "host",
    "content-length",
    "content-type",
    "connection",
    "transfer-encoding",
    "te",
    "upgrade",
    "proxy-authorization",
];

pub(crate) const MAX_CUSTOM_HEADERS: usize = 32;
pub(crate) const MAX_CUSTOM_HEADER_NAME_BYTES: usize = 128;
pub(crate) const MAX_CUSTOM_HEADER_VALUE_BYTES: usize = 16_384;

pub(crate) fn validate_custom_headers(headers: &BTreeMap<String, String>) -> crate::Result<()> {
    if headers.len() > MAX_CUSTOM_HEADERS {
        return Err(crate::AxiomError::Config(format!(
            "at most {MAX_CUSTOM_HEADERS} custom HTTP headers are supported per MCP server"
        )));
    }
    let mut seen = std::collections::HashSet::new();
    for (name, value) in headers {
        if name.is_empty()
            || name.len() > MAX_CUSTOM_HEADER_NAME_BYTES
            || HeaderName::from_bytes(name.as_bytes()).is_err()
        {
            return Err(crate::AxiomError::Config(format!(
                "invalid MCP HTTP header name `{name}`"
            )));
        }
        let lower = name.to_ascii_lowercase();
        if RESERVED_HEADERS.contains(&lower.as_str()) {
            return Err(crate::AxiomError::Config(format!(
                "MCP HTTP header `{name}` is reserved and cannot be overridden"
            )));
        }
        if !seen.insert(lower) {
            return Err(crate::AxiomError::Config(format!(
                "duplicate MCP HTTP header `{name}`"
            )));
        }
        if value.len() > MAX_CUSTOM_HEADER_VALUE_BYTES
            || value.chars().any(char::is_control)
            || HeaderValue::from_str(value).is_err()
        {
            return Err(crate::AxiomError::Config(format!(
                "invalid MCP HTTP header value for `{name}`"
            )));
        }
    }
    Ok(())
}

pub(super) fn build_custom_header_map(
    public_headers: &BTreeMap<String, String>,
    secret_headers: &BTreeMap<String, String>,
) -> crate::Result<HashMap<HeaderName, HeaderValue>> {
    validate_custom_headers(public_headers)?;
    validate_custom_headers(secret_headers)?;
    let mut merged = HashMap::with_capacity(public_headers.len() + secret_headers.len());
    for (name, value) in public_headers.iter().chain(secret_headers.iter()) {
        let header_name = HeaderName::from_bytes(name.as_bytes()).map_err(|_| {
            crate::AxiomError::Config(format!("invalid MCP HTTP header name `{name}`"))
        })?;
        let header_value = HeaderValue::from_str(value).map_err(|_| {
            crate::AxiomError::Config(format!("invalid MCP HTTP header value for `{name}`"))
        })?;
        merged.insert(header_name, header_value);
    }
    Ok(merged)
}

type HttpError = StreamableHttpError<reqwest::Error>;

#[derive(Clone)]
pub(super) struct BoundedHttpClient(pub reqwest::Client);

fn response_media_type(headers: &HeaderMap) -> Option<&str> {
    headers
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn bounded_retry_after(headers: &HeaderMap) -> Option<String> {
    headers
        .get(RETRY_AFTER)
        .filter(|value| value.as_bytes().len() <= MAX_RETRY_AFTER_BYTES)
        .and_then(|value| std::str::from_utf8(value.as_bytes()).ok())
        .map(str::to_owned)
}

pub(super) fn apply_forwarded_headers(
    mut builder: reqwest::RequestBuilder,
    headers: HashMap<HeaderName, HeaderValue>,
) -> Result<reqwest::RequestBuilder, HttpError> {
    for (name, value) in headers {
        if RESERVED_HEADERS
            .iter()
            .any(|reserved| name.as_str().eq_ignore_ascii_case(reserved))
            && !name.as_str().eq_ignore_ascii_case("mcp-protocol-version")
        {
            return Err(StreamableHttpError::ReservedHeaderConflict(
                name.to_string(),
            ));
        }
        builder = builder.header(name, value);
    }
    Ok(builder)
}

pub(super) fn extract_scope_from_header(header: &str) -> Option<String> {
    let lower = header.to_ascii_lowercase();
    let mut offset = 0usize;
    while let Some(pos) = lower[offset..].find("scope=") {
        let start = offset + pos;
        let preceded_by_ident = start > 0 && header.as_bytes()[start - 1].is_ascii_alphanumeric();
        if preceded_by_ident {
            offset = start + "scope=".len();
            continue;
        }
        let value_slice = header[start + "scope=".len()..].trim_start();
        if let Some(stripped) = value_slice.strip_prefix('"') {
            if let Some(end_quote) = stripped.find('"') {
                let scope = stripped[..end_quote].trim();
                if !scope.is_empty() {
                    return Some(scope.to_owned());
                }
            }
            return None;
        }
        let end = value_slice
            .find(|c: char| c == ',' || c == ';' || c.is_whitespace())
            .unwrap_or(value_slice.len());
        let scope = value_slice[..end].trim();
        if !scope.is_empty() {
            return Some(scope.to_owned());
        }
        return None;
    }
    None
}

pub(super) fn bounded_sse_stream(
    response: reqwest::Response,
    max_event: usize,
) -> BoxStream<'static, Result<Sse, sse_stream::Error>> {
    let limit = max_event.min(MAX_BODY);
    let stream =
        response
            .bytes_stream()
            .scan((0usize, false, false, false), move |state, chunk| {
                if state.3 {
                    return std::future::ready(None);
                }
                let result = chunk.map_err(std::io::Error::other).and_then(|chunk| {
                    for byte in &chunk {
                        state.0 += 1;
                        if state.0 > limit {
                            state.3 = true;
                            return Err(std::io::Error::other(
                                "remote MCP SSE event exceeds the size limit",
                            ));
                        }
                        if state.2 && *byte == b'\n' {
                            state.2 = false;
                            continue;
                        }
                        state.2 = *byte == b'\r';
                        if *byte == b'\r' || *byte == b'\n' {
                            if !state.1 {
                                state.0 = 0;
                            }
                            state.1 = false;
                        } else {
                            state.1 = true;
                        }
                    }
                    Ok(chunk)
                });
                std::future::ready(Some(result))
            });
    SseStream::from_bytes_stream(stream).boxed()
}

fn legacy_discover_response(
    message: &ClientJsonRpcMessage,
    has_session: bool,
    status: StatusCode,
    bytes: &[u8],
) -> Option<StreamableHttpPostResponse> {
    if has_session
        || !status.is_client_error()
        || matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN)
    {
        return None;
    }
    let ClientJsonRpcMessage::Request(request) = message else {
        return None;
    };
    if !matches!(request.request, ClientRequest::DiscoverRequest(_)) {
        return None;
    }
    let error = match serde_json::from_slice::<ServerJsonRpcMessage>(bytes) {
        Ok(ServerJsonRpcMessage::Error(error)) => error.error,
        _ => {
            ErrorData::invalid_request(format!("server/discover rejected with HTTP {status}"), None)
        }
    };
    Some(StreamableHttpPostResponse::Json(
        ServerJsonRpcMessage::error(error, Some(request.id.clone())),
        None,
    ))
}

impl BoundedHttpClient {
    async fn post(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session: Option<Arc<str>>,
        token: Option<String>,
        headers: HashMap<HeaderName, HeaderValue>,
        max_event: usize,
    ) -> Result<StreamableHttpPostResponse, HttpError> {
        let mut request = self
            .0
            .post(uri.as_ref())
            .header("accept", "application/json, text/event-stream");
        request = apply_forwarded_headers(request, headers)?;
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        let has_session = session.is_some();
        if let Some(session) = session {
            request = request.header("mcp-session-id", session.as_ref());
        }
        let response = request.json(&message).send().await?;
        let status = response.status();
        let challenge = response
            .headers()
            .get(WWW_AUTHENTICATE)
            .and_then(|h| h.to_str().ok());
        if status == StatusCode::UNAUTHORIZED {
            return Err(StreamableHttpError::AuthRequired(AuthRequiredError::new(
                challenge.unwrap_or("Bearer").to_owned(),
            )));
        }
        if status == StatusCode::FORBIDDEN {
            if let Some(challenge) = challenge {
                return Err(StreamableHttpError::InsufficientScope(
                    InsufficientScopeError::new(
                        challenge.to_owned(),
                        extract_scope_from_header(challenge),
                    ),
                ));
            }
            return Err(StreamableHttpError::UnexpectedServerResponse(
                "HTTP 403 Forbidden".into(),
            ));
        }
        if has_session && status == StatusCode::NOT_FOUND {
            return Err(StreamableHttpError::SessionExpired);
        }
        if matches!(status, StatusCode::ACCEPTED | StatusCode::NO_CONTENT) {
            return Ok(StreamableHttpPostResponse::Accepted);
        }
        if status.is_redirection() {
            return Err(StreamableHttpError::UnexpectedServerResponse(
                format!("HTTP {status} redirect").into(),
            ));
        }
        let session = response
            .headers()
            .get("mcp-session-id")
            .and_then(|h| h.to_str().ok())
            .map(str::to_owned);
        let media_type = response_media_type(response.headers()).map(str::to_owned);
        let is_sse = media_type
            .as_deref()
            .is_some_and(|ct| ct.eq_ignore_ascii_case("text/event-stream"));
        let is_json = media_type
            .as_deref()
            .is_some_and(|ct| ct.eq_ignore_ascii_case("application/json"));
        let retry_after = bounded_retry_after(response.headers());
        let status_error = (status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error())
            .then(|| HttpStatusError::new(status.as_u16(), retry_after));
        if status == StatusCode::TOO_MANY_REQUESTS || (status.is_server_error() && !is_json) {
            return Err(status_error.expect("status error").into());
        }
        if status.is_success() && is_sse {
            return Ok(StreamableHttpPostResponse::Sse(
                bounded_sse_stream(response, max_event),
                session,
            ));
        }
        let max_body = if status.is_success() {
            MAX_BODY
        } else {
            MAX_ERROR_BODY
        };
        if response
            .content_length()
            .is_some_and(|length| length > max_body as u64)
        {
            return Err(status_error
                .map(StreamableHttpError::from)
                .unwrap_or(StreamableHttpError::ResponseBodyTooLarge { max_size: max_body }));
        }
        let mut bytes = Vec::new();
        let mut stream = response.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk?;
            if chunk.len() > max_body - bytes.len() {
                return Err(status_error
                    .map(StreamableHttpError::from)
                    .unwrap_or(StreamableHttpError::ResponseBodyTooLarge { max_size: max_body }));
            }
            bytes.extend_from_slice(&chunk);
        }
        if !status.is_success() {
            if let Some(discovered) =
                legacy_discover_response(&message, has_session, status, &bytes)
            {
                return Ok(discovered);
            }
            if is_json
                && let Ok(parsed @ ServerJsonRpcMessage::Error(_)) =
                    serde_json::from_slice::<ServerJsonRpcMessage>(&bytes)
            {
                return Ok(StreamableHttpPostResponse::Json(parsed, session));
            }
            if let Some(error) = status_error {
                return Err(error.into());
            }
            return Err(StreamableHttpError::UnexpectedServerResponse(
                format!("HTTP {status}").into(),
            ));
        }
        if bytes.is_empty() && !matches!(message, ClientJsonRpcMessage::Request(_)) {
            return Ok(StreamableHttpPostResponse::Accepted);
        }
        if is_json {
            return match serde_json::from_slice::<ServerJsonRpcMessage>(&bytes) {
                Ok(parsed) => Ok(StreamableHttpPostResponse::Json(parsed, session)),
                Err(_) if !matches!(message, ClientJsonRpcMessage::Request(_)) => {
                    Ok(StreamableHttpPostResponse::Accepted)
                }
                Err(error) => Err(StreamableHttpError::Deserialize(error)),
            };
        }
        Err(StreamableHttpError::UnexpectedContentType(media_type))
    }
}

impl StreamableHttpClient for BoundedHttpClient {
    type Error = reqwest::Error;

    async fn post_message(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session: Option<Arc<str>>,
        token: Option<String>,
        headers: HashMap<HeaderName, HeaderValue>,
    ) -> Result<StreamableHttpPostResponse, HttpError> {
        self.post(uri, message, session, token, headers, MAX_BODY)
            .await
    }

    async fn post_message_with_max_sse_event_size(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session: Option<Arc<str>>,
        token: Option<String>,
        headers: HashMap<HeaderName, HeaderValue>,
        limit: usize,
    ) -> Result<StreamableHttpPostResponse, HttpError> {
        self.post(uri, message, session, token, headers, limit)
            .await
    }

    async fn delete_session(
        &self,
        uri: Arc<str>,
        session: Arc<str>,
        token: Option<String>,
        headers: HashMap<HeaderName, HeaderValue>,
    ) -> Result<(), HttpError> {
        let mut request = self
            .0
            .delete(uri.as_ref())
            .header("mcp-session-id", session.as_ref());
        request = apply_forwarded_headers(request, headers)?;
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        let response = request.send().await?;
        let status = response.status();
        let challenge = response
            .headers()
            .get(WWW_AUTHENTICATE)
            .and_then(|h| h.to_str().ok());
        if status.is_success()
            || matches!(
                status,
                StatusCode::METHOD_NOT_ALLOWED | StatusCode::NOT_FOUND
            )
        {
            return Ok(());
        }
        if status == StatusCode::UNAUTHORIZED {
            return Err(StreamableHttpError::AuthRequired(AuthRequiredError::new(
                challenge.unwrap_or("Bearer").to_owned(),
            )));
        }
        if status == StatusCode::FORBIDDEN {
            return Err(StreamableHttpError::InsufficientScope(
                InsufficientScopeError::new(
                    challenge.unwrap_or("Bearer").to_owned(),
                    challenge.and_then(extract_scope_from_header),
                ),
            ));
        }
        if status.is_redirection() {
            return Err(StreamableHttpError::UnexpectedServerResponse(
                format!("HTTP {status} redirect").into(),
            ));
        }
        if status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error() {
            return Err(HttpStatusError::new(
                status.as_u16(),
                bounded_retry_after(response.headers()),
            )
            .into());
        }
        Err(StreamableHttpError::UnexpectedServerResponse(
            format!("HTTP {status}").into(),
        ))
    }

    async fn get_stream(
        &self,
        uri: Arc<str>,
        session: Option<Arc<str>>,
        last: Option<String>,
        token: Option<String>,
        headers: HashMap<HeaderName, HeaderValue>,
    ) -> Result<BoxStream<'static, Result<Sse, sse_stream::Error>>, HttpError> {
        self.get_stream_with_max_sse_event_size(uri, session, last, token, headers, MAX_BODY)
            .await
    }

    async fn get_stream_with_max_sse_event_size(
        &self,
        uri: Arc<str>,
        session: Option<Arc<str>>,
        last: Option<String>,
        token: Option<String>,
        headers: HashMap<HeaderName, HeaderValue>,
        limit: usize,
    ) -> Result<BoxStream<'static, Result<Sse, sse_stream::Error>>, HttpError> {
        let mut request = self
            .0
            .get(uri.as_ref())
            .header("accept", "text/event-stream, application/json");
        request = apply_forwarded_headers(request, headers)?;
        let has_session = session.is_some();
        if let Some(session) = session {
            request = request.header("mcp-session-id", session.as_ref());
        }
        if let Some(last) = last {
            request = request.header("last-event-id", last);
        }
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        let response = request.send().await?;
        let status = response.status();
        let challenge = response
            .headers()
            .get(WWW_AUTHENTICATE)
            .and_then(|h| h.to_str().ok());
        if status == StatusCode::METHOD_NOT_ALLOWED {
            return Err(StreamableHttpError::ServerDoesNotSupportSse);
        }
        if status == StatusCode::UNAUTHORIZED {
            return Err(StreamableHttpError::AuthRequired(AuthRequiredError::new(
                challenge.unwrap_or("Bearer").to_owned(),
            )));
        }
        if status == StatusCode::FORBIDDEN {
            return Err(StreamableHttpError::InsufficientScope(
                InsufficientScopeError::new(
                    challenge.unwrap_or("Bearer").to_owned(),
                    challenge.and_then(extract_scope_from_header),
                ),
            ));
        }
        if has_session && status == StatusCode::NOT_FOUND {
            return Err(StreamableHttpError::SessionExpired);
        }
        if status.is_redirection() {
            return Err(StreamableHttpError::UnexpectedServerResponse(
                format!("HTTP {status} redirect").into(),
            ));
        }
        if status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error() {
            return Err(HttpStatusError::new(
                status.as_u16(),
                bounded_retry_after(response.headers()),
            )
            .into());
        }
        if !status.is_success() {
            return Err(StreamableHttpError::UnexpectedServerResponse(
                format!("HTTP {status}").into(),
            ));
        }
        let media_type = response_media_type(response.headers()).map(str::to_owned);
        if !media_type.as_deref().is_some_and(|ct| {
            ct.eq_ignore_ascii_case("text/event-stream")
                || ct.eq_ignore_ascii_case("application/json")
        }) {
            return Err(StreamableHttpError::UnexpectedContentType(media_type));
        }
        Ok(bounded_sse_stream(response, limit))
    }
}

/// Fail-closed OAuth transport client with single-flight + cross-process token refresh deduplication.
#[derive(Clone)]
pub(super) struct SafeOAuthHttpClient {
    http_client: BoundedHttpClient,
    auth_manager: Arc<Mutex<AuthorizationManager>>,
    lock_identity: Option<String>,
}

impl SafeOAuthHttpClient {
    pub(super) fn new(
        http_client: BoundedHttpClient,
        auth_manager: Arc<Mutex<AuthorizationManager>>,
        lock_identity: Option<String>,
    ) -> Self {
        Self {
            http_client,
            auth_manager,
            lock_identity,
        }
    }

    pub(super) fn raw_client(&self) -> &reqwest::Client {
        &self.http_client.0
    }

    pub(super) async fn call_with_safe_refresh<T, F, Fut>(
        &self,
        auth_token: Option<String>,
        call: F,
    ) -> Result<T, HttpError>
    where
        F: Fn(Option<String>) -> Fut,
        Fut: std::future::Future<Output = Result<T, HttpError>>,
    {
        let sent_token = if let Some(token) = auth_token {
            token
        } else {
            let manager = self.auth_manager.lock().await;
            manager
                .get_access_token()
                .await
                .map_err(StreamableHttpError::from)?
        };
        match call(Some(sent_token.clone())).await {
            Err(StreamableHttpError::AuthRequired(challenge)) => {
                let fresh_token = {
                    let _process_lock = if let Some(identity) = &self.lock_identity {
                        Some(
                            crate::desktop_mcp::remote::acquire_oauth_refresh_lock(identity)
                                .await
                                .map_err(|error| {
                                    StreamableHttpError::Auth(AuthError::CredentialStoreError(
                                        error.to_string(),
                                    ))
                                })?,
                        )
                    } else {
                        None
                    };
                    let mut manager = self.auth_manager.lock().await;
                    // Re-read the credential store after acquiring the cross-process lock:
                    // another process may have already rotated the refresh token.
                    if self.lock_identity.is_some() {
                        let _ = manager.initialize_from_store().await;
                    }
                    match manager.get_access_token().await {
                        Ok(current) if current != sent_token => current,
                        Ok(_) => match manager.refresh_token().await {
                            Ok(refreshed) => serde_json::to_value(&refreshed)
                                .ok()
                                .and_then(|value| {
                                    value
                                        .get("access_token")
                                        .and_then(serde_json::Value::as_str)
                                        .map(str::to_owned)
                                })
                                .ok_or_else(|| {
                                    StreamableHttpError::Auth(AuthError::InternalError(
                                        "missing access_token in refreshed OAuth response".into(),
                                    ))
                                })?,
                            Err(
                                AuthError::AuthorizationRequired
                                | AuthError::TokenRefreshRejected(_),
                            ) => {
                                return Err(StreamableHttpError::Auth(
                                    AuthError::AuthorizationRequired,
                                ));
                            }
                            Err(error) => return Err(StreamableHttpError::Auth(error)),
                        },
                        Err(error) => return Err(StreamableHttpError::Auth(error)),
                    }
                };
                if fresh_token == sent_token {
                    Err(StreamableHttpError::AuthRequired(challenge))
                } else {
                    call(Some(fresh_token)).await
                }
            }
            result => result,
        }
    }
}

impl StreamableHttpClient for SafeOAuthHttpClient {
    type Error = reqwest::Error;

    async fn post_message(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session: Option<Arc<str>>,
        token: Option<String>,
        headers: HashMap<HeaderName, HeaderValue>,
    ) -> Result<StreamableHttpPostResponse, HttpError> {
        self.call_with_safe_refresh(token, |token| {
            self.http_client.post_message(
                uri.clone(),
                message.clone(),
                session.clone(),
                token,
                headers.clone(),
            )
        })
        .await
    }

    async fn post_message_with_max_sse_event_size(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session: Option<Arc<str>>,
        token: Option<String>,
        headers: HashMap<HeaderName, HeaderValue>,
        limit: usize,
    ) -> Result<StreamableHttpPostResponse, HttpError> {
        self.call_with_safe_refresh(token, |token| {
            self.http_client.post_message_with_max_sse_event_size(
                uri.clone(),
                message.clone(),
                session.clone(),
                token,
                headers.clone(),
                limit,
            )
        })
        .await
    }

    async fn delete_session(
        &self,
        uri: Arc<str>,
        session: Arc<str>,
        token: Option<String>,
        headers: HashMap<HeaderName, HeaderValue>,
    ) -> Result<(), HttpError> {
        self.call_with_safe_refresh(token, |token| {
            self.http_client
                .delete_session(uri.clone(), session.clone(), token, headers.clone())
        })
        .await
    }

    async fn get_stream(
        &self,
        uri: Arc<str>,
        session: Option<Arc<str>>,
        last: Option<String>,
        token: Option<String>,
        headers: HashMap<HeaderName, HeaderValue>,
    ) -> Result<BoxStream<'static, Result<Sse, sse_stream::Error>>, HttpError> {
        self.call_with_safe_refresh(token, |token| {
            self.http_client.get_stream(
                uri.clone(),
                session.clone(),
                last.clone(),
                token,
                headers.clone(),
            )
        })
        .await
    }

    async fn get_stream_with_max_sse_event_size(
        &self,
        uri: Arc<str>,
        session: Option<Arc<str>>,
        last: Option<String>,
        token: Option<String>,
        headers: HashMap<HeaderName, HeaderValue>,
        limit: usize,
    ) -> Result<BoxStream<'static, Result<Sse, sse_stream::Error>>, HttpError> {
        self.call_with_safe_refresh(token, |token| {
            self.http_client.get_stream_with_max_sse_event_size(
                uri.clone(),
                session.clone(),
                last.clone(),
                token,
                headers.clone(),
                limit,
            )
        })
        .await
    }
}
