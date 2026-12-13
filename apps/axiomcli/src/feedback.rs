//! Authenticated native feedback and problem report client.
//!
//! Feedback submission is an authenticated account operation backed by short-lived
//! native session tokens (`Bearer axa_...`). Automation API keys (`axm_...`)
//! and raw secrets/feedback text are never logged.

use std::time::Duration;

use reqwest::{Client, StatusCode, Url, header::RETRY_AFTER};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::{
    AxiomError, Result,
    auth::AuthManager,
    billing::{build_account_http_client, read_bounded_bytes, send_with_cancellation},
};

const MAX_FEEDBACK_RESPONSE_BYTES: usize = 64 * 1024;
const MAX_TITLE_CHARS: usize = 120;
const MIN_DESCRIPTION_CHARS: usize = 10;
const MAX_DESCRIPTION_CHARS: usize = 4000;
const MAX_RETRY_AFTER_SECONDS: u64 = 86_400;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FeedbackError {
    Unauthenticated,
    RateLimited { retry_after_seconds: u64 },
    Validation(String),
    Cancelled,
    Unavailable,
}

#[derive(Serialize)]
struct ApiFeedbackDiagnostics {
    #[serde(skip_serializing_if = "Option::is_none")]
    app_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    os: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    arch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    browser_family: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    locale: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    surface_context: Option<String>,
}

#[derive(Serialize)]
struct ApiFeedbackRequest<'a> {
    surface: &'a str,
    category: axiom_acp_extension::FeedbackCategory,
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<&'a str>,
    description: &'a str,
    include_diagnostics: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    diagnostics: Option<ApiFeedbackDiagnostics>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ApiFeedbackResponse {
    id: String,
    status: String,
}

#[derive(Deserialize)]
struct ApiRateLimitDetail {
    retry_after_seconds: Option<u64>,
}

#[derive(Deserialize)]
struct ApiErrorEnvelope {
    detail: Option<ApiRateLimitDetail>,
}

#[derive(Clone, Debug)]
pub struct FeedbackClient {
    auth: AuthManager,
    client: Client,
    api_base_url: Url,
}

impl FeedbackClient {
    pub fn new(api_base_url: &str, auth: AuthManager, timeout: Duration) -> Result<Self> {
        let (client, api_base_url) =
            build_account_http_client(api_base_url, timeout, "feedback", true)?;
        Ok(Self {
            auth,
            client,
            api_base_url,
        })
    }

    fn endpoint(&self, path: &str) -> String {
        self.api_base_url
            .join(path)
            .expect("feedback API path must join cleanly")
            .to_string()
    }

    pub async fn submit(
        &self,
        surface: &str,
        request: &axiom_acp_extension::FeedbackSubmitRequest,
        host_diagnostics: Option<axiom_acp_extension::FeedbackDiagnostics>,
        cancellation: &CancellationToken,
    ) -> std::result::Result<axiom_acp_extension::FeedbackSubmitResponse, FeedbackError> {
        if !matches!(surface, "desktop" | "cli") {
            return Err(FeedbackError::Validation("Invalid client surface.".into()));
        }
        let clean_title = request
            .title
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        if let Some(title) = clean_title
            && (title.chars().count() > MAX_TITLE_CHARS || title.chars().any(char::is_control))
        {
            return Err(FeedbackError::Validation(
                "Feedback summary must be 120 characters or fewer.".into(),
            ));
        }
        let clean_description = request.description.trim();
        let desc_len = clean_description.chars().count();
        if !(MIN_DESCRIPTION_CHARS..=MAX_DESCRIPTION_CHARS).contains(&desc_len) {
            return Err(FeedbackError::Validation(
                "Please enter between 10 and 4000 characters.".into(),
            ));
        }

        let diagnostics = if request.include_diagnostics {
            sanitize_diagnostics(host_diagnostics.as_ref().or(request.diagnostics.as_ref()))
        } else {
            None
        };

        let lease = self
            .auth
            .access_token_for_account_operation(cancellation)
            .await
            .map_err(|error| map_auth_error(&error))?;

        let payload = ApiFeedbackRequest {
            surface,
            category: request.category,
            title: clean_title,
            description: clean_description,
            include_diagnostics: request.include_diagnostics,
            diagnostics,
        };

        let response = send_with_cancellation(
            self.client
                .post(self.endpoint("/api/v1/feedback"))
                .bearer_auth(lease.expose_for_authorization())
                .json(&payload),
            cancellation,
            "feedback",
        )
        .await
        .map_err(|error| match error {
            AxiomError::Cancelled => FeedbackError::Cancelled,
            _ => FeedbackError::Unavailable,
        })?;

        let status = response.status();
        let header_retry = response
            .headers()
            .get(RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.trim().parse::<u64>().ok());

        if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
            return Err(FeedbackError::Unauthenticated);
        }

        if status == StatusCode::TOO_MANY_REQUESTS {
            let body_retry = read_bounded_bytes(
                response,
                cancellation,
                MAX_FEEDBACK_RESPONSE_BYTES,
                "feedback rate limit",
            )
            .await
            .ok()
            .and_then(|bytes| serde_json::from_slice::<ApiErrorEnvelope>(&bytes).ok())
            .and_then(|envelope| envelope.detail)
            .and_then(|detail| detail.retry_after_seconds);
            let retry_after_seconds = body_retry
                .or(header_retry)
                .unwrap_or(60)
                .clamp(1, MAX_RETRY_AFTER_SECONDS);
            return Err(FeedbackError::RateLimited {
                retry_after_seconds,
            });
        }

        if status == StatusCode::BAD_REQUEST || status == StatusCode::UNPROCESSABLE_ENTITY {
            return Err(FeedbackError::Validation(
                "Please check your feedback fields and try again.".into(),
            ));
        }

        if !status.is_success() {
            return Err(FeedbackError::Unavailable);
        }

        let bytes = read_bounded_bytes(
            response,
            cancellation,
            MAX_FEEDBACK_RESPONSE_BYTES,
            "feedback",
        )
        .await
        .map_err(|error| match error {
            AxiomError::Cancelled => FeedbackError::Cancelled,
            _ => FeedbackError::Unavailable,
        })?;
        let accepted = serde_json::from_slice::<ApiFeedbackResponse>(&bytes)
            .map_err(|_| FeedbackError::Unavailable)?;
        if accepted.id.is_empty() || accepted.id.len() > 64 || accepted.status != "queued" {
            return Err(FeedbackError::Unavailable);
        }
        Ok(axiom_acp_extension::FeedbackSubmitResponse {
            id: accepted.id,
            status: accepted.status,
        })
    }
}

fn sanitize_field(value: Option<&str>, max_chars: usize) -> Option<String> {
    let trimmed = value?.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return None;
    }
    let truncated: String = trimmed.chars().take(max_chars).collect();
    Some(truncated)
}

fn sanitize_diagnostics(
    input: Option<&axiom_acp_extension::FeedbackDiagnostics>,
) -> Option<ApiFeedbackDiagnostics> {
    let input = input?;
    let diagnostics = ApiFeedbackDiagnostics {
        app_version: sanitize_field(input.app_version.as_deref(), 40),
        os: sanitize_field(input.os.as_deref(), 40),
        arch: sanitize_field(input.arch.as_deref(), 40),
        browser_family: sanitize_field(input.browser_family.as_deref(), 40),
        locale: sanitize_field(input.locale.as_deref(), 20),
        model_id: sanitize_field(input.model_id.as_deref(), 120),
        error_code: sanitize_field(input.error_code.as_deref(), 80),
        surface_context: sanitize_field(input.surface_context.as_deref(), 80),
    };
    if diagnostics.app_version.is_none()
        && diagnostics.os.is_none()
        && diagnostics.arch.is_none()
        && diagnostics.browser_family.is_none()
        && diagnostics.locale.is_none()
        && diagnostics.model_id.is_none()
        && diagnostics.error_code.is_none()
        && diagnostics.surface_context.is_none()
    {
        return None;
    }
    Some(diagnostics)
}

fn map_auth_error(error: &AxiomError) -> FeedbackError {
    match error {
        AxiomError::Cancelled => FeedbackError::Cancelled,
        AxiomError::InvalidTransition(_)
        | AxiomError::SecureProvider {
            kind:
                axiom_inference::ProviderFailureKind::LocalAuthentication
                | axiom_inference::ProviderFailureKind::Authentication,
            ..
        } => FeedbackError::Unauthenticated,
        _ => FeedbackError::Unavailable,
    }
}

#[cfg(all(test, debug_assertions))]
mod tests {
    use super::*;
    use std::sync::{Arc, RwLock};

    use axum::{
        Json, Router,
        extract::State,
        http::{HeaderMap, HeaderValue, StatusCode as HttpStatus},
        response::{IntoResponse as _, Response as HttpResponse},
        routing::post,
    };
    use serde_json::{Value, json};

    #[derive(Clone)]
    struct ResponseSpec {
        status: u16,
        retry_after: Option<String>,
        body: Value,
    }

    struct MockState {
        captured_requests: RwLock<Vec<Value>>,
        next_response: RwLock<ResponseSpec>,
    }

    struct Fixture {
        client: FeedbackClient,
        state: Arc<MockState>,
        server: tokio::task::JoinHandle<()>,
        _dir: tempfile::TempDir,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            self.server.abort();
        }
    }

    async fn create_login(Json(request): Json<Value>) -> Json<Value> {
        let origin =
            std::env::var("AXIOM_AUTH_URL").unwrap_or_else(|_| "https://auth.axiom.stream".into());
        Json(json!({
            "id": "feedback-test-auth",
            "device_code": "feedback-device-code-with-enough-entropy-123456",
            "user_code": "FB-TEST",
            "state": "feedback-state-with-enough-entropy-1234567890",
            "authorization_url": format!(
                "{}/native/authorize?authorization_id=feedback-test-auth&state=feedback-state-with-enough-entropy-1234567890",
                origin.trim_end_matches('/')
            ),
            "callback_uri": request["callback_uri"],
            "expires_at": (chrono::Utc::now() + chrono::Duration::minutes(5)).to_rfc3339(),
            "interval_seconds": 1
        }))
    }

    async fn exchange_login() -> Json<Value> {
        let expiry = (chrono::Utc::now() + chrono::Duration::days(1)).to_rfc3339();
        Json(json!({
            "status": "complete",
            "token_type": "bearer",
            "access_token": "axa_feedback-test-access-token-with-enough-entropy-123",
            "access_expires_at": expiry,
            "refresh_token": "feedback-refresh-token-with-enough-entropy-123456",
            "refresh_expires_at": expiry,
            "account": {"id": "feedback-test-account", "display_name": null, "avatar_url": null, "verified_email": null, "linked_methods": []},
            "session": {"id": "feedback-test-session", "expires_at": expiry}
        }))
    }

    async fn receive_feedback(
        State(state): State<Arc<MockState>>,
        headers: HeaderMap,
        Json(payload): Json<Value>,
    ) -> HttpResponse {
        assert_eq!(
            headers
                .get("authorization")
                .and_then(|value| value.to_str().ok()),
            Some("Bearer axa_feedback-test-access-token-with-enough-entropy-123")
        );
        state
            .captured_requests
            .write()
            .expect("captured")
            .push(payload);
        let spec = state.next_response.read().expect("spec").clone();
        let status = HttpStatus::from_u16(spec.status).expect("valid status");
        let mut response = (status, Json(spec.body)).into_response();
        if let Some(retry) = spec.retry_after {
            response.headers_mut().insert(
                RETRY_AFTER,
                HeaderValue::from_str(&retry).expect("header value"),
            );
        }
        response
    }

    async fn spawn_fixture(signed_in: bool) -> Fixture {
        let state = Arc::new(MockState {
            captured_requests: RwLock::new(Vec::new()),
            next_response: RwLock::new(ResponseSpec {
                status: 202,
                retry_after: None,
                body: json!({
                    "id": "11111111-1111-4111-8111-111111111111",
                    "status": "queued"
                }),
            }),
        });
        let router = Router::new()
            .route("/api/v1/auth/native/authorizations", post(create_login))
            .route("/api/v1/auth/native/exchange", post(exchange_login))
            .route("/api/v1/feedback", post(receive_feedback))
            .with_state(Arc::clone(&state));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let origin = format!("http://{}", listener.local_addr().expect("addr"));
        let server = tokio::spawn(async move {
            axum::serve(listener, router).await.expect("serve");
        });
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = crate::paths::AxiomPaths::from_roots(
            dir.path().join("config"),
            dir.path().join("data"),
        );
        let auth = AuthManager::new_ephemeral_test(&origin, Duration::from_secs(2), &paths)
            .expect("ephemeral auth");
        if signed_in {
            auth.start_native_login(None)
                .await
                .expect("start login")
                .complete(CancellationToken::new())
                .await
                .expect("complete login");
        }
        let client = FeedbackClient::new(&origin, auth, Duration::from_secs(2)).expect("client");
        Fixture {
            client,
            state,
            server,
            _dir: dir,
        }
    }

    #[tokio::test]
    async fn feedback_client_submits_without_diagnostics_when_not_opted_in() {
        let fixture = spawn_fixture(true).await;
        let request = axiom_acp_extension::FeedbackSubmitRequest {
            category: axiom_acp_extension::FeedbackCategory::Bug,
            title: Some("  Sidebar overlap  ".into()),
            description: "The error banner overlapped the input box.".into(),
            include_diagnostics: false,
            diagnostics: Some(axiom_acp_extension::FeedbackDiagnostics {
                model_id: Some("should-not-be-sent".into()),
                ..Default::default()
            }),
        };
        let response = fixture
            .client
            .submit("desktop", &request, None, &CancellationToken::new())
            .await
            .expect("submit succeeds");
        assert_eq!(response.id, "11111111-1111-4111-8111-111111111111");
        assert_eq!(response.status, "queued");
        let captured = fixture.state.captured_requests.read().expect("captured");
        assert_eq!(captured.len(), 1);
        assert_eq!(captured[0]["surface"], "desktop");
        assert_eq!(captured[0]["category"], "bug");
        assert_eq!(captured[0]["title"], "Sidebar overlap");
        assert_eq!(captured[0]["include_diagnostics"], false);
        assert!(captured[0].get("diagnostics").is_none());
    }

    #[tokio::test]
    async fn feedback_client_maps_429_and_401_and_422_and_signed_out() {
        let signed_out = spawn_fixture(false).await;
        let req = axiom_acp_extension::FeedbackSubmitRequest {
            category: axiom_acp_extension::FeedbackCategory::Other,
            title: None,
            description: "This description is long enough.".into(),
            include_diagnostics: false,
            diagnostics: None,
        };
        assert_eq!(
            signed_out
                .client
                .submit("desktop", &req, None, &CancellationToken::new())
                .await,
            Err(FeedbackError::Unauthenticated)
        );

        let fixture = spawn_fixture(true).await;
        *fixture.state.next_response.write().expect("spec") = ResponseSpec {
            status: 429,
            retry_after: Some("1800".into()),
            body: json!({"detail": {"code": "rate_limited", "retry_after_seconds": 1750}}),
        };
        assert_eq!(
            fixture
                .client
                .submit("desktop", &req, None, &CancellationToken::new())
                .await,
            Err(FeedbackError::RateLimited {
                retry_after_seconds: 1750
            })
        );

        *fixture.state.next_response.write().expect("spec") = ResponseSpec {
            status: 401,
            retry_after: None,
            body: json!({"detail": "invalid token"}),
        };
        assert_eq!(
            fixture
                .client
                .submit("desktop", &req, None, &CancellationToken::new())
                .await,
            Err(FeedbackError::Unauthenticated)
        );

        *fixture.state.next_response.write().expect("spec") = ResponseSpec {
            status: 422,
            retry_after: None,
            body: json!({"detail": "bad request"}),
        };
        assert!(matches!(
            fixture
                .client
                .submit("desktop", &req, None, &CancellationToken::new())
                .await,
            Err(FeedbackError::Validation(_))
        ));
    }
}
