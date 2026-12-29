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
  /** Positive host confirmation that an immediate card-funded plan upgrade exists. Defaults fail-closed. */
  canUpgradePlan?: boolean;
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

export interface PlanUpgradeOption {
  key: string;
  amount_cents: number;
  weekly_units: string;
}

/**
 * Mirrors backend upgrade rules (`recurring.py` & `CreditBillingPanel.tsx`):
 * only an active, non-canceling, non-pending, card-funded subscription with a
 * strictly higher-priced and higher-allowance plan in the live catalog can
 * upgrade immediately mid-period. Fails closed when balance-plan status or
 * catalog evidence is absent.
 */
export function hasImmediatePlanUpgrade(
  summary: CreditBalanceSummary | null | undefined,
  plans: readonly PlanUpgradeOption[] | null | undefined,
  balanceSubscriptionId: string | null | undefined,
  cardCapable?: boolean,
): boolean {
  const sub = summary?.subscription;
  if (!sub || sub.state !== "active" || sub.cancel_at_period_end || sub.pending_plan_key !== null) {
    return false;
  }
  if (cardCapable === false || summary?.capabilities?.card === false || summary?.capabilities?.subscriptions === false) {
    return false;
  }
  if (balanceSubscriptionId === undefined) return false;
  if (sub.id && balanceSubscriptionId !== null && sub.id === balanceSubscriptionId) {
    return false;
  }
  if (!plans?.length || typeof sub.amount_cents !== "number" || typeof sub.weekly_units !== "string") {
    return false;
  }
  const currentWeekly = parseUnits(sub.weekly_units);
  if (currentWeekly === null) return false;
  return plans.some((plan) => {
    const candidateWeekly = parseUnits(plan.weekly_units);
    return plan.key !== sub.plan_key
      && plan.amount_cents > sub.amount_cents!
      && candidateWeekly !== null
      && candidateWeekly > currentWeekly;
  });
}

export function insufficientCreditPresentation(
  credits: CreditBalanceSummary | null | undefined,
  locale: ChatLocale,
  t: ChatTranslator,
  options?: { nowMs?: number; timeZone?: string; upgradeAvailable?: boolean },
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
  // Fail closed: only recommend an immediate upgrade when the host or server-provided
  // summary explicitly confirms a higher card-funded tier is available right now.
  const upgradeEvidence = options?.upgradeAvailable !== undefined
    ? options.upgradeAvailable
    : credits.can_upgrade_plan;
  const canUpgradePlan = upgradeEvidence === true
    && sub !== null
    && sub.state === "active"
    && !sub.cancel_at_period_end
    && sub.pending_plan_key === null
    && sub.plan_key !== "max";

  const resetMs = parseIsoMs(credits.allowance.resets_at);
  const effectiveUntilMs = parseIsoMs(credits.allowance.effective_until);
  const paidThroughMs = parseIsoMs(sub?.paid_through_at);
  const canceling = sub?.cancel_at_period_end === true;

  // A reset date is only truthful when it is strictly in the future and subscription
  // coverage extends past the current weekly window. Note that the backend computes
  // `effective_until = min(window_end, coverage_end)`, so `effective_until === resets_at`
  // is the normal case for any covered week; for scheduled cancellations, `paid_through_at`
  // determines whether another weekly window opens after `resets_at`.
  let willReset = resetMs !== null && resetMs > nowMs;
  if (willReset && resetMs !== null) {
    if (effectiveUntilMs !== null) {
      if (effectiveUntilMs <= nowMs || effectiveUntilMs < resetMs) willReset = false;
    }
    if (canceling) {
      if (paidThroughMs === null || paidThroughMs <= resetMs) willReset = false;
    } else if (sub === null && effectiveUntilMs !== null && resetMs >= effectiveUntilMs) {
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

export interface CreditFundingBaseline {
  revision: bigint;
  purchasedAvailable: bigint;
  trialAvailable: bigint;
  allowanceRemaining: bigint;
}

export interface CreditFundingTracker {
  baselines: Map<string, CreditFundingBaseline>;
  fundedIds: Set<string>;
}

export function createCreditFundingTracker(): CreditFundingTracker {
  return { baselines: new Map(), fundedIds: new Set() };
}

function fundingSnapshot(credits: CreditBalanceSummary | null | undefined): {
  revision: bigint;
  spendable: boolean;
  purchasedAvailable: bigint;
  trialAvailable: bigint;
  allowanceRemaining: bigint;
} | null {
  if (!credits) return null;
  const revision = parseUnits(credits.revision);
  const purchasedAvailable = parseUnits(credits.purchased.available_units);
  const trialPosted = parseUnits(credits.trial.posted_units);
  const trialHeld = parseUnits(credits.trial.held_units);
  const allowanceRemaining = parseUnits(credits.allowance.remaining_units);
  if (
    revision === null
    || purchasedAvailable === null
    || trialPosted === null
    || trialHeld === null
    || allowanceRemaining === null
  ) {
    return null;
  }
  const trialAvailable = trialPosted > trialHeld ? trialPosted - trialHeld : 0n;
  return {
    revision,
    spendable: !credits.payment_review_required,
    purchasedAvailable,
    trialAvailable,
    allowanceRemaining,
  };
}

/**
 * Tracks per-failure spendable funding baselines independently of which UI surface
 * is currently visible. Returns failure IDs that have received genuinely spendable
 * funding on a strictly newer credit revision.
 */
export function reconcileCreditFunding(
  tracker: CreditFundingTracker,
  activeFailureIds: readonly string[],
  credits: CreditBalanceSummary | null | undefined,
): string[] {
  const snap = fundingSnapshot(credits);
  if (!snap) return [];

  for (const id of activeFailureIds) {
    if (!tracker.fundedIds.has(id) && !tracker.baselines.has(id)) {
      tracker.baselines.set(id, {
        revision: snap.revision,
        purchasedAvailable: snap.spendable ? snap.purchasedAvailable : 0n,
        trialAvailable: snap.spendable ? snap.trialAvailable : 0n,
        allowanceRemaining: snap.spendable ? snap.allowanceRemaining : 0n,
      });
    }
  }

  const newlyFunded: string[] = [];
  for (const [id, baseline] of tracker.baselines) {
    if (snap.revision <= baseline.revision) continue;
    if (!snap.spendable) {
      // Spending is paused under payment review: never auto-dismiss, but still
      // record intervening balance decreases so subsequent post-review funding
      // is measured against the lowered floor.
      if (snap.purchasedAvailable < baseline.purchasedAvailable) {
        baseline.purchasedAvailable = snap.purchasedAvailable;
      }
      if (snap.trialAvailable < baseline.trialAvailable) {
        baseline.trialAvailable = snap.trialAvailable;
      }
      if (snap.allowanceRemaining < baseline.allowanceRemaining) {
        baseline.allowanceRemaining = snap.allowanceRemaining;
      }
      baseline.revision = snap.revision;
      continue;
    }
    const increased = snap.purchasedAvailable > baseline.purchasedAvailable
      || snap.trialAvailable > baseline.trialAvailable
      || snap.allowanceRemaining > baseline.allowanceRemaining;
    if (increased) {
      tracker.baselines.delete(id);
      tracker.fundedIds.add(id);
      newlyFunded.push(id);
    } else {
      if (snap.purchasedAvailable < baseline.purchasedAvailable) {
        baseline.purchasedAvailable = snap.purchasedAvailable;
      }
      if (snap.trialAvailable < baseline.trialAvailable) {
        baseline.trialAvailable = snap.trialAvailable;
      }
      if (snap.allowanceRemaining < baseline.allowanceRemaining) {
        baseline.allowanceRemaining = snap.allowanceRemaining;
      }
      baseline.revision = snap.revision;
    }
  }
  return newlyFunded;
}

export function FreeLimitHistory({ limit }: { limit: FreeTierLimitInfo }) {
  const { t } = useChatLocale();
  return <p data-timeline-kind="activity" className="text-[12.5px] text-[var(--color-text-secondary)]">
    {limitShortText(limit, t)}
  </p>;
}

export function FreeLimitNotice({
  limit, variant = "composer", credits, canUpgradePlan, nowMs, timeZone, onSeePlans, onTopUp, onDismiss,
}: FreeLimitNoticeProps) {
  const { locale, t } = useChatLocale();
  const insufficientCredit = limit.kind === "insufficient_credit";
  const lifetime = limit.kind === "lifetime_image" || limit.kind === "lifetime_video" || limit.kind === "media_tier";
  const Icon = insufficientCredit ? Wallet : lifetime ? Lock : Layers;
  const banner = variant === "banner";
  const creditCopy = limit.kind === "insufficient_credit"
    ? insufficientCreditPresentation(credits, locale, t, { nowMs, timeZone, upgradeAvailable: canUpgradePlan })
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

interface LimitSources extends Pick<FreeLimitNoticeProps, "credits" | "canUpgradePlan" | "onSeePlans" | "onTopUp"> {
  composerMode: boolean;
  session?: ClientSessionState | null;
  error?: { text: string; clear: () => void } | { text: string; key: string } | null;
}

/** Both hosts can receive the same rejection via a transient error and the saved turn. */
export function useFreeLimitNotice({ composerMode, session, error, credits, canUpgradePlan, onSeePlans, onTopUp }: LimitSources) {
  const [mediaLimitState, setMediaLimitState] = useState<{ limit: FreeTierLimitInfo; seq: number } | null>(null);
  const mediaSeqRef = useRef(0);
  const setMediaLimit = useCallback((next: FreeTierLimitInfo | null) => {
    setMediaLimitState(next ? { limit: next, seq: ++mediaSeqRef.current } : null);
  }, []);
  const mediaLimit = mediaLimitState?.limit ?? null;
  const [dismissed, setDismissed] = useState<{ errors: Set<string>; rows: Set<string> }>(() => ({
    errors: new Set(),
    rows: new Set(),
  }));
  const fundingTrackerRef = useRef<CreditFundingTracker>(createCreditFundingTracker());
  const transientOccurrenceRef = useRef<{ active: boolean; text: string; seq: number }>({
    active: false,
    text: "",
    seq: 0,
  });
  const resetLimits = useCallback(() => {
    setMediaLimitState(null);
    setDismissed({ errors: new Set(), rows: new Set() });
    fundingTrackerRef.current = createCreditFundingTracker();
    transientOccurrenceRef.current = { active: false, text: "", seq: 0 };
  }, []);
  const errorLimit = error ? parseFreeTierLimitError(error.text) : null;
  // Always inspect the session's latest limit row even while Composer Mode is open
  // so funding baselines survive Composer navigation and auto-dismiss stale chat CTAs.
  const sessionTimeline = useMemo(
    () => (session ? timelineFreeTierLimit(session.timeline) : null),
    [session?.timeline],
  );
  const timeline = composerMode ? null : sessionTimeline;
  const sessionRowKey = sessionTimeline ? JSON.stringify([session?.sessionId, sessionTimeline.id]) : undefined;
  const rowKey = timeline ? sessionRowKey : undefined;
  const errorKey = errorLimit && error && "key" in error ? error.key : undefined;
  const currentError = errorKey && dismissed.errors.has(errorKey) ? null : errorLimit;
  const limit = (composerMode ? mediaLimit : null)
    ?? currentError
    ?? (rowKey && !dismissed.rows.has(rowKey) ? timeline?.limit : null);
  const activeLimitId = limit && timeline?.limit.kind === limit.kind ? timeline.id : undefined;

  const dismissRef = useRef({ composerMode, errorLimit, limit, error, errorKey, activeLimitId, rowKey });
  dismissRef.current = { composerMode, errorLimit, limit, error, errorKey, activeLimitId, rowKey };

  const dismiss = useCallback(() => {
    // Only saved rows and persistent host errors need a dismissal key. Clearing a
    // transient rejection must leave the next attempt free to report the same limit.
    const state = dismissRef.current;
    if (state.composerMode) setMediaLimitState(null);
    const sameError = state.errorLimit && state.errorLimit.kind === state.limit?.kind;
    if (sameError && state.error && "clear" in state.error) state.error.clear();
    if ((sameError && state.errorKey) || state.activeLimitId) {
      setDismissed(previous => {
        const errors = new Set(previous.errors);
        const rows = new Set(previous.rows);
        if (sameError && state.errorKey) errors.add(state.errorKey);
        if (state.activeLimitId && state.rowKey) rows.add(state.rowKey);
        return { errors, rows };
      });
    }
  }, []);

  // Track spendable funding baselines per underlying insufficient_credit failure ID
  // independently of composerMode or active session so funding received while another
  // surface is open still clears stale purchase prompts when the user returns.
  const mediaFailureId = mediaLimitState?.limit.kind === "insufficient_credit"
    ? `media:${mediaLimitState.seq}`
    : null;
  const rowFailureId = sessionTimeline?.limit.kind === "insufficient_credit" && sessionRowKey && !dismissed.rows.has(sessionRowKey)
    ? `row:${sessionRowKey}`
    : null;
  let errFailureId: string | null = null;
  if (currentError?.kind === "insufficient_credit") {
    if (errorKey) {
      errFailureId = `err:${errorKey}`;
    } else {
      const text = error?.text ?? "";
      if (!transientOccurrenceRef.current.active || transientOccurrenceRef.current.text !== text) {
        transientOccurrenceRef.current = {
          active: true,
          text,
          seq: transientOccurrenceRef.current.seq + 1,
        };
      }
      errFailureId = `transient:${transientOccurrenceRef.current.seq}`;
    }
  } else if (transientOccurrenceRef.current.active) {
    const retiredId = `transient:${transientOccurrenceRef.current.seq}`;
    transientOccurrenceRef.current = { active: false, text: "", seq: transientOccurrenceRef.current.seq };
    fundingTrackerRef.current.baselines.delete(retiredId);
    fundingTrackerRef.current.fundedIds.delete(retiredId);
  }
  const activeCreditFailureIds = useMemo(
    () => [mediaFailureId, rowFailureId, errFailureId].filter((id): id is string => id !== null),
    [mediaFailureId, rowFailureId, errFailureId],
  );
  useEffect(() => {
    const newlyFunded = reconcileCreditFunding(
      fundingTrackerRef.current,
      activeCreditFailureIds,
      credits,
    );
    if (!newlyFunded.length) return;
    let clearMedia = false;
    let clearTransient = false;
    const fundedRows: string[] = [];
    const fundedErrors: string[] = [];
    for (const id of newlyFunded) {
      if (id.startsWith("row:")) fundedRows.push(id.slice(4));
      else if (id.startsWith("err:")) fundedErrors.push(id.slice(4));
      else if (id === mediaFailureId) clearMedia = true;
      else if (id === errFailureId) clearTransient = true;
    }
    if (clearMedia) setMediaLimitState(null);
    if (clearTransient && dismissRef.current.error && "clear" in dismissRef.current.error) {
      dismissRef.current.error.clear();
    }
    if (fundedRows.length || fundedErrors.length) {
      setDismissed(previous => {
        const errors = new Set(previous.errors);
        const rows = new Set(previous.rows);
        for (const item of fundedErrors) errors.add(item);
        for (const item of fundedRows) rows.add(item);
        return { errors, rows };
      });
    }
  }, [activeCreditFailureIds, credits, mediaFailureId, errFailureId]);

  const limitNotice = useMemo(
    () => (limit ? <FreeLimitNotice limit={limit} variant={composerMode ? "banner" : "composer"}
      credits={credits} canUpgradePlan={canUpgradePlan} onSeePlans={onSeePlans} onTopUp={onTopUp} onDismiss={dismiss} /> : undefined),
    [limit?.kind, composerMode, credits, canUpgradePlan, onSeePlans, onTopUp, dismiss],
  );
  // Even after dismissal the transcript keeps the reason. The outbox only
  // needs to explain delivery status for that same limit.
  const coveredLimitKind = limit?.kind ?? timeline?.limit.kind;
  return { limitNotice, activeLimitId, coveredLimitKind, isLimitError: !!errorLimit, setMediaLimit, resetLimits };
}
