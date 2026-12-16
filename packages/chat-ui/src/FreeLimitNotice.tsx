/** @jsxRuntime automatic */
import { Layers, Lock, X } from "lucide-react";
import { useCallback, useState } from "react";
import type { ClientSessionState } from "@axiom/chat-core/viewTypes";
import { parseFreeTierLimitError, timelineFreeTierLimit, type FreeTierLimitInfo, type FreeTierLimitKind } from "@axiom/chat-core/replyErrors";
import { useChatLocale } from "./ChatLocale";

export interface FreeLimitNoticeProps {
  limit: FreeTierLimitInfo;
  /** "composer" docks cleanly to ChatComposer's top edge; "banner" renders a standalone strip in media mode. */
  variant?: "composer" | "banner";
  onSeePlans?: () => void;
  onTopUp?: () => void;
  onDismiss?: () => void;
}

const KIND_COPY_KEY: Record<FreeTierLimitKind, {
  long: "freeLimit.lifetimeImage" | "freeLimit.lifetimeVideo" | "freeLimit.concurrentChat" | "freeLimit.concurrentImage" | "freeLimit.concurrentVideo" | "freeLimit.mediaTier";
  short: "freeLimit.lifetimeImageShort" | "freeLimit.lifetimeVideoShort" | "freeLimit.concurrentChatShort" | "freeLimit.concurrentImageShort" | "freeLimit.concurrentVideoShort" | "freeLimit.mediaTierShort";
}> = {
  lifetime_image: { long: "freeLimit.lifetimeImage", short: "freeLimit.lifetimeImageShort" },
  lifetime_video: { long: "freeLimit.lifetimeVideo", short: "freeLimit.lifetimeVideoShort" },
  concurrent_chat: { long: "freeLimit.concurrentChat", short: "freeLimit.concurrentChatShort" },
  concurrent_image: { long: "freeLimit.concurrentImage", short: "freeLimit.concurrentImageShort" },
  concurrent_video: { long: "freeLimit.concurrentVideo", short: "freeLimit.concurrentVideoShort" },
  media_tier: { long: "freeLimit.mediaTier", short: "freeLimit.mediaTierShort" },
};

export function FreeLimitHistory({ limit }: { limit: FreeTierLimitInfo }) {
  const { t } = useChatLocale();
  return <p data-timeline-kind="activity" className="text-[12.5px] text-[var(--color-text-secondary)]">
    {t(KIND_COPY_KEY[limit.kind].short)}
  </p>;
}

export function FreeLimitNotice({
  limit, variant = "composer", onSeePlans, onTopUp, onDismiss,
}: FreeLimitNoticeProps) {
  const { t } = useChatLocale();
  const lifetime = limit.kind === "lifetime_image" || limit.kind === "lifetime_video" || limit.kind === "media_tier";
  const Icon = lifetime ? Lock : Layers;
  const keys = KIND_COPY_KEY[limit.kind];
  const banner = variant === "banner";
  return (
    <div
      role="status"
      data-announcement={banner ? "limit" : undefined}
      data-usage-nudge={banner ? undefined : "limit"}
      data-free-limit={limit.kind}
      className={banner ? "announcement-banner free-limit-banner" : "usage-nudge"}
    >
      <Icon size={banner ? 15 : 14} strokeWidth={2} aria-hidden="true" className={banner ? "announcement-icon" : "usage-nudge-icon"} />
      <p className={banner ? "announcement-text" : "usage-nudge-text"}>
        {lifetime ? t(keys.long) : <>
          <span className="usage-nudge-long">{t(keys.long)}</span>
          <span className="usage-nudge-short">{t(keys.short)}</span>
        </>}
      </p>
      {onSeePlans || (lifetime && onTopUp) ? (
        <div className="free-limit-actions">
          {onSeePlans ? <button type="button" className="usage-nudge-action free-limit-action" onClick={onSeePlans}>
            {t("nudge.seePlans")}
          </button> : null}
          {lifetime && onTopUp ? <button type="button" className="usage-nudge-action free-limit-top-up" onClick={onTopUp}>
            {t("freeLimit.topUp")}
          </button> : null}
        </div>
      ) : null}
      {onDismiss ? (
        <button
          type="button"
          className={banner ? "announcement-close" : "usage-nudge-close"}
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

interface LimitSources extends Pick<FreeLimitNoticeProps, "onSeePlans" | "onTopUp"> {
  composerMode: boolean;
  session?: ClientSessionState | null;
  error?: { text: string; clear: () => void } | { text: string; key: string } | null;
}

/** Both hosts can receive the same rejection via a transient error and the saved turn. */
export function useFreeLimitNotice({ composerMode, session, error, onSeePlans, onTopUp }: LimitSources) {
  const [mediaLimit, setMediaLimit] = useState<FreeTierLimitInfo | null>(null);
  const [dismissed, setDismissed] = useState<{ error?: string; row?: string }>({});
  const resetLimits = useCallback(() => {
    setMediaLimit(null);
    setDismissed({});
  }, []);
  const errorLimit = error ? parseFreeTierLimitError(error.text) : null;
  const timeline = !composerMode && session ? timelineFreeTierLimit(session.timeline) : null;
  const rowKey = timeline ? JSON.stringify([session?.sessionId, timeline.id]) : undefined;
  const errorKey = errorLimit && error && "key" in error ? error.key : undefined;
  const currentError = errorKey && dismissed.error === errorKey ? null : errorLimit;
  const limit = (composerMode ? mediaLimit : null) ?? currentError ?? (rowKey !== dismissed.row ? timeline?.limit : null);
  const activeLimitId = limit && timeline?.limit.kind === limit.kind ? timeline.id : undefined;

  function dismiss() {
    // Only saved rows and persistent host errors need a dismissal key. Clearing a
    // transient rejection must leave the next attempt free to report the same limit.
    if (composerMode) setMediaLimit(null);
    const sameError = errorLimit && errorLimit.kind === limit?.kind;
    if (sameError && error && "clear" in error) error.clear();
    if ((sameError && errorKey) || activeLimitId) setDismissed(previous => ({
      error: sameError && errorKey ? errorKey : previous.error,
      row: activeLimitId ? rowKey : previous.row,
    }));
  }

  const limitNotice = limit ? <FreeLimitNotice limit={limit} variant={composerMode ? "banner" : "composer"}
    onSeePlans={onSeePlans} onTopUp={onTopUp} onDismiss={dismiss} /> : undefined;
  // Even after dismissal the transcript keeps the reason. The outbox only
  // needs to explain delivery status for that same limit.
  const coveredLimitKind = limit?.kind ?? timeline?.limit.kind;
  return { limitNotice, activeLimitId, coveredLimitKind, isLimitError: !!errorLimit, setMediaLimit, resetLimits };
}
