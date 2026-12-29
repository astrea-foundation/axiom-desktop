import type { CreditBillingResponse } from "@axiom/axiom-acp-client";
import type { CreditBalanceSummary } from "@axiom/chat-core/creditBalances";
import { hasImmediatePlanUpgrade } from "./components/FreeLimitNotice";

export interface UpgradeEligibilityCache {
  key: string;
  canUpgrade: boolean;
}

/**
 * Builds the cache key for Desktop immediate-upgrade eligibility.
 * Returns `null` whenever the latest summary does not positively confirm
 * active card-funded subscription and plan-upgrade capabilities, ensuring
 * same-revision capability revocations immediately suppress cached eligibility.
 */
export function upgradeEligibilityKey(
  accountId: string | null | undefined,
  credits: CreditBalanceSummary | null | undefined,
): string | null {
  const sub = credits?.subscription;
  if (
    !accountId
    || !credits
    || !sub
    || sub.state !== "active"
    || sub.cancel_at_period_end
    || sub.pending_plan_key !== null
    || sub.plan_key === "max"
    || credits.capabilities?.card !== true
    || credits.capabilities?.subscriptions !== true
  ) {
    return null;
  }
  return `${accountId}:${credits.revision}:${sub.id ?? sub.plan_key}:card=${credits.capabilities.card}:subs=${credits.capabilities.subscriptions}`;
}

/**
 * Evaluates Desktop ACP `plans` + `balance_plan_options` responses while preserving
 * the distinction between unavailable balance options (`value: null` -> `undefined`,
 * fail-closed) and an explicit lookup confirming no balance subscription
 * (`value: { balance_subscription_id: null }` -> `null`).
 */
export function resolveDesktopUpgradeEligibility(
  credits: CreditBalanceSummary | null | undefined,
  plansResp: CreditBillingResponse,
  balanceResp: CreditBillingResponse,
): boolean {
  const plans = plansResp.result.kind === "plans" && plansResp.result.value.enabled
    ? plansResp.result.value.plans
    : [];
  const balanceSubscriptionId = balanceResp.result.kind === "balance_plan_options"
    ? balanceResp.result.value?.balance_subscription_id
    : undefined;
  return hasImmediatePlanUpgrade(
    credits,
    plans,
    balanceSubscriptionId,
    credits?.capabilities?.card,
  );
}

export function effectiveDesktopUpgradeEligibility(
  cache: UpgradeEligibilityCache | null,
  accountId: string | null | undefined,
  credits: CreditBalanceSummary | null | undefined,
): boolean {
  const key = upgradeEligibilityKey(accountId, credits);
  return key !== null && cache?.key === key ? cache.canUpgrade : false;
}
