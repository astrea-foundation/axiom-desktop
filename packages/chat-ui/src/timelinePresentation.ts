import type { ClientTimelineItem } from "@axiom/chat-core/viewTypes";
import type { Message } from "@axiom/chat-core/types";

export type TimelinePresentationRow =
  | { kind: "message"; key: string; message: Message }
  | { kind: "tool"; key: string; item: ClientTimelineItem }
  | { kind: "activity"; key: string; item: ClientTimelineItem };

const providerStatusId = /^provider:\d+$/;

/** Revisions replace whole turns; a steering message is not a turn boundary. */
export function messageRevisionSources(items: ClientTimelineItem[]): Map<string, ClientTimelineItem> {
  const sources = new Map<string, ClientTimelineItem>();
  const turns = new Map<string, ClientTimelineItem>();
  let latest: ClientTimelineItem | undefined;
  for (const item of items) {
    if (item.kind === "user") {
      const metadata = (item.raw as { metadata?: { steering?: boolean } } | undefined)?.metadata;
      if (metadata?.steering || (item.turnId && turns.has(item.turnId))) continue;
      latest = item;
      if (item.turnId) turns.set(item.turnId, item);
      sources.set(item.id, item);
    } else if (item.kind === "assistant" || item.kind === "reasoning") {
      const metadata = (item.raw as { metadata?: { continuation?: boolean } } | undefined)?.metadata;
      if (metadata?.continuation && item.turnId && latest) turns.set(item.turnId, latest);
      const source = item.turnId ? turns.get(item.turnId) : latest;
      if (source) sources.set(item.id, source);
    }
  }
  return sources;
}

function messageStatus(
  status: string | undefined,
  fallback: Message["status"] = "complete",
): Message["status"] {
  switch (status) {
    case "pending": return "pending";
    case "in_progress":
    case "streaming": return "streaming";
    case "failed": return "failed";
    case "interrupted": return "interrupted";
    case "cancelled": return "cancelled";
    case "completed": return "complete";
    default: return fallback;
  }
}

function terminalRank(status: Message["status"]): number {
  switch (status) {
    case "failed": return 6;
    case "interrupted": return 5;
    case "cancelled": return 4;
    case "streaming": return 3;
    case "pending": return 2;
    case "complete": return 1;
  }
}

function combinedStatus(
  reasoning: ClientTimelineItem,
  assistant: ClientTimelineItem,
): Message["status"] {
  const candidates = [
    messageStatus(reasoning.status),
    messageStatus(assistant.status, "streaming"),
  ];
  return candidates.reduce((selected, candidate) =>
    terminalRank(candidate) > terminalRank(selected) ? candidate : selected
  );
}

function reasoningPresentation(item: ClientTimelineItem): Pick<Message, "reasoningContent" | "reasoningStreaming" | "reasoningDurationMs"> {
  return {
    reasoningContent: item.text,
    reasoningStreaming: (item.status === "streaming" || item.status === "in_progress") && !providerStatusId.test(item.id),
    reasoningDurationMs: item.reasoningDurationMs,
  };
}

function messageFor(item: ClientTimelineItem, status = item.status): Message {
  if (item.kind === "reasoning") {
    return {
      id: item.id,
      role: "assistant",
      status: messageStatus(status),
      content: "",
      ...reasoningPresentation(item),
      terminalVerified: item.terminalVerified === true,
      finishReason: item.finishReason,
    };
  }
  return {
    id: item.id,
    role: item.kind === "user" ? "user" : "assistant",
    status: messageStatus(status, item.kind === "user" ? "complete" : "streaming"),
    content: item.text,
    terminalVerified: item.terminalVerified === true,
    finishReason: item.finishReason,
  };
}

function combinedAssistantMessage(
  reasoning: ClientTimelineItem,
  assistant: ClientTimelineItem,
): Message {
  return {
    id: assistant.id,
    role: "assistant",
    status: combinedStatus(reasoning, assistant),
    content: assistant.text,
    ...reasoningPresentation(reasoning),
    terminalVerified: assistant.terminalVerified === true,
    finishReason: assistant.finishReason,
  };
}

function sameTurn(left: ClientTimelineItem, right: ClientTimelineItem): boolean {
  return Boolean(left.turnId && right.turnId && left.turnId === right.turnId);
}

function emptyTerminalAssistant(item: ClientTimelineItem): boolean {
  return item.kind === "assistant"
    && !item.text
    && !(item.terminalVerified === true && item.finishReason === "length" && item.status === "completed")
    && !["pending", "in_progress", "streaming"].includes(item.status ?? "");
}

function routineNotice(item: ClientTimelineItem): boolean {
  // Standard ACP presents connection notices as thought chunks. They are
  // operational status, not model reasoning. Failed connections remain visible.
  if (item.kind === "reasoning" && providerStatusId.test(item.id)) {
    if (item.text.includes("Connection interrupted. Retrying") || item.text.includes("Continuing…")) return false;
    return item.text.startsWith("[provider] ");
  }
  if (item.kind !== "activity" || !item.raw || typeof item.raw !== "object") return false;
  const raw = item.raw as Record<string, unknown>;
  if (raw.kind !== "notice" || !raw.metadata || typeof raw.metadata !== "object") return false;
  const code = (raw.metadata as Record<string, unknown>).code;
  // Keep these records in durable history; the composer owns their UI.
  return code === "provider_status" || code === "security_status" || code === "permission";
}

function pendingContinuationOrRetry(item: ClientTimelineItem): boolean {
  if (item.text === "Continuing…") return true;
  if (item.raw && typeof item.raw === "object") {
    const metadata = (item.raw as { metadata?: { code?: unknown } }).metadata;
    if (metadata?.code === "generation_recovery") return true;
  }
  return false;
}

export function hasActiveResponse(
  rows: TimelinePresentationRow[],
  activeTurnId?: string | null,
  turnsByItem?: ReadonlyMap<string, string | undefined>,
): boolean {
  // A trailing notice or tool row must not create another pending bubble.
  // Stop at the latest user message so an older turn cannot suppress it.
  let sawContinuation = false;
  for (let index = rows.length - 1; index >= 0; index -= 1) {
    const row = rows[index];
    if (row?.kind === "tool") {
      return ["pending", "in_progress"].includes(row.item.tool?.status ?? "");
    }
    if (row?.kind === "activity") {
      if (pendingContinuationOrRetry(row.item)) sawContinuation = true;
      continue;
    }
    if (row?.kind !== "message") continue;
    if (row.message.role === "user") return false;
    if (row.message.continues) continue;
    if (row.message.status === "pending" || row.message.status === "streaming") return true;
    // Once the active turn's final assistant reply is complete (and not waiting
    // on a tool call, continuation, or retry), do not flash a phantom
    // "Generating" bubble below it while persistence/turn cleanup finishes.
    if (!sawContinuation
      && row.message.status === "complete"
      && row.message.finishReason !== "length"
      && row.message.finishReason !== "tool_calls") {
      const rowTurnId = turnsByItem?.get(row.message.id);
      if (!rowTurnId || !activeTurnId || rowTurnId === activeTurnId) return true;
    }
    return false;
  }
  return false;
}

/**
 * Convert protocol timeline records to visual rows without inventing a
 * second transcript. Durable storage creates its assistant placeholder before
 * the optional reasoning item, while live ACP commonly delivers reasoning
 * first, so both adjacent orders are normalized by stable turn identity.
 */
export function presentTimeline(items: ClientTimelineItem[]): TimelinePresentationRow[] {
  // Filter before grouping so invisible status records cannot split a model's
  // reasoning and assistant output into two separate generation indicators.
  const timeline = items.filter((item) => !routineNotice(item));
  const rows: TimelinePresentationRow[] = [];
  for (let index = 0; index < timeline.length; index += 1) {
    const item = timeline[index];
    if (!item) continue;
    const next = timeline[index + 1];
    // Keep the disclosure mounted when an assistant message joins its reasoning.
    if (
      next
      && sameTurn(item, next)
      && item.kind === "reasoning"
      && next.kind === "assistant"
    ) {
      rows.push({
        kind: "message",
        key: item.id,
        message: combinedAssistantMessage(item, next),
      });
      index += 1;
    } else if (
      next
      && sameTurn(item, next)
      && item.kind === "assistant"
      && next.kind === "reasoning"
    ) {
      rows.push({
        kind: "message",
        key: next.id,
        message: combinedAssistantMessage(next, item),
      });
      index += 1;
    } else if (item.kind === "tool" && item.tool) {
      rows.push({ kind: "tool", key: item.id, item });
    } else if (item.kind === "user" || item.kind === "assistant" || item.kind === "reasoning") {
      if (emptyTerminalAssistant(item)) continue;
      const isLast = index === timeline.length - 1;
      const status = item.kind === "reasoning"
        && !isLast
        && item.status === "streaming"
        ? "completed"
        : item.status;
      rows.push({ kind: "message", key: item.id, message: messageFor(item, status) });
    } else {
      if (item.kind !== "error" && !item.text.trim()) continue;
      if (item.kind === "activity" && item.text === "Continuing…" && next) continue;
      rows.push({ kind: "activity", key: item.id, item });
    }
  }
  // Intermediate segments keep their real verification/status; only their
  // presentation changes (no duplicate action bar or stale Generating row).
  const byId = new Map(timeline.map((item) => [item.id, item]));
  const followingTurns = new Set<string>();
  for (let index = rows.length - 1; index >= 0; index -= 1) {
    const row = rows[index];
    if (!row) continue;
    const turnId = byId.get(row.key)?.turnId;
    if (!turnId) continue;
    if (row.kind === "message" && row.message.role === "assistant") {
      row.message.continues = followingTurns.has(turnId);
      followingTurns.add(turnId);
    } else if (row.kind === "tool") {
      followingTurns.add(turnId);
    }
  }
  return rows.filter((row) => row.kind !== "message" || !row.message.continues
    || row.message.content || row.message.reasoningContent);
}

/** Fixed allowlist of privacy-safe diagnostic error codes that may leave a chat in opt-in feedback. */
export const FEEDBACK_ERROR_CODES = new Set<string>([
  // Context compaction
  "summary_output_limit",
  "summary_too_large",
  "summary_recovery_exhausted",
  // Gateway request errors (closed set from @axiom/web-gateway)
  "gateway_request_failed",
  "gateway_configuration_error",
  "gateway_authentication_failed",
  "gateway_insufficient_credit",
  "gateway_rate_limited",
  "gateway_trial_capacity",
  "gateway_free_lifetime_image_limit",
  "gateway_free_lifetime_video_limit",
  "gateway_free_daily_image_limit",
  "gateway_free_daily_video_limit",
  "gateway_free_concurrent_chat_limit",
  "gateway_free_concurrent_image_limit",
  "gateway_free_concurrent_video_limit",
  "gateway_free_media_tier_required",
  "gateway_concurrent_chat_limit",
  "gateway_concurrent_image_limit",
  "gateway_concurrent_video_limit",
  "gateway_model_unavailable",
  "gateway_capability_mismatch",
  "gateway_attestation_unavailable",
  "gateway_attestation_rejected",
  "gateway_attestation_expired",
  "gateway_attestation_key_changed",
  "gateway_protocol_unsupported",
  "gateway_session_not_accepted",
  "gateway_receipt_unavailable",
  "gateway_context_length_exceeded",
  "gateway_invalid_request",
  "gateway_invalid_response",
  "gateway_cancelled",
  "gateway_transient_failure",
  "gateway_stream_timeout",
  "gateway_stream_interrupted",
  "gateway_response_too_large",
  "gateway_provider_disconnected",
  // Gateway session, transport, and media preparation errors
  "gateway_session_capacity",
  "gateway_session_rejected",
  "gateway_session_expired",
  "gateway_session_closed",
  "gateway_restarted",
  "gateway_account_error",
  "gateway_bad_request",
  "gateway_connection_error",
  "gateway_media_preparation_failed",
  // Reply, verification, and tool-runtime errors
  "reply_interrupted",
  "reply_failed",
  "reply_verification_failed",
  "reply_incomplete",
  "invalid_tool_batch",
  "tool_unavailable",
  "tool_batch_limit",
  "tool_image_limit",
  "tool_video_limit",
  "tool_execution_failed",
  // Attachment, vault, durable-job, and provider-status errors
  "attachment_unreadable",
  "image_request_too_large",
  "vault_sync_conflict",
  "vault_storage_full",
  "vault_lease_fenced",
  "vault_api_error",
  "vault_boundary_error",
  "vault_error",
  "durable_job_failed",
  "durable_job_invalid_artifact",
  "provider_request_failed",
  "provider_output_rejected",
  "provider_status_failed",
  "client_interrupted",
  "insufficient_credit",
  "rate_limited",
  "context_length_exceeded",
  "attestation_failed",
]);

const REQUEST_USAGE_ERROR_MAP: Readonly<Record<string, string>> = {
  REQUEST_FAILED: "gateway_request_failed",
  CONFIGURATION_ERROR: "gateway_configuration_error",
  AUTHENTICATION_FAILED: "gateway_authentication_failed",
  INSUFFICIENT_CREDIT: "gateway_insufficient_credit",
  RATE_LIMITED: "gateway_rate_limited",
  TRIAL_CAPACITY: "gateway_trial_capacity",
  FREE_LIFETIME_IMAGE_LIMIT: "gateway_free_lifetime_image_limit",
  FREE_LIFETIME_VIDEO_LIMIT: "gateway_free_lifetime_video_limit",
  FREE_DAILY_IMAGE_LIMIT: "gateway_free_daily_image_limit",
  FREE_DAILY_VIDEO_LIMIT: "gateway_free_daily_video_limit",
  FREE_CONCURRENT_CHAT_LIMIT: "gateway_free_concurrent_chat_limit",
  FREE_CONCURRENT_IMAGE_LIMIT: "gateway_free_concurrent_image_limit",
  FREE_CONCURRENT_VIDEO_LIMIT: "gateway_free_concurrent_video_limit",
  FREE_MEDIA_TIER_REQUIRED: "gateway_free_media_tier_required",
  CONCURRENT_CHAT_LIMIT: "gateway_concurrent_chat_limit",
  CONCURRENT_IMAGE_LIMIT: "gateway_concurrent_image_limit",
  CONCURRENT_VIDEO_LIMIT: "gateway_concurrent_video_limit",
  MODEL_UNAVAILABLE: "gateway_model_unavailable",
  CAPABILITY_MISMATCH: "gateway_capability_mismatch",
  ATTESTATION_UNAVAILABLE: "gateway_attestation_unavailable",
  ATTESTATION_REJECTED: "gateway_attestation_rejected",
  ATTESTATION_EXPIRED: "gateway_attestation_expired",
  ATTESTATION_KEY_CHANGED: "gateway_attestation_key_changed",
  PROTOCOL_UNSUPPORTED: "gateway_protocol_unsupported",
  SESSION_NOT_ACCEPTED: "gateway_session_not_accepted",
  RECEIPT_UNAVAILABLE: "gateway_receipt_unavailable",
  CONTEXT_LENGTH_EXCEEDED: "gateway_context_length_exceeded",
  INVALID_REQUEST: "gateway_invalid_request",
  INVALID_RESPONSE: "gateway_invalid_response",
  CANCELLED: "gateway_cancelled",
  TRANSIENT_FAILURE: "gateway_transient_failure",
  STREAM_TIMEOUT: "gateway_stream_timeout",
  STREAM_INTERRUPTED: "gateway_stream_interrupted",
  RESPONSE_TOO_LARGE: "gateway_response_too_large",
  PROVIDER_DISCONNECTED: "gateway_provider_disconnected",
  PROVIDER_REQUEST_FAILED: "provider_request_failed",
  PROVIDER_OUTPUT_REJECTED: "provider_output_rejected",
  STREAM_INTERRUPTED_USAGE_WAIVED: "gateway_stream_interrupted",
  CLIENT_INTERRUPTED: "client_interrupted",
};

function rawMetadataCode(raw: unknown): unknown {
  if (!raw || typeof raw !== "object" || !("metadata" in raw)) return undefined;
  const metadata = raw.metadata;
  if (!metadata || typeof metadata !== "object" || !("code" in metadata)) return undefined;
  return metadata.code;
}

/** Only fixed summary categories may leave the conversation via this narrow helper. */
export function summaryFeedbackCode(raw: unknown): string | undefined {
  switch (rawMetadataCode(raw)) {
    case "summary_output_limit":
    case "summary_too_large":
    case "summary_recovery_exhausted":
      return rawMetadataCode(raw) as string;
    default:
      return undefined;
  }
}

/** Only fixed allowlisted diagnostic codes may leave the conversation in opt-in feedback. */
export function feedbackErrorCode(raw: unknown): string | undefined {
  const code = rawMetadataCode(raw);
  return typeof code === "string" && FEEDBACK_ERROR_CODES.has(code) ? code : undefined;
}

/** Map a known provider/gateway requestUsage errorCode into the closed feedback allowlist. */
export function requestUsageFeedbackCode(code: unknown): string | undefined {
  if (typeof code !== "string") return undefined;
  return Object.prototype.hasOwnProperty.call(REQUEST_USAGE_ERROR_MAP, code)
    ? REQUEST_USAGE_ERROR_MAP[code]
    : undefined;
}

function classifyErrorBannerText(text: string): string | undefined {
  const lower = text.trim().toLowerCase();
  if (!lower) return undefined;
  // Desktop reports these as fixed text; web chat sends the code itself.
  if (lower.includes("ran out of room while summarizing")) return "summary_output_limit";
  if (lower.includes("summary of this conversation was too long")) return "summary_too_large";
  if (lower.includes("changed on another device") || lower.includes("not synced")) return "vault_sync_conflict";
  if (lower.includes("storage full") || lower.includes("could not be saved")) return "vault_storage_full";
  if (lower.includes("insufficient balance") || lower.includes("insufficient credit")) return "insufficient_credit";
  if (lower.includes("provider is busy") || lower.includes("rate limit")) return "rate_limited";
  if (lower.includes("reply verification failed") || lower.includes("response authentication was not verified")) return "reply_verification_failed";
  if (lower.includes("invalid model tool batch")) return "invalid_tool_batch";
  if (lower.includes("at most") && lower.includes("video") && lower.includes("per message")) return "tool_video_limit";
  if (lower.includes("at most") && lower.includes("image") && lower.includes("per message")) return "tool_image_limit";
  if (lower.includes("tool that is unavailable") || lower.includes("invalid or unavailable tool")) return "tool_unavailable";
  if (lower.includes("model did not complete its answer")) return "reply_incomplete";
  if (lower.includes("exceed the encrypted request size limit") || lower.includes("context length")) return "context_length_exceeded";
  if (lower.includes("attachment could not be read")) return "attachment_unreadable";
  if (lower.includes("attestation")) return "attestation_failed";
  return undefined;
}

/**
 * Resolve a privacy-safe, allowlisted error code for a timeline error banner.
 * Falls back to `activity_error` only when no typed metadata, failed turn usage
 * code, or known fixed banner category applies.
 */
export function resolveTimelineErrorCode(
  item: Pick<ClientTimelineItem, "kind" | "turnId" | "raw" | "text">,
  requestUsage?: readonly { turnId?: string | null; state?: string; errorCode?: string | null }[],
  failure?: { interrupted: boolean } | null,
): string {
  const explicit = feedbackErrorCode(item.raw);
  if (explicit) return explicit;
  if (item.kind === "error" && rawMetadataCode(item.raw) === "provider_status") {
    return "provider_status_failed";
  }
  if (item.turnId && requestUsage?.length) {
    for (let index = requestUsage.length - 1; index >= 0; index -= 1) {
      const record = requestUsage[index];
      if (!record || record.turnId !== item.turnId || record.state !== "failed") continue;
      const mapped = requestUsageFeedbackCode(record.errorCode);
      if (mapped) return mapped;
    }
  }
  if (failure) return failure.interrupted ? "reply_interrupted" : "reply_failed";
  return classifyErrorBannerText(item.text) ?? "activity_error";
}
