//! Hardened legacy HTTP+SSE (`2024-11-05`) MCP transport fallback.
//!
//! Preserves every Axiom security invariant:
//! - HTTPS (or loopback HTTP) only, no redirects, no automatic retries
//! - Strict same-origin validation on the SSE-advertised `endpoint` POST URI
//! - 1 MiB SSE event cap and 64 KiB error-body cap before parsing
//! - Custom + write-only secret headers and single-flight/cross-process OAuth refresh

use std::{collections::HashMap, sync::Arc, time::Duration};

use futures::StreamExt as _;
use reqwest::{
    StatusCode,
    header::{HeaderName, HeaderValue, WWW_AUTHENTICATE},
};
use rmcp::{
    RoleClient,
    model::{ClientJsonRpcMessage, ServerJsonRpcMessage},
    transport::{
        Transport,
        streamable_http_client::{
            AuthRequiredError, HttpStatusError, InsufficientScopeError, StreamableHttpError,
        },
    },
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use url::Url;

use super::http::{
    BoundedHttpClient, MAX_BODY, MAX_ERROR_BODY, SafeOAuthHttpClient, apply_forwarded_headers,
    bounded_sse_stream, extract_scope_from_header,
};

type HttpError = StreamableHttpError<reqwest::Error>;

#[derive(Clone)]
pub(super) enum LegacySseAuth {
    None,
    Bearer(String),
    OAuth(SafeOAuthHttpClient),
}

/// Validate a legacy SSE `endpoint` event payload against the configured base URL.
///
/// Legacy MCP servers routinely include a `?sessionId=...` query parameter on
/// the advertised POST endpoint, so query strings are permitted on the resolved
/// endpoint, while scheme, host, and port must strictly match the configured
/// base origin and credentials/fragments/control characters remain forbidden.
pub(super) fn resolve_same_origin_endpoint(base: &Url, raw_endpoint: &str) -> Result<Url, String> {
    let trimmed = raw_endpoint.trim();
    if trimmed.is_empty() || trimmed.len() > 4096 || trimmed.chars().any(char::is_control) {
        return Err("legacy SSE endpoint URI is empty or malformed".into());
    }
    let resolved = base
        .join(trimmed)
        .map_err(|_| "legacy SSE advertised an invalid endpoint URI".to_owned())?;
    if !resolved.username().is_empty()
        || resolved.password().is_some()
        || resolved.fragment().is_some()
    {
        return Err("legacy SSE endpoint URI cannot contain credentials or fragments".into());
    }
    if resolved.scheme() != base.scheme()
        || resolved.host() != base.host()
        || resolved.port_or_known_default() != base.port_or_known_default()
    {
        return Err(
            "legacy SSE endpoint URI must share the exact origin of the configured MCP URL".into(),
        );
    }
    Ok(resolved)
}

pub(super) struct LegacySseTransport {
    client: reqwest::Client,
    auth: LegacySseAuth,
    post_url: Arc<str>,
    custom_headers: HashMap<HeaderName, HeaderValue>,
    rx: mpsc::Receiver<ServerJsonRpcMessage>,
    cancel: CancellationToken,
    reader_task: Option<tokio::task::JoinHandle<()>>,
}

impl LegacySseTransport {
    pub(super) async fn connect(
        base_url: &Url,
        http: BoundedHttpClient,
        auth: LegacySseAuth,
        custom_headers: HashMap<HeaderName, HeaderValue>,
        startup_timeout: Duration,
        cancellation: &CancellationToken,
    ) -> Result<Self, HttpError> {
        let client = match &auth {
            LegacySseAuth::OAuth(oauth) => oauth.raw_client().clone(),
            _ => http.0.clone(),
        };
        let uri = base_url.as_str().to_owned();
        let headers_for_get = custom_headers.clone();
        let get_response = match &auth {
            LegacySseAuth::OAuth(oauth) => {
                oauth
                    .call_with_safe_refresh(None, |token| {
                        open_sse_stream(client.clone(), uri.clone(), token, headers_for_get.clone())
                    })
                    .await?
            }
            LegacySseAuth::Bearer(token) => {
                open_sse_stream(client.clone(), uri, Some(token.clone()), headers_for_get).await?
            }
            LegacySseAuth::None => {
                open_sse_stream(client.clone(), uri, None, headers_for_get).await?
            }
        };

        let mut sse_stream = bounded_sse_stream(get_response, MAX_BODY);
        let endpoint_url = tokio::select! {
            biased;
            () = cancellation.cancelled() => {
                return Err(StreamableHttpError::TransportChannelClosed);
            }
            result = tokio::time::timeout(startup_timeout, async {
                while let Some(event) = sse_stream.next().await {
                    let event = event.map_err(|_| {
                        StreamableHttpError::UnexpectedServerResponse(
                            "legacy SSE stream closed or sent an oversized event before advertising an endpoint".into(),
                        )
                    })?;
                    let event_name = event.event.as_deref().unwrap_or("message");
                    if event_name == "endpoint" {
                        let data = event.data.unwrap_or_default();
                        return resolve_same_origin_endpoint(base_url, &data).map_err(|msg| {
                            StreamableHttpError::UnexpectedServerResponse(msg.into())
                        });
                    }
                }
                Err(StreamableHttpError::UnexpectedServerResponse(
                    "legacy SSE stream ended without advertising a message endpoint".into(),
                ))
            }) => {
                result.map_err(|_| {
                    StreamableHttpError::UnexpectedServerResponse(
                        "timed out waiting for legacy SSE endpoint event".into(),
                    )
                })??
            }
        };

        let (tx, rx) = mpsc::channel(256);
        // The stream belongs to the connection, not to the turn that opened it.
        let cancel = CancellationToken::new();
        let task_cancel = cancel.clone();
        let reader_task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    () = task_cancel.cancelled() => break,
                    next = sse_stream.next() => {
                        let Some(item) = next else {
                            break;
                        };
                        let Ok(event) = item else {
                            break;
                        };
                        let event_name = event.event.as_deref().unwrap_or("message");
                        if event_name != "message" {
                            continue;
                        }
                        let Some(data) = event.data else {
                            continue;
                        };
                        if data.trim().is_empty() {
                            continue;
                        }
                        match serde_json::from_str::<ServerJsonRpcMessage>(&data) {
                            Ok(message) => {
                                if tx.send(message).await.is_err() {
                                    break;
                                }
                            }
                            Err(error) => {
                                tracing::debug!(%error, "ignoring malformed JSON-RPC frame on legacy SSE stream");
                            }
                        }
                    }
                }
            }
        });

        Ok(Self {
            client,
            auth,
            post_url: Arc::from(endpoint_url.as_str()),
            custom_headers,
            rx,
            cancel,
            reader_task: Some(reader_task),
        })
    }
}

async fn open_sse_stream(
    client: reqwest::Client,
    uri: String,
    token: Option<String>,
    headers: HashMap<HeaderName, HeaderValue>,
) -> Result<reqwest::Response, HttpError> {
    let mut request = client.get(&uri).header("accept", "text/event-stream");
    request = apply_forwarded_headers(request, headers)?;
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    let response = request.send().await?;
    check_http_status(&response, true)?;
    let content_type = response
        .headers()
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .map(str::trim);
    if !content_type.is_some_and(|ct| ct.eq_ignore_ascii_case("text/event-stream")) {
        return Err(StreamableHttpError::UnexpectedContentType(
            content_type.map(str::to_owned),
        ));
    }
    Ok(response)
}

async fn post_legacy_message(
    client: reqwest::Client,
    uri: Arc<str>,
    message: ClientJsonRpcMessage,
    token: Option<String>,
    headers: HashMap<HeaderName, HeaderValue>,
) -> Result<(), HttpError> {
    let mut request = client
        .post(uri.as_ref())
        .header("accept", "application/json, text/event-stream");
    request = apply_forwarded_headers(request, headers)?;
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    let response = request.json(&message).send().await?;
    check_http_status(&response, false)?;
    // Drain at most MAX_ERROR_BODY so keep-alive connections can be reused without unbounded reads.
    let mut bytes = 0usize;
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk?;
        bytes = bytes.saturating_add(chunk.len());
        if bytes > MAX_ERROR_BODY {
            break;
        }
    }
    Ok(())
}

fn check_http_status(response: &reqwest::Response, is_sse_get: bool) -> Result<(), HttpError> {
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
    if status.is_redirection() {
        return Err(StreamableHttpError::UnexpectedServerResponse(
            format!("HTTP {status} redirect").into(),
        ));
    }
    if status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error() {
        return Err(HttpStatusError::new(status.as_u16(), None).into());
    }
    if is_sse_get && status == StatusCode::METHOD_NOT_ALLOWED {
        return Err(StreamableHttpError::ServerDoesNotSupportSse);
    }
    if !status.is_success() {
        return Err(StreamableHttpError::UnexpectedServerResponse(
            format!("HTTP {status}").into(),
        ));
    }
    Ok(())
}

impl Transport<RoleClient> for LegacySseTransport {
    type Error = HttpError;

    fn send(
        &mut self,
        item: ClientJsonRpcMessage,
    ) -> impl std::future::Future<Output = Result<(), Self::Error>> + Send + 'static {
        let client = self.client.clone();
        let auth = self.auth.clone();
        let post_url = Arc::clone(&self.post_url);
        let headers = self.custom_headers.clone();
        async move {
            match auth {
                LegacySseAuth::OAuth(oauth) => {
                    oauth
                        .call_with_safe_refresh(None, |token| {
                            post_legacy_message(
                                client.clone(),
                                Arc::clone(&post_url),
                                item.clone(),
                                token,
                                headers.clone(),
                            )
                        })
                        .await
                }
                LegacySseAuth::Bearer(token) => {
                    post_legacy_message(client, post_url, item, Some(token), headers).await
                }
                LegacySseAuth::None => {
                    post_legacy_message(client, post_url, item, None, headers).await
                }
            }
        }
    }

    async fn receive(&mut self) -> Option<ServerJsonRpcMessage> {
        self.rx.recv().await
    }

    async fn close(&mut self) -> Result<(), Self::Error> {
        self.cancel.cancel();
        if let Some(task) = self.reader_task.take() {
            let _ = tokio::time::timeout(Duration::from_secs(1), task).await;
        }
        Ok(())
    }
}

impl Drop for LegacySseTransport {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_sse_endpoint_requires_exact_same_origin() {
        let base = Url::parse("https://mcp.example.com:8443/sse").expect("base");
        let relative = resolve_same_origin_endpoint(&base, "/messages?sessionId=abc-123")
            .expect("relative endpoint");
        assert_eq!(
            relative.as_str(),
            "https://mcp.example.com:8443/messages?sessionId=abc-123"
        );
        let absolute_same =
            resolve_same_origin_endpoint(&base, "https://mcp.example.com:8443/post?id=1")
                .expect("same origin");
        assert_eq!(
            absolute_same.as_str(),
            "https://mcp.example.com:8443/post?id=1"
        );

        for bad in [
            "",
            "https://evil.example.com/messages",
            "http://mcp.example.com:8443/messages",
            "https://mcp.example.com:9443/messages",
            "https://169.254.169.254/latest/meta-data",
            "https://user:pass@mcp.example.com:8443/messages",
            "/messages#fragment",
            "/messages\r\nX-Injected: 1",
        ] {
            assert!(
                resolve_same_origin_endpoint(&base, bad).is_err(),
                "{bad} must be rejected"
            );
        }
    }
}
