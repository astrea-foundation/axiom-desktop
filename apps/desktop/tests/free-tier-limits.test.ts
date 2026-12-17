import assert from "node:assert/strict";
import test from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import type { ClientSessionState, ClientTimelineItem, ToolActivity } from "@axiom/axiom-acp-client";
import { parseFreeTierLimitError, timelineFreeTierLimit } from "@axiom/chat-core/replyErrors";
import { chatTranslator } from "@axiom/chat-ui/messages";
import { ChatLocaleProvider } from "@axiom/chat-ui/ChatLocale";
import { FreeLimitNotice } from "../src/renderer/src/components/FreeLimitNotice";
import { MessageQueue } from "../src/renderer/src/components/MessageQueue";
import { TimelineView } from "../src/renderer/src/components/TimelineView";
import { toolFailureReason } from "../src/renderer/src/components/toolPresentation";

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
