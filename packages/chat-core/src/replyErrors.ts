const TRIAL_CAPACITY = /^(?:provider error: )?(Free trials are currently at capacity\b.*)$/s;

export type FreeTierLimitKind =
  | "lifetime_image"
  | "lifetime_video"
  | "concurrent_chat"
  | "concurrent_image"
  | "concurrent_video"
  | "media_tier"
  | "insufficient_credit";

export interface FreeTierLimitInfo {
  kind: FreeTierLimitKind;
}

const CODE_TO_FREE_LIMIT_KIND = new Map<string, FreeTierLimitKind>([
  ["FREE_LIFETIME_IMAGE_LIMIT", "lifetime_image"],
  ["free_lifetime_image_limit", "lifetime_image"],
  ["FREE_DAILY_IMAGE_LIMIT", "lifetime_image"],
  ["free_daily_image_limit", "lifetime_image"],
  ["FREE_LIFETIME_VIDEO_LIMIT", "lifetime_video"],
  ["free_lifetime_video_limit", "lifetime_video"],
  ["FREE_DAILY_VIDEO_LIMIT", "lifetime_video"],
  ["free_daily_video_limit", "lifetime_video"],
  ["FREE_CONCURRENT_CHAT_LIMIT", "concurrent_chat"],
  ["free_concurrent_chat_limit", "concurrent_chat"],
  ["FREE_CONCURRENT_IMAGE_LIMIT", "concurrent_image"],
  ["free_concurrent_image_limit", "concurrent_image"],
  ["FREE_CONCURRENT_VIDEO_LIMIT", "concurrent_video"],
  ["free_concurrent_video_limit", "concurrent_video"],
  ["FREE_MEDIA_TIER_REQUIRED", "media_tier"],
  ["free_media_tier_required", "media_tier"],
  ["INSUFFICIENT_CREDIT", "insufficient_credit"],
  ["insufficient_credit", "insufficient_credit"],
  ["gateway_insufficient_credit", "insufficient_credit"],
]);

const MESSAGE_PATTERNS: readonly [RegExp, FreeTierLimitKind][] = [
  [/^Free plan limit reached: up to \d+ images per free account\b/s, "lifetime_image"],
  [/^Free plan limit reached: up to \d+ videos per free account\b/s, "lifetime_video"],
  [/^Free plan (?:daily )?limit reached: up to \d+ images per 24 hours\b/s, "lifetime_image"],
  [/^Free plan (?:daily )?limit reached: up to \d+ videos per 24 hours\b/s, "lifetime_video"],
  [/^Free plan (?:concurrency )?limit reached: up to 2 concurrent chats at a time\b/s, "concurrent_chat"],
  [/^Free plan (?:concurrency )?limit reached: up to 2 concurrent image generations at a time\b/s, "concurrent_image"],
  [/^Free plan (?:concurrency )?limit reached: up to 1 concurrent video generation at a time\b/s, "concurrent_video"],
  [/^Free accounts (?:can generate up to 5-second videos|are limited to Fast image generation)\b/s, "media_tier"],
  [/^Insufficient balance\. Top up(?: your (?:Astrea ?AI|Axiom) balance)? to continue\./s, "insufficient_credit"],
];

function rawMetadataCode(raw: unknown): { code: string } | null {
  if (!raw || typeof raw !== "object") return null;
  const meta = (raw as { metadata?: unknown }).metadata;
  if (!meta || typeof meta !== "object") return null;
  const code = (meta as { code?: unknown }).code;
  return typeof code === "string" ? { code } : null;
}

function parseToolContentLimit(text: string): FreeTierLimitInfo | null {
  const direct = parseFreeTierLimitError(text);
  if (direct) return direct;
  const trimmed = text.trimStart();
  if (!trimmed.startsWith("{") || trimmed.length > 16_384) return null;
  try {
    const parsed = JSON.parse(trimmed) as unknown;
    if (!parsed || typeof parsed !== "object") return null;
    const record = parsed as Record<string, unknown>;
    return parseFreeTierLimitError(record)
      ?? (typeof record.error === "string" ? parseFreeTierLimitError(record.error) : null);
  } catch {
    return null;
  }
}

function normalizeErrorText(raw: string): string {
  let text = raw.trim();
  // Electron IPC wraps renderer rejections as:
  // "Error invoking remote method 'agent:composer-generate': Error: provider error: ..."
  // or "Error invoking remote method 'agent:composer-rewrite': AcpError: ..."
  for (let i = 0; i < 4; i++) {
    const next = text
      .replace(/^Error invoking remote method ['"]?[^'"]+['"]?:\s*/i, "")
      .replace(/^(?:AcpError|ProtocolError|Error):\s*/i, "")
      .replace(/^provider error:\s*/i, "")
      .trim();
    if (next === text) break;
    text = next;
  }
  return text;
}

/**
 * Parses either a typed gateway/API account or free-tier limit error or a trusted
 * local formatted string from Desktop/CLI into a structured UI limit descriptor.
 */
export function parseFreeTierLimitError(input: unknown): FreeTierLimitInfo | null {
  if (typeof input === "object" && input !== null) {
    const record = input as Record<string, unknown>;
    const kind = typeof record.code === "string" ? CODE_TO_FREE_LIMIT_KIND.get(record.code) : undefined;
    if (kind) {
      return { kind };
    }
  }
  const text = normalizeErrorText(typeof input === "string" ? input : input instanceof Error ? input.message : "");
  if (!text) return null;
  for (const [pattern, kind] of MESSAGE_PATTERNS) {
    if (pattern.test(text)) {
      return { kind };
    }
  }
  return null;
}

export function timelineFreeTierLimit(
  timeline: readonly {
    id: string;
    kind: string;
    text: string;
    status?: string;
    raw?: unknown;
    tool?: { status: string; content: unknown[] };
  }[],
): { id: string; limit: FreeTierLimitInfo } | null {
  for (let i = timeline.length - 1; i >= 0; i--) {
    const item = timeline[i]!;
    if (item.kind === "error") {
      const limit = parseFreeTierLimitError(item.text) ?? parseFreeTierLimitError(rawMetadataCode(item.raw));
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
        const limit = parseToolContentLimit(text);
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
