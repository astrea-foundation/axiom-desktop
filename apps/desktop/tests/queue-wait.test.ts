import assert from "node:assert/strict";
import test from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { ChatLocaleProvider } from "@axiom/chat-ui/ChatLocale";
import { ComposerPendingStatus } from "@axiom/chat-ui/ComposerPendingStatus";
import {
  HEAVY_LOAD_WAIT_THRESHOLD_SECONDS,
  classifyQueueWait,
  formatComposerQueueLabel,
  formatQueuedToolLabel,
  formatWaitDuration,
  type MediaGenerationProgress,
} from "@axiom/chat-ui/queueWait";
import { mapComposerProgress } from "../src/renderer/src/useComposerMode";

test("queueWait classifies < 2:30, = 2:30, > 2:30, and missing/invalid ETAs", () => {
  assert.equal(HEAVY_LOAD_WAIT_THRESHOLD_SECONDS, 150);

  assert.deepEqual(classifyQueueWait(18), { kind: "estimate", seconds: 18, roundedSeconds: 20 });
  assert.deepEqual(classifyQueueWait(58), { kind: "estimate", seconds: 58, roundedSeconds: 60 });
  assert.deepEqual(classifyQueueWait(149), { kind: "estimate", seconds: 149, roundedSeconds: 150 });
  assert.deepEqual(classifyQueueWait(150), { kind: "estimate", seconds: 150, roundedSeconds: 150 });
  assert.deepEqual(classifyQueueWait(151), { kind: "heavy_load", seconds: 151 });
  assert.deepEqual(classifyQueueWait(600), { kind: "heavy_load", seconds: 600 });

  for (const invalid of [undefined, null, 0, -1, 12.5, Number.NaN, Number.POSITIVE_INFINITY, "30"]) {
    assert.deepEqual(classifyQueueWait(invalid), { kind: "unknown" });
  }

  assert.equal(formatWaitDuration(20, "en"), "20 sec");
  assert.equal(formatWaitDuration(60, "en"), "1 min");
  assert.equal(formatWaitDuration(90, "en"), "1 min 30 sec");
  assert.equal(formatWaitDuration(150, "en"), "2 min 30 sec");
  assert.equal(formatWaitDuration(20, "ja"), "20秒");
  assert.equal(formatWaitDuration(60, "ja"), "1分");
  assert.equal(formatWaitDuration(150, "ja"), "2分30秒");

  assert.equal(formatQueuedToolLabel("image", 150, "en"), "Waiting for image · Est. wait 2 min 30 sec");
  assert.equal(formatQueuedToolLabel("video", 151, "en"), "Waiting for video · Heavy load (longer wait)");
  assert.equal(formatComposerQueueLabel(23, "en"), "Est. wait 25 sec");
  assert.equal(formatComposerQueueLabel(150, "ja"), "推定待ち時間 2分30秒");
  assert.equal(formatComposerQueueLabel(151, "en"), "Heavy load · Longer wait");
  assert.equal(formatComposerQueueLabel(151, "ja"), "高負荷 · 通常より時間がかかります");
  assert.equal(formatComposerQueueLabel(undefined, "en"), "Queued…");
  assert.equal(formatComposerQueueLabel(0, "ja"), "順番待ち中…");
});

test("ComposerPendingStatus renders wait estimate, heavy load, and missing-ETA fallback without queue positions", () => {
  const renderPending = (locale: "en" | "ja", progress?: MediaGenerationProgress) =>
    renderToStaticMarkup(
      createElement(
        ChatLocaleProvider,
        { locale, onChange: () => {} },
        createElement(ComposerPendingStatus, { progress }),
      ),
    );

  const under = renderPending("en", { stage: "queued", percent: 0, queue: { position: 3, estimatedWaitSeconds: 23 } });
  assert.match(under, /Est\. wait 25 sec/);
  assert.match(under, /data-queue-state="estimate"/);
  assert.doesNotMatch(under, /#3|queue #/i);

  const exact = renderPending("en", { stage: "queued", percent: 0, queue: { position: 5, estimatedWaitSeconds: 150 } });
  assert.match(exact, /Est\. wait 2 min 30 sec/);
  assert.match(exact, /data-queue-state="estimate"/);
  assert.doesNotMatch(exact, /#5|queue #/i);

  const heavy = renderPending("en", { stage: "queued", percent: 0, queue: { position: 6, estimatedWaitSeconds: 151 } });
  assert.match(heavy, /Heavy load · Longer wait/);
  assert.match(heavy, /data-queue-state="heavy_load"/);
  assert.doesNotMatch(heavy, /#6|queue #/i);

  const fallback = renderPending("en", { stage: "queued", percent: 0, queue: { position: 4 } });
  assert.match(fallback, /Queued…/);
  assert.match(fallback, /data-queue-state="unknown"/);
  assert.doesNotMatch(fallback, /#4|queue #/i);

  const jaHeavy = renderPending("ja", { stage: "queued", percent: 0, queue: { position: 8, estimatedWaitSeconds: 200 } });
  assert.match(jaHeavy, /高負荷 · 通常より時間がかかります/);
  assert.doesNotMatch(jaHeavy, /8番目|#8/);

  const jaEta = renderPending("ja", { stage: "queued", percent: 0, queue: { position: 2, estimatedWaitSeconds: 150 } });
  assert.match(jaEta, /推定待ち時間 2分30秒/);
  assert.doesNotMatch(jaEta, /2番目|#2/);

  assert.match(renderPending("en", { stage: "generating", percent: 45 }), /Generating 45%/);
  assert.match(renderPending("en", { stage: "finishing", percent: 99 }), /Finishing…/);
  assert.match(renderPending("en", undefined), /Generating…/);
});

test("mapComposerProgress propagates queue estimates with or without queuePosition and drops invalid values", () => {
  assert.deepEqual(
    mapComposerProgress({ stage: "queued", percent: 0, queuePosition: 2, queueEstimatedWaitSeconds: 45 }),
    { stage: "queued", percent: 0, queue: { position: 2, estimatedWaitSeconds: 45 } },
  );
  assert.deepEqual(
    mapComposerProgress({ stage: "queued", percent: 0, queuePosition: null, queueEstimatedWaitSeconds: 160 }),
    { stage: "queued", percent: 0, queue: { estimatedWaitSeconds: 160 } },
  );
  assert.deepEqual(
    mapComposerProgress({ stage: "queued", percent: 0, queuePosition: 2, queueEstimatedWaitSeconds: 0 }),
    { stage: "queued", percent: 0, queue: { position: 2 } },
  );
  assert.deepEqual(
    mapComposerProgress({ stage: "queued", percent: 0, queuePosition: 0, queueEstimatedWaitSeconds: -5 }),
    { stage: "queued", percent: 0 },
  );
  assert.deepEqual(
    mapComposerProgress({ stage: "generating", percent: 40, queuePosition: 1, queueEstimatedWaitSeconds: 20 }),
    { stage: "generating", percent: 40 },
  );
  assert.equal(mapComposerProgress({ stage: "unknown", percent: 0 }), null);
});
