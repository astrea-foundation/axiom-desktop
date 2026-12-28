import assert from "node:assert/strict";
import test from "node:test";
import type { ClientTimelineItem } from "@axiom/axiom-acp-client";
import {
  FEEDBACK_ERROR_CODES,
  feedbackErrorCode,
  messageRevisionSources,
  presentTimeline,
  requestUsageFeedbackCode,
  resolveTimelineErrorCode,
  summaryFeedbackCode,
} from "../src/renderer/src/components/timelinePresentation";

function item(
  kind: ClientTimelineItem["kind"],
  id: string,
  turnId: string,
  text: string,
  status = "completed",
): ClientTimelineItem {
  return { id, turnId, kind, text, status };
}

test("regeneration after steering starts from the original turn prompt", () => {
  const original = item("user", "prompt", "turn-1", "Original prompt");
  const next = item("user", "next", "turn-2", "Next prompt");
  const sources = messageRevisionSources([
    original,
    item("assistant", "partial", "turn-1", "Before steering"),
    { ...item("user", "steer", "turn-1", "Steering"), raw: { metadata: { steering: true } } },
    item("assistant", "final", "turn-1", "After steering"),
    next,
    item("assistant", "next-reply", "turn-2", "Next reply"),
    item("assistant", "orphan", "unknown-turn", "No original prompt"),
  ]);
  assert.equal(sources.get("prompt"), original);
  assert.equal(sources.get("partial"), original);
  assert.equal(sources.get("final"), original);
  assert.equal(sources.get("next-reply"), next);
  assert.equal(sources.has("steer"), false);
  assert.equal(sources.has("orphan"), false);
});

test("authoritative assistant-before-reasoning records render as one response", () => {
  const rows = presentTimeline([
    item("assistant", "assistant-row", "turn-1", "final answer"),
    item("reasoning", "reasoning-row", "turn-1", "private thought"),
  ]);
  assert.equal(rows.length, 1);
  assert.equal(rows[0]?.kind, "message");
  if (rows[0]?.kind !== "message") return;
  assert.equal(rows[0].message.content, "final answer");
  assert.equal(rows[0].message.reasoningContent, "private thought");
  assert.equal(rows[0].message.status, "complete");
});

test("native continuation responses retain the original prompt as their revision source", () => {
  const original = item("user", "original", "first-turn", "Original request");
  const continued = { ...item("assistant", "continuation-start", "continued-turn", ""), raw: { metadata: { continuation: true } } };
  const reply = item("assistant", "continued-reply", "continued-turn", "Continued answer");
  const timeline = [original, item("assistant", "partial", "first-turn", "Partial answer"), continued, reply];
  assert.equal(messageRevisionSources(timeline).get(reply.id), original);
  const rows = presentTimeline(timeline);
  assert.equal(rows.filter(row => row.kind === "message" && row.message.role === "user").length, 1);
  assert.equal(rows.some(row => row.key === continued.id), false);
});

test("live reasoning-before-assistant records render as one response", () => {
  const rows = presentTimeline([
    item("reasoning", "reasoning:turn-1", "turn-1", "private thought", "streaming"),
    item("assistant", "assistant:turn-1", "turn-1", "partial answer", "streaming"),
  ]);
  assert.equal(rows.length, 1);
  assert.equal(rows[0]?.kind, "message");
  if (rows[0]?.kind !== "message") return;
  assert.equal(rows[0].message.content, "partial answer");
  assert.equal(rows[0].message.reasoningContent, "private thought");
  assert.equal(rows[0].message.status, "streaming");
});

test("turn identity prevents unrelated response rows from being merged", () => {
  const rows = presentTimeline([
    item("assistant", "assistant-1", "turn-1", "one"),
    item("reasoning", "reasoning-2", "turn-2", "two"),
  ]);
  assert.equal(rows.length, 2);
});

test("empty terminal placeholders disappear but failures remain explicit", () => {
  const rows = presentTimeline([
    item("assistant", "empty", "turn-1", ""),
    item("assistant", "failed", "turn-2", "unverified partial", "failed"),
  ]);
  assert.equal(rows.length, 1);
  assert.equal(rows[0]?.kind, "message");
  if (rows[0]?.kind !== "message") return;
  assert.equal(rows[0].message.status, "failed");
  assert.equal(rows[0].message.terminalVerified, false);
});

test("a per-item terminal marker is preserved without consulting session preflight", () => {
  const assistant = {
    ...item("assistant", "verified", "turn-1", "verified answer"),
    terminalVerified: true,
  };
  const rows = presentTimeline([assistant]);
  assert.equal(rows[0]?.kind, "message");
  if (rows[0]?.kind !== "message") return;
  assert.equal(rows[0].message.terminalVerified, true);
});

test("empty process-state notices do not create blank transcript cards", () => {
  const rows = presentTimeline([
    item("activity", "security-state", "", ""),
    item("activity", "provider-state", "", "Provider connected"),
    item("error", "failed-state", "", "", "failed"),
  ]);
  assert.deepEqual(
    rows.map((row) => row.key),
    ["provider-state", "failed-state"],
  );
});

test("routine security notices do not split reasoning from the assistant", () => {
  const rows = presentTimeline([
    item("assistant", "assistant-row", "turn-1", "", "in_progress"),
    {
      ...item("activity", "provider-status", "", "Verifying model attestation"),
      raw: { kind: "notice", metadata: { code: "provider_status" } },
    },
    item("reasoning", "provider:17", "", "[provider] Verifying model attestation", "streaming"),
    {
      ...item("activity", "security-status", "", "TEE verified"),
      raw: { kind: "notice", metadata: { code: "security_status" } },
    },
    item("reasoning", "reasoning-row", "turn-1", "thinking", "in_progress"),
  ]);
  assert.equal(rows.length, 1);
  assert.equal(rows[0]?.kind, "message");
  if (rows[0]?.kind !== "message") return;
  assert.equal(rows[0].message.reasoningContent, "thinking");
  assert.equal(rows[0].message.status, "streaming");
});

test("provider failures and ordinary content mentioning verification remain visible", () => {
  const timeline: ClientTimelineItem[] = [
    {
      ...item("error", "provider-error", "", "Connection failed", "failed"),
      raw: { kind: "notice", metadata: { code: "provider_status", connected: false } },
    },
    item("reasoning", "provider:18", "", "[provider status] Connection failed", "streaming"),
    item("assistant", "reply", "turn-1", "Verifying model attestation"),
    item("activity", "warning", "", "Verifying model attestation"),
  ];
  assert.deepEqual(presentTimeline(timeline).map((row) => row.key), timeline.map((row) => row.id));
});


test("permission cards own pending decisions; redundant approval notices stay out of the transcript", () => {
  const timeline: ClientTimelineItem[] = [
    { ...item("activity", "pending-permission", "", "Allow read file?", "pending"), raw: { kind: "notice", metadata: { code: "permission" } } },
    { ...item("activity", "allowed-permission", "", "Allow read file?", "completed"), raw: { kind: "notice", metadata: { code: "permission", allowed: true } } },
    { ...item("error", "denied-permission", "", "You denied this action", "failed"), raw: { kind: "notice", metadata: { code: "permission", allowed: false } } },
  ];
  assert.deepEqual(presentTimeline(timeline).map((row) => row.key), ["denied-permission"]);
});

test("feedback error code resolution preserves allowlisted codes and rejects arbitrary metadata", () => {
  assert.equal(summaryFeedbackCode({ metadata: { code: "summary_output_limit" } }), "summary_output_limit");
  assert.equal(summaryFeedbackCode({ metadata: { code: "gateway_rate_limited" } }), undefined);
  assert.equal(feedbackErrorCode({ metadata: { code: "gateway_rate_limited", file: "secret.png" } }), "gateway_rate_limited");
  assert.equal(feedbackErrorCode({ metadata: { code: "vault_sync_conflict" } }), "vault_sync_conflict");
  assert.equal(feedbackErrorCode({ metadata: { code: "secret.png" } }), undefined);
  assert.equal(feedbackErrorCode({ metadata: { code: "provider_status" } }), undefined);
  assert.equal(requestUsageFeedbackCode("RATE_LIMITED"), "gateway_rate_limited");
  assert.equal(requestUsageFeedbackCode("PROVIDER_REQUEST_FAILED"), "provider_request_failed");
  assert.equal(requestUsageFeedbackCode("secret_user_prompt"), undefined);
  assert.equal(requestUsageFeedbackCode("toString"), undefined);
  for (const code of FEEDBACK_ERROR_CODES) {
    assert.match(code, /^[a-z0-9_]{1,80}$/);
  }
});

test("resolveTimelineErrorCode prefers metadata, then failed turn usage, then reply/banner classification, then activity_error", () => {
  const errItem: ClientTimelineItem = {
    ...item("error", "err-1", "turn-1", "Something broke", "failed"),
    raw: { metadata: { code: "vault_sync_conflict", detail: "private-thread" } },
  };
  assert.equal(
    resolveTimelineErrorCode(errItem, [{ turnId: "turn-1", state: "failed", errorCode: "RATE_LIMITED" }]),
    "vault_sync_conflict",
  );

  // Provider status error banner on Desktop
  const providerErr: ClientTimelineItem = {
    ...item("error", "err-provider", "", "Connection failed", "failed"),
    raw: { kind: "notice", metadata: { code: "provider_status", connected: false } },
  };
  assert.equal(resolveTimelineErrorCode(providerErr), "provider_status_failed");

  // Desktop/Web failed turn usage correlation when item.raw carries no allowlisted code
  const usageErr: ClientTimelineItem = {
    ...item("error", "err-usage", "turn-2", "Temporary failure", "failed"),
    raw: { kind: "notice", metadata: { code: "error" } },
  };
  assert.equal(
    resolveTimelineErrorCode(usageErr, [
      { turnId: "turn-1", state: "failed", errorCode: "INVALID_RESPONSE" },
      { turnId: "turn-2", state: "completed", errorCode: null },
      { turnId: "turn-2", state: "failed", errorCode: "CONTEXT_LENGTH_EXCEEDED" },
    ]),
    "gateway_context_length_exceeded",
  );

  // Known reply failure fallback
  assert.equal(
    resolveTimelineErrorCode(item("error", "err-reply", "turn-3", "Tinfoil response timed out", "failed"), [], { interrupted: true }),
    "reply_interrupted",
  );
  assert.equal(
    resolveTimelineErrorCode(item("error", "err-reply-2", "turn-3", "Tinfoil encrypted exchange failed", "failed"), [], { interrupted: false }),
    "reply_failed",
  );

  // Desktop's fixed summary failures, with and without the error's own prefix
  assert.equal(
    resolveTimelineErrorCode(item("error", "err-summary", "turn-4", "The model ran out of room while summarizing this conversation. Your original conversation and media were kept.", "failed")),
    "summary_output_limit",
  );
  assert.equal(
    resolveTimelineErrorCode(item("error", "err-summary-2", "turn-4", "The model's summary of this conversation was too long to use.", "failed")),
    "summary_too_large",
  );

  // Legacy persisted banner fallback without leaking raw text
  assert.equal(
    resolveTimelineErrorCode(item("error", "err-sync", "turn-4", "Your chats changed on another device", "failed")),
    "vault_sync_conflict",
  );
  assert.equal(
    resolveTimelineErrorCode(item("error", "err-vid", "turn-5", "At most one video can be generated per message", "failed")),
    "tool_video_limit",
  );

  // Unclassified errors still safely fall back to activity_error
  assert.equal(
    resolveTimelineErrorCode({
      ...item("error", "err-unknown", "turn-6", "Unhandled private error mentioning /Users/alice/secret.txt", "failed"),
      raw: { metadata: { code: "/Users/alice/secret.txt" } },
    }),
    "activity_error",
  );
});

test("keep a verified empty length segment and its earlier answer exactly once", () => {
  const end = { ...item("assistant", "end", "turn", ""), terminalVerified: true, finishReason: "length" };
  assert.equal(presentTimeline([{ ...end, terminalVerified: false }]).length, 0);
  assert.equal(presentTimeline([end]).length, 1);
  const rows = presentTimeline([
    { ...end, id: "first", text: "Visible" },
    item("activity", "continuing", "turn", "Continuing…"),
    item("reasoning", "thinking", "turn", "Reasoning"),
    end,
  ]);
  assert.equal(rows.some(row => row.kind === "activity"), false);
  assert.deepEqual(rows.flatMap(row => row.kind === "message"
    ? [[row.message.content, row.message.continues, row.message.terminalVerified]] : []),
    [["Visible", true, true], ["", false, true]]);
});
