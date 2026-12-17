import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { renderToStaticMarkup } from "react-dom/server";
import type { BillingStatus } from "@axiom/chat-core/viewTypes";
import type { CreditBalanceSummary } from "@axiom/chat-core/creditBalances";
import { ChatLocaleProvider } from "@axiom/chat-ui/ChatLocale";
import { FreeLimitNotice } from "@axiom/chat-ui/FreeLimitNotice";
import { AnnouncementBanner } from "../src/renderer/src/components/AnnouncementBanner";
import { UsageNudge } from "../src/renderer/src/components/UsageNudge";
import {
  announcementKey,
  formatDollars,
  isFreeTierBilling,
  nudgeKey,
  parseAnnouncements,
  trialMilestone,
  visibleAnnouncement,
} from "../src/renderer/src/notices";

const baseBilling = (over: Partial<BillingStatus> = {}): BillingStatus => ({
  revision: 1,
  postedMicrousd: 1_000_000,
  availableMicrousd: 1_000_000,
  ledgerSequence: 1,
  trialMicrousd: 1_000_000,
  trialGrantedMicrousd: 1_000_000,
  paidMicrousd: 0,
  currency: "microUSD",
  ...over,
});

const baseCredits = (over: Partial<CreditBalanceSummary> = {}): CreditBalanceSummary => ({
  format: "credits@3",
  scale: "1000000",
  revision: "1",
  paid_fallback: false,
  payment_review_required: false,
  subscription: null,
  purchased: { currency: "usd", scale: "100000000", posted_units: "0", held_units: "0", available_units: "0" },
  trial: { posted_units: "0", held_units: "0" },
  allowance: { limit_units: "0", remaining_units: "0", held_units: "0", resets_at: null, effective_until: null, generation: null },
  ...over,
});

test("Desktop trial nudges fire at 20% and 80% of the granted trial, scaling with referral bonuses", () => {
  assert.equal(trialMilestone(baseBilling({ trialMicrousd: 810_000 }), 1_000_000), null);
  assert.equal(trialMilestone(baseBilling({ trialMicrousd: 800_000 }), 1_000_000), "trial-early");
  assert.equal(trialMilestone(baseBilling({ trialMicrousd: 210_000 }), 1_000_000), "trial-early");
  assert.equal(trialMilestone(baseBilling({ trialMicrousd: 200_000 }), 1_000_000), "trial-low");
  assert.equal(trialMilestone(baseBilling({ trialMicrousd: 0 }), 1_000_000), "trial-low");
  // $2 referral grant: $1.60 left is 20% spent, $0.40 left is 80% spent.
  assert.equal(trialMilestone(baseBilling({ trialMicrousd: 1_650_000 }), 2_000_000), null);
  assert.equal(trialMilestone(baseBilling({ trialMicrousd: 1_600_000 }), 2_000_000), "trial-early");
  assert.equal(trialMilestone(baseBilling({ trialMicrousd: 400_000 }), 2_000_000), "trial-low");
});

test("Desktop trial nudges stay hidden without a grant, with Added credit, or with an active plan/allowance", () => {
  assert.equal(trialMilestone(baseBilling({ trialMicrousd: 100_000 }), null), null);
  assert.equal(trialMilestone(baseBilling({ trialMicrousd: 100_000 }), 0), null);
  assert.equal(trialMilestone(baseBilling({ trialMicrousd: 100_000, paidMicrousd: 5_000_000 }), 1_000_000), null);
  assert.equal(
    trialMilestone(
      baseBilling({ trialMicrousd: 100_000 }),
      1_000_000,
      baseCredits({ subscription: { plan_key: "starter", state: "active" } }),
    ),
    null,
  );
  assert.equal(
    trialMilestone(
      baseBilling({ trialMicrousd: 100_000 }),
      1_000_000,
      baseCredits({
        allowance: {
          limit_units: "1250000000",
          remaining_units: "1000000000",
          held_units: "0",
          resets_at: null,
          effective_until: null,
          generation: "1",
        },
      }),
    ),
    null,
  );
  assert.equal(formatDollars(199_999), "$0.19");
});

test("Desktop announcement parsing rejects unsafe links, prioritizes severity, and re-shows bumped revisions", () => {
  assert.equal(parseAnnouncements(null), null);
  assert.equal(parseAnnouncements({}), null);
  const list = parseAnnouncements({
    announcements: [
      { id: "news", revision: 1, tone: "info", title: "Release", link: { href: "javascript:alert(1)", label: "Bad" } },
      { id: "down", revision: 1, tone: "outage", title: "Provider outage", body: "Investigating.", link: { href: "https://ai.astrea.systems/status", label: "Status" } },
      { id: "bad", revision: 0, tone: "info", title: "Invalid revision" },
    ],
  });
  assert.ok(list);
  assert.equal(list.length, 2);
  assert.equal(list[0].link, undefined);
  assert.deepEqual(list[1].link, { href: "https://ai.astrea.systems/status", label: "Status" });

  const dismissed = new Set<string>();
  const first = visibleAnnouncement(list, dismissed);
  assert.equal(first?.id, "down");
  dismissed.add(announcementKey(first!));
  assert.equal(visibleAnnouncement(list, dismissed)?.id, "news");
  // Editing an announcement bumps revision -> re-surfaces even though rev 1 was dismissed.
  const updated = [{ ...list[1], revision: 2, title: "Outage resolved" }, list[0]];
  assert.equal(visibleAnnouncement(updated, dismissed)?.revision, 2);
  assert.equal(nudgeKey("trial-low"), "usage:trial-low");
});

test("UsageNudge and AnnouncementBanner render accessible markup in Desktop", () => {
  const nudgeHtml = renderToStaticMarkup(
    React.createElement(
      ChatLocaleProvider,
      { initialLocale: "en" },
      React.createElement(UsageNudge, {
        milestone: "trial-low",
        trialRemaining: "$0.19",
        onSeePlans: () => {},
        onDismiss: () => {},
      }),
    ),
  );
  assert.match(nudgeHtml, /\$0\.19/);
  assert.match(nudgeHtml, /See plans/);

  const bannerHtml = renderToStaticMarkup(
    React.createElement(
      ChatLocaleProvider,
      { initialLocale: "en" },
      React.createElement(AnnouncementBanner, {
        announcement: {
          id: "near-outage",
          revision: 1,
          tone: "outage",
          title: "NEAR inference is degraded",
          body: "Investigating now.",
        },
        onDismiss: () => {},
      }),
    ),
  );
  assert.match(bannerHtml, /role="alert"/);
  assert.match(bannerHtml, /NEAR inference is degraded/);
});

test("isFreeTierBilling aligns with active/past_due subscriptions and purchased credit balances", () => {
  assert.equal(isFreeTierBilling(null), false);
  assert.equal(isFreeTierBilling(baseBilling()), true);
  assert.equal(isFreeTierBilling(baseBilling({ paidMicrousd: 1_000 })), false);
  assert.equal(
    isFreeTierBilling(baseBilling(), baseCredits({ subscription: { plan_key: "starter", state: "active", paid_through_at: null, cancel_at_period_end: false, pending_plan_key: null } })),
    false,
  );
  assert.equal(
    isFreeTierBilling(baseBilling(), baseCredits({ subscription: { plan_key: "starter", state: "canceled", paid_through_at: null, cancel_at_period_end: false, pending_plan_key: null } })),
    true,
  );
  assert.equal(
    isFreeTierBilling(baseBilling(), baseCredits({ purchased: { currency: "usd", scale: "100000000", posted_units: "100000000", held_units: "0", available_units: "100000000" } })),
    false,
  );
});

test("FreeLimitNotice surfaces paid media perks with Buy credits CTA", () => {
  const noticeHtml = renderToStaticMarkup(
    React.createElement(
      ChatLocaleProvider,
      { initialLocale: "en" },
      React.createElement(FreeLimitNotice, {
        limit: { kind: "media_tier" },
        variant: "banner",
        onSeePlans: () => {},
        onTopUp: () => {},
        onDismiss: () => {},
      }),
    ),
  );
  assert.match(noticeHtml, /paid plan or paid credits/);
  assert.match(noticeHtml, />Buy credits</);
});
