const TRIAL_CAPACITY = /^(?:provider error: )?(Free trials are currently at capacity\b.*)$/s;

export type FreeTierLimitKind =
  | "daily_image"
  | "daily_video"
  | "concurrent_chat"
  | "concurrent_image"
  | "concurrent_video";

export interface FreeTierLimitInfo {
  kind: FreeTierLimitKind;
  retryAt?: number;
  resetLabel?: string;
}

const CODE_TO_FREE_LIMIT_KIND: Record<string, FreeTierLimitKind> = {
  FREE_DAILY_IMAGE_LIMIT: "daily_image",
  free_daily_image_limit: "daily_image",
  FREE_DAILY_VIDEO_LIMIT: "daily_video",
  free_daily_video_limit: "daily_video",
  FREE_CONCURRENT_CHAT_LIMIT: "concurrent_chat",
  free_concurrent_chat_limit: "concurrent_chat",
  FREE_CONCURRENT_IMAGE_LIMIT: "concurrent_image",
  free_concurrent_image_limit: "concurrent_image",
  FREE_CONCURRENT_VIDEO_LIMIT: "concurrent_video",
  free_concurrent_video_limit: "concurrent_video",
};

const MESSAGE_PATTERNS: readonly [RegExp, FreeTierLimitKind, boolean][] = [
  [/^Free plan (?:daily )?limit reached: up to 30 images per 24 hours\.(.*)$/s, "daily_image", true],
  [/^Free plan (?:daily )?limit reached: up to 10 videos per 24 hours\.(.*)$/s, "daily_video", true],
  [/^Free plan (?:concurrency )?limit reached: up to 2 concurrent chats at a time\b/s, "concurrent_chat", false],
  [/^Free plan (?:concurrency )?limit reached: up to 2 concurrent image generations at a time\b/s, "concurrent_image", false],
  [/^Free plan (?:concurrency )?limit reached: up to 1 concurrent video generation at a time\b/s, "concurrent_video", false],
];

function validUnixSeconds(value: unknown): number | undefined {
  return typeof value === "number" && Number.isSafeInteger(value) && value > 0 && value <= 253_402_300_799
    ? value
    : undefined;
}

function extractResetLabel(tail: string): string | undefined {
  const match = /\bor (?:check back|wait until)\s+([^.\r\n]{1,64})\.?$/i.exec(tail.trim());
  const raw = match?.[1]?.replace(/[\p{Cc}\p{Cf}]/gu, "").trim();
  return raw || undefined;
}

/**
 * Parses either a typed gateway/API free-tier limit error or a trusted local
 * formatted string from Desktop/CLI into a structured UI limit notice descriptor.
 */
export function parseFreeTierLimitError(input: unknown): FreeTierLimitInfo | null {
  if (typeof input === "object" && input !== null) {
    const record = input as Record<string, unknown>;
    const kind = typeof record.code === "string" ? CODE_TO_FREE_LIMIT_KIND[record.code] : undefined;
    const retryAt = validUnixSeconds(record.retryAt) ?? validUnixSeconds(record.retry_at_unix_seconds);
    if (kind) {
      const msg = typeof record.message === "string" ? record.message : "";
      const resetLabel = !retryAt ? extractResetLabel(msg) : undefined;
      return {
        kind,
        ...(retryAt !== undefined ? { retryAt } : {}),
        ...(resetLabel ? { resetLabel } : {}),
      };
    }
  }
  const text = (typeof input === "string" ? input : input instanceof Error ? input.message : "")
    .trim()
    .replace(/^provider error:\s*/i, "");
  if (!text) return null;
  for (const [pattern, kind, hasReset] of MESSAGE_PATTERNS) {
    const match = pattern.exec(text);
    if (!match) continue;
    const resetLabel = hasReset ? extractResetLabel(match[1] ?? "") : undefined;
    return resetLabel ? { kind, resetLabel } : { kind };
  }
  return null;
}

export function timelineFreeTierLimit(
  timeline: readonly {
    id: string;
    kind: string;
    text: string;
    status?: string;
    tool?: { status: string; content: unknown[] };
  }[],
): { id: string; limit: FreeTierLimitInfo } | null {
  for (let i = timeline.length - 1; i >= 0; i--) {
    const item = timeline[i]!;
    if (item.kind === "error") {
      const limit = parseFreeTierLimitError(item.text);
      return limit ? { id: item.id, limit } : null;
    }
    if (item.kind === "tool" && item.tool && ["failed", "cancelled", "interrupted"].includes(item.tool.status)) {
      for (const entry of item.tool.content.slice(-8).reverse()) {
        if (!entry || typeof entry !== "object") continue;
        const obj = entry as Record<string, unknown>;
        const nested = obj.content && typeof obj.content === "object"
          ? obj.content as Record<string, unknown>
          : null;
        const text = typeof obj.text === "string"
          ? obj.text
          : typeof nested?.text === "string"
            ? nested.text
            : "";
        if (!text) continue;
        const limit = parseFreeTierLimitError(text);
        if (limit) return { id: item.id, limit };
      }
      return null;
    }
    if (item.kind === "user" || item.kind === "assistant") {
      return null;
    }
  }
  return null;
}

/**
 * Desktop and the web gateway both report a full shared trial window with this
 * text. Older Desktop rows carry an internal "provider error: " prefix.
 */
export function trialCapacityMessage(detail: string): string | null {
  return TRIAL_CAPACITY.exec(detail.trim())?.[1] ?? null;
}

/** Presentation only: these errors still fail the reply's completion checks. */
export function replyErrorPresentation(detail: string): { message: string; interrupted: boolean } | null {
  switch (detail.trim()) {
    case "Tinfoil stream ended without authenticated completion":
    case "relay stream ended without terminal completion":
    case "provider stream ended before [DONE]":
      return { message: "The reply ended early. Try again.", interrupted: true };
    case "Tinfoil response stalled":
    case "Tinfoil response timed out":
      return { message: "The reply timed out. Try again.", interrupted: true };
    case "Tinfoil request timed out":
      return { message: "The request timed out. Try again.", interrupted: true };
    case "Tinfoil reported an inference error":
      return { message: "The model couldn't finish this reply. Try again.", interrupted: true };
    // The native error intentionally combines transport and authentication
    // failures. Do not guess that these are ordinary network interruptions.
    case "Tinfoil response authentication or transport failed":
    case "Tinfoil encrypted exchange failed":
      return { message: "Couldn't complete this reply securely. Try again.", interrupted: false };
    default:
      return null;
  }
}
