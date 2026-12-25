use std::path::PathBuf;

/// Stable error categories used across front ends.
#[derive(Debug, thiserror::Error)]
pub enum AxiomError {
    #[error("invalid configuration: {0}")]
    Config(String),
    #[error("invalid state transition: {0}")]
    InvalidTransition(String),
    #[error("session not found: {0}")]
    SessionNotFound(String),
    #[error("permission denied: {0}")]
    PermissionDenied(String),
    #[error("you declined this action; stopped without running it")]
    ApprovalDeclined,
    #[error("operation requires approval: {0}")]
    ApprovalRequired(String),
    #[error("path is outside the workspace: {0}")]
    OutsideWorkspace(PathBuf),
    #[error("provider error: {0}")]
    Provider(String),
    /// Free-trial capacity is full. The message is already written for the user.
    #[error("{0}")]
    TrialCapacity(String),
    /// A conversation could not be summarized. The message is already written for the user.
    #[error("{0}")]
    Compaction(String),
    /// Account hit a free-tier daily or concurrency quota. The message is already written for the user.
    #[error("{0}")]
    FreeTierLimit(String),
    #[error("{message}")]
    SecureProvider {
        kind: axiom_inference::ProviderFailureKind,
        code: &'static str,
        message: &'static str,
    },
    #[error("fetch body exceeds size limit")]
    FetchTooLarge,
    #[error("tool error: {0}")]
    Tool(String),
    #[error("git error: {0}")]
    Git(#[from] git2::Error),
    #[error("storage error: {0}")]
    Storage(String),
    #[error("protocol error: {0}")]
    Protocol(String),
    /// A new sign-in lasts minutes, so one that has already expired means that this
    /// computer's clock is ahead.
    #[error(
        "Your computer's clock is wrong. Set the correct date, time and time zone, then sign in again."
    )]
    ClockAhead,
    #[error("Sign in again before creating an API key.")]
    ApiKeyReauthentication,
    #[error("Sign in to access billing.")]
    BillingAuthentication,
    #[error("You have 5 active invoices. Cancel an invoice to create another.")]
    InvoiceCapacity,
    #[error("Increase the amount or choose another crypto.")]
    CryptoAmountUnavailable,
    #[error("Invoice unavailable. Refresh its status before trying again.")]
    InvoiceUnavailable,
    #[error("The credit card processor is temporarily unavailable.")]
    CardProcessorUnavailable,
    #[error(
        "The plan purchase could not be confirmed. Refresh billing and review your balance and plan details."
    )]
    BalancePlanConflict,
    #[error("operation cancelled")]
    Cancelled,
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

pub type Result<T> = std::result::Result<T, AxiomError>;
