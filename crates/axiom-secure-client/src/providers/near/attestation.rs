use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, anyhow, bail};
use base64::{Engine, engine::general_purpose};
use dcap_qvl::{
    QuoteCollateralV3,
    collateral::CollateralClient,
    http::{HttpClient, HttpResponse},
};
use p384::{
    ecdsa::{Signature, VerifyingKey, signature::Verifier},
    pkcs8::DecodePublicKey,
};
use rand_core::{OsRng, RngCore};
use reqwest::StatusCode;
use serde::{Deserialize, Deserializer, de::Error as _};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use url::Url;
use x509_parser::prelude::*;

use super::crypto::Ed25519PublicKey;
use crate::{
    EndpointPolicy, EvidenceCheck, EvidenceClaim, Result, SecureClientConfig, SecureClientError,
    SecurityEvidence, SecurityState, TrustPolicy,
    http::{bounded_body, pinned_client},
};

const INTEL_PCCS: &str = "https://api.trustedservices.intel.com/";
const NVIDIA_NRAS: &str = "https://nras.attestation.nvidia.com/v3/attest/gpu";
const NVIDIA_JWKS: &str = "https://nras.attestation.nvidia.com/.well-known/jwks.json";
const MAX_WORKER_ATTESTATIONS: usize = 16;

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct AttestationReport {
    #[serde(default)]
    signing_algo: Option<String>,
    #[serde(default)]
    signing_public_key: Option<String>,
    #[serde(default)]
    signing_address: Option<String>,
    #[serde(default)]
    nonce: Option<String>,
    #[serde(default)]
    request_nonce: Option<String>,
    #[serde(default)]
    tls_fingerprint: Option<String>,
    #[serde(default)]
    tls_cert_fingerprint: Option<String>,
    #[serde(default)]
    model_name: Option<String>,
    #[serde(default)]
    intel_quote: Option<String>,
    #[serde(default)]
    dstack_attestation: Option<String>,
    #[serde(default)]
    amd_collateral: Option<Value>,
    #[serde(default)]
    intel_collateral: Option<BundledIntelCollateral>,
    #[serde(default, deserialize_with = "deserialize_json_object")]
    nvidia_payload: Option<Value>,
    #[serde(default)]
    app_compose: Option<String>,
    #[serde(default)]
    info: Option<Value>,
    #[serde(default)]
    tcb_info: Option<Value>,
}

impl AttestationReport {
    fn echoed_nonce(&self) -> Option<&str> {
        self.request_nonce.as_deref().or(self.nonce.as_deref())
    }

    fn tls_fingerprint(&self) -> Option<&str> {
        self.tls_cert_fingerprint
            .as_deref()
            .or(self.tls_fingerprint.as_deref())
    }

    fn model_key(&self) -> Result<Ed25519PublicKey> {
        let primary = self
            .signing_public_key
            .as_deref()
            .or(self.signing_address.as_deref())
            .ok_or_else(|| SecureClientError::attestation("attestation omitted the model key"))?;
        let key = Ed25519PublicKey::from_hex(primary)
            .map_err(|_| SecureClientError::attestation("attestation model key is invalid"))?;
        if let (Some(public), Some(address)) = (&self.signing_public_key, &self.signing_address) {
            let address_key = Ed25519PublicKey::from_hex(address).map_err(|_| {
                SecureClientError::attestation("attestation signing address is invalid")
            })?;
            if key != address_key
                || key
                    != Ed25519PublicKey::from_hex(public).map_err(|_| {
                        SecureClientError::attestation("attestation model key is invalid")
                    })?
            {
                return Err(SecureClientError::attestation(
                    "attestation model key aliases disagree",
                ));
            }
        }
        Ok(key)
    }

    fn workload_manifest(&self) -> Result<String> {
        if let Some(value) = self
            .app_compose
            .as_deref()
            .filter(|value| !value.is_empty())
        {
            return Ok(value.to_owned());
        }
        let info = self.info.as_ref().and_then(parse_json_object);
        let nested = info
            .as_ref()
            .and_then(|object| object.get("tcb_info"))
            .and_then(parse_json_object)
            .or_else(|| self.tcb_info.as_ref().and_then(parse_json_object));
        nested
            .as_ref()
            .and_then(|object| object.get("app_compose"))
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| {
                SecureClientError::attestation("attestation omitted the workload manifest")
            })
    }
}

#[derive(Clone, Debug)]
struct IntelEvidence {
    status: String,
    advisory_ids: Vec<String>,
    mr_td: String,
    compose_hash: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct BundledIntelCollateral {
    pck_crl_issuer_chain: String,
    root_ca_crl: String,
    pck_crl: String,
    tcb_info_issuer_chain: String,
    tcb_info: String,
    tcb_info_signature: String,
    qe_identity_issuer_chain: String,
    qe_identity: String,
    qe_identity_signature: String,
    pck_certificate_chain: Option<String>,
}

impl BundledIntelCollateral {
    fn decode(&self, limit: usize) -> Result<QuoteCollateralV3> {
        let fields = [
            self.pck_crl_issuer_chain.as_str(),
            &self.root_ca_crl,
            &self.pck_crl,
            &self.tcb_info_issuer_chain,
            &self.tcb_info,
            &self.tcb_info_signature,
            &self.qe_identity_issuer_chain,
            &self.qe_identity,
            &self.qe_identity_signature,
            self.pck_certificate_chain.as_deref().unwrap_or_default(),
        ];
        if fields
            .iter()
            .fold(0_usize, |sum, value| sum.saturating_add(value.len()))
            > limit
        {
            return Err(SecureClientError::attestation(
                "Intel collateral exceeds its configured bound",
            ));
        }
        let bytes = |value: &str| {
            hex::decode(value).map_err(|_| {
                SecureClientError::attestation("Intel collateral contains invalid hex")
            })
        };
        Ok(QuoteCollateralV3 {
            pck_crl_issuer_chain: self.pck_crl_issuer_chain.clone(),
            root_ca_crl: bytes(&self.root_ca_crl)?,
            pck_crl: bytes(&self.pck_crl)?,
            tcb_info_issuer_chain: self.tcb_info_issuer_chain.clone(),
            tcb_info: self.tcb_info.clone(),
            tcb_info_signature: bytes(&self.tcb_info_signature)?,
            qe_identity_issuer_chain: self.qe_identity_issuer_chain.clone(),
            qe_identity: self.qe_identity.clone(),
            qe_identity_signature: bytes(&self.qe_identity_signature)?,
            pck_certificate_chain: self.pck_certificate_chain.clone(),
        })
    }
}

#[derive(Clone, Debug)]
pub(crate) struct VerifiedNearAttestation {
    pub(crate) model_key: Ed25519PublicKey,
    pub(crate) response_signing_address: String,
    pub(crate) evidence: SecurityEvidence,
}

#[derive(Debug)]
struct VerifiedWorker {
    key: Ed25519PublicKey,
    tls_fingerprint: [u8; 32],
    manifest: String,
    cpu: WorkerCpu,
    outdated_accepted: bool,
}

#[derive(Debug)]
enum WorkerCpu {
    Intel(IntelEvidence),
    Snp(axiom_direct_verifier::near::Measurements),
}

impl WorkerCpu {
    fn check(&self, replica: Option<usize>) -> EvidenceCheck {
        let (id, label, status) = match self {
            Self::Intel(intel) => ("intel_tdx", "Intel TDX", intel.status.as_str()),
            Self::Snp(_) => ("amd_sev_snp", "AMD SEV-SNP", "verified"),
        };
        if let Some(i) = replica {
            check(
                &format!("worker_{i}_{id}"),
                &format!("Worker {i} ({label})"),
                status,
            )
        } else {
            check(id, label, status)
        }
    }

    fn compose_hash(&self) -> &str {
        match self {
            Self::Intel(intel) => &intel.compose_hash,
            Self::Snp(snp) => &snp.compose_hash,
        }
    }

    fn claims(&self, prefix: &str) -> Vec<EvidenceClaim> {
        let claim = |name: &str, value: &str| EvidenceClaim {
            name: format!("{prefix}{name}"),
            value: value.into(),
        };
        let mut claims = vec![claim("workload_manifest_sha256", self.compose_hash())];
        match self {
            Self::Intel(intel) => claims.extend([
                claim("intel_mr_td", &intel.mr_td),
                claim("intel_advisory_ids", &intel.advisory_ids.join(",")),
            ]),
            Self::Snp(snp) => claims.extend([
                claim("amd_measurement", &snp.measurement),
                claim("dstack_os_image_hash", &snp.os_image_hash),
                claim("dstack_app_id", &snp.app_id),
            ]),
        }
        claims
    }

    fn check_expiry(&self, lease_expires: u64) -> Result<()> {
        if let Self::Snp(snp) = self
            && lease_expires > snp.expires_at
        {
            return Err(SecureClientError::attestation(
                "NEAR lease exceeds AMD collateral validity",
            ));
        }
        Ok(())
    }
}

/// Group protocols repeat the selected worker as their first member.
/// Reject a missing group, substituted selection, or mixed recipient keys
/// before making vendor requests.
fn parse_worker_reports(
    evidence: Value,
    protocol: &str,
    nonce: &[u8; 32],
    model: &str,
) -> Result<Vec<AttestationReport>> {
    if !super::matches_worker_profile(protocol, model) {
        return Err(SecureClientError::attestation(
            "NEAR worker hardware contract does not match model",
        ));
    }
    let group = evidence.get("worker_attestations").cloned();
    let primary: AttestationReport = serde_json::from_value(normalize_report(evidence)?)
        .map_err(|_| SecureClientError::attestation("NEAR worker evidence schema is invalid"))?;
    let reports = if super::is_group_protocol(protocol) {
        let entries = group
            .and_then(|group| group.as_array().cloned())
            .ok_or_else(|| {
                SecureClientError::attestation("NEAR worker attestation group is missing")
            })?;
        if entries.is_empty() || entries.len() > MAX_WORKER_ATTESTATIONS {
            return Err(SecureClientError::attestation(
                "NEAR worker attestation group size is invalid",
            ));
        }
        let reports: Vec<AttestationReport> = entries
            .into_iter()
            .map(|entry| {
                if entry.get("worker_attestations").is_some()
                    || entry.get("model_attestations").is_some()
                {
                    return Err(SecureClientError::attestation(
                        "nested NEAR worker groups are invalid",
                    ));
                }
                serde_json::from_value(entry).map_err(|_| {
                    SecureClientError::attestation("NEAR worker evidence schema is invalid")
                })
            })
            .collect::<Result<_>>()?;
        if reports.first() != Some(&primary) {
            return Err(SecureClientError::attestation(
                "NEAR selected worker disagrees with its group",
            ));
        }
        reports
    } else {
        if group.is_some() {
            return Err(SecureClientError::attestation(
                "NEAR worker group requires an aggregate contract",
            ));
        }
        vec![primary]
    };
    let key = reports[0].model_key()?;
    for report in &reports {
        validate_report_identity(report, nonce, model, "ed25519")?;
        let snp = protocol == super::SNP_GATEWAY_ATTESTATION_PROTOCOL;
        if snp != report.dstack_attestation.is_some()
            || snp != report.amd_collateral.is_some()
            || (snp && (report.intel_quote.is_some() || report.intel_collateral.is_some()))
        {
            return Err(SecureClientError::attestation(
                "NEAR worker CPU evidence disagrees with contract",
            ));
        }
        if report.model_key()? != key {
            return Err(SecureClientError::attestation(
                "NEAR worker group contains a different recipient key",
            ));
        }
    }
    Ok(reports)
}

async fn verify_worker(
    report: &AttestationReport,
    nonce: &[u8; 32],
    policy: &TrustPolicy,
    config: &SecureClientConfig,
    signing_keys: &NvidiaSigningKeys,
    cancellation: &CancellationToken,
) -> Result<VerifiedWorker> {
    let key = report.model_key()?;
    let tls_fingerprint = decode_hex_32(
        report
            .tls_fingerprint()
            .ok_or_else(|| SecureClientError::attestation("attestation omitted TLS binding"))?,
        "attestation TLS fingerprint is invalid",
    )?;
    let manifest = report.workload_manifest()?;
    let cpu = async {
        if let Some(envelope) = &report.dstack_attestation {
            if envelope.len() > config.limits.attestation_quote_bytes.saturating_mul(2) {
                return Err(SecureClientError::attestation(
                    "NEAR dstack evidence too large",
                ));
            }
            let worker = axiom_direct_verifier::near::Worker {
                model: report.model_name.clone().unwrap_or_default(),
                nonce: hex::encode(nonce),
                signing_public_key: key.to_hex(),
                tls_fingerprint: hex::encode(tls_fingerprint),
                app_compose: manifest.clone(),
                dstack_attestation: envelope.clone(),
                amd_collateral: report.amd_collateral.clone().ok_or_else(|| {
                    SecureClientError::attestation("NEAR worker omitted AMD collateral")
                })?,
            };
            let measured =
                tokio::task::spawn_blocking(move || axiom_direct_verifier::near::verify(&worker))
                    .await
                    .map_err(|_| SecureClientError::attestation("NEAR AMD verifier unavailable"))?
                    .map_err(|_| {
                        SecureClientError::attestation("NEAR AMD SEV-SNP evidence rejected")
                    })?;
            return Ok((WorkerCpu::Snp(measured), false));
        }
        let quote = decode_quote(
            report.intel_quote.as_deref().ok_or_else(|| {
                SecureClientError::attestation("attestation omitted Intel evidence")
            })?,
            config.limits.attestation_quote_bytes,
        )?;
        let intel = verify_intel(
            &quote,
            key.as_bytes(),
            &tls_fingerprint,
            nonce,
            &manifest,
            report.intel_collateral.as_ref(),
            config,
        )
        .await?;
        let outdated = accept_intel_status(&intel.status, policy, config).inspect_err(|_| {
            tracing::warn!(status = %intel.status, advisory_ids = ?intel.advisory_ids, "NEAR Intel TDX rejected by policy");
        })?;
        Ok((WorkerCpu::Intel(intel), outdated))
    };
    let payload = report
        .nvidia_payload
        .as_ref()
        .ok_or_else(|| SecureClientError::attestation("attestation omitted NVIDIA evidence"))?;
    let ((cpu, outdated_accepted), ()) = tokio::select! {
        () = cancellation.cancelled() => return Err(SecureClientError::cancelled()),
        result = async { tokio::try_join!(
            cpu,
            verify_nvidia(payload, nonce, config, &policy.nvidia_anchor_sha256, signing_keys),
        ) } => result?,
    };
    Ok(VerifiedWorker {
        key,
        tls_fingerprint,
        manifest,
        cpu,
        outdated_accepted,
    })
}

#[derive(Deserialize)]
struct WorkerSessionEnvelope {
    provider: String,
    model_id: String,
    attestation_protocol: String,
    evidence: Value,
}

fn accept_intel_status(
    status: &str,
    policy: &TrustPolicy,
    config: &SecureClientConfig,
) -> Result<bool> {
    if status == "UpToDate"
        && policy
            .accepted_intel_statuses
            .iter()
            .any(|accepted| accepted == status)
    {
        return Ok(false);
    }
    if status == "OutOfDate" {
        if config.accepts_outdated_tcb(super::PROVIDER_ID) {
            return Ok(true);
        }
        return Err(SecureClientError::with_code(
            axiom_inference::ProviderFailureKind::AttestationRejected,
            crate::SecureErrorCode::OutdatedTee,
            "The provider's Intel TDX environment is OutOfDate and requires security updates.",
            false,
        ));
    }
    Err(SecureClientError::attestation(match status {
        "OutOfDateConfigurationNeeded" => "Intel TDX status is OutOfDateConfigurationNeeded",
        "ConfigurationNeeded" => "Intel TDX status is ConfigurationNeeded",
        "SWHardeningNeeded" => "Intel TDX status is SWHardeningNeeded",
        "ConfigurationAndSWHardeningNeeded" => {
            "Intel TDX status is ConfigurationAndSWHardeningNeeded"
        }
        "Revoked" => "Intel TDX status is Revoked",
        _ => "Intel TDX status is rejected by policy; see verification diagnostics",
    }))
}

pub(crate) async fn verify_model(
    config: &SecureClientConfig,
    credential: &crate::ApiCredential,
    model: &axiom_inference::ModelInfo,
    policy: &TrustPolicy,
    signing_keys: &NvidiaSigningKeys,
    cancellation: &CancellationToken,
) -> Result<(
    VerifiedNearAttestation,
    crate::relay::dto::ProviderKeyLease,
    String,
)> {
    if cancellation.is_cancelled() {
        return Err(SecureClientError::cancelled());
    }
    config
        .endpoint_policy
        .validate_provider_url(&model.provider_base_url)?;
    let attestation_protocol = model.attestation_protocol.as_str();
    if !super::supports_attestation_protocol(attestation_protocol) {
        return Err(SecureClientError::attestation(
            "model selected an unsupported NEAR attestation contract",
        ));
    }
    let gateway_route = super::is_gateway_protocol(attestation_protocol);
    let mut nonce = [0_u8; 32];
    OsRng.fill_bytes(&mut nonce);
    let wire: WorkerSessionEnvelope = crate::relay::client::RelayClient::new(config, credential)
        .provider_attestation_report(
            &model.id,
            &hex::encode(nonce),
            super::E2EE_PROTOCOL,
            super::ENCRYPTION_VERSION,
            attestation_protocol,
            cancellation,
        )
        .await?;
    if wire.provider != super::PROVIDER_ID
        || wire.model_id != model.id
        || wire.attestation_protocol != attestation_protocol
    {
        return Err(SecureClientError::attestation(
            "NEAR worker session contract is invalid",
        ));
    }
    let worker_session_id = wire
        .evidence
        .get("worker_session_id")
        .and_then(Value::as_str)
        .filter(|id| {
            id.len() == 32
                && id
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        })
        .ok_or_else(|| SecureClientError::attestation("NEAR worker session ID is invalid"))?
        .to_owned();
    let lease: crate::relay::dto::ProviderKeyLease =
        serde_json::from_value(wire.evidence.get("lease").cloned().unwrap_or(Value::Null))
            .map_err(|_| SecureClientError::attestation("NEAR worker session lease is invalid"))?;
    let gateway = parse_gateway_evidence(
        wire.evidence.get("gateway"),
        gateway_route,
        &nonce,
        config.limits.attestation_quote_bytes,
    )?;
    let reports = parse_worker_reports(
        wire.evidence,
        attestation_protocol,
        &nonce,
        &model.upstream_model,
    )?;
    // The relay transports untrusted evidence. Local vendor signature, challenge,
    // workload and key checks authenticate it; a server 'verified' flag does not.
    let gateway_intel = async {
        match &gateway {
            Some(gateway) => verify_intel(
                &gateway.quote,
                gateway.key.as_bytes(),
                &gateway.tls_fingerprint,
                &nonce,
                &gateway.manifest,
                gateway.intel_collateral.as_ref(),
                config,
            )
            .await
            .map(Some),
            None => Ok(None),
        }
    };
    let (worker, gateway_intel) = tokio::select! {
        () = cancellation.cancelled() => return Err(SecureClientError::cancelled()),
        result = async {
            tokio::try_join!(
                verify_worker(&reports[0], &nonce, policy, config, signing_keys, cancellation),
                gateway_intel,
            )
        } => result?,
    };
    let gateway_outdated_accepted = match &gateway_intel {
        Some(gateway_intel) => accept_intel_status(&gateway_intel.status, policy, config)
            .inspect_err(|_| {
                tracing::warn!(status = %gateway_intel.status, advisory_ids = ?gateway_intel.advisory_ids, "NEAR gateway Intel TDX rejected by policy");
            })?,
        None => false,
    };
    if !policy.require_nvidia_verified {
        return Err(SecureClientError::configuration(
            "near-v3 requires NVIDIA verification",
        ));
    }
    worker
        .cpu
        .check_expiry(lease.hard_expires_at_unix_seconds)?;
    let model_key = worker.key;
    let mut evidence = build_evidence(
        &model.id,
        attestation_protocol,
        policy,
        model_key,
        &worker.tls_fingerprint,
        &worker.cpu,
        worker.manifest.clone(),
    );
    if worker.outdated_accepted {
        evidence.state = SecurityState::Degraded;
        if let Some(check) = evidence
            .checks
            .iter_mut()
            .find(|check| check.id == "intel_tdx")
        {
            check.passed = false;
        }
        evidence.provider_claims.push(EvidenceClaim {
            name: "outdated_tcb_accepted".into(),
            value: "Accepted by user for this provider until restart".into(),
        });
    }
    if let (Some(gateway), Some(gateway_intel)) = (&gateway, &gateway_intel) {
        add_gateway_evidence(
            &mut evidence,
            gateway,
            gateway_intel,
            gateway_outdated_accepted,
        );
    }
    if super::is_group_protocol(attestation_protocol) {
        let mut manifests = vec![serde_json::json!({
            "tls_spki_sha256": hex::encode(worker.tls_fingerprint),
            "app_compose_sha256": worker.cpu.compose_hash(),
            "app_compose": worker.manifest,
        })];
        for (index, report) in reports.iter().enumerate().skip(1) {
            // Every supplied same-key environment must pass the complete native
            // verifier before any accepted material enters the session cache.
            let peer =
                verify_worker(report, &nonce, policy, config, signing_keys, cancellation).await?;
            peer.cpu.check_expiry(lease.hard_expires_at_unix_seconds)?;
            add_replica_evidence(&mut evidence, index + 1, &peer);
            manifests.push(serde_json::json!({
                "tls_spki_sha256": hex::encode(peer.tls_fingerprint),
                "app_compose_sha256": peer.cpu.compose_hash(),
                "app_compose": peer.manifest,
            }));
        }
        let manifest_bundle = serde_json::to_string_pretty(&serde_json::json!({
            "format": attestation_protocol,
            "workers": manifests,
            "gateway": gateway.as_ref().map(|gateway| serde_json::json!({
                "tls_spki_sha256": hex::encode(gateway.tls_fingerprint),
                "app_compose_sha256": gateway_intel.as_ref().map(|intel| &intel.compose_hash),
                "app_compose": gateway.manifest,
            })),
        }))
        .map_err(|_| SecureClientError::attestation("NEAR workload manifest bundle is invalid"))?;
        if manifest_bundle.len() > 1024 * 1024 {
            return Err(SecureClientError::attestation(
                "NEAR workload manifest bundle is too large",
            ));
        }
        evidence.workload_manifest = Some(manifest_bundle);
        evidence.provider_claims.push(EvidenceClaim {
            name: "verified_worker_environments".into(),
            value: reports.len().to_string(),
        });
    }
    evidence.checks.push(check(
        "response_signature",
        "Provider response signature",
        "ed25519-attested",
    ));
    evidence.provider_claims.push(EvidenceClaim {
        name: "response_signing_address".into(),
        value: model_key.to_hex(),
    });
    evidence.provider_claims.push(EvidenceClaim {
        name: "response_signing_key_fingerprint".into(),
        value: hex::encode(Sha256::digest(model_key.as_bytes())),
    });
    Ok((
        VerifiedNearAttestation {
            model_key,
            response_signing_address: model_key.to_hex(),
            evidence,
        },
        lease,
        worker_session_id,
    ))
}

fn normalize_report(mut value: Value) -> Result<Value> {
    let Some(top) = value.as_object_mut() else {
        return Err(SecureClientError::attestation(
            "attestation report must be an object",
        ));
    };
    let Some(attestations) = top.remove("model_attestations") else {
        return Ok(value);
    };
    let mut reports = attestations
        .as_array()
        .cloned()
        .ok_or_else(|| SecureClientError::attestation("model attestations must be an array"))?;
    if reports.len() != 1 {
        return Err(SecureClientError::attestation(
            "attestation response must select exactly one model",
        ));
    }
    let mut selected = reports.remove(0);
    let selected_object = selected.as_object_mut().ok_or_else(|| {
        SecureClientError::attestation("selected model attestation must be an object")
    })?;
    for (name, field) in top.iter() {
        selected_object
            .entry(name.clone())
            .or_insert_with(|| field.clone());
    }
    Ok(selected)
}

fn validate_report_identity(
    report: &AttestationReport,
    nonce: &[u8; 32],
    upstream_model: &str,
    expected_signing_algo: &str,
) -> Result<()> {
    if report.signing_algo.as_deref() != Some(expected_signing_algo) {
        return Err(SecureClientError::attestation(
            "attestation signing algorithm does not match the request",
        ));
    }
    let echoed_nonce = report.echoed_nonce().ok_or_else(|| {
        SecureClientError::attestation("attestation did not echo the request nonce")
    })?;
    if decode_hex_32(echoed_nonce, "attestation nonce is invalid")? != *nonce {
        return Err(SecureClientError::attestation(
            "attestation nonce does not match the challenge",
        ));
    }
    if report.model_name.as_deref() != Some(upstream_model) {
        return Err(SecureClientError::attestation(
            "attested model does not match the selected model",
        ));
    }
    decode_hex_32(
        report
            .tls_fingerprint()
            .ok_or_else(|| SecureClientError::attestation("attestation omitted TLS binding"))?,
        "attestation TLS fingerprint is invalid",
    )?;
    Ok(())
}

fn decode_quote(value: &str, limit: usize) -> Result<Vec<u8>> {
    let normalized = value.trim().strip_prefix("0x").unwrap_or(value.trim());
    let bytes = hex::decode(normalized)
        .or_else(|_| general_purpose::STANDARD.decode(normalized))
        .map_err(|_| SecureClientError::attestation("Intel quote encoding is invalid"))?;
    if bytes.is_empty() || bytes.len() > limit {
        return Err(SecureClientError::attestation(
            "Intel quote exceeds its configured bounds",
        ));
    }
    Ok(bytes)
}

async fn verify_intel(
    quote: &[u8],
    signing_material: &[u8],
    tls_fingerprint: &[u8; 32],
    nonce: &[u8; 32],
    workload_manifest: &str,
    bundled: Option<&BundledIntelCollateral>,
    config: &SecureClientConfig,
) -> Result<IntelEvidence> {
    let error =
        |_| SecureClientError::attestation("Intel TDX quote or collateral verification failed");
    let collateral = if let Some(bundled) = bundled {
        let mut collateral = bundled.decode(config.limits.intel_collateral_bytes)?;
        let certification_type = dcap_qvl::quote::Quote::parse(quote)
            .map_err(error)?
            .inner_cert_type();
        match certification_type {
            // Select the embedded PCK chain for the same identity as the
            // online verifier. Older relays omit external PCK chains.
            5 => {
                collateral.pck_certificate_chain = None;
                Some(collateral)
            }
            2 | 3 if collateral.pck_certificate_chain.is_none() => None,
            _ => Some(collateral),
        }
    } else {
        None
    };
    let verified = if let Some(collateral) = collateral {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| SecureClientError::attestation("system time is invalid"))?
            .as_secs();
        dcap_qvl::verify::verify_with::<dcap_qvl::configs::DefaultConfig>(quote, &collateral, now)
            .map_err(error)?
    } else {
        // Older reports can omit collateral or a required external PCK chain.
        let http = BoundedCollateralHttp::new(
            config.attestation_timeout,
            config.limits.intel_collateral_bytes,
        );
        let client = CollateralClient::<dcap_qvl::configs::DefaultConfig, _>::new(http, INTEL_PCCS);
        client.fetch_and_verify(quote).await.map_err(error)?
    };
    let td = verified.report.as_td10().ok_or_else(|| {
        SecureClientError::attestation("Intel quote does not contain a supported TDX report")
    })?;
    verify_report_data(&td.report_data, signing_material, tls_fingerprint, nonce)?;

    let compose_hash = Sha256::digest(workload_manifest.as_bytes());
    let mut expected_config_id = [0_u8; 48];
    expected_config_id[0] = 1;
    expected_config_id[1..33].copy_from_slice(&compose_hash);
    if td.mr_config_id != expected_config_id {
        return Err(SecureClientError::attestation(
            "Intel quote does not bind the workload manifest",
        ));
    }

    Ok(IntelEvidence {
        status: verified.status,
        advisory_ids: verified.advisory_ids,
        mr_td: hex::encode(td.mr_td),
        compose_hash: hex::encode(compose_hash),
    })
}

fn verify_report_data(
    report_data: &[u8],
    signing_material: &[u8],
    tls_fingerprint: &[u8; 32],
    nonce: &[u8; 32],
) -> Result<()> {
    if report_data.len() != 64 {
        return Err(SecureClientError::attestation(
            "Intel report data must be exactly 64 bytes",
        ));
    }
    if signing_material.is_empty() {
        return Err(SecureClientError::attestation(
            "attested signing material is invalid",
        ));
    }
    let mut hasher = Sha256::new();
    hasher.update(signing_material);
    hasher.update(tls_fingerprint);
    let expected_binding = hasher.finalize();
    if report_data[..32] != expected_binding[..] || report_data[32..] != nonce[..] {
        return Err(SecureClientError::attestation(
            "Intel report data does not bind the signing key, TLS key, and nonce",
        ));
    }
    Ok(())
}

async fn verify_nvidia(
    payload: &Value,
    expected_nonce: &[u8; 32],
    config: &SecureClientConfig,
    approved_anchor_sha256: &[String],
    signing_keys: &NvidiaSigningKeys,
) -> Result<()> {
    let payload_bytes = serde_json::to_vec(payload)
        .map_err(|_| SecureClientError::attestation("NVIDIA evidence is invalid"))?;
    if payload_bytes.len() > config.limits.nvidia_evidence_bytes {
        return Err(SecureClientError::attestation(
            "NVIDIA evidence exceeds its configured bound",
        ));
    }
    let expected_nonce_hex = hex::encode(expected_nonce);
    if payload
        .get("nonce")
        .and_then(Value::as_str)
        .is_none_or(|nonce| !nonce.eq_ignore_ascii_case(&expected_nonce_hex))
    {
        return Err(SecureClientError::attestation(
            "NVIDIA evidence nonce does not match the challenge",
        ));
    }

    let nras_url = Url::parse(NVIDIA_NRAS).expect("static NVIDIA NRAS URL is valid");
    let http = pinned_client(
        &nras_url,
        &EndpointPolicy::default(),
        config.attestation_timeout,
        false,
    )
    .await?;
    let response = http
        .post(nras_url)
        .header("accept", "application/json")
        .header("content-type", "application/json")
        .body(payload_bytes)
        .send()
        .await
        .map_err(|_| SecureClientError::attestation("NVIDIA NRAS request failed"))?;
    if response.status() != StatusCode::OK {
        return Err(SecureClientError::attestation(
            "NVIDIA NRAS rejected the evidence",
        ));
    }
    let response = bounded_body(response, config.limits.nvidia_jwt_bytes).await?;
    let nras: Value = serde_json::from_slice(&response)
        .map_err(|_| SecureClientError::attestation("NVIDIA NRAS response is invalid"))?;
    let jwt = nras
        .get(0)
        .and_then(|entry| entry.get(1))
        .and_then(Value::as_str)
        .ok_or_else(|| {
            SecureClientError::attestation("NVIDIA NRAS response omitted its verdict")
        })?;
    if jwt.len() > config.limits.nvidia_jwt_bytes {
        return Err(SecureClientError::attestation(
            "NVIDIA verdict exceeds its configured bound",
        ));
    }

    let encoded_header = jwt
        .split_once('.')
        .map(|(header, _)| header)
        .ok_or_else(|| SecureClientError::attestation("NVIDIA verdict JWT is malformed"))?;
    let header: JwsHeader = decode_jws_json(encoded_header, "NVIDIA JWT header is invalid")?;
    let jwks = signing_keys
        .get(&http, &header.kid, config.limits.nvidia_jwks_bytes)
        .await?;
    verify_nvidia_jwt_with_keys(jwt, &jwks, &expected_nonce_hex, approved_anchor_sha256)
}

#[derive(Deserialize)]
struct JwsHeader {
    alg: String,
    kid: String,
}

#[derive(Deserialize)]
struct Jwks {
    keys: Vec<Jwk>,
}

#[derive(Deserialize)]
struct Jwk {
    kid: Option<String>,
    x5c: Option<Vec<String>>,
}

#[derive(Default)]
pub(crate) struct NvidiaSigningKeys {
    cache: Mutex<Option<(Instant, Arc<Jwks>)>>,
}

impl NvidiaSigningKeys {
    async fn get(&self, http: &reqwest::Client, kid: &str, limit: usize) -> Result<Arc<Jwks>> {
        let mut cache = self.cache.lock().await;
        if let Some((fetched_at, keys)) = cache.as_ref()
            && fetched_at.elapsed() < Duration::from_secs(300)
            && keys.keys.iter().any(|key| key.kid.as_deref() == Some(kid))
        {
            return Ok(Arc::clone(keys));
        }
        let response = http
            .get(NVIDIA_JWKS)
            .header("accept", "application/json")
            .send()
            .await
            .map_err(|_| SecureClientError::attestation("NVIDIA JWKS request failed"))?;
        if response.status() != StatusCode::OK {
            return Err(SecureClientError::attestation(
                "NVIDIA JWKS request was rejected",
            ));
        }
        let keys = Arc::new(parse_nvidia_jwks(&bounded_body(response, limit).await?)?);
        *cache = Some((Instant::now(), Arc::clone(&keys)));
        Ok(keys)
    }
}

fn parse_nvidia_jwks(bytes: &[u8]) -> Result<Jwks> {
    serde_json::from_slice(bytes)
        .map_err(|_| SecureClientError::attestation("NVIDIA JWKS is invalid"))
}

#[cfg(test)]
fn verify_nvidia_jwt(
    jwt: &str,
    jwks_json: &[u8],
    expected_nonce_hex: &str,
    approved_anchor_sha256: &[String],
) -> Result<()> {
    verify_nvidia_jwt_with_keys(
        jwt,
        &parse_nvidia_jwks(jwks_json)?,
        expected_nonce_hex,
        approved_anchor_sha256,
    )
}

fn verify_nvidia_jwt_with_keys(
    jwt: &str,
    jwks: &Jwks,
    expected_nonce_hex: &str,
    approved_anchor_sha256: &[String],
) -> Result<()> {
    let parts: Vec<_> = jwt.split('.').collect();
    let [encoded_header, encoded_payload, encoded_signature] = parts.as_slice() else {
        return Err(SecureClientError::attestation(
            "NVIDIA verdict JWT is malformed",
        ));
    };
    let header: JwsHeader = decode_jws_json(encoded_header, "NVIDIA JWT header is invalid")?;
    if header.alg != "ES384" || header.kid.is_empty() {
        return Err(SecureClientError::attestation(
            "NVIDIA verdict uses an unsupported signing algorithm",
        ));
    }
    let chain = jwks
        .keys
        .iter()
        .find(|key| key.kid.as_deref() == Some(header.kid.as_str()))
        .and_then(|key| key.x5c.as_ref())
        .filter(|chain| chain.len() >= 2)
        .ok_or_else(|| SecureClientError::attestation("NVIDIA signing key is absent from JWKS"))?;
    let leaf_der = decode_certificate(&chain[0])?;
    let presented_intermediate = decode_certificate(&chain[1])?;
    let presented_fingerprint = hex::encode(Sha256::digest(&presented_intermediate));
    if !approved_anchor_sha256
        .iter()
        .any(|approved| approved == &presented_fingerprint)
    {
        return Err(SecureClientError::attestation(
            "NVIDIA certificate chain does not match the signed trust policy",
        ));
    }
    let (_, anchor) = X509Certificate::from_der(&presented_intermediate)
        .map_err(|_| SecureClientError::attestation("NVIDIA anchor is invalid"))?;
    let (_, leaf) = X509Certificate::from_der(&leaf_der)
        .map_err(|_| SecureClientError::attestation("NVIDIA leaf certificate is invalid"))?;
    if !leaf.validity().is_valid() || !anchor.validity().is_valid() {
        return Err(SecureClientError::attestation(
            "NVIDIA signing certificate is outside its validity period",
        ));
    }
    leaf.verify_signature(Some(anchor.public_key()))
        .map_err(|_| {
            SecureClientError::attestation("NVIDIA leaf is not signed by the pinned anchor")
        })?;

    let verifying_key = VerifyingKey::from_public_key_der(leaf.public_key().raw)
        .map_err(|_| SecureClientError::attestation("NVIDIA leaf does not contain a P-384 key"))?;
    let signature_bytes = general_purpose::URL_SAFE_NO_PAD
        .decode(encoded_signature)
        .map_err(|_| SecureClientError::attestation("NVIDIA JWT signature is malformed"))?;
    let signature = Signature::from_slice(&signature_bytes)
        .map_err(|_| SecureClientError::attestation("NVIDIA JWT signature is malformed"))?;
    verifying_key
        .verify(
            format!("{encoded_header}.{encoded_payload}").as_bytes(),
            &signature,
        )
        .map_err(|_| SecureClientError::attestation("NVIDIA JWT signature is invalid"))?;

    let payload: Value = decode_jws_json(encoded_payload, "NVIDIA JWT payload is invalid")?;
    let verdict = payload.get("x-nvidia-overall-att-result");
    let passed = verdict == Some(&Value::Bool(true))
        || verdict.and_then(Value::as_str).is_some_and(|value| {
            matches!(
                value.to_ascii_lowercase().as_str(),
                "true" | "success" | "pass"
            )
        });
    if !passed {
        return Err(SecureClientError::attestation(
            "NVIDIA attestation verdict is not a pass",
        ));
    }
    if payload
        .get("eat_nonce")
        .and_then(Value::as_str)
        .is_none_or(|nonce| !nonce.eq_ignore_ascii_case(expected_nonce_hex))
    {
        return Err(SecureClientError::attestation(
            "NVIDIA verdict nonce does not match the challenge",
        ));
    }
    Ok(())
}

fn decode_jws_json<T: for<'de> Deserialize<'de>>(encoded: &str, detail: &'static str) -> Result<T> {
    let bytes = general_purpose::URL_SAFE_NO_PAD
        .decode(encoded)
        .map_err(|_| SecureClientError::attestation(detail))?;
    serde_json::from_slice(&bytes).map_err(|_| SecureClientError::attestation(detail))
}

fn decode_certificate(encoded: &str) -> Result<Vec<u8>> {
    if encoded.len() > 64 * 1024 {
        return Err(SecureClientError::attestation(
            "NVIDIA certificate exceeds its configured bound",
        ));
    }
    general_purpose::STANDARD
        .decode(encoded)
        .map_err(|_| SecureClientError::attestation("NVIDIA certificate encoding is invalid"))
}

fn build_evidence(
    model_id: &str,
    attestation_protocol: &str,
    policy: &TrustPolicy,
    model_key: Ed25519PublicKey,
    tls_fingerprint: &[u8; 32],
    cpu: &WorkerCpu,
    workload_manifest: String,
) -> SecurityEvidence {
    SecurityEvidence {
        state: SecurityState::Verified,
        provider_id: super::PROVIDER_ID.into(),
        model_id: model_id.into(),
        attestation_protocol: attestation_protocol.into(),
        e2ee_protocol: super::E2EE_PROTOCOL.into(),
        e2ee_encryption_version: super::ENCRYPTION_VERSION,
        trust_policy_version: policy.version.clone(),
        verified_at_unix_seconds: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_secs()),
        attestation_generation: None,
        hard_expires_at_unix_seconds: None,
        model_key_fingerprint: hex::encode(Sha256::digest(model_key.as_bytes())),
        tls_spki_fingerprint: Some(hex::encode(tls_fingerprint)),
        checks: vec![
            check("nonce_freshness", "Fresh challenge", "matched"),
            check("model_binding", "Model identity", "matched"),
            check("model_key_binding", "Model encryption key", "bound"),
            check("tls_binding", "Attested worker TLS key", "quote-bound"),
            cpu.check(None),
            check("nvidia_gpu", "NVIDIA GPU", "verified"),
            check("workload_manifest", "Workload manifest", "quote-bound"),
        ],
        provider_claims: cpu.claims(""),
        workload_manifest: Some(workload_manifest),
    }
}

/// Both worker profiles require a separately verified Intel gateway.
struct GatewayEvidence {
    key: Ed25519PublicKey,
    tls_fingerprint: [u8; 32],
    quote: Vec<u8>,
    intel_collateral: Option<BundledIntelCollateral>,
    manifest: String,
}

#[derive(Deserialize)]
struct GatewayWire {
    signing_algo: String,
    signing_address: String,
    nonce: String,
    tls_fingerprint: String,
    intel_quote: String,
    intel_collateral: Option<BundledIntelCollateral>,
    app_compose: String,
}

/// The gateway attestation is required exactly for the gateway contract, so a
/// direct-worker session can never silently gain an unverified router.
fn parse_gateway_evidence(
    value: Option<&Value>,
    required: bool,
    nonce: &[u8; 32],
    quote_limit: usize,
) -> Result<Option<GatewayEvidence>> {
    let value = match (value, required) {
        (None, false) => return Ok(None),
        (Some(_), false) => {
            return Err(SecureClientError::attestation(
                "direct NEAR evidence must not include a gateway attestation",
            ));
        }
        (None, true) => {
            return Err(SecureClientError::attestation(
                "gateway-routed NEAR evidence omitted the gateway attestation",
            ));
        }
        (Some(value), true) => value,
    };
    let wire = GatewayWire::deserialize(value)
        .map_err(|_| SecureClientError::attestation("NEAR gateway evidence schema is invalid"))?;
    if wire.signing_algo != "ed25519" {
        return Err(SecureClientError::attestation(
            "NEAR gateway attestation must use Ed25519",
        ));
    }
    let key = Ed25519PublicKey::from_hex(&wire.signing_address)
        .map_err(|_| SecureClientError::attestation("NEAR gateway key is invalid"))?;
    if decode_hex_32(&wire.nonce, "NEAR gateway nonce is invalid")? != *nonce {
        return Err(SecureClientError::attestation(
            "NEAR gateway attestation nonce does not match the challenge",
        ));
    }
    let tls_fingerprint = decode_hex_32(
        &wire.tls_fingerprint,
        "NEAR gateway TLS fingerprint is invalid",
    )?;
    let quote = decode_quote(&wire.intel_quote, quote_limit)?;
    if wire.app_compose.is_empty() {
        return Err(SecureClientError::attestation(
            "NEAR gateway attestation omitted its workload manifest",
        ));
    }
    Ok(Some(GatewayEvidence {
        key,
        tls_fingerprint,
        quote,
        intel_collateral: wire.intel_collateral,
        manifest: wire.app_compose,
    }))
}

fn add_gateway_evidence(
    evidence: &mut SecurityEvidence,
    gateway: &GatewayEvidence,
    intel: &IntelEvidence,
    outdated_accepted: bool,
) {
    let mut gateway_tdx = check("gateway_tdx", "NEAR gateway (Intel TDX)", &intel.status);
    gateway_tdx.passed = !outdated_accepted;
    evidence.checks.push(gateway_tdx);
    evidence.checks.push(check(
        "gateway_tls_binding",
        "Attested gateway TLS key",
        "quote-bound",
    ));
    evidence.checks.push(check(
        "gateway_workload_manifest",
        "Gateway workload manifest",
        "quote-bound",
    ));
    for (name, value) in [
        ("route", "near-gateway".to_owned()),
        ("gateway_signing_key", gateway.key.to_hex()),
        (
            "gateway_tls_spki_sha256",
            hex::encode(gateway.tls_fingerprint),
        ),
        ("gateway_intel_mr_td", intel.mr_td.clone()),
        (
            "gateway_workload_manifest_sha256",
            intel.compose_hash.clone(),
        ),
        ("gateway_intel_advisory_ids", intel.advisory_ids.join(",")),
    ] {
        evidence.provider_claims.push(EvidenceClaim {
            name: name.into(),
            value,
        });
    }
    if outdated_accepted {
        evidence.state = SecurityState::Degraded;
        evidence.provider_claims.push(EvidenceClaim {
            name: "gateway_outdated_tcb_accepted".into(),
            value: "Accepted by user for this provider until restart".into(),
        });
    }
}

fn add_replica_evidence(evidence: &mut SecurityEvidence, index: usize, worker: &VerifiedWorker) {
    let prefix = format!("worker_{index}");
    let mut cpu = worker.cpu.check(Some(index));
    cpu.passed = !worker.outdated_accepted;
    evidence.checks.push(cpu);
    evidence.checks.push(check(
        &format!("{prefix}_nvidia_gpu"),
        &format!("Worker {index} NVIDIA GPU"),
        "verified",
    ));
    evidence.checks.push(check(
        &format!("{prefix}_bindings"),
        &format!("Worker {index} key, challenge, TLS and manifest"),
        "quote-bound",
    ));
    evidence.provider_claims.push(EvidenceClaim {
        name: format!("{prefix}_tls_spki_sha256"),
        value: hex::encode(worker.tls_fingerprint),
    });
    evidence
        .provider_claims
        .extend(worker.cpu.claims(&format!("{prefix}_")));
    if worker.outdated_accepted {
        evidence.state = SecurityState::Degraded;
        evidence.provider_claims.push(EvidenceClaim {
            name: format!("{prefix}_outdated_tcb_accepted"),
            value: "Accepted by user for this provider until restart".into(),
        });
    }
}

fn check(id: &str, label: &str, status: &str) -> EvidenceCheck {
    EvidenceCheck {
        id: id.into(),
        label: label.into(),
        status: status.into(),
        passed: true,
    }
}

fn decode_hex_32(value: &str, detail: &'static str) -> Result<[u8; 32]> {
    let normalized = value.trim().strip_prefix("0x").unwrap_or(value.trim());
    if normalized.len() != 64 {
        return Err(SecureClientError::attestation(detail));
    }
    hex::decode(normalized)
        .map_err(|_| SecureClientError::attestation(detail))?
        .try_into()
        .map_err(|_| SecureClientError::attestation(detail))
}

fn deserialize_json_object<'de, D>(deserializer: D) -> std::result::Result<Option<Value>, D::Error>
where
    D: Deserializer<'de>,
{
    match Option::<Value>::deserialize(deserializer)? {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Object(object)) => Ok(Some(Value::Object(object))),
        Some(Value::String(encoded)) if encoded.trim().is_empty() => Ok(None),
        Some(Value::String(encoded)) => {
            let value: Value = serde_json::from_str(&encoded).map_err(D::Error::custom)?;
            if value.is_object() {
                Ok(Some(value))
            } else {
                Err(D::Error::custom("expected a JSON object"))
            }
        }
        Some(_) => Err(D::Error::custom("expected a JSON object")),
    }
}

fn parse_json_object(value: &Value) -> Option<Map<String, Value>> {
    match value {
        Value::Object(object) => Some(object.clone()),
        Value::String(encoded) => serde_json::from_str::<Value>(encoded)
            .ok()
            .and_then(|value| value.as_object().cloned()),
        _ => None,
    }
}

#[derive(Clone)]
struct BoundedCollateralHttp {
    timeout: std::time::Duration,
    remaining: Arc<AtomicUsize>,
}

impl BoundedCollateralHttp {
    fn new(timeout: std::time::Duration, total_limit: usize) -> Self {
        Self {
            timeout,
            remaining: Arc::new(AtomicUsize::new(total_limit)),
        }
    }

    fn consume(&self, amount: usize) -> anyhow::Result<()> {
        self.remaining
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |remaining| {
                remaining.checked_sub(amount)
            })
            .map(|_| ())
            .map_err(|_| anyhow!("Intel collateral exceeded its configured bound"))
    }
}

impl HttpClient for BoundedCollateralHttp {
    async fn get(&self, value: &str) -> anyhow::Result<HttpResponse> {
        let url = Url::parse(value).context("Intel collateral URL is invalid")?;
        if !matches!(url.scheme(), "http" | "https")
            || !url.username().is_empty()
            || url.password().is_some()
        {
            bail!("Intel collateral URL is disallowed");
        }
        let host = url.host_str().context("Intel collateral URL has no host")?;
        if host != "api.trustedservices.intel.com" && !host.ends_with(".trustedservices.intel.com")
        {
            bail!("Intel collateral host is outside the trusted service scope");
        }
        let endpoint_policy = EndpointPolicy {
            require_https: false,
            reject_local_addresses: true,
            allow_redirects: false,
        };
        let client = pinned_client(&url, &endpoint_policy, self.timeout, false)
            .await
            .map_err(|_| anyhow!("Intel collateral connection was rejected"))?;
        let response = client
            .get(url)
            .send()
            .await
            .context("Intel collateral request failed")?;
        let status = response.status().as_u16();
        let mut headers = BTreeMap::new();
        let mut header_bytes = 0_usize;
        for (name, value) in response.headers() {
            let value = value
                .to_str()
                .context("Intel collateral header is not text")?;
            header_bytes = header_bytes
                .checked_add(name.as_str().len() + value.len())
                .context("Intel collateral headers overflowed")?;
            headers.insert(name.as_str().to_owned(), value.to_owned());
        }
        self.consume(header_bytes)?;
        let available = self.remaining.load(Ordering::Acquire);
        let body = bounded_body(response, available)
            .await
            .map_err(|_| anyhow!("Intel collateral response was rejected"))?;
        self.consume(body.len())?;
        Ok(HttpResponse {
            status,
            headers,
            body,
        })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn outdated_consent_is_runtime_scoped_and_cannot_accept_other_tcb_failures() {
        let config = crate::SecureClientConfig::new("https://relay.example").unwrap();
        let policy = crate::TrustPolicy::default();
        assert!(!super::accept_intel_status("UpToDate", &policy, &config).unwrap());
        assert_eq!(
            super::accept_intel_status("OutOfDate", &policy, &config)
                .unwrap_err()
                .code(),
            crate::SecureErrorCode::OutdatedTee
        );
        assert!(config.accept_outdated_tee_for_provider("tinfoil").is_err());
        assert!(config.accept_outdated_tee_for_provider("*").is_err());
        let sibling = config.clone();
        config.accept_outdated_tee_for_provider("near").unwrap();
        assert!(super::accept_intel_status("OutOfDate", &policy, &sibling).unwrap());
        for status in [
            "Revoked",
            "OutOfDateConfigurationNeeded",
            "ConfigurationNeeded",
            "SWHardeningNeeded",
            "ConfigurationAndSWHardeningNeeded",
            "unknown",
            "",
        ] {
            assert!(
                super::accept_intel_status(status, &policy, &config).is_err(),
                "{status}"
            );
        }
        assert_eq!(
            policy.accepted_intel_statuses,
            ["UpToDate"],
            "consent never rewrites signed policy"
        );
        let restarted = crate::SecureClientConfig::new("https://relay.example").unwrap();
        assert!(super::accept_intel_status("OutOfDate", &policy, &restarted).is_err());
    }

    use base64::Engine;
    use p384::{
        ecdsa::{Signature, SigningKey, signature::Signer},
        pkcs8::DecodePrivateKey,
    };
    use rcgen::{
        BasicConstraints, CertificateParams, DnType, IsCa, Issuer, KeyPair, KeyUsagePurpose,
        PKCS_ECDSA_P384_SHA384, date_time_ymd,
    };

    use super::*;

    #[tokio::test]
    async fn a_malformed_bundled_intel_input_is_rejected_locally() {
        let bundle: BundledIntelCollateral = serde_json::from_value(serde_json::json!({
            "pck_crl_issuer_chain": "", "root_ca_crl": "invalid", "pck_crl": "00",
            "tcb_info_issuer_chain": "", "tcb_info": "{}", "tcb_info_signature": "00",
            "qe_identity_issuer_chain": "", "qe_identity": "{}", "qe_identity_signature": "00"
        }))
        .unwrap();
        let config = SecureClientConfig::new("https://relay.example").unwrap();
        let check = |bundle| {
            verify_intel(
                &[0],
                &[1],
                &[2; 32],
                &[3; 32],
                "manifest",
                Some(bundle),
                &config,
            )
        };
        assert!(
            check(&bundle)
                .await
                .unwrap_err()
                .safe_detail()
                .contains("invalid hex")
        );
        let malformed_der = BundledIntelCollateral {
            root_ca_crl: "00".into(),
            ..bundle.clone()
        };
        assert_eq!(
            check(&malformed_der).await.unwrap_err().safe_detail(),
            "Intel TDX quote or collateral verification failed"
        );
    }

    #[tokio::test]
    async fn nvidia_signing_key_cache_reuses_the_recent_key_set() {
        let keys = Arc::new(parse_nvidia_jwks(br#"{"keys":[{"kid":"current"}]}"#).unwrap());
        let cache = NvidiaSigningKeys::default();
        *cache.cache.lock().await = Some((Instant::now(), Arc::clone(&keys)));
        let http = reqwest::Client::new();
        let selected = cache.get(&http, "current", 1024).await.unwrap();
        assert!(Arc::ptr_eq(&selected, &keys));
    }

    fn report() -> AttestationReport {
        AttestationReport {
            signing_algo: Some("ed25519".into()),
            signing_public_key: Some(
                "d04ab232742bb4ab3a1368bd4615e4e6d0224ab71a016baf8520a332c9778737".into(),
            ),
            signing_address: Some(
                "d04ab232742bb4ab3a1368bd4615e4e6d0224ab71a016baf8520a332c9778737".into(),
            ),
            nonce: Some("11".repeat(32)),
            request_nonce: None,
            tls_fingerprint: Some("22".repeat(32)),
            tls_cert_fingerprint: None,
            model_name: Some("model/a".into()),
            intel_quote: Some("00".into()),
            dstack_attestation: None,
            amd_collateral: None,
            intel_collateral: None,
            nvidia_payload: Some(serde_json::json!({"nonce": "11".repeat(32)})),
            app_compose: Some("services: {}".into()),
            info: None,
            tcb_info: None,
        }
    }

    #[test]
    fn report_identity_rejects_mutated_nonce_model_and_algorithm() {
        let mut candidate = report();
        assert!(validate_report_identity(&candidate, &[0x11; 32], "model/a", "ed25519",).is_ok());

        candidate.nonce = Some("12".repeat(32));
        assert!(validate_report_identity(&candidate, &[0x11; 32], "model/a", "ed25519",).is_err());
        candidate = report();
        candidate.model_name = Some("model/b".into());
        assert!(validate_report_identity(&candidate, &[0x11; 32], "model/a", "ed25519",).is_err());
        candidate = report();
        candidate.model_name = None;
        assert!(validate_report_identity(&candidate, &[0x11; 32], "model/a", "ed25519",).is_err());
        candidate = report();
        candidate.signing_algo = Some("ecdsa".into());
        assert!(validate_report_identity(&candidate, &[0x11; 32], "model/a", "ed25519",).is_err());
        candidate = report();
        assert!(validate_report_identity(&candidate, &[0x12; 32], "model/a", "ed25519",).is_err());
    }

    fn group_wire() -> Value {
        let primary = serde_json::json!({
            "signing_algo": "ed25519", "signing_public_key": report().signing_public_key,
            "signing_address": report().signing_address, "nonce": "11".repeat(32),
            "tls_fingerprint": "22".repeat(32), "model_name": "model/a",
            "intel_quote": "00", "nvidia_payload": {"nonce": "11".repeat(32)},
            "app_compose": "primary",
        });
        let mut peer = primary.clone();
        peer["tls_fingerprint"] = Value::String("33".repeat(32));
        peer["app_compose"] = Value::String("peer".into());
        let mut wire = primary.clone();
        wire["worker_attestations"] = serde_json::json!([primary, peer]);
        wire
    }

    #[test]
    fn gateway_group_requires_the_exact_selected_worker_and_every_peer_identity() {
        let parse = |wire| {
            parse_worker_reports(
                wire,
                super::super::GATEWAY_GROUP_ATTESTATION_PROTOCOL,
                &[0x11; 32],
                "model/a",
            )
        };
        let reports = parse(group_wire()).unwrap();
        assert_eq!(reports.len(), 2);
        assert_ne!(reports[0].tls_fingerprint(), reports[1].tls_fingerprint());
        assert_eq!(reports[1].workload_manifest().unwrap(), "peer");
        for (field, value) in [
            ("nonce", "12".repeat(32)),
            ("request_nonce", "12".repeat(32)),
            ("model_name", "other".into()),
            ("signing_algo", "ecdsa".into()),
            ("signing_public_key", "44".repeat(32)),
            ("signing_address", "44".repeat(32)),
        ] {
            let mut changed = group_wire();
            changed["worker_attestations"][1][field] = Value::String(value);
            assert!(parse(changed).is_err(), "{field}");
        }
        let mut changed = group_wire();
        changed["worker_attestations"][1]["signing_public_key"] = Value::String("44".repeat(32));
        changed["worker_attestations"][1]["signing_address"] = Value::String("44".repeat(32));
        assert!(parse(changed).is_err());
        let mut changed = group_wire();
        changed["app_compose"] = Value::String("substituted".into());
        assert!(parse(changed).is_err());
        for group in [
            Value::Null,
            serde_json::json!([]),
            serde_json::json!({}),
            Value::Array(vec![
                group_wire()["worker_attestations"][0].clone();
                MAX_WORKER_ATTESTATIONS + 1
            ]),
        ] {
            let mut changed = group_wire();
            changed["worker_attestations"] = group;
            assert!(parse(changed).is_err());
        }
        let mut legacy = group_wire();
        legacy
            .as_object_mut()
            .unwrap()
            .remove("worker_attestations");
        assert!(parse(legacy.clone()).is_err());
        assert!(
            parse_worker_reports(
                legacy,
                super::super::GATEWAY_ATTESTATION_PROTOCOL,
                &[0x11; 32],
                "model/a"
            )
            .is_ok()
        );
        assert!(
            parse_worker_reports(
                group_wire(),
                super::super::GATEWAY_ATTESTATION_PROTOCOL,
                &[0x11; 32],
                "model/a"
            )
            .is_err()
        );
    }

    #[test]
    fn snp_contract_requires_every_peer_and_forbids_intel_worker_substitution() {
        let model = axiom_direct_verifier::near::MODEL;
        let parse = |value| {
            parse_worker_reports(
                value,
                super::super::SNP_GATEWAY_ATTESTATION_PROTOCOL,
                &[0x11; 32],
                model,
            )
        };
        let snp = |worker: &mut Value| {
            worker.as_object_mut().unwrap().remove("intel_quote");
            worker["model_name"] = Value::String(model.into());
            worker["dstack_attestation"] = Value::String("00".into());
            worker["amd_collateral"] = serde_json::json!({});
        };
        let mut wire = group_wire();
        snp(&mut wire);
        snp(&mut wire["worker_attestations"][0]);
        assert!(parse(wire.clone()).is_err());
        snp(&mut wire["worker_attestations"][1]);
        assert_eq!(parse(wire.clone()).unwrap().len(), 2);
        assert!(
            parse_worker_reports(
                wire.clone(),
                super::super::GATEWAY_GROUP_ATTESTATION_PROTOCOL,
                &[0x11; 32],
                model
            )
            .is_err()
        );
        for (field, value) in [
            ("intel_quote", serde_json::json!("00")),
            ("amd_collateral", Value::Null),
            ("dstack_attestation", Value::Null),
        ] {
            let mut mixed = wire.clone();
            mixed["worker_attestations"][1][field] = value;
            assert!(parse(mixed).is_err());
        }
        wire.as_object_mut().unwrap().remove("worker_attestations");
        assert!(parse(wire).is_err());
    }

    #[test]
    fn amd_claims_have_their_own_names_and_limit_the_lease() {
        let cpu = WorkerCpu::Snp(axiom_direct_verifier::near::Measurements {
            measurement: "ab".repeat(48),
            os_image_hash: "cd".repeat(32),
            app_id: "ef".repeat(20),
            compose_hash: "02".repeat(32),
            expires_at: 10,
        });
        assert!(cpu.check_expiry(10).is_ok());
        assert!(cpu.check_expiry(11).is_err());
        assert_eq!(cpu.check(None).label, "AMD SEV-SNP");
        assert_eq!(cpu.check(Some(2)).label, "Worker 2 (AMD SEV-SNP)");
        assert!(
            cpu.claims("worker_2_")
                .iter()
                .all(|claim| !claim.name.contains("intel"))
        );
    }

    #[tokio::test]
    async fn an_invalid_peer_quote_cannot_be_accepted_as_a_group_member() {
        let config = SecureClientConfig::new("https://relay.example").unwrap();
        let policy = TrustPolicy::default();
        let reports = parse_worker_reports(
            group_wire(),
            super::super::GATEWAY_GROUP_ATTESTATION_PROTOCOL,
            &[0x11; 32],
            "model/a",
        )
        .unwrap();
        let error = verify_worker(
            &reports[1],
            &[0x11; 32],
            &policy,
            &config,
            &NvidiaSigningKeys::default(),
            &CancellationToken::new(),
        )
        .await
        .unwrap_err();
        assert_eq!(
            error.kind(),
            axiom_inference::ProviderFailureKind::AttestationRejected
        );
    }

    #[tokio::test]
    #[ignore = "read-only live NEAR, Intel and NVIDIA verification; no inference or credentials"]
    async fn live_near_gateway_group_verifies_all_worker_environments() {
        let config = SecureClientConfig::new("https://relay.example").unwrap();
        let policy = TrustPolicy::production().unwrap();
        let mut nonce = [0_u8; 32];
        OsRng.fill_bytes(&mut nonce);
        let model = "deepseek-ai/DeepSeek-V4.1-Flash-1017-abliterated";
        let url = Url::parse("https://cloud-api.near.ai/v1/attestation/report").unwrap();
        let client = pinned_client(
            &url,
            &config.endpoint_policy,
            config.attestation_timeout,
            false,
        )
        .await
        .unwrap();
        let response = client
            .get(url)
            .query(&[
                ("model", model),
                ("nonce", &hex::encode(nonce)),
                ("signing_algo", "ed25519"),
                ("include_tls_fingerprint", "true"),
            ])
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        let raw: Value = serde_json::from_slice(
            &bounded_body(response, config.limits.attestation_report_bytes)
                .await
                .unwrap(),
        )
        .unwrap();
        let entries = raw["model_attestations"].as_array().unwrap();
        assert!(!entries.is_empty() && entries.len() <= MAX_WORKER_ATTESTATIONS);
        let primary: AttestationReport = serde_json::from_value(entries[0].clone()).unwrap();
        let key = primary.model_key().unwrap();
        let mut verified_count = 0;
        for entry in entries {
            let report: AttestationReport = serde_json::from_value(entry.clone()).unwrap();
            if report.model_key().unwrap() != key {
                continue;
            }
            validate_report_identity(&report, &nonce, model, "ed25519").unwrap();
            let worker = verify_worker(
                &report,
                &nonce,
                &policy,
                &config,
                &NvidiaSigningKeys::default(),
                &CancellationToken::new(),
            )
            .await
            .unwrap();
            assert!(!worker.outdated_accepted);
            println!(
                "worker {}: Intel {}, NVIDIA verified, manifest {}",
                verified_count + 1,
                worker.cpu.check(None).status,
                worker.cpu.compose_hash()
            );
            if verified_count == 1 {
                let mut substituted = report.clone();
                substituted.app_compose = Some(format!("{} ", worker.manifest));
                let error = verify_worker(
                    &substituted,
                    &nonce,
                    &policy,
                    &config,
                    &NvidiaSigningKeys::default(),
                    &CancellationToken::new(),
                )
                .await
                .unwrap_err();
                assert!(error.to_string().contains("workload manifest"), "{error}");
                println!("worker 2: substituted manifest rejected by native quote verification");
            }
            verified_count += 1;
        }
        let gateway: AttestationReport =
            serde_json::from_value(raw["gateway_attestation"].clone()).unwrap();
        assert_eq!(gateway.echoed_nonce(), Some(hex::encode(nonce).as_str()));
        let intel = verify_intel(
            &decode_quote(
                gateway.intel_quote.as_deref().unwrap(),
                config.limits.attestation_quote_bytes,
            )
            .unwrap(),
            gateway.model_key().unwrap().as_bytes(),
            &decode_hex_32(gateway.tls_fingerprint().unwrap(), "gateway TLS").unwrap(),
            &nonce,
            &gateway.workload_manifest().unwrap(),
            gateway.intel_collateral.as_ref(),
            &config,
        )
        .await
        .unwrap();
        assert!(!accept_intel_status(&intel.status, &policy, &config).unwrap());
        println!(
            "gateway: Intel {}; all {verified_count} selected-key environments verified",
            intel.status
        );
    }

    #[test]
    fn report_data_binds_raw_key_tls_and_nonce() {
        let key = report().model_key().unwrap();
        let mut report_data = [0_u8; 64];
        let key_bytes = hex::decode(key.to_hex()).unwrap();
        report_data[..32].copy_from_slice(&Sha256::digest(
            [key_bytes.as_slice(), &[0x22; 32]].concat(),
        ));
        report_data[32..].copy_from_slice(&[0x11; 32]);
        assert!(
            verify_report_data(&report_data, key.as_bytes(), &[0x22; 32], &[0x11; 32],).is_ok()
        );

        report_data[0] ^= 1;
        assert!(
            verify_report_data(&report_data, key.as_bytes(), &[0x22; 32], &[0x11; 32],).is_err()
        );

        let response_address = [0x33_u8; 20];
        let mut response_report_data = [0_u8; 64];
        response_report_data[..32].copy_from_slice(&Sha256::digest(
            [response_address.as_slice(), &[0x22; 32]].concat(),
        ));
        response_report_data[32..].copy_from_slice(&[0x11; 32]);
        assert!(
            verify_report_data(
                &response_report_data,
                &response_address,
                &[0x22; 32],
                &[0x11; 32],
            )
            .is_ok()
        );
        assert!(
            verify_report_data(&response_report_data, &[0x34; 20], &[0x22; 32], &[0x11; 32],)
                .is_err()
        );
    }

    #[test]
    fn live_gateway_report_vectors_use_the_production_verifier() {
        #[derive(serde::Deserialize)]
        struct Vectors {
            report_data_vectors: Vec<GatewayVector>,
        }
        #[derive(serde::Deserialize)]
        struct GatewayVector {
            name: String,
            signing_key_hex: String,
            tls_fingerprint_hex: String,
            nonce_hex: String,
            report_data_hex: String,
            valid: bool,
        }
        let vectors: Vectors = serde_json::from_str(include_str!(
            "../../../../../fixtures/e2ee/near-gateway-v1.json"
        ))
        .unwrap();
        assert!(
            vectors
                .report_data_vectors
                .iter()
                .any(|vector| vector.valid)
        );
        for vector in vectors.report_data_vectors {
            let report = hex::decode(vector.report_data_hex).unwrap();
            let key = hex::decode(vector.signing_key_hex).unwrap();
            let tls =
                <[u8; 32]>::try_from(hex::decode(vector.tls_fingerprint_hex).unwrap()).unwrap();
            let nonce = <[u8; 32]>::try_from(hex::decode(vector.nonce_hex).unwrap()).unwrap();
            assert_eq!(
                verify_report_data(&report, &key, &tls, &nonce).is_ok(),
                vector.valid,
                "{}",
                vector.name
            );
        }
    }

    #[test]
    fn gateway_evidence_is_required_exactly_for_the_gateway_contract() {
        let nonce = [7_u8; 32];
        let valid = serde_json::json!({
            "signing_algo": "ed25519",
            "signing_address": "40599fb284f43953bb356b09080fd803c960fc10285ad90eca462ca711ad4acb",
            "nonce": hex::encode(nonce),
            "tls_fingerprint": "ab".repeat(32),
            "intel_quote": "00".repeat(16),
            "app_compose": "{\"services\":{}}",
            "intel_status": "UpToDate"
        });
        let parsed = parse_gateway_evidence(Some(&valid), true, &nonce, 64)
            .unwrap()
            .unwrap();
        assert_eq!(parsed.key.to_hex(), valid["signing_address"]);
        assert_eq!(parsed.tls_fingerprint, [0xab; 32]);
        assert_eq!(parsed.quote, vec![0; 16]);

        assert!(
            parse_gateway_evidence(None, false, &nonce, 64)
                .unwrap()
                .is_none()
        );
        assert!(parse_gateway_evidence(None, true, &nonce, 64).is_err());
        assert!(parse_gateway_evidence(Some(&valid), false, &nonce, 64).is_err());
        assert!(parse_gateway_evidence(Some(&valid), true, &[8; 32], 64).is_err());
        assert!(parse_gateway_evidence(Some(&valid), true, &nonce, 8).is_err());
        for (field, value) in [
            ("signing_algo", serde_json::json!("ecdsa")),
            ("signing_address", serde_json::json!("not-a-key")),
            ("nonce", serde_json::json!("00".repeat(32))),
            ("tls_fingerprint", serde_json::json!("ab".repeat(31))),
            ("intel_quote", serde_json::json!("")),
            ("app_compose", serde_json::json!("")),
            ("tls_fingerprint", serde_json::Value::Null),
        ] {
            let mut mutated = valid.clone();
            mutated[field] = value;
            assert!(
                parse_gateway_evidence(Some(&mutated), true, &nonce, 64).is_err(),
                "{field} mutation must be rejected"
            );
        }
    }

    #[test]
    fn authoritative_report_vectors_use_the_production_verifier() {
        #[derive(serde::Deserialize)]
        struct Vectors {
            report_data_vectors: Vec<ReportVector>,
        }
        #[derive(serde::Deserialize)]
        struct ReportVector {
            signing_key_hex: String,
            tls_fingerprint_hex: String,
            nonce_hex: String,
            report_data_hex: String,
            valid: bool,
        }
        let vectors: Vectors =
            serde_json::from_str(include_str!("../../../../../fixtures/e2ee/near-v2.json"))
                .unwrap();
        for vector in vectors.report_data_vectors {
            let report = hex::decode(vector.report_data_hex).unwrap();
            let key = hex::decode(vector.signing_key_hex).unwrap();
            let tls =
                <[u8; 32]>::try_from(hex::decode(vector.tls_fingerprint_hex).unwrap()).unwrap();
            let nonce = <[u8; 32]>::try_from(hex::decode(vector.nonce_hex).unwrap()).unwrap();
            assert_eq!(
                verify_report_data(&report, &key, &tls, &nonce).is_ok(),
                vector.valid
            );
            assert!(verify_report_data(&report[..63], &key, &tls, &nonce).is_err());
            assert!(
                verify_report_data(&[report.clone(), vec![0]].concat(), &key, &tls, &nonce)
                    .is_err()
            );
            assert!(verify_report_data(&report, &[], &tls, &nonce).is_err());
            let mut wrong_nonce = nonce;
            wrong_nonce[0] ^= 1;
            assert!(verify_report_data(&report, &key, &tls, &wrong_nonce).is_err());
            let mut wrong_tls = tls;
            wrong_tls[0] ^= 1;
            assert!(verify_report_data(&report, &key, &wrong_tls, &nonce).is_err());
        }
    }

    struct NvidiaFixture {
        jwt: String,
        jwks: Vec<u8>,
        anchor_hash: String,
        nonce: String,
    }

    fn nvidia_fixture(result: &Value, verdict_nonce: Option<String>) -> NvidiaFixture {
        nvidia_fixture_with_expiry(result, verdict_nonce, 2035)
    }

    fn nvidia_fixture_with_expiry(
        result: &Value,
        verdict_nonce: Option<String>,
        expiry_year: i32,
    ) -> NvidiaFixture {
        let mut ca_params = CertificateParams::default();
        ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        ca_params
            .distinguished_name
            .push(DnType::CommonName, "Test NVIDIA Intermediate");
        ca_params.key_usages = vec![
            KeyUsagePurpose::DigitalSignature,
            KeyUsagePurpose::KeyCertSign,
        ];
        ca_params.not_before = date_time_ymd(2020, 1, 1);
        ca_params.not_after = date_time_ymd(expiry_year, 1, 1);
        let ca_key = KeyPair::generate_for(&PKCS_ECDSA_P384_SHA384).unwrap();
        let ca_cert = ca_params.self_signed(&ca_key).unwrap();
        let issuer = Issuer::new(ca_params, ca_key);

        let mut leaf_params = CertificateParams::default();
        leaf_params
            .distinguished_name
            .push(DnType::CommonName, "Test NVIDIA Leaf");
        leaf_params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        leaf_params.not_before = date_time_ymd(2020, 1, 1);
        leaf_params.not_after = date_time_ymd(expiry_year, 1, 1);
        let leaf_key = KeyPair::generate_for(&PKCS_ECDSA_P384_SHA384).unwrap();
        let leaf_cert = leaf_params.signed_by(&leaf_key, &issuer).unwrap();

        let nonce = "ab".repeat(32);
        let header = general_purpose::URL_SAFE_NO_PAD
            .encode(serde_json::to_vec(&serde_json::json!({"alg":"ES384","kid":"test"})).unwrap());
        let payload = general_purpose::URL_SAFE_NO_PAD.encode(
            serde_json::to_vec(&serde_json::json!({
                "x-nvidia-overall-att-result": result,
                "eat_nonce": verdict_nonce.unwrap_or_else(|| nonce.clone()),
            }))
            .unwrap(),
        );
        let signing_key = SigningKey::from_pkcs8_der(&leaf_key.serialize_der()).unwrap();
        let signature: Signature = signing_key.sign(format!("{header}.{payload}").as_bytes());
        let signature = general_purpose::URL_SAFE_NO_PAD.encode(signature.to_bytes());
        let jwt = format!("{header}.{payload}.{signature}");
        let jwks = serde_json::to_vec(&serde_json::json!({
            "keys": [{
                "kid": "test",
                "x5c": [
                    general_purpose::STANDARD.encode(leaf_cert.der()),
                    general_purpose::STANDARD.encode(ca_cert.der()),
                ]
            }]
        }))
        .unwrap();
        NvidiaFixture {
            jwt,
            jwks,
            anchor_hash: hex::encode(Sha256::digest(ca_cert.der())),
            nonce,
        }
    }

    #[test]
    fn nvidia_verdict_requires_pinned_chain_signature_pass_and_fresh_nonce() {
        let fixture = nvidia_fixture(&Value::Bool(true), None);
        assert!(
            verify_nvidia_jwt(
                &fixture.jwt,
                &fixture.jwks,
                &fixture.nonce,
                std::slice::from_ref(&fixture.anchor_hash),
            )
            .is_ok()
        );

        let mut tampered = fixture.jwt.clone().into_bytes();
        let last = tampered.last_mut().unwrap();
        *last = if *last == b'A' { b'B' } else { b'A' };
        assert!(
            verify_nvidia_jwt(
                std::str::from_utf8(&tampered).unwrap(),
                &fixture.jwks,
                &fixture.nonce,
                std::slice::from_ref(&fixture.anchor_hash),
            )
            .is_err()
        );
        assert!(
            verify_nvidia_jwt(
                &fixture.jwt,
                &fixture.jwks,
                &"cd".repeat(32),
                std::slice::from_ref(&fixture.anchor_hash),
            )
            .is_err()
        );
        let rejected = nvidia_fixture(&Value::Bool(false), None);
        assert!(
            verify_nvidia_jwt(
                &rejected.jwt,
                &rejected.jwks,
                &rejected.nonce,
                std::slice::from_ref(&rejected.anchor_hash),
            )
            .is_err()
        );
        assert!(
            verify_nvidia_jwt(
                &fixture.jwt,
                &fixture.jwks,
                &fixture.nonce,
                &["00".repeat(32)],
            )
            .is_err()
        );
        let expired = nvidia_fixture_with_expiry(&Value::Bool(true), None, 2021);
        assert!(
            verify_nvidia_jwt(
                &expired.jwt,
                &expired.jwks,
                &expired.nonce,
                std::slice::from_ref(&expired.anchor_hash),
            )
            .is_err()
        );
    }

    #[tokio::test]
    async fn rotating_nvidia_key_set_can_exceed_legacy_limit_without_relaxing_verification() {
        let fixture = nvidia_fixture(&Value::Bool(true), None);
        let original: Value = serde_json::from_slice(&fixture.jwks).unwrap();
        let signing_key = original["keys"][0].clone();
        let key_size = serde_json::to_vec(&signing_key).unwrap().len();
        let mut keys = Vec::new();
        for index in 0..=(600 * 1024 / key_size) {
            let mut retired = signing_key.clone();
            retired["kid"] = format!("retired-{index}").into();
            keys.push(retired);
        }
        keys.push(signing_key);
        let bytes = serde_json::to_vec(&serde_json::json!({ "keys": keys })).unwrap();
        assert!(bytes.len() > 512 * 1024);
        let limit = SecureClientConfig::new("https://api.axiom.stream")
            .unwrap()
            .limits
            .nvidia_jwks_bytes;
        assert!(bytes.len() < limit);
        // The real vendor response can be chunked; do not rely on Content-Length.
        let response = reqwest::Response::from(http::Response::new(bytes));
        let bounded = bounded_body(response, limit).await.unwrap();
        assert!(
            verify_nvidia_jwt(
                &fixture.jwt,
                &bounded,
                &fixture.nonce,
                std::slice::from_ref(&fixture.anchor_hash),
            )
            .is_ok()
        );
        assert!(
            verify_nvidia_jwt(
                &fixture.jwt,
                &bounded,
                &"cd".repeat(32),
                std::slice::from_ref(&fixture.anchor_hash),
            )
            .is_err()
        );
        assert!(
            verify_nvidia_jwt(&fixture.jwt, &bounded, &fixture.nonce, &["00".repeat(32)]).is_err()
        );
        let oversized = reqwest::Response::from(http::Response::new(vec![b' '; limit + 1]));
        assert!(bounded_body(oversized, limit).await.is_err());
    }

    #[test]
    fn normalization_rejects_ambiguous_or_missing_model_selection() {
        assert!(normalize_report(serde_json::json!({"model_attestations": []})).is_err());
        assert!(
            normalize_report(serde_json::json!({
                "model_attestations": [{}, {}]
            }))
            .is_err()
        );
        let normalized = normalize_report(serde_json::json!({
            "nonce": "top",
            "model_attestations": [{"nonce": "selected"}]
        }))
        .unwrap();
        assert_eq!(normalized["nonce"], "selected");
    }

    #[tokio::test]
    #[ignore = "requires a live NEAR provider in AXIOM_NEAR_MODEL_BASE_URL and AXIOM_NEAR_UPSTREAM_MODEL"]
    async fn live_provider_attestation_verifies_locally() {
        let base_url = std::env::var("AXIOM_NEAR_MODEL_BASE_URL")
            .expect("AXIOM_NEAR_MODEL_BASE_URL is required for the ignored live test");
        let upstream_model = std::env::var("AXIOM_NEAR_UPSTREAM_MODEL")
            .expect("AXIOM_NEAR_UPSTREAM_MODEL is required for the ignored live test");
        let config = SecureClientConfig::new(
            &std::env::var("AXIOM_RELAY_URL").unwrap_or_else(|_| "https://api.axiom.stream".into()),
        )
        .unwrap();
        let credential = crate::ApiCredential::new(
            std::env::var("AXIOM_API_KEY").expect("AXIOM_API_KEY is required"),
        );
        let model = axiom_inference::ModelInfo {
            id: std::env::var("AXIOM_NEAR_MODEL_ID").expect("AXIOM_NEAR_MODEL_ID is required"),
            upstream_model,
            provider_base_url: base_url,
            attestation_protocol: std::env::var("AXIOM_NEAR_ATTESTATION_PROTOCOL")
                .unwrap_or_else(|_| super::super::ATTESTATION_PROTOCOL.into()),
            ..Default::default()
        };
        let (verified, _, _) = Box::pin(verify_model(
            &config,
            &credential,
            &model,
            &TrustPolicy::default(),
            &NvidiaSigningKeys::default(),
            &CancellationToken::new(),
        ))
        .await
        .unwrap();

        assert_eq!(verified.evidence.state, SecurityState::Verified);
        assert!(verified.evidence.checks.iter().all(|check| check.passed));
        assert_eq!(verified.model_key.to_hex().len(), 64);
        assert_eq!(
            verified.response_signing_address,
            verified.model_key.to_hex()
        );
    }
}
