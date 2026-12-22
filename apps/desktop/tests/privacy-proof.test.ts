import assert from "node:assert/strict";
import test from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import type { ClientSessionState } from "@axiom/axiom-acp-client";
import { McpPrivacyDetails } from "@axiom/chat-ui/McpPrivacy";
import { splitStarterAction } from "@axiom/chat-ui/starterActions";
import { outdatedTeeState, proofBadge, proofGroups, proofRefreshDue, proofState } from "../src/renderer/src/privacyProof";
import { securityEvidence } from "../../../fixtures/desktop-security.mts";
const session = (): ClientSessionState => ({
  sessionId: "thread", title: null, cwd: "", settings: null, security: { state: "verified" },
  securityEvidence: securityEvidence(), timeline: [], modes: [], currentModeId: null,
  configOptions: [], interactions: [], running: false, needsResync: false, threadRevision: 0, lastTimelineSequence: 0,
});

test("outdated and accepted degraded environments stay yellow even with an authenticated reply", () => {
  const current = session();
  current.security = { state: "outdated" };
  assert.equal(proofState(current, "test-model", Date.now()), "outdated");
  assert.equal(proofBadge(current, "outdated").tone, "warning");
  current.security = { state: "degraded" };
  current.securityEvidence!.status.state = "degraded";
  current.timeline = [{ id: "answer", turnId: "turn", kind: "assistant", text: "Authenticated answer", status: "completed", terminalVerified: true }];
  assert.equal(proofState(current, "test-model", Date.now()), "degraded");
  assert.deepEqual(proofBadge(current, "degraded"), { label: "Privacy updates needed", tone: "warning" });
  assert.equal(proofState(current, "test-model", current.securityEvidence!.hardExpiresAtUnixSeconds * 1000), "expired");
  current.security = { state: "verifying" };
  assert.equal(outdatedTeeState(current, "test-model"), "degraded");
  assert.equal(outdatedTeeState(current, "another-model"), undefined);
  assert.equal(proofBadge(current, "verifying").tone, "warning");
  current.security = { state: "failed" };
  assert.equal(outdatedTeeState(current, "test-model"), undefined);
});

test("report verification requires a matching, unexpired report and no pending/error state", () => {
  const current = session();
  assert.equal(proofState(current, "test-model", Date.now()), "verified");
  assert.equal(proofState(current, "other-model", Date.now()), "unavailable");
  assert.equal(proofState({ ...current, securityEvidence: null }, "test-model", Date.now()), "unavailable");
  assert.equal(proofState(current, "test-model", current.securityEvidence!.hardExpiresAtUnixSeconds * 1000), "expired");
  assert.equal(proofState({ ...current, security: { state: "failed" } }, "test-model", Date.now()), "failed");
  assert.equal(proofState({ ...current, securityVerificationPending: true }, "test-model", Date.now()), "verifying");
  assert.equal(proofState({ ...current, securityVerificationError: "Unavailable" }, "test-model", Date.now()), "unavailable");
});

test("a hardware group cannot pass with a missing GPU check", () => {
  const report = securityEvidence();
  assert.ok(proofGroups(report).every((group) => group.passed));
  report.checks = report.checks.filter((check) => check.name !== "NVIDIA GPU");
  assert.equal(proofGroups(report)[0]!.passed, false);
});

test("NEAR worker sessions display the locally attested TLS key", () => {
  const report = securityEvidence();
  report.attestationProtocol = "near-tdx-nvidia-v2";
  report.checks = report.checks.map((check) => check.name === "Live TLS endpoint"
    ? { ...check, name: "Attested worker TLS key", detail: "quote-bound" } : check);
  assert.equal(proofGroups(report).length, 3);
  assert.ok(proofGroups(report).every((group) => group.passed));
  assert.ok(!proofGroups(report).flatMap((group) => group.names).includes("Live TLS endpoint"));
});

test("Tinfoil proof names the router and cannot claim independent GPU verification", () => {
  const report = securityEvidence();
  report.attestationProtocol = "tinfoil-snp-sigstore-v1";
  report.checks = ["AMD SEV-SNP router attestation", "Measured router matches Sigstore build provenance", "Live TLS identity and attested HPKE key"]
    .map((name) => ({ name, detail: "verified", passed: true }));
  const groups = proofGroups(report);
  assert.equal(groups.length, 3);
  assert.ok(groups.every((group) => group.passed));
  assert.match(groups[0]!.explanation, /router verifies its model workers/);
  report.checks.pop();
  assert.equal(proofGroups(report)[2]!.passed, false);
});

test("successful image and view steps cannot turn an environment badge into an incomplete reply", () => {
  const current = session();
  current.timeline = [
    { id: "question", turnId: "turn", kind: "user", text: "Make a landscape", status: "completed" },
    { id: "thought", turnId: "turn", kind: "reasoning", text: "Prepare the image", status: "completed" },
    { id: "generate", turnId: "turn", kind: "tool", text: "Generated image", status: "completed" },
    { id: "view", turnId: "turn", kind: "tool", text: "Viewed image", status: "completed" },
    { id: "thought-2", turnId: "turn", kind: "reasoning", text: "Inspect the result", status: "completed" },
    { id: "answer", turnId: "turn", kind: "assistant", text: "Done.", status: "completed", terminalVerified: true },
  ];
  assert.deepEqual(proofBadge(current, proofState(current, "test-model", Date.now())),
    { label: "Privacy verified", tone: "success" });
});

test("reply and tool history never determine environment attestation", () => {
  const current = session();
  for (const status of ["in_progress", "completed", "cancelled", "interrupted", "failed"]) {
    current.timeline = [
      { id: "answer", turnId: "turn", kind: "assistant", text: "Output", status },
      { id: "tool", turnId: "turn", kind: "tool", text: "Tool result", status },
      { id: "error", turnId: "turn", kind: "error", text: "Request error", status: "failed" },
    ];
    for (const running of [true, false]) {
      current.running = running;
      assert.deepEqual(proofBadge(current, "verified"), { label: "Privacy verified", tone: "success" });
    }
  }
  current.security = { state: "failed" };
  assert.deepEqual(proofBadge(current, "failed"), { label: "Unable to verify privacy", tone: "warning" });
});

test("completed replies cannot hide an expired or failed environment report", () => {
  const current = session();
  current.timeline = [{ id: "answer", kind: "assistant", text: "Done", status: "completed", terminalVerified: true }];
  const expiry = current.securityEvidence!.hardExpiresAtUnixSeconds * 1000;
  assert.deepEqual(proofBadge(current, proofState(current, "test-model", expiry)),
    { label: "Report needs refresh", tone: "warning" });
  current.securityVerificationPending = true;
  assert.deepEqual(proofBadge(current, proofState(current, "test-model", expiry)),
    { label: "Verifying privacy", tone: "muted" });
  current.securityVerificationPending = false;
  current.security = { state: "failed" };
  assert.deepEqual(proofBadge(current, "failed"), { label: "Unable to verify privacy", tone: "warning" });
});

test("rate limits and reply bookkeeping do not change the environment badge", () => {
  const current = session();
  current.requestUsage = [{ requestId: "request", modelId: "test-model", providerId: "test", turnId: "turn",
    purpose: "conversation", state: "failed", errorCode: "RATE_LIMITED", responseVerified: false }];
  current.timeline = [{ id: "error", turnId: "turn", kind: "error", text: "Rate limited", status: "failed" }];
  assert.equal(proofBadge(current, "verified").label, "Privacy verified");
  current.needsResync = true;
  assert.equal(proofBadge(current, proofState(current, "test-model", Date.now())).label, "Proof unavailable");
});

test("report explanations cover the recipient environment without reply verdicts", () => {
  const report = securityEvidence();
  for (const protocol of ["near-tdx-nvidia-v1", "near-tdx-nvidia-v2", "tinfoil-snp-sigstore-v1", "axiom-gateway-v2", "axiom-snp-nvidia-v1", "chutes-intel-tdx-nvidia-v1"]) {
    report.attestationProtocol = protocol;
    for (const group of proofGroups(report)) {
      assert.doesNotMatch(group.explanation, /repl(?:y|ies)|stream order|completion/i);
    }
  }
});

test("AstreaAI Direct media proof groups verify AMD SEV-SNP, NVIDIA GPU, workload, and TLS checks", () => {
  const report = {
    ...securityEvidence(),
    providerId: "axiom-direct",
    modelId: "direct:image-generation",
    attestationProtocol: "axiom-snp-nvidia-v1",
    checks: [
      { name: "AMD SEV-SNP", detail: "verified", passed: true },
      { name: "NVIDIA confidential GPU", detail: "verified", passed: true },
      { name: "Measured workload and worker keys", detail: "verified", passed: true },
      { name: "Verified model inventory", detail: "verified", passed: true },
      { name: "CPU-bound TLS certificate", detail: "verified", passed: true },
    ],
  };
  const groups = proofGroups(report);
  assert.equal(groups.length, 3);
  assert.ok(groups.every((group) => group.passed));
  report.checks = report.checks.filter((check) => check.name !== "NVIDIA confidential GPU");
  assert.equal(proofGroups(report)[0]!.passed, false);
});

test("Chutes media proof groups cover TDX/GPU, guest measurements, and ML-KEM key", () => {
  const report = {
    ...securityEvidence(),
    providerId: "chutes",
    modelId: "chutes:qwen-image-2512",
    attestationProtocol: "chutes-intel-tdx-nvidia-v1",
    checks: [
      { name: "Intel TDX", detail: "UpToDate", passed: true },
      { name: "NVIDIA GPU evidence", detail: "verified", passed: true },
      { name: "Chutes guest measurements", detail: "matched", passed: true },
      { name: "Fresh ML-KEM recipient key", detail: "verified", passed: true },
    ],
  };
  const groups = proofGroups(report);
  assert.equal(groups.length, 3);
  assert.ok(groups.every((group) => group.passed));
});

test("selected reports renew before expiry without extending their lease", () => {
  const current = session();
  const evidence = current.securityEvidence!;
  const expiry = evidence.hardExpiresAtUnixSeconds * 1000;
  assert.equal(proofRefreshDue(current, "test-model", expiry - 30_001), false);
  assert.equal(proofRefreshDue(current, "test-model", expiry - 30_000), true);
  assert.equal(proofRefreshDue(current, "test-model", expiry), true);
  assert.equal(proofState(current, "test-model", expiry), "expired");
  assert.equal(proofRefreshDue(current, "other-model", Date.now()), true);
  current.securityEvidence = null;
  assert.equal(proofRefreshDue(current, "test-model", Date.now()), true);
});

test("short leases renew proportionally and malformed leases require a fresh report", () => {
  const current = session();
  const evidence = current.securityEvidence!;
  evidence.verifiedAtUnixSeconds = 100;
  evidence.hardExpiresAtUnixSeconds = 110;
  assert.equal(proofRefreshDue(current, "test-model", 104_999), false);
  assert.equal(proofRefreshDue(current, "test-model", 105_000), true);
  evidence.verifiedAtUnixSeconds = Number.NaN;
  assert.equal(proofRefreshDue(current, "test-model", 100_000), true);
  evidence.hardExpiresAtUnixSeconds = Number.NaN;
  assert.equal(proofRefreshDue(current, "test-model", 100_000), true);
});

test("McpPrivacyDetails hides External services unless MCP tools are enabled or recorded", () => {
  const empty = renderToStaticMarkup(createElement(McpPrivacyDetails, {
    servers: [], selectedTools: [], session: { timeline: [] },
  }));
  assert.equal(empty, "");

  const enabledRemote = renderToStaticMarkup(createElement(McpPrivacyDetails, {
    servers: [{
      name: "tracker", displayName: "Tracker", command: "", args: [],
      remote: { url: "https://mcp.example.com/mcp", auth: "oauth" },
      enabled: true, environmentKeys: [], status: "tested",
      tools: [{ name: "mcp__tracker__search", description: "Search" }],
    }],
    selectedTools: ["mcp__tracker__search"],
    session: { timeline: [] },
  }));
  assert.match(enabledRemote, /External services/);
  assert.match(enabledRemote, /mcp\.example\.com/);

  const historicalRemote = renderToStaticMarkup(createElement(McpPrivacyDetails, {
    servers: [],
    selectedTools: [],
    session: {
      timeline: [{
        callId: "c1", name: "mcp__tracker__search", title: "Search", kind: "other", status: "completed",
        started: true, input: {}, content: [], locations: [],
        mcpSource: { server: "Tracker", destination: "https://history.example.com/mcp" },
      }].map((tool) => ({ tool })),
    },
  }));
  assert.match(historicalRemote, /External services/);
  assert.match(historicalRemote, /history\.example\.com/);
});

test("splitStarterAction parses Create a video prompts as video pills", () => {
  const parsed = splitStarterAction("Create a video of a dog running");
  assert.ok(parsed);
  assert.equal(parsed.action.id, "video");
  assert.equal(parsed.prefix, "Create a video of ");
  assert.equal(parsed.rest, "a dog running");
});

test("NEAR gateway contracts require the correct worker hardware and separate Intel gateway bindings", () => {
  for (const protocol of ["near-tdx-nvidia-gateway-v1", "near-tdx-nvidia-gateway-v2", "near-snp-nvidia-gateway-v1"]) {
    const report = securityEvidence();
    report.attestationProtocol = protocol;
    const snp = protocol === "near-snp-nvidia-gateway-v1";
    report.checks = report.checks.map(check => check.name === "Live TLS endpoint"
      ? { ...check, name: "Attested worker TLS key" } : check);
    for (const name of ["Workload manifest", "NEAR gateway (Intel TDX)", "Attested gateway TLS key", "Gateway workload manifest"])
      report.checks.push({ name, detail: "quote-bound", passed: true });
    if (snp) {
      assert.equal(proofGroups(report).find(group => group.id === "hardware")?.passed, false);
      report.checks = report.checks.map(check => check.name === "Intel TDX"
        ? { ...check, name: "AMD SEV-SNP", detail: "verified" } : check);
    }
    const groups = proofGroups(report);
    assert.equal(groups.length, 4);
    assert.ok(groups.every(group => group.passed));
    report.checks.pop();
    assert.equal(proofGroups(report)[0]?.passed, false);
  }
});

test("Chutes release authorization and preview provenance reflect only recorded checks", () => {
  for (const release of [false, true]) {
    const report = securityEvidence();
    report.attestationProtocol = release ? "chutes-tdx-nvidia-release-v1" : "chutes-hardware-development-v1";
    const provenance = release ? "Repository release authorization" : "Application provenance";
    report.checks = ["Intel TDX", "NVIDIA GPU", "Chutes encryption key and fresh challenge", provenance]
      .map(name => ({ name, passed: release || name !== provenance, detail: "fixture" }));
    const groups = proofGroups(report);
    assert.deepEqual(groups.map(group => group.passed), [true, true, release]);
    assert.match(groups[2]!.explanation, /Chutes manages the serving software and model weights/);
    report.checks.shift();
    assert.equal(proofGroups(report)[0]?.passed, false);
  }
});
