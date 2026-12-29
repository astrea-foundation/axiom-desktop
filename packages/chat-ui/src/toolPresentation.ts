import { parseFreeTierLimitError } from "@axiom/chat-core/replyErrors";
import type { MediaProgress, MediaQueueEstimate, ToolActivity } from "@axiom/chat-core/viewTypes";
import { chatTranslator, type ChatLocale } from "./messages";
import { formatQueuedToolLabel, parseQueueWaitSeconds } from "./queueWait";

export function redactToolText(text: string): string {
  return text
    .replace(/(?:axm_|axa_|axr_|sk_live_|sk_test_|whsec_)[A-Za-z0-9_-]+/g, "[REDACTED]")
    .replace(/\b(?:ghp_|github_pat_|sk-)[A-Za-z0-9_-]{12,}/g, "[REDACTED]")
    .replace(/Bearer\s+[A-Za-z0-9._~-]+/gi, "Bearer [REDACTED]")
    .replace(/Basic\s+[A-Za-z0-9+/=]+/gi, "Basic [REDACTED]");
}

function compact(text: string, limit: number): string {
  const safe = redactToolText(text).replace(/[\p{Cc}\p{Cf}]/gu, " ").replace(/\s+/g, " ").trim();
  const chars = Array.from(safe);
  return chars.length > limit ? `${chars.slice(0, limit).join("")}…` : safe;
}

function object(value: unknown): Record<string, unknown> | null {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    ? value as Record<string, unknown> : null;
}

export function toolName(tool: ToolActivity): string {
  return tool.name ?? tool.title.split(/(?: \u00b7|:) /).at(-1) ?? tool.title;
}

export function toolFailed(tool: ToolActivity): boolean {
  return ["failed", "cancelled", "interrupted"].includes(tool.status);
}

const PROCESS_TOOLS = new Set(["run_command", "run_shell", "start_background", "background_process",
  "background_status", "background_list", "background_wait", "stop_background"]);

export function isLocalProcessTool(tool: ToolActivity): boolean {
  return !tool.mcpSource && PROCESS_TOOLS.has(toolName(tool));
}

function contentText(entry: unknown): string {
  const block = object(entry);
  const text = block?.text ?? object(block?.content)?.text;
  return typeof text === "string" ? text : "";
}

/** The native process runner emits a ProcessOutcome, a background snapshot, or a plain error. */
export function localProcessOutput(tool: ToolActivity): Record<string, unknown> | string {
  for (const entry of tool.content.slice(-8).reverse()) {
    const text = contentText(entry);
    if (!text) continue;
    if (text.length <= 1_048_576 && text.trimStart().startsWith("{")) {
      try { return object(JSON.parse(text)) ?? text; } catch { /* Truncated native output. */ }
    }
    return text;
  }
  return "";
}

function processFailureReason(tool: ToolActivity): string {
  const result = localProcessOutput(tool);
  const snapshot = object(result);
  const outcome = object(snapshot?.outcome) ?? snapshot;
  const state = typeof result === "string" ? result.trim() : snapshot?.state;
  const diagnostic = typeof state === "string" ? state.replace(/^(?:failed:\s*)?(?:tool error:\s*)?/i, "") : "";
  const subject = ["background_process", "background_wait", "background_status"].includes(toolName(tool)) ? "Background task" : "Command";
  const exitCode = outcome?.exit_code;
  if (typeof exitCode === "number" && Number.isSafeInteger(exitCode)) return `${subject} exited with code ${exitCode}`;
  const savedExit = /^process exited with code (-?\d+)$/i.exec(diagnostic);
  if (savedExit) return `${subject} exited with code ${savedExit[1]}`;
  if (exitCode === null || diagnostic === "process ended without an exit code") return `${subject} ended without an exit code`;
  const timeout = /^(process|background wait) timed out after (\d+) seconds$/i.exec(diagnostic);
  if (timeout) return `${timeout[1] === "background wait" ? "Wait" : subject} timed out after ${timeout[2]} seconds`;
  if (/^(?:no such file or directory|the system cannot find the (?:file|path) specified)\b/i.test(diagnostic)) return "File or executable not found";
  if (/^program was not found in the sanitized Windows PATH/i.test(diagnostic)) return "Executable not found";
  if (/^(?:permission denied|access is denied)\b/i.test(diagnostic)) return "Permission denied";
  if (/^unknown background task\b/i.test(diagnostic)) return "Background task not found";
  if (diagnostic === "cancelled") return "Background task cancelled";
  return `${subject} failed`;
}

function sanitizeMediaQueue(queue: MediaProgress["queue"] | undefined): MediaQueueEstimate | undefined {
  if (!queue || typeof queue !== "object") return undefined;
  const position = typeof queue.position === "number" && Number.isSafeInteger(queue.position) && queue.position > 0
    ? queue.position : undefined;
  const estimatedWaitSeconds = parseQueueWaitSeconds(queue.estimatedWaitSeconds);
  if (position === undefined && estimatedWaitSeconds === undefined) return undefined;
  return {
    ...(position !== undefined ? { position } : {}),
    ...(estimatedWaitSeconds !== undefined ? { estimatedWaitSeconds } : {}),
  };
}

function sanitizeMediaProgress(tool: ToolActivity, progress: MediaProgress | undefined): MediaProgress | null {
  if (tool.status === "completed" || toolFailed(tool) || !progress
    || !["queued", "generating", "finishing"].includes(progress.stage) || !Number.isInteger(progress.percent)
    || progress.percent < 0 || progress.percent > 99
    || (progress.stage === "queued" && progress.percent !== 0) || (progress.stage === "finishing" && progress.percent !== 99)) return null;
  if (progress.stage !== "queued") return { stage: progress.stage, percent: progress.percent };
  const queue = sanitizeMediaQueue(progress.queue);
  return queue ? { stage: "queued", percent: 0, queue } : { stage: "queued", percent: 0 };
}

export function toolImageProgress(tool: ToolActivity): MediaProgress | null {
  if (!isImageGenerationTool(tool)) return null;
  return sanitizeMediaProgress(tool, tool.imageProgress);
}

export function toolVideoProgress(tool: ToolActivity): MediaProgress | null {
  if (!isVideoGenerationTool(tool)) return null;
  return sanitizeMediaProgress(tool, tool.videoProgress);
}

const IMAGE_TOOLS = ["generate", "generate_image", "edit_image"];
const IMAGE_ID = /^img_[0-9a-f]{32}$/;
const VIDEO_ID = /^vid_[0-9a-f]{32}$/;

export function isImageGenerationTool(tool: ToolActivity): boolean {
  return IMAGE_TOOLS.includes(toolName(tool));
}

export function isVideoGenerationTool(tool: ToolActivity): boolean {
  return toolName(tool) === "generate_video";
}

export function isVideoFrameInspectionTool(tool: ToolActivity): boolean {
  return toolName(tool) === "view_video_frames";
}

export function validImageId(value: unknown): value is string {
  return typeof value === "string" && IMAGE_ID.test(value);
}

export function validVideoId(value: unknown): value is string {
  return typeof value === "string" && VIDEO_ID.test(value);
}

/** The permanent ID a finished image or video was given, from its result text:
 * Desktop writes "Image ID: img_…", web writes `"image_id":"img_…"`. */
export function generatedMediaId(tool: ToolActivity): string | null {
  for (const entry of tool.content) {
    const outer = object(entry);
    const text = (object(outer?.content) ?? outer)?.text;
    const id = typeof text === "string"
      ? /(?:"(?:image|video)_id":\s*"|(?:Image|Video) ID: )((?:img|vid)_[0-9a-f]{32})\b/.exec(text)?.[1] : undefined;
    if (id) return id;
  }
  return null;
}

/** The conversation-local image a `view_image` call inspected, if well formed. */
export function viewedImageId(tool: ToolActivity): string | null {
  if (toolName(tool) !== "view_image") return null;
  const id = object(tool.input)?.image_id;
  return validImageId(id) ? id : null;
}

export interface InspectedVideoFrame {
  frameIndex: number;
  timestampSeconds: number;
}

export interface ViewedVideoFramesSummary {
  videoId: string | null;
  requestedFrameIndices: number[] | null;
  requestedTimestampsSeconds: number[] | null;
  requestedCount: number | null;
  startSeconds: number | null;
  endSeconds: number | null;
  frames: InspectedVideoFrame[];
  width: number | null;
  height: number | null;
  totalFrames: number | null;
  fps: number | null;
}

/** Display fields of a `view_video_frames` call; never exposes raw JSON payloads. */
export function viewedVideoFramesSummary(tool: ToolActivity): ViewedVideoFramesSummary | null {
  if (!isVideoFrameInspectionTool(tool)) return null;
  const input = object(tool.input);
  let videoId = validVideoId(input?.video_id) ? input.video_id : null;
  const requestedFrameIndices = Array.isArray(input?.frame_indices)
    ? input.frame_indices
      .filter((v): v is number => typeof v === "number" && Number.isSafeInteger(v) && v >= 0)
      .slice(0, 6)
    : null;
  const requestedTimestampsSeconds = Array.isArray(input?.timestamps_seconds)
    ? input.timestamps_seconds
      .filter((v): v is number => typeof v === "number" && Number.isFinite(v) && v >= 0)
      .slice(0, 6)
    : null;
  const requestedCount = typeof input?.count === "number" && Number.isSafeInteger(input.count)
    && input.count >= 1 && input.count <= 6 ? input.count : null;
  const startSeconds = typeof input?.start_seconds === "number" && Number.isFinite(input.start_seconds)
    && input.start_seconds >= 0 ? input.start_seconds : null;
  const endSeconds = typeof input?.end_seconds === "number" && Number.isFinite(input.end_seconds)
    && input.end_seconds >= 0 ? input.end_seconds : null;

  let frames: InspectedVideoFrame[] = [];
  let width: number | null = null;
  let height: number | null = null;
  let totalFrames: number | null = null;
  let fps: number | null = null;
  if (tool.status === "completed") {
    for (const entry of tool.content.slice(-8).reverse()) {
      const text = contentText(entry);
      if (!text || text.length > 1_048_576 || !text.trimStart().startsWith("{")) continue;
      try {
        const output = object(JSON.parse(text));
        if (!output) continue;
        if (!videoId && validVideoId(output.video_id)) videoId = output.video_id;
        if (typeof output.width === "number" && Number.isSafeInteger(output.width) && output.width > 0) {
          width = output.width;
        }
        if (typeof output.height === "number" && Number.isSafeInteger(output.height) && output.height > 0) {
          height = output.height;
        }
        if (typeof output.total_frames === "number" && Number.isSafeInteger(output.total_frames) && output.total_frames > 0) {
          totalFrames = output.total_frames;
        }
        if (typeof output.fps === "number" && Number.isSafeInteger(output.fps) && output.fps > 0) {
          fps = output.fps;
        }
        if (Array.isArray(output.frames)) {
          frames = output.frames.slice(0, 6).flatMap((raw) => {
            const item = object(raw);
            if (!item || typeof item.frame_index !== "number" || !Number.isSafeInteger(item.frame_index)
              || item.frame_index < 0 || typeof item.timestamp_seconds !== "number"
              || !Number.isFinite(item.timestamp_seconds) || item.timestamp_seconds < 0) return [];
            return [{ frameIndex: item.frame_index, timestampSeconds: item.timestamp_seconds }];
          });
        }
        break;
      } catch { /* Ignore malformed tool output JSON. */ }
    }
  }
  const hasSelection = Boolean(requestedFrameIndices?.length || requestedTimestampsSeconds?.length
    || requestedCount !== null || startSeconds !== null || endSeconds !== null);
  if (!videoId && !frames.length && !hasSelection) return null;
  return {
    videoId,
    requestedFrameIndices: requestedFrameIndices?.length ? requestedFrameIndices : null,
    requestedTimestampsSeconds: requestedTimestampsSeconds?.length ? requestedTimestampsSeconds : null,
    requestedCount,
    startSeconds,
    endSeconds,
    frames,
    width,
    height,
    totalFrames,
    fps,
  };
}

export interface ImageRequestSummary {
  prompt: string;
  /** Requested width:height ratio, or a legacy explicit size. */
  aspectRatio: string | null;
  /** Ordered reference IDs; the first is <image1>. */
  references: string[];
}

/** Display fields of an image request; never the raw argument object. */
export function imageRequestSummary(tool: ToolActivity): ImageRequestSummary | null {
  if (!isImageGenerationTool(tool)) return null;
  const input = object(tool.input);
  if (!input || typeof input.prompt !== "string") return null;
  const references = Array.isArray(input.reference_image_ids)
    ? input.reference_image_ids
    : input.image_id !== undefined ? [input.image_id] : [];
  const width = Number(input.width), height = Number(input.height);
  let aspectRatio: string | null = null;
  if (typeof input.aspect_ratio === "string" && /^\d{1,4}:\d{1,4}$/.test(input.aspect_ratio)) aspectRatio = input.aspect_ratio;
  else if (Number.isSafeInteger(width) && Number.isSafeInteger(height) && width > 0 && height > 0 && width <= 8192 && height <= 8192) {
    // Regeneration and older requests record an explicit size; show its ratio.
    let [a, b] = [width, height];
    while (b) [a, b] = [b, a % b];
    aspectRatio = `${width / a}:${height / a}`;
  }
  return {
    prompt: redactToolText(input.prompt).slice(0, 8192),
    aspectRatio,
    references: references.filter(validImageId).slice(0, 8),
  };
}

export interface VideoReference {
  id: string;
  /** 1-based position in the request, so it matches the prompt's `<Picture N>`. */
  number: number;
}

export interface VideoRequestSummary {
  prompt: string;
  /** Requested width:height ratio; both video tools default to 1:1. */
  aspectRatio: string | null;
  /** Requested clip length in whole seconds. */
  durationSeconds: number | null;
  references: VideoReference[];
}

/** Display fields of a video request; never the raw argument object. */
export function videoRequestSummary(tool: ToolActivity): VideoRequestSummary | null {
  if (!isVideoGenerationTool(tool)) return null;
  const input = object(tool.input);
  if (!input || typeof input.prompt !== "string") return null;
  const duration = input.duration_seconds;
  const ids: unknown[] = Array.isArray(input.reference_image_ids) ? input.reference_image_ids.slice(0, 8) : [];
  return {
    prompt: redactToolText(input.prompt).slice(0, 8192),
    aspectRatio: typeof input.aspect_ratio === "string" && /^\d{1,4}:\d{1,4}$/.test(input.aspect_ratio) ? input.aspect_ratio : null,
    durationSeconds: typeof duration === "number" && Number.isSafeInteger(duration) && duration > 0 && duration <= 600 ? duration : null,
    // A rejected call can carry a malformed entry; keep the others at their real positions.
    references: ids.flatMap((id, index) => validImageId(id) ? [{ id, number: index + 1 }] : []),
  };
}

/** A finished clip's length, from its frame count and rate. */
export function videoLengthSeconds(frames: unknown, fps: unknown): number | null {
  if (typeof frames !== "number" || typeof fps !== "number" || !Number.isSafeInteger(frames) || !(fps > 0)
    || frames <= 0 || frames > 100_000 || fps > 240) return null;
  return frames / fps;
}

export function isFetchTool(tool: ToolActivity): boolean {
  return toolName(tool) === "fetch_url" || tool.kind === "fetch"
    || (tool.kind === "web" && typeof object(tool.input)?.url === "string");
}

function toolContentLimitKind(tool: ToolActivity) {
  for (const entry of tool.content.slice(-8).reverse()) {
    const text = contentText(entry);
    if (!text) continue;
    const direct = parseFreeTierLimitError(text);
    if (direct) return direct.kind;
    const trimmed = text.trimStart();
    if (trimmed.startsWith("{") && trimmed.length <= 16_384) {
      try {
        const parsed = object(JSON.parse(trimmed));
        if (!parsed) continue;
        const structured = parseFreeTierLimitError(parsed)
          ?? (typeof parsed.error === "string" ? parseFreeTierLimitError(parsed.error) : null);
        if (structured) return structured.kind;
      } catch { /* Ignore malformed JSON tool output. */ }
    }
  }
  return null;
}

/** Friendly summaries of native errors, including already-saved tool rows. */
export function toolFailureReason(tool: ToolActivity, locale: ChatLocale = "en"): string | null {
  if (!toolFailed(tool)) return null;
  if (tool.status === "cancelled") return "Cancelled";
  if (tool.status === "interrupted") return "Interrupted";
  if (isLocalProcessTool(tool)) return processFailureReason(tool);
  const fetch = isFetchTool(tool);
  const search = toolName(tool) === "web_search";
  const image = isImageGenerationTool(tool);
  const video = isVideoGenerationTool(tool);
  const videoFrames = isVideoFrameInspectionTool(tool);
  const media = image || video;
  // Read only bounded output text, never inputs or the whole raw object.
  const error = tool.content.slice(-8).map((entry) => contentText(entry).slice(0, 4096)).join("\n");
  if (/web is off/i.test(error)) return "Web is off";
  if (/sign in to (?:AstreaAI|Astrea|Axiom) again/i.test(error)) return "Sign in to AstreaAI again";
  if (/search limit reached/i.test(error)) return "Search limit reached";
  if (videoFrames && /cannot inspect video frames|No generated video is currently available/i.test(error)) return "Inspection unavailable";
  if (videoFrames && /Video is not available in this conversation/i.test(error)) return "Video not found";
  if (videoFrames && /outside this video.*(?:valid range|frames)/i.test(error)) return "Frame out of range";
  if (videoFrames && /selection mode|Select between 1 and \d+|frame_indices|timestamps_seconds|start_seconds and end_seconds|count must be/i.test(error)) return "Invalid frame selection";
  const limitKind = toolContentLimitKind(tool);
  if (limitKind === "insufficient_credit" || /insufficient balance|insufficient credit/i.test(error)) {
    return chatTranslator(locale)("creditLimit.insufficientLabel");
  }
  if (/up to \d+ images per (?:free account|24 hours)/i.test(error) || limitKind === "lifetime_image") return "Free image limit reached";
  if (/up to \d+ videos per (?:free account|24 hours)/i.test(error) || limitKind === "lifetime_video") return "Free video limit reached";
  if (/up to 2 concurrent image generations/i.test(error) || limitKind === "concurrent_image") return "Concurrent image limit reached";
  if (/up to 1 concurrent video generation/i.test(error) || limitKind === "concurrent_video") return "Concurrent video limit reached";
  if (/up to 2 concurrent chats/i.test(error) || limitKind === "concurrent_chat") return "Concurrent chat limit reached";
  if (media && /AstreaAI is (?:temporarily busy|busy(?: preparing a secure connection)?|overloaded)/i.test(error)) return `${video ? "Video" : "Image"} service busy`;
  if (media && /Gateway completion failed|The gateway could not complete the (?:image|video) request/i.test(error)) return "Gateway did not confirm completion";
  if (media && /(?:AstreaAI|Astrea|Axiom) could not verify the final gateway response for this (?:image|video)/i.test(error)) return "Response verification failed";
  if (video && /requested video duration is unavailable/i.test(error)) return "Duration unavailable";
  if (video && /unsupported aspect ratio|supports only square clips/i.test(error)) return "Aspect ratio unavailable";
  if (video && /Reference image is not in this conversation|Use distinct valid image IDs|Provide 1 to \d+ reference images|must refer to the supplied reference_image_ids|opening_reference_id must/i.test(error)) return "Invalid reference images";
  if (/local network destinations|non-public|private.*address|credential-bearing URLs/i.test(error)) return "Blocked for safety";
  const status = Number(error.match(/\b(?:HTTP(?: status)?|status(?: code)?)\s*[:=]?\s*(\d{3})\b/i)?.[1]);
  if (status === 403) return fetch ? "Blocked by website" : "Access denied";
  if (status === 401) return fetch ? "Website requires sign-in" : "Sign-in required";
  if (status === 404 || status === 410) return fetch ? "Page not found" : "Not found";
  if (status === 429) return search ? "Search limit reached" : "Too many requests";
  if (status === 451) return "Unavailable for legal reasons";
  if (status === 408 || status === 504 || /timed?\s*out|timeout/i.test(error)) return "Request timed out";
  if ((status >= 500 && status <= 599) || /web search.*(?:unavailable|temporarily unavailable)/i.test(error)) {
    return fetch ? "Website unavailable" : search ? "Search service unavailable" : "Service unavailable";
  }
  if (/too many redirects|redirect limit exhausted/i.test(error)) return "Too many redirects";
  if (/invalid redirect|redirect has no valid Location/i.test(error)) return "Invalid redirect";
  if (/body exceeds size limit/i.test(error)) return "Page too large";
  if (/content type is not text-readable/i.test(error)) return "Unsupported page format";
  if (/invalid fetch URL|fetch URL has no host|URL has no usable port|fetch permits only http/i.test(error)) return "Invalid URL";
  if (/DNS lookup failed|DNS returned no addresses/i.test(error)) return "Website not found";
  if (/certificate|TLS handshake|SSL/i.test(error)) return "Secure connection failed";
  if (/permission denied/i.test(error)) return "Not permitted";
  return fetch ? "Couldn’t fetch page" : search ? "Search failed" : media ? null : "Action failed";
}

/** Match the TUI's phase-aware action + target labels, including older records. */
export function toolLabel(tool: ToolActivity, locale: ChatLocale = "en"): string {
  const name = toolName(tool);
  const input = object(tool.input);
  const failed = toolFailed(tool);
  const reason = toolFailureReason(tool, locale);
  const done = tool.status === "completed";
  let label: string;
  if (name.startsWith("mcp__")) {
    const [server, ...parts] = name.slice(5).split("__");
    const target = compact(`${tool.mcpSource?.server ?? server} / ${parts.join("__").replaceAll("_", " ")}`, 120);
    label = `${failed ? "Failed to call" : done ? "Called" : tool.status === "pending" ? "Preparing" : "Calling"} ${target} using MCP`;
  } else if (isLocalProcessTool(tool) && failed && reason) {
    // Native titles already redact command flags and their values.
    const command = tool.title.match(/: `([^`]+)`/)?.[1];
    label = command ? `${reason} · ${command}` : reason;
  } else if (name === "view_image") {
    const id = viewedImageId(tool);
    label = failed ? `Image viewing failed${reason ? `: ${reason}` : ""}`
      : `${done ? "Viewed image" : "Viewing image"}${id ? ` ${id}` : ""}`;
  } else if (name === "view_video_frames") {
    const t = chatTranslator(locale);
    const summary = viewedVideoFramesSummary(tool);
    if (failed) {
      const base = t("tool.inspectVideoFramesFailed");
      label = reason ? `${base}: ${reason}` : base;
    } else if (done) {
      const count = summary?.frames.length ?? 0;
      const countText = count === 1 ? t("tool.videoFrameOne")
        : count > 1 ? t("tool.videoFramesCount", { count }) : "";
      label = [t("tool.inspectedVideoFrames"), countText, summary?.videoId ?? ""].filter(Boolean).join(" · ");
    } else {
      const base = t("tool.inspectingVideoFrames");
      label = summary?.videoId ? `${base} · ${summary.videoId}` : base;
    }
  } else if (name === "edit_image" || ((name === "generate" && Array.isArray(input?.reference_image_ids) && input.reference_image_ids.length > 0) || (name === "generate_image" && typeof input?.image_id === "string"))) {
    const t = chatTranslator(locale);
    label = failed ? `${t("tool.imageEditingFailed")}${reason ? `: ${reason}` : ""}` : done ? "Edited image" : "Editing image";
  } else if ((name === "generate" || name === "generate_image")) {
    const t = chatTranslator(locale);
    label = failed ? `${t("tool.imageGenerationFailed")}${reason ? `: ${reason}` : ""}` : done ? "Generated image" : "Generating image";
  } else if (name === "generate_video") {
    const t = chatTranslator(locale);
    label = failed ? `${t("tool.videoGenerationFailed")}${reason ? `: ${reason}` : ""}` : done ? "Generated video" : "Generating video";
  } else if (name === "get_pricing") {
    label = failed ? `Pricing lookup failed${reason ? `: ${reason}` : ""}` : done ? "Checked pricing" : "Checking pricing";
  } else if (name === "web_search") {
    const verb = failed ? "Failed to search the web" : done ? "Searched the web" : "Searching the web";
    const query = typeof input?.query === "string" ? compact(input.query, 140) : "";
    label = reason
      ? `${reason}: Web search${query ? ` for “${query}”` : ""}`
      : query ? `${verb} for “${query}”` : verb;
  } else if (isFetchTool(tool)) {
    const verb = failed ? "Failed to fetch" : done ? "Fetched" : "Fetching";
    let target = "a page";
    if (typeof input?.url === "string") {
      try {
        const url = new URL(input.url);
        // Credentials, query parameters, and fragments aren't useful labels.
        target = compact(`${url.host}${url.pathname === "/" ? "" : url.pathname}`, 140);
      } catch { /* Keep a safe generic label for malformed URLs. */ }
    }
    label = reason ? `${reason}: ${target}` : `${verb} ${target}`;
  } else {
    // New snapshots already use the native TUI formatter for every tool.
    label = tool.title.replace(/(?: \u00b7|:) [a-z][a-z0-9_]*$/, "").replace(/`([^`]+)`/g, "$1");
    if (label === name && /^[a-z][a-z0-9_]*$/.test(name)) {
      label = `${failed ? "Failed to run" : done ? "Ran" : "Running"} ${name.replace(/_/g, " ")}`;
    }
    if (reason) label = `${reason}: ${label}`;
  }
  const progress = toolImageProgress(tool);
  if (progress) {
    if (progress.stage === "finishing") label = "Receiving image…";
    else if (progress.stage === "queued") {
      label = formatQueuedToolLabel("image", progress.queue?.estimatedWaitSeconds, locale);
    } else label += ` (${progress.percent}%)`;
  }
  const vProgress = toolVideoProgress(tool);
  if (vProgress) {
    if (vProgress.stage === "finishing") label = "Receiving video…";
    else if (vProgress.stage === "queued") {
      label = formatQueuedToolLabel("video", vProgress.queue?.estimatedWaitSeconds, locale);
    } else label += ` (${vProgress.percent}%)`;
  }
  return compact(label, 220);
}

export type SearchSource = { title: string; url: string; host: string; snippet: string };

export function toolSearchSources(tool: ToolActivity): SearchSource[] | null {
  if (toolName(tool) !== "web_search" || tool.status !== "completed") return null;
  for (const entry of tool.content) {
    const block = object(entry);
    const text = block?.text ?? object(block?.content)?.text;
    if (typeof text !== "string" || text.length > 1_048_576) continue;
    try {
      const value = object(JSON.parse(text));
      if (!Array.isArray(value?.results)) continue;
      const sources: SearchSource[] = [];
      for (const entry of value.results.slice(0, 20)) {
        const result = object(entry);
        if (typeof result?.url !== "string" || result.url.length > 4096) continue;
        try {
          const url = new URL(result.url);
          if (!["https:", "http:"].includes(url.protocol) || url.username || url.password) continue;
          sources.push({
            url: url.href, host: url.host,
            title: compact(typeof result.title === "string" ? result.title : url.host, 200),
            snippet: compact(typeof result.snippet === "string" ? result.snippet : "", 320),
          });
        } catch { /* Untrusted tool output cannot introduce executable links. */ }
      }
      return sources;
    } catch { /* Other tool output is still available in bounded raw details. */ }
  }
  return null;
}
