//! Fail-closed, provider-modular secure inference for Axiom applications.
//!
//! Applications receive only fully established [`VerifiedSession`] values.
//! Provider-specific attestation and E2EE remain behind [`SecureProvider`].

mod catalog;
mod client;
mod config;
mod error;
mod http;
mod image_overflow;
mod lease;
mod near_budget;
mod provider;
mod providers;
mod relay;
mod request;
mod security;
mod vision;

pub use client::SecureClient;
pub use config::{EndpointPolicy, NativeClientKind, SecureClientConfig, SecureClientLimits};
pub use error::{INSUFFICIENT_CREDIT_MESSAGE, Result, SecureClientError, SecureErrorCode};
pub use http::local_relay_ca_pem;
pub use near_budget::{NEAR_REQUEST_BUDGET_BYTES, near_request_bytes};
pub use provider::{ProviderRegistry, SecureProvider, VerifiedSession};
pub use providers::direct::{
    IMAGE_MODEL as ASTREAAI_IMAGE_MODEL, MODEL as ASTREAAI_QWEN_MODEL,
    VIDEO_MODEL as ASTREAAI_VIDEO_MODEL,
};
pub use providers::direct_config::{SharedDirectConfig, capabilities_of as direct_capabilities_of};
pub use providers::images::GeneratedImage;
pub use providers::pool::{PoolClientConfig, PoolOffering};
pub use providers::videos::GeneratedVideo;
pub use security::{EvidenceCheck, EvidenceClaim, SecurityEvidence, SecurityState, TrustPolicy};
pub use vision::{MAX_VISION_BYTES, VisionCache, prepare_vision_request, vision_image};

/// Select the application's bundled model policy from an exact native model ID.
#[must_use]
pub fn is_uncensored_model(model_id: &str) -> bool {
    model_id == providers::direct::MODEL
}

/// Cryptographic helpers for the deterministic process-level fixture.
///
/// This module is absent from production builds. It exists so integration
/// tests can act as an independent encrypted provider without duplicating the
/// protocol implementation in the proxy crate.
#[cfg(feature = "test-fixture")]
pub mod test_support;

use std::sync::Arc;

use secrecy::{ExposeSecret, SecretString};

pub use axiom_pool_client::{AccountCredentialSource, AuthenticationRejected};

/// An upstream credential whose debug representation is always redacted.
#[derive(Clone)]
pub struct ApiCredential {
    value: Arc<SecretString>,
    pool_source: Option<Arc<dyn AccountCredentialSource>>,
}

impl ApiCredential {
    #[must_use]
    pub fn new(value: impl Into<Box<str>>) -> Self {
        Self {
            value: Arc::new(SecretString::new(value.into())),
            pool_source: None,
        }
    }

    #[must_use]
    pub fn with_pool_source(mut self, source: Arc<dyn AccountCredentialSource>) -> Self {
        self.pool_source = Some(source);
        self
    }

    #[must_use]
    pub(crate) fn expose(&self) -> &str {
        self.value.expose_secret()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.expose().is_empty()
    }
}

impl std::fmt::Debug for ApiCredential {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("ApiCredential([REDACTED])")
    }
}

#[cfg(test)]
mod tests {
    use super::ApiCredential;

    #[test]
    fn bundled_model_policy_matches_only_the_exact_installed_model_id() {
        for (model, expected) in [
            ("direct:qwen3.8-27b", true),
            ("direct:qwen3.8-27b-extra", false),
            ("near:qwen3.8-27b", false),
            ("uncensored", false),
            ("", false),
        ] {
            assert_eq!(super::is_uncensored_model(model), expected, "{model}");
        }
    }

    #[test]
    fn credential_debug_is_redacted() {
        let credential = ApiCredential::new("axm_private_value");
        assert!(!credential.is_empty());
        let debug = format!("{credential:?}");
        assert!(!debug.contains("axm_private_value"));
        assert!(debug.contains("REDACTED"));
    }
}
