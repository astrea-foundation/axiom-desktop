import type { Announcement, AnnouncementTone, UsageNudgeMilestone } from "@axiom/chat-ui";
import type { BillingStatus } from "@axiom/chat-core/viewTypes";
import { hasWeeklyAllowance, type CreditBalanceSummary } from "@axiom/chat-core/creditBalances";

/** Share of the free trial spent before each nudge first shows. The later one wins. */
export const TRIAL_EARLY_PERCENT = 20;
export const TRIAL_LOW_PERCENT = 80;

/** True when billing is loaded and the account has no active subscription or spendable paid balance. */
export function isFreeTierBilling(
  billing: BillingStatus | null,
  creditSummary?: CreditBalanceSummary | null,
): boolean {
  if (!billing) return false;
  const credits = creditSummary ?? billing.credits ?? null;
  if (credits) {
    const state = credits.subscription?.state;
    if (state === "active" || state === "past_due") return false;
    if (hasWeeklyAllowance(credits)) return false;
    const purchasedAvailable = credits.purchased?.available_units;
    if (typeof purchasedAvailable === "string" && /^[1-9]\d{0,15}$/.test(purchasedAvailable)) return false;
  }
  return microusd(billing.paidMicrousd) <= 0;
}

/**
 * Trial nudges are for people on the free trial only: anyone with a plan or
 * Added credit can keep chatting, so "choose a plan to keep chatting" would be false.
 * `grantedMicrousd` is the account's total active trial grant (signup plus referral bonuses).
 */
export function trialMilestone(
  billing: BillingStatus | null,
  grantedMicrousd: number | string | null | undefined,
  creditSummary?: CreditBalanceSummary | null,
): UsageNudgeMilestone | null {
  const granted = microusd(grantedMicrousd);
  if (!billing || !granted) return null;
  if (!isFreeTierBilling(billing, creditSummary)) return null;
  const spent = Math.max(0, granted - microusd(billing.trialMicrousd));
  if (spent * 100 >= granted * TRIAL_LOW_PERCENT) return "trial-low";
  if (spent * 100 >= granted * TRIAL_EARLY_PERCENT) return "trial-early";
  return null;
}

/** Billing amounts arrive as integer microdollars (or numeric strings). Anything else counts as zero. */
function microusd(value: unknown): number {
  const number = typeof value === "string" && /^\d{1,15}$/.test(value) ? Number(value) : value;
  return typeof number === "number" && Number.isSafeInteger(number) && number > 0 ? number : 0;
}

/** Rounds down, so "$0.19 left" never promises more than the account has. */
export function formatDollars(value: number | string): string {
  return new Intl.NumberFormat("en-US", { style: "currency", currency: "USD" }).format(
    Math.floor(microusd(value) / 10_000) / 100,
  );
}

const TONES: readonly AnnouncementTone[] = ["outage", "warning", "info"];
const text = (value: unknown, max: number) =>
  typeof value === "string" && value.trim() && value.length <= max ? value.trim() : null;

/** Accepts only well-formed operator messages; links must be https so a bad payload can't run script. */
export function parseAnnouncements(payload: unknown): Announcement[] | null {
  const items = (payload as { announcements?: unknown } | null | undefined)?.announcements;
  if (!Array.isArray(items)) return null;
  return items.flatMap((item): Announcement[] => {
    const id = text(item?.id, 80);
    const title = text(item?.title, 140);
    const tone = item?.tone as AnnouncementTone;
    if (!id || !title || !TONES.includes(tone) || !Number.isSafeInteger(item?.revision) || item.revision < 1) {
      return [];
    }
    let link: Announcement["link"];
    if (item.link) {
      const label = text(item.link.label, 40);
      try {
        const parsed = new URL(item.link.href);
        if (label && parsed.protocol === "https:" && parsed.hostname && !parsed.username && !parsed.password) {
          link = { href: item.link.href, label };
        }
      } catch {
        // Ignore malformed links rather than rendering an unsafe href.
      }
    }
    const body = text(item?.body, 400);
    return [{ id, revision: item.revision, tone, title, ...(body ? { body } : {}), ...(link ? { link } : {}) }];
  });
}

/** One strip at a time: the most severe message nobody on this account has closed. */
export function visibleAnnouncement(list: Announcement[], dismissed: ReadonlySet<string>): Announcement | null {
  return (
    [...list]
      .filter((item) => !dismissed.has(announcementKey(item)))
      .sort((a, b) => TONES.indexOf(a.tone) - TONES.indexOf(b.tone))[0] ?? null
  );
}

export const announcementKey = (item: Announcement) => `announcement:${item.id}:${item.revision}`;
export const nudgeKey = (milestone: UsageNudgeMilestone) => `usage:${milestone}`;

/** Dismissals are per account and per local desktop profile. Keeps the newest 100 keys. */
export function readDismissed(account: string | null): Set<string> {
  if (!account || typeof localStorage === "undefined") return new Set();
  try {
    const value: unknown = JSON.parse(localStorage.getItem(`axiom.desktop.notices.${account}`) ?? "[]");
    return new Set(Array.isArray(value) ? value.filter((key): key is string => typeof key === "string") : []);
  } catch {
    return new Set();
  }
}

export function writeDismissed(account: string, keys: Set<string>): void {
  if (typeof localStorage === "undefined") return;
  try {
    localStorage.setItem(`axiom.desktop.notices.${account}`, JSON.stringify([...keys].slice(-100)));
  } catch {
    // Ignore storage quota / privacy mode errors.
  }
}
