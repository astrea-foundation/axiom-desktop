/** @jsxRuntime automatic */
import { Layers, Lock, Wallet, X } from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { hasWeeklyAllowance, type CreditBalanceSummary } from "@axiom/chat-core/creditBalances";
import type { ClientSessionState } from "@axiom/chat-core/viewTypes";
import { parseFreeTierLimitError, timelineFreeTierLimit, type FreeTierLimitInfo, type FreeTierLimitKind } from "@axiom/chat-core/replyErrors";
import { useChatLocale } from "./ChatLocale";
import type { ChatLocale, ChatTranslator } from "./messages";

export interface FreeLimitNoticeProps {
  limit: FreeTierLimitInfo;
  /** "composer" docks cleanly to ChatComposer's top edge; "banner" renders a standalone strip in media mode. */
  variant?: "composer" | "banner";
  credits?: CreditBalanceSummary | null;
  nowMs?: number;
  timeZone?: string;
  onSeePlans?: () => void;
  onTopUp?: () => void;
  onDismiss?: () => void;
}

const KIND_COPY_KEY = new Map<Exclude<FreeTierLimitKind, "insufficient_credit">, {
  long: "freeLimit.lifetimeImage" | "freeLimit.lifetimeVideo" | "freeLimit.concurrentChat" | "freeLimit.concurrentImage" | "freeLimit.concurrentVideo" | "freeLimit.mediaTier";
  short: "freeLimit.lifetimeImageShort" | "freeLimit.lifetimeVideoShort" | "freeLimit.concurrentChatShort" | "freeLimit.concurrentImageShort" | "freeLimit.concurrentVideoShort" | "freeLimit.mediaTierShort";
}>([
  ["lifetime_image", { long: "freeLimit.lifetimeImage", short: "freeLimit.lifetimeImageShort" }],
  ["lifetime_video", { long: "freeLimit.lifetimeVideo", short: "freeLimit.lifetimeVideoShort" }],
  ["concurrent_chat", { long: "freeLimit.concurrentChat", short: "freeLimit.concurrentChatShort" }],
  ["concurrent_image", { long: "freeLimit.concurrentImage", short: "freeLimit.concurrentImageShort" }],
  ["concurrent_video", { long: "freeLimit.concurrentVideo", short: "freeLimit.concurrentVideoShort" }],
  ["media_tier", { long: "freeLimit.mediaTier", short: "freeLimit.mediaTierShort" }],
]);

const shortResetDateFormatters = new Map<string, Intl.DateTimeFormat>();

function formatShortResetDate(
  value: string | null | undefined,
  locale: ChatLocale,
  timeZone?: string,
): string | null {
  if (!value || !Number.isFinite(Date.parse(value))) return null;
  const cacheKey = `${locale}:${timeZone ?? "local"}`;
  let formatter = shortResetDateFormatters.get(cacheKey);
  if (!formatter) {
    formatter = new Intl.DateTimeFormat(locale === "ja" ? "ja-JP" : "en-US", {
      month: "short",
      day: "numeric",
      ...(timeZone ? { timeZone } : {}),
    });
    shortResetDateFormatters.set(cacheKey, formatter);
  }
  return formatter.format(new Date(value));
}

function parseUnits(value: string | undefined): bigint | null {
  if (typeof value !== "string" || !/^-?(?:0|[1-9]\d{0,15})$/.test(value)) return null;
  return BigInt(value);
}

function parseIsoMs(value: string | null | undefined): number | null {
  if (typeof value !== "string") return null;
  const parsed = Date.parse(value);
  return Number.isFinite(parsed) ? parsed : null;
}

export function limitShortText(limit: FreeTierLimitInfo, t: ChatTranslator): string {
  if (limit.kind === "insufficient_credit") return t("creditLimit.insufficientShort");
  const keys = KIND_COPY_KEY.get(limit.kind);
  return keys ? t(keys.short) : t("creditLimit.insufficientShort");
}

export function insufficientCreditPresentation(
  credits: CreditBalanceSummary | null | undefined,
  locale: ChatLocale,
  t: ChatTranslator,
  options?: { nowMs?: number; timeZone?: string },
): { long: string; short: string; canUpgradePlan: boolean } {
  const generic = {
    long: t("creditLimit.insufficient"),
    short: t("creditLimit.insufficientShort"),
    canUpgradePlan: false,
  };
  if (!credits || !hasWeeklyAllowance(credits) || credits.payment_review_required) {
    return generic;
  }
  const sub = credits.subscription;
  // Never promise a weekly reset or "Upgrade plan" for inactive, past-due, or under-review subscriptions.
  if (sub !== null && sub.state !== "active") {
    return generic;
  }
  const nowMs = options?.nowMs ?? Date.now();
  const canUpgradePlan = sub !== null
    && sub.state === "active"
    && !sub.cancel_at_period_end
    && sub.pending_plan_key === null;

  const resetMs = parseIsoMs(credits.allowance.resets_at);
  const effectiveUntilMs = parseIsoMs(credits.allowance.effective_until);
  const paidThroughMs = parseIsoMs(sub?.paid_through_at);
  const canceling = sub?.cancel_at_period_end === true;

  // A reset date is only truthful when it is strictly in the future and falls before
  // any scheduled cancellation / end of allowance coverage.
  let willReset = resetMs !== null && resetMs > nowMs;
  if (willReset && resetMs !== null) {
    if (effectiveUntilMs !== null) {
      if (effectiveUntilMs <= nowMs) willReset = false;
      else if (canceling || sub === null ? resetMs >= effectiveUntilMs : resetMs > effectiveUntilMs) willReset = false;
    }
    if (canceling && paidThroughMs !== null && resetMs >= paidThroughMs) {
      willReset = false;
    }
  }

  const resetDate = willReset ? formatShortResetDate(credits.allowance.resets_at, locale, options?.timeZone) : null;
  const remaining = parseUnits(credits.allowance.remaining_units);
  if (resetDate) {
    if (remaining !== null && remaining > 0n) {
      return {
        long: t(canUpgradePlan ? "creditLimit.weeklyLow" : "creditLimit.weeklyLowNoUpgrade", { date: resetDate }),
        short: t("creditLimit.weeklyLowShort", { date: resetDate }),
        canUpgradePlan,
      };
    }
    return {
      long: t(canUpgradePlan ? "creditLimit.weeklyReached" : "creditLimit.weeklyReachedNoUpgrade", { date: resetDate }),
      short: t("creditLimit.weeklyReachedShort", { date: resetDate }),
      canUpgradePlan,
    };
  }
  if (canUpgradePlan) {
    return {
      long: t("creditLimit.weeklyNoDate"),
      short: t("creditLimit.weeklyNoDateShort"),
      canUpgradePlan: true,
    };
  }
  return generic;
}

function fundingSnapshot(credits: CreditBalanceSummary | null | undefined): {
  revision: string;
  purchasedAvailable: bigint;
  trialAvailable: bigint;
  allowanceRemaining: bigint;
} | null {
  if (!credits) return null;
  const purchasedAvailable = parseUnits(credits.purchased.available_units);
  const trialPosted = parseUnits(credits.trial.posted_units);
  const trialHeld = parseUnits(credits.trial.held_units);
  const allowanceRemaining = parseUnits(credits.allowance.remaining_units);
  if (purchasedAvailable === null || trialPosted === null || trialHeld === null || allowanceRemaining === null) {
    return null;
  }
  const trialAvailable = trialPosted > trialHeld ? trialPosted - trialHeld : 0n;
  return {
    revision: credits.revision,
    purchasedAvailable,
    trialAvailable,
    allowanceRemaining,
  };
}

export function FreeLimitHistory({ limit }: { limit: FreeTierLimitInfo }) {
  const { t } = useChatLocale();
  return <p data-timeline-kind="activity" className="text-[12.5px] text-[var(--color-text-secondary)]">
    {limitShortText(limit, t)}
  </p>;
}

export function FreeLimitNotice({
  limit, variant = "composer", credits, nowMs, timeZone, onSeePlans, onTopUp, onDismiss,
}: FreeLimitNoticeProps) {
  const { locale, t } = useChatLocale();
  const insufficientCredit = limit.kind === "insufficient_credit";
  const lifetime = limit.kind === "lifetime_image" || limit.kind === "lifetime_video" || limit.kind === "media_tier";
  const Icon = insufficientCredit ? Wallet : lifetime ? Lock : Layers;
  const banner = variant === "banner";
  const creditCopy = limit.kind === "insufficient_credit"
    ? insufficientCreditPresentation(credits, locale, t, { nowMs, timeZone })
    : null;
  const keys = limit.kind === "insufficient_credit" ? null : KIND_COPY_KEY.get(limit.kind) ?? null;
  const plansLabel = creditCopy?.canUpgradePlan ? t("creditLimit.upgradePlan") : t("nudge.seePlans");
  const showActions = insufficientCredit
    ? Boolean(onTopUp || onSeePlans)
    : Boolean(onSeePlans || (lifetime && onTopUp));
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
        {creditCopy ? creditCopy.long : !keys ? t("creditLimit.insufficient") : lifetime ? t(keys.long) : <>
          <span className="usage-nudge-long">{t(keys.long)}</span>
          <span className="usage-nudge-short">{t(keys.short)}</span>
        </>}
      </p>
      {showActions ? (
        <div className="free-limit-actions">
          {insufficientCredit ? (
            <>
              {onTopUp ? <button type="button" className="usage-nudge-action free-limit-action" onClick={onTopUp}>
                {t("freeLimit.topUp")}
              </button> : null}
              {onSeePlans ? <button type="button" className="usage-nudge-action free-limit-top-up" onClick={onSeePlans}>
                {plansLabel}
              </button> : null}
            </>
          ) : (
            <>
              {onSeePlans ? <button type="button" className="usage-nudge-action free-limit-action" onClick={onSeePlans}>
                {t("nudge.seePlans")}
              </button> : null}
              {lifetime && onTopUp ? <button type="button" className="usage-nudge-action free-limit-top-up" onClick={onTopUp}>
                {t("freeLimit.topUp")}
              </button> : null}
            </>
          )}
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

interface LimitSources extends Pick<FreeLimitNoticeProps, "credits" | "onSeePlans" | "onTopUp"> {
  composerMode: boolean;
  session?: ClientSessionState | null;
  error?: { text: string; clear: () => void } | { text: string; key: string } | null;
}

/** Both hosts can receive the same rejection via a transient error and the saved turn. */
export function useFreeLimitNotice({ composerMode, session, error, credits, onSeePlans, onTopUp }: LimitSources) {
  const [mediaLimit, setMediaLimit] = useState<FreeTierLimitInfo | null>(null);
  const [dismissed, setDismissed] = useState<{ error?: string; row?: string }>({});
  const resetLimits = useCallback(() => {
    setMediaLimit(null);
    setDismissed({});
  }, []);
  const errorLimit = error ? parseFreeTierLimitError(error.text) : null;
  const timeline = useMemo(
    () => (!composerMode && session ? timelineFreeTierLimit(session.timeline) : null),
    [composerMode, session?.timeline],
  );
  const rowKey = timeline ? JSON.stringify([session?.sessionId, timeline.id]) : undefined;
  const errorKey = errorLimit && error && "key" in error ? error.key : undefined;
  const currentError = errorKey && dismissed.error === errorKey ? null : errorLimit;
  const limit = (composerMode ? mediaLimit : null) ?? currentError ?? (rowKey !== dismissed.row ? timeline?.limit : null);
  const activeLimitId = limit && timeline?.limit.kind === limit.kind ? timeline.id : undefined;

  const dismissRef = useRef({ composerMode, errorLimit, limit, error, errorKey, activeLimitId, rowKey });
  dismissRef.current = { composerMode, errorLimit, limit, error, errorKey, activeLimitId, rowKey };

  const dismiss = useCallback(() => {
    // Only saved rows and persistent host errors need a dismissal key. Clearing a
    // transient rejection must leave the next attempt free to report the same limit.
    const state = dismissRef.current;
    if (state.composerMode) setMediaLimit(null);
    const sameError = state.errorLimit && state.errorLimit.kind === state.limit?.kind;
    if (sameError && state.error && "clear" in state.error) state.error.clear();
    if ((sameError && state.errorKey) || state.activeLimitId) setDismissed(previous => ({
      error: sameError && state.errorKey ? state.errorKey : previous.error,
      row: state.activeLimitId ? state.rowKey : previous.row,
    }));
  }, []);

  // Auto-dismiss an active insufficient_credit notice when the account's spendable
  // balance or weekly allowance strictly increases on a newer credits revision.
  const creditNoticeKey = limit?.kind === "insufficient_credit"
    ? JSON.stringify([composerMode, rowKey ?? "", errorKey ?? "", Boolean(currentError)])
    : null;
  const fundingBaselineRef = useRef<{
    key: string;
    snapshot: NonNullable<ReturnType<typeof fundingSnapshot>>;
  } | null>(null);
  useEffect(() => {
    if (!creditNoticeKey) {
      fundingBaselineRef.current = null;
      return;
    }
    const snap = fundingSnapshot(credits);
    if (!snap) return;
    const baseline = fundingBaselineRef.current;
    if (!baseline || baseline.key !== creditNoticeKey) {
      fundingBaselineRef.current = { key: creditNoticeKey, snapshot: snap };
      return;
    }
    if (
      snap.revision !== baseline.snapshot.revision && (
        snap.purchasedAvailable > baseline.snapshot.purchasedAvailable
        || snap.trialAvailable > baseline.snapshot.trialAvailable
        || snap.allowanceRemaining > baseline.snapshot.allowanceRemaining
      )
    ) {
      fundingBaselineRef.current = null;
      dismiss();
    }
  }, [creditNoticeKey, credits, dismiss]);

  const limitNotice = useMemo(
    () => (limit ? <FreeLimitNotice limit={limit} variant={composerMode ? "banner" : "composer"}
      credits={credits} onSeePlans={onSeePlans} onTopUp={onTopUp} onDismiss={dismiss} /> : undefined),
    [limit?.kind, composerMode, credits, onSeePlans, onTopUp, dismiss],
  );
  // Even after dismissal the transcript keeps the reason. The outbox only
  // needs to explain delivery status for that same limit.
  const coveredLimitKind = limit?.kind ?? timeline?.limit.kind;
  return { limitNotice, activeLimitId, coveredLimitKind, isLimitError: !!errorLimit, setMediaLimit, resetLimits };
}
