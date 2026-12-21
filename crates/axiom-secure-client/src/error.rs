use axiom_inference::ProviderFailureKind;

pub type Result<T> = std::result::Result<T, SecureClientError>;

pub const INSUFFICIENT_CREDIT_MESSAGE: &str =
    "Insufficient balance. Top up your AstreaAI balance to continue.";

const fn balance_detail(kind: ProviderFailureKind, detail: &'static str) -> &'static str {
    match kind {
        ProviderFailureKind::InsufficientCredit => INSUFFICIENT_CREDIT_MESSAGE,
        _ => detail,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SecureErrorCode {
    Configuration,
    Authentication,
    InsufficientCredit,
    RateLimited,
    TrialCapacity,
    FreeLifetimeImageLimit,
    FreeLifetimeVideoLimit,
    FreeConcurrentChatLimit,
    FreeConcurrentImageLimit,
    FreeConcurrentVideoLimit,
    FreeMediaTierRequired,
    ConcurrentChatLimit,
    ConcurrentImageLimit,
    ConcurrentVideoLimit,
    ModelUnavailable,
    CapabilityMismatch,
    AttestationUnavailable,
    AttestationRejected,
    OutdatedTee,
    AttestationExpired,
    AttestationKeyChanged,
    ProtocolUnsupported,
    SessionNotAccepted,
    ReceiptUnavailable,
    InvalidRequest,
    /// Authenticated, explicit rejection before generation for context size.
    ContextLengthExceeded,
    InvalidResponse,
    Cancelled,
    Transient,
    StreamTimeout,
    StreamInterrupted,
    ResponseTooLarge,
    ProviderDisconnected,
}

impl SecureErrorCode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Configuration => "CONFIGURATION_ERROR",
            Self::Authentication => "AUTHENTICATION_FAILED",
            Self::InsufficientCredit => "INSUFFICIENT_CREDIT",
            Self::RateLimited => "RATE_LIMITED",
            Self::TrialCapacity => "TRIAL_CAPACITY",
            Self::FreeLifetimeImageLimit => "FREE_LIFETIME_IMAGE_LIMIT",
            Self::FreeLifetimeVideoLimit => "FREE_LIFETIME_VIDEO_LIMIT",
            Self::FreeConcurrentChatLimit => "FREE_CONCURRENT_CHAT_LIMIT",
            Self::FreeConcurrentImageLimit => "FREE_CONCURRENT_IMAGE_LIMIT",
            Self::FreeConcurrentVideoLimit => "FREE_CONCURRENT_VIDEO_LIMIT",
            Self::FreeMediaTierRequired => "FREE_MEDIA_TIER_REQUIRED",
            Self::ConcurrentChatLimit => "CONCURRENT_CHAT_LIMIT",
            Self::ConcurrentImageLimit => "CONCURRENT_IMAGE_LIMIT",
            Self::ConcurrentVideoLimit => "CONCURRENT_VIDEO_LIMIT",
            Self::ModelUnavailable => "MODEL_UNAVAILABLE",
            Self::CapabilityMismatch => "CAPABILITY_MISMATCH",
            Self::AttestationUnavailable => "ATTESTATION_UNAVAILABLE",
            Self::AttestationRejected => "ATTESTATION_REJECTED",
            Self::OutdatedTee => "PROVIDER_TDX_OUT_OF_DATE",
            Self::AttestationExpired => "ATTESTATION_EXPIRED",
            Self::AttestationKeyChanged => "ATTESTATION_KEY_CHANGED",
            Self::ProtocolUnsupported => "PROTOCOL_UNSUPPORTED",
            Self::SessionNotAccepted => "SESSION_NOT_ACCEPTED",
            Self::ReceiptUnavailable => "RECEIPT_UNAVAILABLE",
            Self::InvalidRequest => "INVALID_REQUEST",
            Self::ContextLengthExceeded => "CONTEXT_LENGTH_EXCEEDED",
            Self::InvalidResponse => "INVALID_RESPONSE",
            Self::Cancelled => "CANCELLED",
            Self::Transient => "TRANSIENT_FAILURE",
            Self::StreamTimeout => "STREAM_TIMEOUT",
            Self::StreamInterrupted => "STREAM_INTERRUPTED",
            Self::ResponseTooLarge => "RESPONSE_TOO_LARGE",
            Self::ProviderDisconnected => "PROVIDER_DISCONNECTED",
        }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("{kind:?}: {safe_detail}")]
pub struct SecureClientError {
    kind: ProviderFailureKind,
    code: SecureErrorCode,
    safe_detail: &'static str,
    retryable: bool,
    retry_at: Option<i64>,
}

impl SecureClientError {
    pub(crate) fn trial_capacity(retry_at: Option<i64>) -> Self {
        Self::with_code(
            ProviderFailureKind::RateLimited,
            SecureErrorCode::TrialCapacity,
            "Free trials are currently at capacity. Please try again later.",
            true,
        )
        .with_retry_at(retry_at.filter(|at| (1..=253_402_300_799).contains(at)))
    }

    pub(crate) fn concurrency_limit(operation: axiom_pool_client::ConcurrencyOperation) -> Self {
        use axiom_pool_client::ConcurrencyOperation;
        let (code, detail) = match operation {
            ConcurrencyOperation::Chat => (
                SecureErrorCode::ConcurrentChatLimit,
                "Concurrent chat limit reached for your plan. Wait for a chat to finish before starting another.",
            ),
            ConcurrencyOperation::Image => (
                SecureErrorCode::ConcurrentImageLimit,
                "Concurrent image generation limit reached for your plan. Wait for one to finish before starting another.",
            ),
            ConcurrencyOperation::Video => (
                SecureErrorCode::ConcurrentVideoLimit,
                "Concurrent video generation limit reached for your plan. Wait for one to finish before starting another.",
            ),
        };
        Self::with_code(ProviderFailureKind::RateLimited, code, detail, false)
    }

    pub(crate) fn free_tier_limit(code: SecureErrorCode) -> Self {
        let detail = match code {
            SecureErrorCode::FreeLifetimeImageLimit => {
                "Free plan limit reached: up to 10 images per free account. Upgrade your plan to continue."
            }
            SecureErrorCode::FreeLifetimeVideoLimit => {
                "Free plan limit reached: up to 4 videos per free account. Upgrade your plan to continue."
            }
            SecureErrorCode::FreeConcurrentChatLimit => {
                "Free plan concurrency limit reached: up to 2 concurrent chats at a time. Wait for a chat to finish or upgrade your plan."
            }
            SecureErrorCode::FreeConcurrentImageLimit => {
                "Free plan concurrency limit reached: up to 2 concurrent image generations at a time. Wait for one to finish or upgrade your plan."
            }
            SecureErrorCode::FreeConcurrentVideoLimit => {
                "Free plan concurrency limit reached: up to 1 concurrent video generation at a time. Wait for it to finish or upgrade your plan."
            }
            SecureErrorCode::FreeMediaTierRequired => {
                "Free accounts are limited to Fast image generation and up to 5-second videos. Upgrade your plan to continue."
            }
            _ => "Free plan limit reached. Upgrade your plan to continue.",
        };
        Self::with_code(ProviderFailureKind::RateLimited, code, detail, false)
    }

    #[must_use]
    pub const fn new(kind: ProviderFailureKind, safe_detail: &'static str) -> Self {
        Self {
            kind,
            code: default_code(kind),
            safe_detail: balance_detail(kind, safe_detail),
            retryable: default_retryable(kind),
            retry_at: None,
        }
    }

    #[must_use]
    pub const fn with_code(
        kind: ProviderFailureKind,
        code: SecureErrorCode,
        safe_detail: &'static str,
        retryable: bool,
    ) -> Self {
        Self {
            kind,
            code,
            safe_detail: balance_detail(kind, safe_detail),
            retryable,
            retry_at: None,
        }
    }

    #[must_use]
    pub const fn kind(&self) -> ProviderFailureKind {
        self.kind
    }

    #[must_use]
    pub const fn safe_detail(&self) -> &'static str {
        self.safe_detail
    }

    #[must_use]
    pub const fn code(&self) -> SecureErrorCode {
        self.code
    }

    #[must_use]
    pub const fn retryable(&self) -> bool {
        self.retryable
    }

    #[must_use]
    pub const fn retry_at(&self) -> Option<i64> {
        self.retry_at
    }

    pub(crate) fn with_retry_at(mut self, retry_at: Option<i64>) -> Self {
        self.retry_at = retry_at;
        self
    }

    #[must_use]
    pub const fn requires_reattest_and_reencrypt(&self) -> bool {
        matches!(self.code, SecureErrorCode::AttestationKeyChanged)
    }

    pub(crate) const fn configuration(detail: &'static str) -> Self {
        Self::new(ProviderFailureKind::Configuration, detail)
    }

    pub(crate) const fn catalog(detail: &'static str) -> Self {
        Self::new(ProviderFailureKind::InvalidResponse, detail)
    }

    pub(crate) const fn capability(detail: &'static str) -> Self {
        Self::new(ProviderFailureKind::CapabilityMismatch, detail)
    }

    pub(crate) const fn cancelled() -> Self {
        Self::new(ProviderFailureKind::Cancelled, "operation cancelled")
    }

    pub(crate) const fn attestation(detail: &'static str) -> Self {
        Self::new(ProviderFailureKind::AttestationRejected, detail)
    }

    pub(crate) const fn session(detail: &'static str) -> Self {
        Self::new(ProviderFailureKind::SessionEstablishment, detail)
    }
}

const fn default_code(kind: ProviderFailureKind) -> SecureErrorCode {
    match kind {
        ProviderFailureKind::Configuration => SecureErrorCode::Configuration,
        ProviderFailureKind::LocalAuthentication | ProviderFailureKind::Authentication => {
            SecureErrorCode::Authentication
        }
        ProviderFailureKind::InsufficientCredit => SecureErrorCode::InsufficientCredit,
        ProviderFailureKind::RateLimited => SecureErrorCode::RateLimited,
        ProviderFailureKind::ModelUnavailable => SecureErrorCode::ModelUnavailable,
        ProviderFailureKind::CapabilityMismatch => SecureErrorCode::CapabilityMismatch,
        ProviderFailureKind::AttestationUnavailable | ProviderFailureKind::SessionEstablishment => {
            SecureErrorCode::AttestationUnavailable
        }
        ProviderFailureKind::AttestationRejected => SecureErrorCode::AttestationRejected,
        ProviderFailureKind::Encryption | ProviderFailureKind::InvalidRequest => {
            SecureErrorCode::InvalidRequest
        }
        ProviderFailureKind::Decryption | ProviderFailureKind::InvalidResponse => {
            SecureErrorCode::InvalidResponse
        }
        ProviderFailureKind::Transient => SecureErrorCode::Transient,
        ProviderFailureKind::Cancelled => SecureErrorCode::Cancelled,
    }
}

const fn default_retryable(kind: ProviderFailureKind) -> bool {
    matches!(
        kind,
        ProviderFailureKind::RateLimited
            | ProviderFailureKind::AttestationUnavailable
            | ProviderFailureKind::SessionEstablishment
            | ProviderFailureKind::Transient
    )
}
