/** @jsxRuntime automatic */
import { Hourglass, Layers, X } from "lucide-react";
import type { FreeTierLimitInfo, FreeTierLimitKind } from "@axiom/chat-core/replyErrors";
import { useChatLocale } from "./ChatLocale";

export interface FreeLimitNoticeProps {
  limit: FreeTierLimitInfo;
  /** "composer" docks cleanly to ChatComposer's top edge; "banner" renders a standalone strip (for Composer mode or timeline rows). */
  variant?: "composer" | "banner";
  onSeePlans?: () => void;
  onDismiss?: () => void;
}

const KIND_COPY_KEY: Record<FreeTierLimitKind, {
  long: "freeLimit.dailyImage" | "freeLimit.dailyVideo" | "freeLimit.concurrentChat" | "freeLimit.concurrentImage" | "freeLimit.concurrentVideo";
  short: "freeLimit.dailyImageShort" | "freeLimit.dailyVideoShort" | "freeLimit.concurrentChatShort" | "freeLimit.concurrentImageShort" | "freeLimit.concurrentVideoShort";
}> = {
  daily_image: { long: "freeLimit.dailyImage", short: "freeLimit.dailyImageShort" },
  daily_video: { long: "freeLimit.dailyVideo", short: "freeLimit.dailyVideoShort" },
  concurrent_chat: { long: "freeLimit.concurrentChat", short: "freeLimit.concurrentChatShort" },
  concurrent_image: { long: "freeLimit.concurrentImage", short: "freeLimit.concurrentImageShort" },
  concurrent_video: { long: "freeLimit.concurrentVideo", short: "freeLimit.concurrentVideoShort" },
};

function sameLocalDay(a: Date, b: Date): boolean {
  return a.getFullYear() === b.getFullYear()
    && a.getMonth() === b.getMonth()
    && a.getDate() === b.getDate();
}

function formatResetClause(
  limit: FreeTierLimitInfo,
  locale: string,
  t: ReturnType<typeof useChatLocale>["t"],
): string | null {
  if (limit.kind !== "daily_image" && limit.kind !== "daily_video") return null;
  if (limit.retryAt !== undefined) {
    const at = new Date(limit.retryAt * 1000);
    if (!Number.isFinite(at.getTime())) return null;
    const now = new Date();
    const tomorrow = new Date(now);
    tomorrow.setDate(now.getDate() + 1);
    const intlLocale = locale === "ja" ? "ja-JP" : undefined;
    const time = at.toLocaleTimeString(intlLocale, { hour: "numeric", minute: "2-digit" });
    if (sameLocalDay(at, now)) return t("freeLimit.resetsToday", { time });
    if (sameLocalDay(at, tomorrow)) return t("freeLimit.resetsTomorrow", { time });
    const dateTime = at.toLocaleString(intlLocale, { month: "short", day: "numeric", hour: "numeric", minute: "2-digit" });
    return t("freeLimit.resetsOn", { dateTime });
  }
  if (limit.resetLabel) {
    return t("freeLimit.checkBack", { when: limit.resetLabel });
  }
  return null;
}

export function FreeLimitNotice({
  limit,
  variant = "composer",
  onSeePlans,
  onDismiss,
}: FreeLimitNoticeProps) {
  const { locale, t } = useChatLocale();
  const daily = limit.kind === "daily_image" || limit.kind === "daily_video";
  const Icon = daily ? Hourglass : Layers;
  const keys = KIND_COPY_KEY[limit.kind];
  const reset = formatResetClause(limit, locale, t);
  const longMessage = reset ? `${t(keys.long)} ${reset}` : t(keys.long);
  const shortMessage = t(keys.short);

  if (variant === "banner") {
    return (
      <div
        role="status"
        data-announcement="limit"
        data-free-limit={limit.kind}
        className="announcement-banner free-limit-banner"
      >
        <Icon size={15} strokeWidth={2} aria-hidden="true" className="announcement-icon" />
        <p className="announcement-text">
          <span className="usage-nudge-long">{longMessage}</span>
          <span className="usage-nudge-short">{shortMessage}</span>
        </p>
        {onSeePlans ? (
          <button type="button" className="usage-nudge-action free-limit-action" onClick={onSeePlans}>
            {t("nudge.seePlans")}
          </button>
        ) : null}
        {onDismiss ? (
          <button
            type="button"
            className="announcement-close"
            aria-label={t("notice.dismiss")}
            title={t("notice.dismiss")}
            onClick={onDismiss}
          >
            <X size={14} aria-hidden="true" />
          </button>
        ) : null}
      </div>
    );
  }

  return (
    <div
      role="status"
      data-usage-nudge="limit"
      data-free-limit={limit.kind}
      className="usage-nudge"
    >
      <Icon size={14} strokeWidth={2} aria-hidden="true" className="usage-nudge-icon" />
      <p className="usage-nudge-text">
        <span className="usage-nudge-long">{longMessage}</span>
        <span className="usage-nudge-short">{shortMessage}</span>
      </p>
      {onSeePlans ? (
        <button type="button" className="usage-nudge-action" onClick={onSeePlans}>
          {t("nudge.seePlans")}
        </button>
      ) : null}
      {onDismiss ? (
        <button
          type="button"
          className="usage-nudge-close"
          aria-label={t("notice.dismiss")}
          title={t("notice.dismiss")}
          onClick={onDismiss}
        >
          <X size={14} aria-hidden="true" />
        </button>
      ) : null}
    </div>
  );
}
