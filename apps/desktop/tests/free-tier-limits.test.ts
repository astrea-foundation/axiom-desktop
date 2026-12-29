import assert from "node:assert/strict";
import test from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import type { ClientSessionState, ClientTimelineItem, ToolActivity } from "@axiom/axiom-acp-client";
import { parseFreeTierLimitError, timelineFreeTierLimit } from "@axiom/chat-core/replyErrors";
import { chatTranslator } from "@axiom/chat-ui/messages";
import { ChatLocaleProvider } from "@axiom/chat-ui/ChatLocale";
import { FreeLimitNotice, createCreditFundingTracker, hasImmediatePlanUpgrade, reconcileCreditFunding } from "../src/renderer/src/components/FreeLimitNotice";
import {
  effectiveDesktopUpgradeEligibility,
  resolveDesktopUpgradeEligibility,
  upgradeEligibilityKey,
  type UpgradeEligibilityCache,
} from "../src/renderer/src/upgradeEligibility";
import { MessageQueue } from "../src/renderer/src/components/MessageQueue";
import { TimelineView } from "../src/renderer/src/components/TimelineView";
import { toolFailureReason, toolLabel } from "../src/renderer/src/components/toolPresentation";

test("parseFreeTierLimitError parses structured gateway codes and desktop messages without leaking diagnostics", () => {
  const retryAt = 1_791_849_600;
  for (const [code, kind] of [
    ["FREE_LIFETIME_IMAGE_LIMIT", "lifetime_image"],
    ["FREE_LIFETIME_VIDEO_LIMIT", "lifetime_video"],
    ["FREE_DAILY_IMAGE_LIMIT", "lifetime_image"],
    ["FREE_DAILY_VIDEO_LIMIT", "lifetime_video"],
    ["FREE_CONCURRENT_CHAT_LIMIT", "concurrent_chat"],
    ["FREE_CONCURRENT_IMAGE_LIMIT", "concurrent_image"],
    ["FREE_CONCURRENT_VIDEO_LIMIT", "concurrent_video"],
  ] as const) {
    assert.deepEqual(
      parseFreeTierLimitError({ code, retryAt, message: "untrusted diagnostic" }),
      { kind },
    );
  }

  assert.deepEqual(
    parseFreeTierLimitError("provider error: Free plan limit reached: up to 10 images per free account. Upgrade your plan to continue."),
    { kind: "lifetime_image" },
  );
  assert.deepEqual(
    parseFreeTierLimitError("Free plan limit reached: up to 4 videos per free account. Upgrade your plan to continue."),
    { kind: "lifetime_video" },
  );
  assert.deepEqual(
    parseFreeTierLimitError("provider error: Free plan daily limit reached: up to 30 images per 24 hours. Upgrade your plan to continue, or check back at 2:30 PM tomorrow."),
    { kind: "lifetime_image" },
  );
  assert.deepEqual(
    parseFreeTierLimitError("Free plan daily limit reached: up to 10 videos per 24 hours. Upgrade your plan to continue, or wait until 2026-12-11T00:00:00+00:00."),
    { kind: "lifetime_video" },
  );
  assert.deepEqual(
    parseFreeTierLimitError("Free plan concurrency limit reached: up to 2 concurrent chats at a time. Wait for a chat to finish or upgrade your plan."),
    { kind: "concurrent_chat" },
  );
  assert.deepEqual(
    parseFreeTierLimitError("Free plan concurrency limit reached: up to 2 concurrent image generations at a time. Wait for one to finish or upgrade your plan."),
    { kind: "concurrent_image" },
  );
  assert.deepEqual(
    parseFreeTierLimitError("Free plan concurrency limit reached: up to 1 concurrent video generation at a time. Wait for it to finish or upgrade your plan."),
    { kind: "concurrent_video" },
  );

  assert.equal(parseFreeTierLimitError("Free trials are currently at capacity. Please try again later."), null);
  assert.equal(parseFreeTierLimitError({ code: "TRIAL_CAPACITY", retryAt }), null);
  assert.equal(parseFreeTierLimitError({ code: "RATE_LIMITED" }), null);
});

test("timelineFreeTierLimit surfaces unresolved latest limit errors and ignores superseded turns", () => {
  const errorRow: ClientTimelineItem = {
    id: "err-1",
    kind: "error",
    text: "Free plan concurrency limit reached: up to 2 concurrent chats at a time. Wait for a chat to finish or upgrade your plan.",
    status: "failed",
  };
  const failedImageTool: ClientTimelineItem = {
    id: "tool-1",
    kind: "tool",
    text: "generate_image",
    status: "failed",
    tool: {
      callId: "c1",
      name: "generate_image",
      title: "generate_image",
      kind: "other",
      status: "failed",
      input: { prompt: "cat" },
      content: [{ type: "text", text: "Free plan limit reached: up to 10 images per free account. Upgrade your plan to continue." }],
      locations: [],
    },
  };
  const nextUser: ClientTimelineItem = { id: "u2", kind: "user", text: "Retry after upgrade", status: "completed" };

  assert.deepEqual(timelineFreeTierLimit([errorRow]), { id: "err-1", limit: { kind: "concurrent_chat" } });
  assert.deepEqual(timelineFreeTierLimit([failedImageTool]), { id: "tool-1", limit: { kind: "lifetime_image" } });
  assert.equal(timelineFreeTierLimit([errorRow, nextUser]), null);
});

test("FreeLimitNotice renders both composer and banner variants in English and Japanese without reset countdowns", () => {
  for (const locale of ["en", "ja"] as const) {
    assert.doesNotMatch(chatTranslator(locale)("feedback.subtitle"), /Linear/i);
    for (const kind of ["lifetime_image", "lifetime_video"] as const) {
      const composerHtml = renderToStaticMarkup(
        createElement(ChatLocaleProvider, { locale, onChange: () => {} },
          createElement(FreeLimitNotice, {
            limit: { kind },
            variant: "composer",
            onSeePlans: () => {},
            onTopUp: () => {},
            onDismiss: () => {},
          }),
        ),
      );
      assert.match(composerHtml, /data-usage-nudge="limit"/);
      assert.match(composerHtml, new RegExp(`data-free-limit="${kind}"`));
      assert.match(composerHtml, locale === "ja" ? /プランを見る/ : /See plans/);
      assert.match(composerHtml, locale === "ja" ? /プラン登録または有料クレジットの購入/ : /Subscribe or purchase paid credits/);
      assert.match(composerHtml, locale === "ja" ? />クレジット購入</ : />Buy credits</);
      assert.match(composerHtml, kind === "lifetime_image" ? /10/ : /4/);
      for (const forbidden of [/per day/i, /per 24 hours/i, /Resets/i, /Try again/i, /1日/, /リセット/]) {
        assert.doesNotMatch(composerHtml, forbidden);
      }
    }

    const mediaTierHtml = renderToStaticMarkup(
      createElement(ChatLocaleProvider, { locale, onChange: () => {} },
        createElement(FreeLimitNotice, {
          limit: { kind: "media_tier" },
          variant: "banner",
          onSeePlans: () => {},
          onTopUp: () => {},
          onDismiss: () => {},
        }),
      ),
    );
    assert.match(mediaTierHtml, /data-free-limit="media_tier"/);
    assert.match(mediaTierHtml, locale === "ja" ? /有料プランまたは有料クレジットの購入/ : /paid plan or paid credits/);
    assert.match(mediaTierHtml, locale === "ja" ? />クレジット購入</ : />Buy credits</);

    const bannerHtml = renderToStaticMarkup(
      createElement(ChatLocaleProvider, { locale, onChange: () => {} },
        createElement(FreeLimitNotice, {
          limit: { kind: "concurrent_video" },
          variant: "banner",
          onSeePlans: () => {},
          onTopUp: () => {},
          onDismiss: () => {},
        }),
      ),
    );
    assert.doesNotMatch(bannerHtml, /Buy credits|クレジット購入|Top up|チャージ/);
    assert.match(bannerHtml, /data-announcement="limit"/);
    assert.match(bannerHtml, /data-free-limit="concurrent_video"/);
    assert.match(bannerHtml, locale === "ja" ? /プランを見る/ : /See plans/);
  }
});

test("TimelineView keeps past limit reasons without duplicating the active notice or hiding failed tools", () => {
  const session: ClientSessionState = {
    sessionId: "t1",
    title: null,
    cwd: "",
    settings: null,
    security: { state: "verified", modelId: "m1" },
    modes: [],
    currentModeId: null,
    configOptions: [],
    timeline: [
      { id: "u1", turnId: "turn-1", kind: "user", text: "hello", status: "completed" },
      {
        id: "e1",
        turnId: "turn-1",
        kind: "error",
        text: "Free plan concurrency limit reached: up to 1 concurrent video generation at a time. Wait for it to finish or upgrade your plan.",
        status: "failed",
      },
    ],
    interactions: [],
    running: false,
    needsResync: false,
    threadRevision: 1,
    lastTimelineSequence: 0,
  };
  const html = renderToStaticMarkup(createElement(TimelineView, { session, onUpgrade: () => {} }));
  assert.match(html, /1 video at a time on Free/);
  assert.doesNotMatch(html, /data-free-limit|See plans|Buy credits|Top up/);
  const active = renderToStaticMarkup(createElement(TimelineView, { session, activeLimitId: "e1" }));
  assert.doesNotMatch(active, /1 video at a time|data-free-limit|See plans|Buy credits|Top up/);
  assert.match(active, /hello/);

  const imageTool: ToolActivity = {
    callId: "i1",
    name: "generate_image",
    title: "generate_image",
    kind: "other",
    status: "failed",
    input: {},
    content: [{ type: "text", text: "Free plan limit reached: up to 10 images per free account. Upgrade your plan to continue." }],
    locations: [],
  };
  assert.equal(toolFailureReason(imageTool), "Free image limit reached");

  const videoTool: ToolActivity = {
    callId: "t1",
    name: "generate_video",
    title: "generate_video",
    kind: "other",
    status: "failed",
    input: {},
    content: [{ type: "text", text: "Free plan limit reached: up to 4 videos per free account. Upgrade your plan to continue." }],
    locations: [],
  };
  assert.equal(toolFailureReason(videoTool), "Free video limit reached");
});

test("the queue keeps delivery guidance without repeating a limit already shown in chat", () => {
  const rejection = "Free plan limit reached: up to 10 images per free account. Upgrade your plan to continue.";
  const render = (error: string, coveredLimitKind?: "lifetime_image" | "lifetime_video") => renderToStaticMarkup(
    createElement(MessageQueue, {
      messages: [{ id: "q1", threadId: "t1", text: "Draw a cabin", webEnabled: false, agentRevision: 0, status: "queued", error }],
      paused: true, canSend: true, coveredLimitKind, onSendNow: () => {}, onRemove: () => {},
    }),
  );
  const queued = rejection + " Not confirmed. Your message is still queued; check the thread before retrying.";
  const html = render(queued, "lifetime_image");
  assert.doesNotMatch(html, /Free plan limit|Upgrade your plan/);
  assert.match(html, /Your message is still queued/);
  assert.match(html, /Check the thread before retrying/);
  assert.match(html, /Send now/);
  assert.match(render(queued), /Free plan limit reached/);
  assert.match(render(queued, "lifetime_video"), /Free plan limit reached/);
  assert.match(render("Connection interrupted", "lifetime_image"), /Connection interrupted/);
});

test("insufficient_credit parses codes, messages, JSON tool errors, and renders localized plan-aware notices", () => {
  for (const input of [
    { code: "INSUFFICIENT_CREDIT" },
    { code: "insufficient_credit" },
    { code: "gateway_insufficient_credit" },
    "Insufficient balance. Top up your Astrea AI balance to continue.",
    "provider error: Insufficient balance. Top up your AstreaAI balance to continue.",
    "Insufficient balance. Top up to continue.",
    "Error invoking remote method 'agent:composer-generate': Error: provider error: Insufficient balance. Top up your AstreaAI balance to continue.",
    "Error invoking remote method 'agent:composer-rewrite': AcpError: Insufficient balance. Top up your AstreaAI balance to continue.",
    new Error("Error invoking remote method 'agent:composer-generate': Error: Free plan limit reached: up to 10 images per free account. Upgrade your plan to continue."),
  ]) {
    const expected = String(input).includes("10 images") ? "lifetime_image" : "insufficient_credit";
    assert.deepEqual(parseFreeTierLimitError(input), { kind: expected });
  }

  // Prototype-key codes must never match or throw.
  for (const poison of ["constructor", "__proto__", "toString", "valueOf", "hasOwnProperty"]) {
    assert.equal(parseFreeTierLimitError({ code: poison }), null);
    assert.equal(
      timelineFreeTierLimit([{ id: "poison", kind: "error", text: "Other error", status: "failed", raw: { metadata: { code: poison } } }]),
      null,
    );
  }

  const codeOnlyTool: ToolActivity = {
    callId: "img-code",
    name: "generate",
    title: "generate",
    kind: "other",
    status: "failed",
    input: { prompt: "sunset" },
    content: [{ type: "text", text: JSON.stringify({ code: "INSUFFICIENT_CREDIT" }) }],
    locations: [],
  };
  assert.equal(toolFailureReason(codeOnlyTool, "en"), "Insufficient balance");
  assert.equal(toolFailureReason(codeOnlyTool, "ja"), "残高不足");
  assert.equal(toolLabel(codeOnlyTool, "en"), "Image generation failed: Insufficient balance");
  assert.equal(toolLabel(codeOnlyTool, "ja"), "画像生成に失敗しました: 残高不足");

  const codeOnlyVideoTool: ToolActivity = {
    ...codeOnlyTool,
    callId: "vid-code",
    name: "generate_video",
    title: "generate_video",
  };
  assert.equal(toolLabel(codeOnlyVideoTool, "en"), "Video generation failed: Insufficient balance");
  assert.equal(toolLabel(codeOnlyVideoTool, "ja"), "動画生成に失敗しました: 残高不足");

  const jsonFailedImageTool: ClientTimelineItem = {
    id: "tool-credit",
    kind: "tool",
    text: "generate",
    status: "failed",
    tool: {
      callId: "img-credit",
      name: "generate",
      title: "generate",
      kind: "other",
      status: "failed",
      input: { prompt: "sunset" },
      content: [{ type: "text", text: JSON.stringify({ error: "Insufficient balance. Top up your Astrea AI balance to continue." }) }],
      locations: [],
    },
  };
  assert.deepEqual(timelineFreeTierLimit([jsonFailedImageTool]), {
    id: "tool-credit",
    limit: { kind: "insufficient_credit" },
  });
  assert.equal(toolFailureReason(jsonFailedImageTool.tool!), "Insufficient balance");

  const codeOnlyError: ClientTimelineItem = {
    id: "err-code",
    kind: "error",
    text: "Unexpected wrapper text",
    status: "failed",
    raw: { metadata: { code: "gateway_insufficient_credit" } },
  };
  assert.deepEqual(timelineFreeTierLimit([codeOnlyError]), {
    id: "err-code",
    limit: { kind: "insufficient_credit" },
  });

  const defaultCatalog = [
    { key: "starter", amount_cents: 250, weekly_units: "1250000000" },
    { key: "standard", amount_cents: 1000, weekly_units: "5000000000" },
    { key: "plus", amount_cents: 2500, weekly_units: "12500000000" },
    { key: "max", amount_cents: 10000, weekly_units: "50000000000" },
  ];

  // Use real backend contract: backend computes effective_until = min(week_end, coverage_end),
  // so effective_until === resets_at on any covered weekly window.
  const exhaustedWeeklyCredits = {
    format: "credits@3",
    scale: "1000000",
    revision: "1",
    purchased: { currency: "usd" as const, scale: "100000000" as const, posted_units: "0", held_units: "0", available_units: "0" },
    trial: { posted_units: "0", held_units: "0" },
    allowance: {
      limit_units: "1250000000",
      remaining_units: "0",
      held_units: "0",
      resets_at: "2026-12-31T20:42:52Z",
      effective_until: "2026-12-31T20:42:52Z",
      generation: "1",
    },
    subscription: {
      id: "sub_card_starter",
      plan_key: "starter",
      amount_cents: 250,
      weekly_units: "1250000000",
      state: "active",
      paid_through_at: "2027-01-24T20:42:52Z",
      cancel_at_period_end: false,
      pending_plan_key: null,
    },
    capabilities: { subscriptions: true, card: true },
    paid_fallback: false,
    payment_review_required: false,
  };

  assert.equal(hasImmediatePlanUpgrade(exhaustedWeeklyCredits, defaultCatalog, null, true), true);
  assert.equal(hasImmediatePlanUpgrade(exhaustedWeeklyCredits, defaultCatalog, undefined, true), false);

  // R6-M1 & R6-M2: Desktop ACP adapter must fail closed on outer `value: null` balance_plan_options
  // and immediately drop cached upgrade eligibility when card or subscriptions capability is revoked
  // under the exact same account, subscription ID, and credit revision.
  const plansResp = {
    result: {
      kind: "plans" as const,
      value: {
        enabled: true,
        currency: "usd",
        billing_interval: "month",
        allowance_interval_days: 7,
        plans: defaultCatalog.map((p) => ({ ...p, name: p.key, version: "v1" })),
      },
    },
  };
  const balanceOptionsBase = {
    catalog: plansResp.result.value,
    renewal_consent_version: "balance-renew-v1",
    renewal_authorized: false,
    renewal_failure: null,
    coverage_end_on: null,
    completion_reserved_units: "0",
  };
  // Outer value: null (balance-plan info unavailable) -> MUST fail closed (false -> See plans).
  assert.equal(
    resolveDesktopUpgradeEligibility(
      exhaustedWeeklyCredits,
      plansResp,
      { result: { kind: "balance_plan_options", value: null } },
    ),
    false,
  );
  // Inner balance_subscription_id: null (explicitly confirmed NOT balance-funded) -> true (Upgrade plan).
  assert.equal(
    resolveDesktopUpgradeEligibility(
      exhaustedWeeklyCredits,
      plansResp,
      { result: { kind: "balance_plan_options", value: { ...balanceOptionsBase, balance_subscription_id: null } } },
    ),
    true,
  );
  // Matching balance_subscription_id -> false (balance-funded cannot upgrade mid-period).
  assert.equal(
    resolveDesktopUpgradeEligibility(
      exhaustedWeeklyCredits,
      plansResp,
      { result: { kind: "balance_plan_options", value: { ...balanceOptionsBase, balance_subscription_id: "sub_card_starter" } } },
    ),
    false,
  );

  // R6-M2: Same account, same subscription ID, same credit revision "1", but capability revoked ->
  // cached eligibility MUST immediately drop to false and clear key.
  const initialKey = upgradeEligibilityKey("acct-1", exhaustedWeeklyCredits);
  assert.ok(initialKey);
  const confirmedCache: UpgradeEligibilityCache = { key: initialKey, canUpgrade: true };
  assert.equal(effectiveDesktopUpgradeEligibility(confirmedCache, "acct-1", exhaustedWeeklyCredits), true);
  const noSubsCredits = {
    ...exhaustedWeeklyCredits,
    capabilities: { subscriptions: false, card: true },
  };
  assert.equal(upgradeEligibilityKey("acct-1", noSubsCredits), null);
  assert.equal(effectiveDesktopUpgradeEligibility(confirmedCache, "acct-1", noSubsCredits), false);
  const noCardCredits = {
    ...exhaustedWeeklyCredits,
    capabilities: { subscriptions: true, card: false },
  };
  assert.equal(upgradeEligibilityKey("acct-1", noCardCredits), null);
  assert.equal(effectiveDesktopUpgradeEligibility(confirmedCache, "acct-1", noCardCredits), false);

  const fixedNowMs = Date.parse("2026-12-29T12:00:00Z");
  for (const locale of ["en", "ja"] as const) {
    const weeklyHtml = renderToStaticMarkup(
      createElement(ChatLocaleProvider, { locale, onChange: () => {} },
        createElement(FreeLimitNotice, {
          limit: { kind: "insufficient_credit" },
          variant: "composer",
          credits: exhaustedWeeklyCredits,
          canUpgradePlan: true,
          nowMs: fixedNowMs,
          timeZone: "UTC",
          onSeePlans: () => {},
          onTopUp: () => {},
          onDismiss: () => {},
        }),
      ),
    );
    assert.match(weeklyHtml, /data-free-limit="insufficient_credit"/);
    assert.match(weeklyHtml, locale === "ja" ? /12月31日/ : /Dec 31/);
    assert.match(weeklyHtml, locale === "ja" ? /週間クレジット枠を使い切りました/ : /Weekly credit allowance reached/);
    assert.match(weeklyHtml, locale === "ja" ? />クレジット購入</ : />Buy credits</);
    assert.match(weeklyHtml, locale === "ja" ? />プランを変更</ : />Upgrade plan</);

    const lowWeeklyHtml = renderToStaticMarkup(
      createElement(ChatLocaleProvider, { locale, onChange: () => {} },
        createElement(FreeLimitNotice, {
          limit: { kind: "insufficient_credit" },
          variant: "banner",
          credits: {
            ...exhaustedWeeklyCredits,
            allowance: { ...exhaustedWeeklyCredits.allowance, remaining_units: "10000000" },
          },
          canUpgradePlan: true,
          nowMs: fixedNowMs,
          timeZone: "UTC",
          onSeePlans: () => {},
          onTopUp: () => {},
        }),
      ),
    );
    assert.match(lowWeeklyHtml, locale === "ja" ? /必要なクレジットが不足しています/ : /Not enough credits left for this request/);
    assert.match(lowWeeklyHtml, locale === "ja" ? /12月31日/ : /Dec 31/);

    // R5-M2: Max subscribers (highest tier) and balance-funded subscribers (cannot upgrade mid-period)
    // must NOT be told to upgrade; they see no-upgrade copy, Buy credits, and See plans in both en and ja.
    const maxCredits = {
      ...exhaustedWeeklyCredits,
      allowance: { ...exhaustedWeeklyCredits.allowance, limit_units: "50000000000" },
      subscription: {
        ...exhaustedWeeklyCredits.subscription,
        id: "sub_card_max",
        plan_key: "max",
        amount_cents: 10000,
        weekly_units: "50000000000",
      },
    };
    const balanceStandardCredits = {
      ...exhaustedWeeklyCredits,
      allowance: { ...exhaustedWeeklyCredits.allowance, limit_units: "5000000000" },
      subscription: {
        ...exhaustedWeeklyCredits.subscription,
        id: "balance-sub-uuid-1",
        plan_key: "standard",
        amount_cents: 1000,
        weekly_units: "5000000000",
      },
    };
    assert.equal(hasImmediatePlanUpgrade(maxCredits, defaultCatalog, null, true), false);
    assert.equal(hasImmediatePlanUpgrade(balanceStandardCredits, defaultCatalog, "balance-sub-uuid-1", true), false);

    for (const [subCredits, canUpgradeFlag] of [
      [maxCredits, hasImmediatePlanUpgrade(maxCredits, defaultCatalog, null, true)],
      [maxCredits, true], // Defense-in-depth: even forced true must never tell Max to upgrade.
      [balanceStandardCredits, hasImmediatePlanUpgrade(balanceStandardCredits, defaultCatalog, "balance-sub-uuid-1", true)],
      [exhaustedWeeklyCredits, undefined], // Fail-closed when host lacks upgrade evidence.
    ] as const) {
      for (const remainingUnits of ["0", "10000000"] as const) {
        const html = renderToStaticMarkup(
          createElement(ChatLocaleProvider, { locale, onChange: () => {} },
            createElement(FreeLimitNotice, {
              limit: { kind: "insufficient_credit" },
              variant: "composer",
              credits: {
                ...subCredits,
                allowance: { ...subCredits.allowance, remaining_units: remainingUnits },
              },
              canUpgradePlan: canUpgradeFlag,
              nowMs: fixedNowMs,
              timeZone: "UTC",
              onSeePlans: () => {},
              onTopUp: () => {},
            }),
          ),
        );
        assert.match(html, locale === "ja" ? /12月31日/ : /Dec 31/);
        assert.match(html, locale === "ja" ? />クレジット購入</ : />Buy credits</);
        assert.match(html, locale === "ja" ? />プランを見る</ : />See plans</);
        assert.doesNotMatch(html, locale === "ja" ? /プランをアップグレード|プランを変更/ : /upgrade your plan|Upgrade plan/i);
      }
    }

    const noPlanHtml = renderToStaticMarkup(
      createElement(ChatLocaleProvider, { locale, onChange: () => {} },
        createElement(FreeLimitNotice, {
          limit: { kind: "insufficient_credit" },
          variant: "composer",
          credits: null,
          nowMs: fixedNowMs,
          onSeePlans: () => {},
          onTopUp: () => {},
        }),
      ),
    );
    assert.match(noPlanHtml, locale === "ja" ? /残高が不足しています/ : /Insufficient balance to continue/);
    assert.match(noPlanHtml, locale === "ja" ? />クレジット購入</ : />Buy credits</);
    assert.match(noPlanHtml, locale === "ja" ? />プランを見る</ : />See plans</);
  }

  // Subscription edge cases: past resets_at, cancel_at_period_end, past_due/review/canceled/expired,
  // pending_plan_key, payment_review_required, and local timezone boundary formatting.
  const pastResetHtml = renderToStaticMarkup(
    createElement(ChatLocaleProvider, { locale: "en", onChange: () => {} },
      createElement(FreeLimitNotice, {
        limit: { kind: "insufficient_credit" },
        credits: {
          ...exhaustedWeeklyCredits,
          allowance: { ...exhaustedWeeklyCredits.allowance, resets_at: "2026-12-28T00:00:00Z" },
        },
        canUpgradePlan: true,
        nowMs: fixedNowMs,
        timeZone: "UTC",
        onSeePlans: () => {},
        onTopUp: () => {},
      }),
    ),
  );
  assert.doesNotMatch(pastResetHtml, /Dec 28|resets/i);
  assert.match(pastResetHtml, /Not enough credits to continue/);
  assert.match(pastResetHtml, />Upgrade plan</);

  const cancelingAtResetHtml = renderToStaticMarkup(
    createElement(ChatLocaleProvider, { locale: "en", onChange: () => {} },
      createElement(FreeLimitNotice, {
        limit: { kind: "insufficient_credit" },
        credits: {
          ...exhaustedWeeklyCredits,
          allowance: { ...exhaustedWeeklyCredits.allowance, effective_until: "2026-12-31T20:42:52Z" },
          subscription: {
            ...exhaustedWeeklyCredits.subscription,
            paid_through_at: "2026-12-31T20:42:52Z",
            cancel_at_period_end: true,
          },
        },
        nowMs: fixedNowMs,
        timeZone: "UTC",
        onSeePlans: () => {},
        onTopUp: () => {},
      }),
    ),
  );
  assert.doesNotMatch(cancelingAtResetHtml, /Dec 31|resets|Upgrade plan/i);
  assert.match(cancelingAtResetHtml, /Insufficient balance to continue/);
  assert.match(cancelingAtResetHtml, />See plans</);

  // Real backend contract (R2-M7): effective_until === resets_at while paid_through_at is
  // weeks later on a cancel_at_period_end subscription -> MUST still show upcoming reset date
  // while keeping "See plans" and suppressing upgrade language.
  const cancelingBeforeEndHtml = renderToStaticMarkup(
    createElement(ChatLocaleProvider, { locale: "en", onChange: () => {} },
      createElement(FreeLimitNotice, {
        limit: { kind: "insufficient_credit" },
        credits: {
          ...exhaustedWeeklyCredits,
          allowance: {
            ...exhaustedWeeklyCredits.allowance,
            resets_at: "2027-01-04T00:15:00Z",
            effective_until: "2027-01-04T00:15:00Z",
          },
          subscription: {
            ...exhaustedWeeklyCredits.subscription,
            paid_through_at: "2027-01-25T00:15:00Z",
            cancel_at_period_end: true,
          },
        },
        nowMs: fixedNowMs,
        timeZone: "UTC",
        onSeePlans: () => {},
        onTopUp: () => {},
      }),
    ),
  );
  assert.match(cancelingBeforeEndHtml, /resets Jan 4/);
  assert.doesNotMatch(cancelingBeforeEndHtml, /upgrade your plan|Upgrade plan/i);
  assert.match(cancelingBeforeEndHtml, />See plans</);

  const pendingChangeHtml = renderToStaticMarkup(
    createElement(ChatLocaleProvider, { locale: "en", onChange: () => {} },
      createElement(FreeLimitNotice, {
        limit: { kind: "insufficient_credit" },
        credits: {
          ...exhaustedWeeklyCredits,
          subscription: { ...exhaustedWeeklyCredits.subscription, pending_plan_key: "pro" },
        },
        nowMs: fixedNowMs,
        timeZone: "UTC",
        onSeePlans: () => {},
        onTopUp: () => {},
      }),
    ),
  );
  assert.match(pendingChangeHtml, /resets Dec 31/);
  assert.doesNotMatch(pendingChangeHtml, /Upgrade plan/);
  assert.match(pendingChangeHtml, />See plans</);

  for (const state of ["past_due", "review", "canceled", "expired"] as const) {
    const inactiveHtml = renderToStaticMarkup(
      createElement(ChatLocaleProvider, { locale: "en", onChange: () => {} },
        createElement(FreeLimitNotice, {
          limit: { kind: "insufficient_credit" },
          credits: {
            ...exhaustedWeeklyCredits,
            subscription: { ...exhaustedWeeklyCredits.subscription, state },
          },
          nowMs: fixedNowMs,
          timeZone: "UTC",
          onSeePlans: () => {},
          onTopUp: () => {},
        }),
      ),
    );
    assert.doesNotMatch(inactiveHtml, /Dec 31|resets|Upgrade plan/i, `state=${state}`);
    assert.match(inactiveHtml, /Insufficient balance to continue/, `state=${state}`);
    assert.match(inactiveHtml, />See plans</, `state=${state}`);
  }

  const reviewRequiredHtml = renderToStaticMarkup(
    createElement(ChatLocaleProvider, { locale: "en", onChange: () => {} },
      createElement(FreeLimitNotice, {
        limit: { kind: "insufficient_credit" },
        credits: { ...exhaustedWeeklyCredits, payment_review_required: true },
        nowMs: fixedNowMs,
        timeZone: "UTC",
        onSeePlans: () => {},
        onTopUp: () => {},
      }),
    ),
  );
  assert.doesNotMatch(reviewRequiredHtml, /Dec 31|resets|Upgrade plan/i);

  // Near-midnight UTC reset formats in the user's local timezone (matching BillingPanel / auth).
  const pacificHtml = renderToStaticMarkup(
    createElement(ChatLocaleProvider, { locale: "en", onChange: () => {} },
      createElement(FreeLimitNotice, {
        limit: { kind: "insufficient_credit" },
        credits: {
          ...exhaustedWeeklyCredits,
          allowance: {
            ...exhaustedWeeklyCredits.allowance,
            resets_at: "2027-01-01T02:00:00Z",
            effective_until: "2027-01-01T02:00:00Z",
          },
        },
        nowMs: fixedNowMs,
        timeZone: "America/Los_Angeles",
        onSeePlans: () => {},
        onTopUp: () => {},
      }),
    ),
  );
  assert.match(pacificHtml, /Dec 31/);
  assert.doesNotMatch(pacificHtml, /Jan 1/);

  // R2-M8: funding baseline tracker survives surface switches, lowers across intervening
  // balance decreases, and refuses to dismiss on payment_review_required balances.
  const makeCredits = (revision: string, purchasedUnits: string, review = false) => ({
    ...exhaustedWeeklyCredits,
    revision,
    payment_review_required: review,
    purchased: {
      ...exhaustedWeeklyCredits.purchased,
      posted_units: purchasedUnits,
      available_units: purchasedUnits,
    },
  });

  // A. Failed chat observed at rev 33, user switches to Composer (activeFailureIds=[]), funds at rev 34 -> auto-dismissed.
  const trackerA = createCreditFundingTracker();
  assert.deepEqual(reconcileCreditFunding(trackerA, ["row:chat-1"], makeCredits("33", "0")), []);
  assert.deepEqual(reconcileCreditFunding(trackerA, [], makeCredits("33", "0")), []);
  assert.deepEqual(reconcileCreditFunding(trackerA, [], makeCredits("34", "500000000")), ["row:chat-1"]);
  assert.ok(trackerA.fundedIds.has("row:chat-1"));

  // B. Intervening decrease (100 -> 0 -> 80) auto-dismisses at rev 3.
  const trackerB = createCreditFundingTracker();
  assert.deepEqual(reconcileCreditFunding(trackerB, ["row:chat-2"], makeCredits("1", "100")), []);
  assert.deepEqual(reconcileCreditFunding(trackerB, ["row:chat-2"], makeCredits("2", "0")), []);
  assert.deepEqual(reconcileCreditFunding(trackerB, ["row:chat-2"], makeCredits("3", "80")), ["row:chat-2"]);

  // C. payment_review_required=true must NEVER auto-dismiss, even when purchased balance rises;
  // once payment_review_required clears on a newer revision with spendable balance, it dismisses.
  const trackerC = createCreditFundingTracker();
  assert.deepEqual(reconcileCreditFunding(trackerC, ["row:chat-3"], makeCredits("1", "0", false)), []);
  assert.deepEqual(reconcileCreditFunding(trackerC, ["row:chat-3"], makeCredits("2", "500000000", true)), []);
  assert.deepEqual(reconcileCreditFunding(trackerC, ["row:chat-3"], makeCredits("3", "500000000", false)), ["row:chat-3"]);

  // D. Balance decrease DURING payment_review_required (100 -> 0 under review -> 80 post-review)
  // lowers the baseline floor during review and auto-dismisses when review clears with 80 > 0.
  const trackerD = createCreditFundingTracker();
  assert.deepEqual(reconcileCreditFunding(trackerD, ["row:chat-4"], makeCredits("5", "100", false)), []);
  assert.deepEqual(reconcileCreditFunding(trackerD, ["row:chat-4"], makeCredits("6", "0", true)), []);
  assert.deepEqual(reconcileCreditFunding(trackerD, ["row:chat-4"], makeCredits("7", "80", false)), ["row:chat-4"]);

  // E. Repeated identical transient errors get distinct per-occurrence IDs so a 2nd occurrence
  // after funding still establishes a fresh baseline and auto-dismisses when funded again.
  const trackerE = createCreditFundingTracker();
  assert.deepEqual(reconcileCreditFunding(trackerE, ["transient:1"], makeCredits("1", "0")), []);
  assert.deepEqual(reconcileCreditFunding(trackerE, ["transient:1"], makeCredits("2", "100")), ["transient:1"]);
  trackerE.baselines.delete("transient:1");
  trackerE.fundedIds.delete("transient:1");
  assert.deepEqual(reconcileCreditFunding(trackerE, ["transient:2"], makeCredits("3", "0")), []);
  assert.deepEqual(reconcileCreditFunding(trackerE, ["transient:2"], makeCredits("4", "100")), ["transient:2"]);

  const session: ClientSessionState = {
    sessionId: "t-credit",
    title: null,
    cwd: "",
    settings: null,
    security: { state: "verified" },
    modes: [],
    currentModeId: null,
    configOptions: [],
    timeline: [
      { id: "u1", turnId: "turn-1", kind: "user", text: "draw a cat", status: "completed" },
      {
        id: "e-credit",
        turnId: "turn-1",
        kind: "error",
        text: "Insufficient balance. Top up your Astrea AI balance to continue.",
        status: "failed",
        raw: { metadata: { code: "gateway_insufficient_credit" } },
      },
    ],
    interactions: [],
    running: false,
    needsResync: false,
    threadRevision: 1,
    lastTimelineSequence: 0,
  };
  const historyHtml = renderToStaticMarkup(
    createElement(TimelineView, { session, onContinue: async () => {}, onReportProblem: () => {} }),
  );
  assert.match(historyHtml, /Insufficient balance\./);
  assert.doesNotMatch(historyHtml, /Report a problem|Retry|color-danger-soft/);
  const activeHtml = renderToStaticMarkup(
    createElement(TimelineView, { session, activeLimitId: "e-credit", onContinue: async () => {}, onReportProblem: () => {} }),
  );
  assert.doesNotMatch(activeHtml, /Insufficient balance|Report a problem|Retry/);
});
