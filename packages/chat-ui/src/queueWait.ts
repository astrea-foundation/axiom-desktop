import { chatTranslator, type ChatLocale } from "./messages";

export interface MediaGenerationProgress {
  stage: "queued" | "generating" | "finishing";
  percent: number;
  queue?: { position?: number; estimatedWaitSeconds?: number };
}

/** Estimated waits over 2 minutes 30 seconds switch the UI into the heavy-load notice. */
export const HEAVY_LOAD_WAIT_THRESHOLD_SECONDS = 150;

export type QueueWaitState =
  | { kind: "estimate"; seconds: number; roundedSeconds: number }
  | { kind: "heavy_load"; seconds: number }
  | { kind: "unknown" };

/** Returns a strictly positive integer wait estimate in seconds, or undefined when missing/invalid. */
export function parseQueueWaitSeconds(value: unknown): number | undefined {
  return typeof value === "number" && Number.isSafeInteger(value) && value > 0
    ? value
    : undefined;
}

/** Classifies a queue wait estimate into bounded estimate, heavy-load (>150s), or unknown fallback. */
export function classifyQueueWait(value: unknown): QueueWaitState {
  const seconds = parseQueueWaitSeconds(value);
  if (seconds === undefined) return { kind: "unknown" };
  if (seconds > HEAVY_LOAD_WAIT_THRESHOLD_SECONDS) {
    return { kind: "heavy_load", seconds };
  }
  const roundedSeconds = Math.min(
    HEAVY_LOAD_WAIT_THRESHOLD_SECONDS,
    Math.ceil(seconds / 5) * 5,
  );
  return { kind: "estimate", seconds, roundedSeconds };
}

/** Formats a rounded wait estimate in the requested chat locale. */
export function formatWaitDuration(roundedSeconds: number, locale: ChatLocale = "en"): string {
  const t = chatTranslator(locale);
  if (roundedSeconds < 60) {
    return t("queueWait.seconds", { seconds: roundedSeconds });
  }
  const minutes = Math.floor(roundedSeconds / 60);
  const remainder = roundedSeconds % 60;
  if (remainder === 0) {
    return t("queueWait.minutes", { minutes });
  }
  return t("queueWait.minutesSeconds", { minutes, seconds: remainder });
}

/** Formats the queued status label for chat tool rows without exposing raw queue position numbers. */
export function formatQueuedToolLabel(
  kind: "image" | "video",
  estimatedWaitSeconds: unknown,
  locale: ChatLocale = "en",
): string {
  const t = chatTranslator(locale);
  const state = classifyQueueWait(estimatedWaitSeconds);
  if (state.kind === "heavy_load") {
    return t(kind === "video" ? "tool.waitingVideoHeavyLoad" : "tool.waitingImageHeavyLoad");
  }
  if (state.kind === "estimate") {
    const duration = formatWaitDuration(state.roundedSeconds, locale);
    return t(kind === "video" ? "tool.waitingVideoEta" : "tool.waitingImageEta", { duration });
  }
  return t(kind === "video" ? "tool.waitingVideo" : "tool.waitingImage");
}

/** Formats the queued status label for Composer pending tiles without exposing raw queue position numbers. */
export function formatComposerQueueLabel(
  estimatedWaitSeconds: unknown,
  locale: ChatLocale = "en",
): string {
  const t = chatTranslator(locale);
  const state = classifyQueueWait(estimatedWaitSeconds);
  if (state.kind === "heavy_load") {
    return t("composerMode.heavyLoad");
  }
  if (state.kind === "estimate") {
    return t("composerMode.queuedWait", { duration: formatWaitDuration(state.roundedSeconds, locale) });
  }
  return t("composerMode.queued");
}
