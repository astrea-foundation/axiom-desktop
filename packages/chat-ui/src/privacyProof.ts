import type { ClientSessionState, SecurityEvidence } from "@axiom/chat-core/viewTypes";
import { chatTranslator, type ChatMessageKey, type ChatTranslator } from "./messages";

export const PROOF_IDLE_AFTER_MS = 30 * 60_000;
export const PROOF_REFRESH_RETRY_MS = 30_000;
export const PROOF_REFRESH_MAX_RETRY_MS = 5 * 60_000;

export type ProofState = "idle" | "verified" | "degraded" | "outdated" | "verifying" | "failed" | "expired" | "unavailable" | "unverified" | "development";

export function outdatedTeeState(session: ClientSessionState | null, modelId: string): "outdated" | "degraded" | undefined {
  const state = session?.security?.state;
  if (state === "outdated" || state === "degraded") return state;
  if (state === "verifying" && session?.securityEvidence?.modelId === modelId
    && session.securityEvidence.status.state === "degraded") return "degraded";
  return undefined;
}

export function proofState(session: ClientSessionState, modelId: string, now: number): ProofState {
  if (session.securityVerificationPending || session.security?.state === "verifying") return "verifying";
  if (session.security?.state === "failed") return "failed";
  if (session.security?.state === "outdated") return "outdated";
  if (session.security?.state === "unattested_development") return "development";
  if (session.needsResync) return "unavailable";
  if (session.securityVerificationError) return "unavailable";
  const evidence = session.securityEvidence;
  if (session.security?.state !== "verified" && session.security?.state !== "degraded") return "unverified";
  if (!evidence || evidence.modelId !== modelId || evidence.status.state !== session.security.state) return "unavailable";
  if (!Number.isFinite(evidence.hardExpiresAtUnixSeconds) || evidence.hardExpiresAtUnixSeconds * 1000 <= now) return "expired";
  return session.security.state;
}

export const proofLabels: Record<ProofState, string> = {
  idle: "Idle",
  degraded: "Privacy updates needed", outdated: "Privacy updates required",
  verified: "Privacy verified", verifying: "Verifying privacy", failed: "Unable to verify privacy",
  expired: "Report needs refresh", unavailable: "Proof unavailable", unverified: "Verify privacy", development: "Unattested dev",
};

const proofLabelKeys: Record<ProofState, ChatMessageKey> = {
  idle: "privacy.state.idle",
  degraded: "privacy.state.degraded",
  outdated: "privacy.state.outdated",
  verified: "privacy.state.verified",
  verifying: "privacy.state.verifying",
  failed: "privacy.state.failed",
  expired: "privacy.state.expired",
  unavailable: "privacy.state.unavailable",
  unverified: "privacy.state.unverified",
  development: "privacy.state.development",
};

export function proofLabel(state: ProofState, t: ChatTranslator = chatTranslator("en")): string {
  return t(proofLabelKeys[state]);
}

/** Renew the selected environment report shortly before its lease expires. */
export function proofRefreshDue(session: ClientSessionState, modelId: string, now: number): boolean {
  const evidence = session.securityEvidence;
  if (!evidence || evidence.modelId !== modelId) return true;
  const expires = evidence.hardExpiresAtUnixSeconds * 1000;
  if (!Number.isFinite(expires)) return true;
  const lifetime = expires - evidence.verifiedAtUnixSeconds * 1000;
  if (!Number.isFinite(lifetime) || lifetime <= 0) return true;
  const margin = Math.min(30_000, Math.max(1000, lifetime / 2));
  return now >= expires - margin;
}

export function verificationAge(at: number, now: number, t: ChatTranslator = chatTranslator("en")): string {
  const seconds = Math.max(0, Math.floor(now / 1000 - at));
  if (seconds < 5) return t("privacy.ageNow");
  if (seconds < 60) return t("privacy.ageSec", { n: seconds });
  if (seconds < 3600) return t("privacy.ageMin", { n: Math.floor(seconds / 60) });
  if (seconds < 86400) return t("privacy.ageHour", { n: Math.floor(seconds / 3600) });
  return t("privacy.ageDay", { n: Math.floor(seconds / 86400) });
}

export type ProofGroupId =
  | "gatewayHardware"
  | "gatewayCode"
  | "gatewayKey"
  | "hardware"
  | "sourceProvenance"
  | "keyFreshness"
  | "workloadModel"
  | "workload"
  | "encryptionKey"
  | "freshness";

export function proofGroups(evidence: SecurityEvidence, t: ChatTranslator = chatTranslator("en")) {
  if (evidence.attestationProtocol === "axiom-gateway-v2") {
    return [
      { id: "gatewayHardware" as ProofGroupId, title: t("privacy.group.gatewayHardware"), explanation: t("privacy.group.gatewayHardwareDesc"), names: ["Gateway hardware attestation"] },
      { id: "gatewayCode" as ProofGroupId, title: t("privacy.group.gatewayCode"), explanation: t("privacy.group.gatewayCodeDesc"), names: ["Gateway workload provenance"] },
      { id: "gatewayKey" as ProofGroupId, title: t("privacy.group.gatewayKey"), explanation: t("privacy.group.gatewayKeyDesc"), names: ["Gateway challenge and encryption key"] },
    ].map(group => ({ ...group, checks: evidence.checks.filter(check => group.names.includes(check.name)),
      passed: group.names.every(name => evidence.checks.some(check => check.name === name && check.passed)) }));
  }
  if (evidence.attestationProtocol === "tinfoil-snp-sigstore-v1") {
    return [
      { id: "hardware" as ProofGroupId, title: t("privacy.group.hardware"), explanation: t("privacy.group.tinfoilHardwareDesc"), names: ["AMD SEV-SNP router attestation"] },
      { id: "sourceProvenance" as ProofGroupId, title: t("privacy.group.sourceProvenance"), explanation: t("privacy.group.sourceProvenanceDesc"), names: ["Measured router matches Sigstore build provenance"] },
      { id: "keyFreshness" as ProofGroupId, title: t("privacy.group.keyFreshness"), explanation: t("privacy.group.keyFreshnessDesc"), names: ["Live TLS identity and attested HPKE key"] },
    ].map((group) => ({ ...group,
      checks: evidence.checks.filter((check) => group.names.includes(check.name)),
      passed: group.names.every((name) => evidence.checks.some((check) => check.name === name && check.passed)),
    }));
  }
  if (evidence.attestationProtocol === "axiom-snp-nvidia-v1") {
    return [
      { id: "hardware" as ProofGroupId, title: t("privacy.group.hardware"), explanation: t("privacy.group.directHardwareDesc"), names: ["AMD SEV-SNP", "NVIDIA confidential GPU"] },
      { id: "workloadModel" as ProofGroupId, title: t("privacy.group.directWorkloadModel"), explanation: t("privacy.group.directWorkloadModelDesc"), names: ["Measured workload and worker keys", "Verified model inventory"] },
      { id: "freshness" as ProofGroupId, title: t("privacy.group.freshness"), explanation: t("privacy.group.directFreshnessDesc"), names: ["CPU-bound TLS certificate"] },
    ].map((group) => ({ ...group,
      checks: evidence.checks.filter((check) => group.names.includes(check.name)),
      passed: group.names.every((name) => evidence.checks.some((check) => check.name === name && check.passed)),
    }));
  }
  const chutesRelease = evidence.attestationProtocol === "chutes-tdx-nvidia-release-v1";
  if (chutesRelease || evidence.attestationProtocol === "chutes-hardware-development-v1") {
    return [
      { id: "hardware" as const, title: t("privacy.group.hardware"), explanation: t("privacy.group.nearHardwareDesc"), names: ["Intel TDX", "NVIDIA GPU"] },
      { id: "keyFreshness" as const, title: t("privacy.group.keyFreshness"), explanation: t("privacy.group.chutesFreshnessDesc"), names: ["Chutes encryption key and fresh challenge"] },
      { id: "workload" as const, title: t(chutesRelease ? "privacy.chutesRelease" : "privacy.chutesProvenance"),
        explanation: t("privacy.chutesScope"), names: [chutesRelease ? "Repository release authorization" : "Application provenance"] },
    ].map(group => ({ ...group, checks: evidence.checks.filter(check => group.names.includes(check.name)),
      passed: group.names.every(name => evidence.checks.some(check => check.name === name && check.passed)) }));
  }
  if (evidence.attestationProtocol === "chutes-intel-tdx-nvidia-v1") {
    return [
      { id: "hardware" as ProofGroupId, title: t("privacy.group.hardware"), explanation: t("privacy.group.chutesHardwareDesc"), names: ["Intel TDX", "NVIDIA GPU evidence"] },
      { id: "workload" as ProofGroupId, title: t("privacy.group.chutesWorkload"), explanation: t("privacy.group.chutesWorkloadDesc"), names: ["Chutes guest measurements"] },
      { id: "freshness" as ProofGroupId, title: t("privacy.group.freshness"), explanation: t("privacy.group.chutesFreshnessDesc"), names: ["Fresh ML-KEM recipient key"] },
    ].map((group) => ({ ...group,
      checks: evidence.checks.filter((check) => group.names.includes(check.name)),
      passed: group.names.every((name) => evidence.checks.some((check) => check.name === name && check.passed)),
    }));
  }
  const snp = evidence.attestationProtocol === "near-snp-nvidia-gateway-v1";
  const gateway = snp || evidence.attestationProtocol === "near-tdx-nvidia-gateway-v1"
    || evidence.attestationProtocol === "near-tdx-nvidia-gateway-v2";
  const nearSession = gateway || evidence.attestationProtocol === "near-tdx-nvidia-v2";
  if (!nearSession && evidence.attestationProtocol !== "near-tdx-nvidia-v1") return [];
  return [
    ...(gateway ? [{
      id: "gatewayHardware" as const,
      title: t("privacy.group.gatewayHardware"),
      explanation: t("privacy.group.nearGatewayDesc"),
      names: ["NEAR gateway (Intel TDX)", "Attested gateway TLS key", "Gateway workload manifest"],
    }] : []),
    {
      id: "hardware" as ProofGroupId,
      title: t("privacy.group.hardware"),
      explanation: t(snp ? "privacy.group.nearSnpHardwareDesc" : "privacy.group.nearHardwareDesc"),
      names: [snp ? "AMD SEV-SNP" : "Intel TDX", "NVIDIA GPU"],
    },
    {
      id: "encryptionKey" as ProofGroupId,
      title: t("privacy.group.encryptionKey"),
      explanation: t("privacy.group.encryptionKeyDesc"),
      names: ["Model encryption key", "Model identity", nearSession ? "Attested worker TLS key" : "Live TLS endpoint", ...(gateway ? ["Workload manifest"] : [])],
    },
    {
      id: "freshness" as ProofGroupId,
      title: t("privacy.group.freshness"),
      explanation: t("privacy.group.freshnessDesc"),
      names: ["Fresh challenge"],
    },
  ].map((group) => ({ ...group,
    checks: evidence.checks.filter((check) => group.names.includes(check.name)),
    passed: group.names.every((name) => evidence.checks.some((check) => check.name === name && check.passed)),
  }));
}

/** The composer describes environment attestation, independently of reply/tool history. */
export function proofBadge(session: ClientSessionState, reportState: ProofState, t: ChatTranslator = chatTranslator("en")): { label: string; tone: "success" | "danger" | "warning" | "muted" } {
  if (reportState === "failed") return { label: proofLabel("failed", t), tone: "warning" };
  if (outdatedTeeState(session, session.settings?.model ?? session.securityEvidence?.modelId ?? "") === "degraded") return { label: proofLabel("degraded", t), tone: "warning" };
  if (reportState === "outdated") return { label: proofLabel("outdated", t), tone: "warning" };
  return { label: proofLabel(reportState, t), tone: reportState === "verified" ? "success"
    : reportState === "expired" || reportState === "development" ? "warning" : "muted" };
}
