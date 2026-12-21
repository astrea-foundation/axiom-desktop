import assert from "node:assert/strict";
import test from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import type { ClientSessionState, ClientTimelineItem } from "@axiom/axiom-acp-client";
import { TimelineView } from "../src/renderer/src/components/TimelineView";
import { TeeVerificationBadge } from "../src/renderer/src/components/TeeVerificationBadge";

function session(timeline: ClientTimelineItem[]): ClientSessionState {
  return {
    sessionId: "thread-1", title: null, cwd: "", settings: null,
    security: { state: "verifying" }, modes: [], currentModeId: null,
    configOptions: [], timeline, interactions: [], running: true,
    needsResync: false, threadRevision: 1, lastTimelineSequence: 0,
  };
}

const user: ClientTimelineItem = { id: "user", turnId: "turn-1", kind: "user", text: "test", status: "completed" };
const pending: ClientTimelineItem = { id: "assistant", turnId: "turn-1", kind: "assistant", text: "", status: "in_progress" };
const provider: ClientTimelineItem = {
  id: "provider", kind: "activity", text: "Verifying model attestation and secure endpoint binding",
  raw: { kind: "notice", metadata: { code: "provider_status" } },
};

function render(timeline: ClientTimelineItem[]) {
  return renderToStaticMarkup(createElement(TimelineView, { session: session(timeline) }));
}

test("pending response followed by status notices renders exactly one Generating label", () => {
  const html = render([user, pending, provider, {
    id: "security", kind: "activity", text: "",
    raw: { kind: "notice", metadata: { code: "security_status" } },
  }]);
  assert.equal(html.match(/Generating/g)?.length, 1);
  assert.doesNotMatch(html, /Verifying model attestation/);
  const badge = renderToStaticMarkup(createElement(TeeVerificationBadge, {
    session: session([]), modelId: "test-model", webEnabled: false, onVerify: () => {},
  }));
  assert.match(badge, /Verifying privacy/);
});

test("fallback appears once before the assistant placeholder arrives", () => {
  assert.equal(render([user, provider]).match(/Generating/g)?.length, 1);
});

test("a failed hidden continuation keeps Retry on its own error without adding a user bubble", () => {
  const current = session([user, { ...pending, status: "failed", text: "Partial answer" },
    { id: "retry-failure", turnId: "continued-turn", kind: "error", status: "failed", text: "Temporary service failure" }]);
  current.running = false;
  const html = renderToStaticMarkup(createElement(TimelineView, { session: current, onContinue: async () => {} }));
  assert.equal(html.match(/data-timeline-kind="user"/g)?.length, 1);
  assert.match(html, />Retry</);
  assert.doesNotMatch(html, /Continue from where you stopped/);
});

test("compaction replaces the empty generation placeholder with live work counters and a spinner", () => {
  const current = session([user, pending]);
  current.compaction = { completed: 1, total: 3, generatedTokens: 1246, estimated: true };
  let html = renderToStaticMarkup(createElement(TimelineView, { session: current }));
  assert.match(html, /data-timeline-kind="compaction"/);
  assert.match(html, /animate-spin/);
  assert.match(html, /Pass 2\/3/);
  assert.match(html, /~1,246 tokens generated/);
  assert.doesNotMatch(html, /Generating/);
  current.compaction = { ...current.compaction, completed: 3, generatedTokens: 2398, estimated: false };
  html = renderToStaticMarkup(createElement(TimelineView, { session: current }));
  assert.match(html, /Pass 3\/3/);
  assert.match(html, /2,398 tokens generated/);
  assert.doesNotMatch(html, /~/);
  current.compaction = { ...current.compaction, completed: 0, total: 1 };
  html = renderToStaticMarkup(createElement(TimelineView, { session: current }));
  assert.match(html, /Compacting context/);
  assert.match(html, /2,398 tokens generated/);
  assert.doesNotMatch(html, /Pass |Preparing|Generating/);
  current.compaction = null;
  html = renderToStaticMarkup(createElement(TimelineView, { session: current }));
  assert.doesNotMatch(html, /Compacting context/);
  assert.match(html, /Generating/);
});

test("a visible warning after a pending response does not add another indicator", () => {
  const html = render([user, pending, { id: "warning", kind: "activity", text: "Retrying request" }]);
  assert.equal(html.match(/Generating/g)?.length, 1);
  assert.match(html, /Retrying request/);
});

test("stopping immediately replaces tool drafting, generation and compaction indicators without completing the reply", () => {
  const current = session([user, { ...pending, kind: "reasoning", text: "Partial reasoning" }]);
  current.activeTurnId = current.toolCallDraftTurnId = "turn-1";
  current.compaction = { completed: 0, total: 2, generatedTokens: 12, estimated: true };
  const html = renderToStaticMarkup(createElement(TimelineView, { session: current, isStopping: true }));
  assert.equal(html.match(/Stopping…/g)?.length, 1);
  assert.match(html, /role="status" aria-live="polite" aria-atomic="true" data-timeline-kind="stopping"/);
  assert.doesNotMatch(html, /Writing tool call|Generating|Compacting context|aria-label="Copy"/);
  assert.equal(current.running, true);
  assert.equal(current.timeline[1]?.status, "in_progress");
});

test("streamed text does not gain a second empty response after provider status", () => {
  const html = render([user, { ...pending, text: "Partial answer" }, provider]);
  assert.match(html, /Partial answer/);
  assert.doesNotMatch(html, /Generating|Verifying model attestation/);
});

test("a previous turn cannot suppress the current turn's loading indicator", () => {
  const html = render([{ ...pending, turnId: "older-turn", text: "Previous answer" }, user, provider]);
  assert.equal(html.match(/Generating/g)?.length, 1);
});

test("optimistic new prompts show their own single loading indicator", () => {
  const html = renderToStaticMarkup(createElement(TimelineView, {
    session: session([{ ...pending, text: "Previous answer", status: "completed" }]),
    pendingUserMessage: { id: "optimistic-user", sessionId: "thread-1", text: "Next question" },
  }));
  assert.equal(html.match(/Generating/g)?.length, 1);
  assert.match(html, /Next question/);
});

test("settled replies do not show a generation indicator", () => {
  const current = session([user, { ...pending, text: "Done", status: "completed", terminalVerified: true }, provider]);
  current.running = false;
  const html = renderToStaticMarkup(createElement(TimelineView, { session: current }));
  assert.doesNotMatch(html, /Generating|Verifying model attestation/);
});

test("reasoning replaces the generation indicator until the run ends", () => {
  const thought: ClientTimelineItem = { ...pending, kind: "reasoning", text: "Reasoning text", status: "streaming", reasoningDurationMs: 2400 };
  const current = session([user, thought, { id: "notice", kind: "activity", text: "Provider notice" }]);
  let html = renderToStaticMarkup(createElement(TimelineView, { session: current }));
  assert.match(html, /aria-expanded="true"[^>]*>.*>Thinking</);
  assert.match(html, /Reasoning text/);
  assert.doesNotMatch(html, /Generating/);

  current.running = false;
  html = renderToStaticMarkup(createElement(TimelineView, { session: current }));
  assert.match(html, /aria-expanded="false"[^>]*>.*>Thought for 2 seconds</);
  assert.doesNotMatch(html, /Reasoning text|Generating/);
});

test("completion actions wait for the whole turn while historical replies remain copyable", () => {
  const current = session([
    { ...user, id: "older-user", turnId: "older-turn" },
    { ...pending, id: "older-answer", turnId: "older-turn", text: "Earlier answer", status: "completed" },
    user,
    { ...pending, text: "I will prepare the tool call.", status: "completed" },
  ]);
  current.activeTurnId = "turn-1";
  const before = structuredClone(current);
  let html = renderToStaticMarkup(createElement(TimelineView, { session: current }));
  assert.equal(html.match(/aria-label="Copy"/g)?.length, 1, "only the historical reply has actions");
  assert.deepEqual(current, before, "presentation must not change stored completion or verification status");
  current.timeline.push(searchTool("news", "in_progress"));
  html = renderToStaticMarkup(createElement(TimelineView, { session: current }));
  assert.equal(html.match(/aria-label="Copy"/g)?.length, 1);
  current.timeline.push({ ...pending, id: "final", text: "Final answer", status: "completed" });
  html = renderToStaticMarkup(createElement(TimelineView, { session: current }));
  assert.equal(html.match(/aria-label="Copy"/g)?.length, 1);
  current.running = false;
  html = renderToStaticMarkup(createElement(TimelineView, { session: current }));
  assert.equal(html.match(/aria-label="Copy"/g)?.length, 2);
});

test("streaming and pending responses never show completion actions before a tool row arrives", () => {
  for (const status of ["in_progress", "completed"]) {
    for (const withTurnIds of [false, true]) {
      const items = [user, { ...pending, text: "Preparing the image request", status }];
      const current = session(withTurnIds ? items : items.map(({ turnId: _turnId, ...item }) => item));
      const html = renderToStaticMarkup(createElement(TimelineView, { session: current }));
      assert.doesNotMatch(html, /aria-label="Copy"|aria-label="Regenerate"/);
    }
  }
});

test("completed responses have no per-reply security label regardless of terminal metadata", () => {
  for (const terminalVerified of [false, true]) {
    const current = session([user, { ...pending, text: "Done", status: "completed", terminalVerified }]);
    current.running = false;
    const html = renderToStaticMarkup(createElement(TimelineView, { session: current }));
    assert.match(html, /Done/);
    assert.doesNotMatch(html, /E2EE|Reply verified|Reply incomplete|couldn.t be verified/);
    const copy = html.match(/<button[^>]*aria-label="Copy"[^>]*>/)?.[0];
    assert.ok(copy);
    assert.doesNotMatch(copy, /\sdisabled(?:=|\s|>)/);
  }
});

test("cancelled and interrupted partial replies remain copyable without an error banner or receipt badge", () => {
  for (const status of ["cancelled", "interrupted"]) {
    const current = session([user, { ...pending, text: "Keep this partial answer", status, terminalVerified: false }]);
    current.running = false;
    const html = renderToStaticMarkup(createElement(TimelineView, { session: current }));
    assert.match(html, /Keep this partial answer/);
    assert.doesNotMatch(html, /before verified completion|unverified|cannot be copied|color-danger|Generating|E2EE/);
    const copyButton = html.match(/<button[^>]*aria-label="Copy"[^>]*>/)?.[0];
    assert.ok(copyButton);
    assert.doesNotMatch(copyButton, /\sdisabled(?:=|\s|>)/);
    assert.equal(current.timeline[1]?.status, status);
    assert.equal(current.timeline[1]?.terminalVerified, false);
  }
});

test("failed requests keep a plain error notice without a reply verdict", () => {
  const current = session([user, { ...pending, text: "Failed response", status: "failed", terminalVerified: false }]);
  current.running = false;
  const html = renderToStaticMarkup(createElement(TimelineView, { session: current }));
  assert.match(html, /The reply couldn’t finish\. Try again\./);
  assert.match(html, /<button[^>]*disabled=""[^>]*aria-label="Copy"/);
  assert.doesNotMatch(html, />E2EE</);
});

test("stream failures show one friendly notice without changing completion status", () => {
  for (const detail of [
    "Tinfoil stream ended without authenticated completion",
    "relay stream ended without terminal completion",
    "provider stream ended before [DONE]",
    "Tinfoil response stalled",
    "Tinfoil response timed out",
    "Tinfoil request timed out",
    "Tinfoil reported an inference error",
  ]) {
    const current = session([
      user,
      { ...pending, text: "Partial reply", status: "failed", terminalVerified: false },
      { id: "failure", turnId: "turn-1", kind: "error", text: detail },
    ]);
    current.running = false;
    const before = structuredClone(current);
    const html = renderToStaticMarkup(createElement(TimelineView, { session: current }));
    assert.equal(html.match(/Try again\./g)?.length, 1);
    assert.match(html, /role="status"/);
    assert.match(html, /<details[^>]*>/);
    assert.doesNotMatch(html, /<details[^>]*\sopen|role="alert"|final response could not be verified|This reply couldn|color-danger|>E2EE</);
    assert.match(html, /<button[^>]*disabled=""[^>]*aria-label="Copy"/);
    assert.deepEqual(current, before);
  }
});

test("authentication failures retain one error notice instead of being described as network interruptions", () => {
  for (const detail of ["Tinfoil response authentication or transport failed", "Tinfoil encrypted exchange failed", "stream response identity changed"]) {
    const current = session([
      user, { ...pending, text: "Failed reply", status: "failed", terminalVerified: false },
      { id: "failure", turnId: "turn-1", kind: "error", text: detail },
    ]);
    current.running = false;
    const html = renderToStaticMarkup(createElement(TimelineView, { session: current }));
    assert.equal(html.match(/role="alert"/g)?.length, 1);
    assert.doesNotMatch(html, /reply ended early|role="status"|This reply couldn|>E2EE</);
    assert.match(html, /<button[^>]*disabled=""[^>]*aria-label="Copy"/);
    assert.ok(html.includes(detail));
  }
});

test("a different turn's error cannot hide a failed reply's fallback notice", () => {
  const current = session([
    { id: "earlier-error", turnId: "earlier-turn", kind: "error", text: "Tinfoil response timed out" },
    user, { ...pending, text: "Failed reply", status: "failed", terminalVerified: false },
  ]);
  current.running = false;
  const html = renderToStaticMarkup(createElement(TimelineView, { session: current }));
  assert.match(html, /The reply couldn’t finish\. Try again\./);
  assert.equal(html.match(/role="alert"/g)?.length, 1);
});

test("reasoning and empty replies use the turn error as their single failure notice", () => {
  for (const text of ["", "Partial reply"]) {
    const current = session([
      user,
      { ...pending, text, status: "failed", terminalVerified: false },
      { id: "thought", kind: "reasoning", turnId: "turn-1", text: "Partial thought", status: "failed", terminalVerified: false },
      { id: "failure", turnId: "turn-1", kind: "error", text: "Tinfoil stream ended without authenticated completion" },
    ]);
    current.running = false;
    const html = renderToStaticMarkup(createElement(TimelineView, { session: current }));
    assert.equal(html.match(/The reply ended early\. Try again\./g)?.length, 1);
    assert.doesNotMatch(html, /final response could not be verified|This reply couldn|Generating|>E2EE</);
  }
});

function searchTool(id: string, status = "completed"): ClientTimelineItem {
  return { id, kind: "tool", turnId: "turn-1", text: "web_search", status, tool: {
    callId: id, title: "web_search", kind: "search", status,
    input: { query: id }, content: [], locations: [],
  } };
}

test("assistant text and compact tool rows stay interleaved, with only a final action bar", () => {
  const current = session([
    user, { ...pending, text: "Let me check the web:", status: "completed" },
    searchTool("current news"), searchTool("more news"),
    { ...pending, id: "final", text: "The current news is xyz.", status: "completed", terminalVerified: true },
  ]);
  current.running = false;
  const html = renderToStaticMarkup(createElement(TimelineView, { session: current }));
  assert.ok(html.indexOf("Let me check the web:") < html.indexOf("Searched the web"));
  assert.ok(html.indexOf('data-tool-call-id="more news"') < html.indexOf("The current news is xyz."));
  assert.equal(html.match(/aria-label="Copy"/g)?.length, 1);
  assert.equal(html.match(/data-timeline-kind="tool"/g)?.length, 2);
  assert.doesNotMatch(html, /Generating|web_search|gap-7/);
});

test("a tool-first response hides the empty earlier placeholder and owns the active indicator", () => {
  const html = render([user, pending, searchTool("news", "in_progress")]);
  assert.match(html, /Searching the web for/);
  assert.doesNotMatch(html, /Generating|aria-label="Copy"/);
});

test("completed tools followed by no new text show one trailing generation indicator", () => {
  const html = render([user, { ...pending, text: "Checking" }, searchTool("news")]);
  assert.equal(html.match(/Generating/g)?.length, 1);
  assert.ok(html.indexOf("Searched the web") < html.indexOf("Generating"));
});

test("completed reply actions stay visible instead of appearing only on hover", () => {
  const current = session([user, { ...pending, text: "Done", status: "completed" }]);
  current.running = false;
  const html = renderToStaticMarkup(createElement(TimelineView, { session: current }));
  const bar = html.match(/<div class="([^"]*)"><div class="flex items-center gap-0.5"><button[^>]*aria-label="Copy"/)?.[1];
  assert.ok(bar);
  assert.doesNotMatch(bar, /opacity-0/);
});

test("a full free-trial window offers an upgrade alongside the local retry time", () => {
  const capacity = (text: string): ClientTimelineItem => ({ id: "capacity", turnId: "turn-1", kind: "error", text, status: "failed" });
  const idle = { ...session([user, capacity("Free trials are currently at capacity. Check back at 2:30 PM.")]), running: false };
  let upgrades = 0;
  const element = createElement(TimelineView, { session: idle, onUpgrade: () => { upgrades += 1; } });
  const html = renderToStaticMarkup(element);
  assert.match(html, /Free trials are currently at capacity\. Check back at 2:30 PM\./);
  assert.match(html, /Plans and paid credit aren’t affected, so you can keep chatting now\./);
  assert.equal(html.match(/>Upgrade plan</g)?.length, 1);
  assert.doesNotMatch(html, /Details/);
  // Rows saved by older runtimes carried an internal error prefix.
  const legacy = renderToStaticMarkup(createElement(TimelineView, {
    session: { ...idle, timeline: [user, capacity("provider error: Free trials are currently at capacity. Check back at 2026-11-20 19:30:00 UTC.")] },
    onUpgrade: () => {},
  }));
  assert.doesNotMatch(legacy, /provider error/);
  assert.match(legacy, />Upgrade plan</);
  // Without a billing screen the notice stays a plain explanation.
  const web = render([user, capacity("Free trials are currently at capacity. Please try again later.")]);
  assert.match(web, /Please try again later\./);
  assert.doesNotMatch(web, /Upgrade plan/);
  assert.equal(upgrades, 0);
});

test("TimelineView renders new messages when session.timeline is mutated in place", () => {
  const sharedTimeline: ClientTimelineItem[] = [];
  const firstSession = session(sharedTimeline);
  assert.doesNotMatch(renderToStaticMarkup(createElement(TimelineView, { session: firstSession })), /Hello live reply/);
  sharedTimeline.push(
    { id: "u1", turnId: "t1", kind: "user", text: "Hello live user", status: "completed" },
    { id: "a1", turnId: "t1", kind: "assistant", text: "Hello live reply", status: "completed" },
  );
  const nextSession = { ...firstSession, running: false, threadRevision: 2 };
  const html = renderToStaticMarkup(createElement(TimelineView, { session: nextSession }));
  assert.match(html, /Hello live user/);
  assert.match(html, /Hello live reply/);
});

test("completed final reply never flashes Generating while the turn is finalizing", () => {
  const finalizing = session([
    user,
    { id: "thought", turnId: "turn-1", kind: "reasoning", text: "Quick thought", status: "completed", reasoningDurationMs: 1000 },
    { ...pending, id: "final", text: "The word hello.", status: "completed", terminalVerified: true, finishReason: "stop" },
  ]);
  finalizing.activeTurnId = "turn-1";
  finalizing.running = true;
  const html = renderToStaticMarkup(createElement(TimelineView, { session: finalizing }));
  assert.match(html, /The word hello\./);
  assert.doesNotMatch(html, /Generating/);

  // Output-limit continuations and new turns still show Generating.
  const lengthTruncated = session([
    user,
    { ...pending, id: "part-1", text: "Cut off...", status: "completed", finishReason: "length" },
  ]);
  lengthTruncated.activeTurnId = "turn-1";
  lengthTruncated.running = true;
  assert.equal(renderToStaticMarkup(createElement(TimelineView, { session: lengthTruncated })).match(/Generating/g)?.length, 1);

  const nextTurnStarting = session([
    user,
    { ...pending, id: "prev-final", text: "Earlier reply", status: "completed", finishReason: "stop" },
  ]);
  nextTurnStarting.activeTurnId = "turn-2";
  nextTurnStarting.running = true;
  assert.equal(renderToStaticMarkup(createElement(TimelineView, { session: nextTurnStarting })).match(/Generating/g)?.length, 1);
});

test("TimelineView Report error button carries allowlisted structured error codes instead of activity_error", () => {
  const s = session([
    user,
    {
      id: "err-meta", turnId: "turn-1", kind: "error", status: "failed",
      text: "Gateway request failed during upstream_exchange (RATE_LIMITED)",
      raw: { metadata: { code: "gateway_rate_limited" } },
    },
    {
      id: "err-usage", turnId: "turn-2", kind: "error", status: "failed",
      text: "Unexpected provider error",
      raw: { kind: "notice", metadata: { code: "error" } },
    },
    {
      id: "err-tinfoil", turnId: "turn-3", kind: "error", status: "failed",
      text: "Tinfoil response timed out",
    },
    {
      id: "err-fallback", turnId: "turn-4", kind: "error", status: "failed",
      text: "Unclassified local failure",
      raw: { metadata: { code: "private_filename.png" } },
    },
  ]);
  s.running = false;
  s.requestUsage = [
    { requestId: "req-2", modelId: "m1", turnId: "turn-2", state: "failed", errorCode: "INVALID_RESPONSE" },
  ];
  const html = renderToStaticMarkup(createElement(TimelineView, {
    session: s,
    onReportProblem: () => {},
  }));
  assert.match(html, /data-error-code="gateway_rate_limited"/);
  assert.match(html, /data-error-code="gateway_invalid_response"/);
  assert.match(html, /data-error-code="reply_interrupted"/);
  assert.match(html, /data-error-code="activity_error"/);
  assert.doesNotMatch(html, /private_filename\.png/);
});

test("TimelineView revisionCutoff visually hides rewound rows without unmounting them", () => {
  const s = session([
    { id: "u1", turnId: "t1", kind: "user", text: "First prompt", status: "completed" },
    { id: "a1", turnId: "t1", kind: "assistant", text: "First answer", status: "completed" },
    { id: "u2", turnId: "t2", kind: "user", text: "Second prompt", status: "completed" },
    { id: "a2", turnId: "t2", kind: "assistant", text: "Second answer", status: "completed" },
  ]);
  s.running = false;

  // Editing second message hides u2 + a2 while keeping u1 + a1 visible (and keeps hidden rows mounted).
  const editSecond = renderToStaticMarkup(createElement(TimelineView, {
    session: s,
    onEditMessage: () => {},
    onRegenerateMessage: () => {},
    revisionCutoff: { userItemId: "u2", hideTargetUserMessage: true },
  }));
  assert.match(editSecond, /First prompt/);
  assert.match(editSecond, /First answer/);
  assert.match(editSecond, /Second prompt/);
  assert.match(editSecond, /Second answer/);
  assert.equal(editSecond.match(/\shidden=""/g)?.length, 2);
  assert.doesNotMatch(editSecond, /data-editing-first-message/);

  // Regenerating second message keeps u2 visible and hides only a2.
  const regenSecond = renderToStaticMarkup(createElement(TimelineView, {
    session: s,
    onEditMessage: () => {},
    onRegenerateMessage: () => {},
    revisionCutoff: { userItemId: "u2", hideTargetUserMessage: false },
  }));
  assert.equal(regenSecond.match(/\shidden=""/g)?.length, 1);
  assert.doesNotMatch(regenSecond, /data-editing-first-message/);

  // Editing the first message hides all 4 rows and renders the first-message editing notice.
  const editFirst = renderToStaticMarkup(createElement(TimelineView, {
    session: s,
    onEditMessage: () => {},
    onRegenerateMessage: () => {},
    revisionCutoff: { userItemId: "u1", hideTargetUserMessage: true },
  }));
  assert.equal(editFirst.match(/\shidden=""/g)?.length, 4);
  assert.match(editFirst, /data-editing-first-message/);

  // Busy revision disables Edit/Regenerate actions.
  const busy = renderToStaticMarkup(createElement(TimelineView, {
    session: s,
    onEditMessage: () => {},
    onRegenerateMessage: () => {},
    revisionBusy: true,
  }));
  assert.match(busy, /disabled=""[^>]*aria-label="Edit message"|aria-label="Edit message"[^>]*disabled=""/);
  assert.match(busy, /disabled=""[^>]*aria-label="Regenerate message"|aria-label="Regenerate message"[^>]*disabled=""/);
});
