/** @jsxRuntime automatic */
import { Layers, Lock, X } from "lucide-react";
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
  long: "freeLimit.lifetimeImage" | "freeLimit.lifetimeVideo" | "freeLimit.concurrentChat" | "freeLimit.concurrentImage" | "freeLimit.concurrentVideo";
  short: "freeLimit.lifetimeImageShort" | "freeLimit.lifetimeVideoShort" | "freeLimit.concurrentChatShort" | "freeLimit.concurrentImageShort" | "freeLimit.concurrentVideoShort";
}> = {
  lifetime_image: { long: "freeLimit.lifetimeImage", short: "freeLimit.lifetimeImageShort" },
  lifetime_video: { long: "freeLimit.lifetimeVideo", short: "freeLimit.lifetimeVideoShort" },
  concurrent_chat: { long: "freeLimit.concurrentChat", short: "freeLimit.concurrentChatShort" },
  concurrent_image: { long: "freeLimit.concurrentImage", short: "freeLimit.concurrentImageShort" },
  concurrent_video: { long: "freeLimit.concurrentVideo", short: "freeLimit.concurrentVideoShort" },
};

export function FreeLimitNotice({
  limit,
  variant = "composer",
  onSeePlans,
  onDismiss,
}: FreeLimitNoticeProps) {
  const { t } = useChatLocale();
  const lifetime = limit.kind === "lifetime_image" || limit.kind === "lifetime_video";
  const Icon = lifetime ? Lock : Layers;
  const keys = KIND_COPY_KEY[limit.kind];
  const longMessage = t(keys.long);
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
