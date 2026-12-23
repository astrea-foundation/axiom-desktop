import assert from "node:assert/strict";
import test from "node:test";
import {
  COMPOSER_AUTO_ASPECT_RATIO,
  COMPOSER_AUTO_FALLBACK_ASPECT_RATIO,
  COMPOSER_IMAGE_ASPECT_RATIOS,
  COMPOSER_VIDEO_ASPECT_RATIOS,
  resolveAutoAspectRatio,
  resolveDraftAspectRatio,
} from "@axiom/chat-ui/composerAspectRatio";

test("Auto aspect ratio falls back to 3:4 when there are no valid reference dimensions", () => {
  assert.equal(COMPOSER_AUTO_ASPECT_RATIO, "auto");
  assert.equal(COMPOSER_AUTO_FALLBACK_ASPECT_RATIO, "3:4");
  assert.equal(resolveAutoAspectRatio([], COMPOSER_IMAGE_ASPECT_RATIOS), "3:4");
  assert.equal(resolveAutoAspectRatio([], COMPOSER_VIDEO_ASPECT_RATIOS), "3:4");
  assert.equal(resolveAutoAspectRatio([{ width: 0, height: 100 }], COMPOSER_IMAGE_ASPECT_RATIOS), "3:4");
  assert.equal(resolveAutoAspectRatio([{ width: Number.NaN, height: 100 }], COMPOSER_VIDEO_ASPECT_RATIOS), "3:4");
  assert.equal(resolveAutoAspectRatio([], ["1:1", "16:9"]), "1:1");
  assert.equal(resolveAutoAspectRatio([], []), "3:4");
});

test("Auto aspect ratio matches single and restricted video ratios", () => {
  assert.equal(resolveAutoAspectRatio([{ width: 1920, height: 1080 }], COMPOSER_IMAGE_ASPECT_RATIOS), "16:9");
  assert.equal(resolveAutoAspectRatio([{ width: 1080, height: 1920 }], COMPOSER_IMAGE_ASPECT_RATIOS), "9:16");
  assert.equal(resolveAutoAspectRatio([{ width: 1000, height: 1000 }], COMPOSER_IMAGE_ASPECT_RATIOS), "1:1");
  assert.equal(resolveAutoAspectRatio([{ width: 2100, height: 900 }], COMPOSER_IMAGE_ASPECT_RATIOS), "21:9");
  assert.equal(resolveAutoAspectRatio([{ width: 2100, height: 900 }], COMPOSER_VIDEO_ASPECT_RATIOS), "16:9");
  assert.equal(resolveAutoAspectRatio([{ width: 900, height: 2100 }], COMPOSER_VIDEO_ASPECT_RATIOS), "9:16");
});

test("Auto aspect ratio averages symmetrically in log-ratio space with deterministic tie-breaking", () => {
  assert.equal(
    resolveAutoAspectRatio(
      [{ width: 1600, height: 900 }, { width: 900, height: 1600 }],
      COMPOSER_IMAGE_ASPECT_RATIOS,
    ),
    "1:1",
  );
  assert.equal(
    resolveAutoAspectRatio(
      [{ width: 300, height: 400 }, { width: 400, height: 300 }],
      COMPOSER_VIDEO_ASPECT_RATIOS,
    ),
    "1:1",
  );
  // Exact geometric midpoint between 2:3 and 3:4 -> ties broken toward standard order (3:4 precedes 2:3).
  assert.equal(
    resolveAutoAspectRatio(
      [{ width: 200, height: 300 }, { width: 300, height: 400 }],
      COMPOSER_IMAGE_ASPECT_RATIOS,
    ),
    "3:4",
  );
  // Five image references skewing clearly landscape.
  assert.equal(
    resolveAutoAspectRatio(
      [
        { width: 1600, height: 900 },
        { width: 1600, height: 900 },
        { width: 1600, height: 900 },
        { width: 1200, height: 900 },
        { width: 1600, height: 900 },
      ],
      COMPOSER_IMAGE_ASPECT_RATIOS,
    ),
    "16:9",
  );
  // Two video references.
  assert.equal(
    resolveAutoAspectRatio(
      [{ width: 1080, height: 1920 }, { width: 750, height: 1000 }],
      COMPOSER_VIDEO_ASPECT_RATIOS,
    ),
    "2:3",
  );
});

test("resolveDraftAspectRatio resolves auto, preserves valid explicit ratios, and falls back for invalid ratios", () => {
  assert.equal(
    resolveDraftAspectRatio("auto", [{ dimensions: { width: 1600, height: 900 } }], COMPOSER_IMAGE_ASPECT_RATIOS),
    "16:9",
  );
  assert.equal(
    resolveDraftAspectRatio("auto", [{ dimensions: null }], COMPOSER_IMAGE_ASPECT_RATIOS),
    "3:4",
  );
  assert.equal(
    resolveDraftAspectRatio("4:3", [{ dimensions: { width: 1600, height: 900 } }], COMPOSER_IMAGE_ASPECT_RATIOS),
    "4:3",
  );
  assert.equal(
    resolveDraftAspectRatio("21:9", [{ dimensions: { width: 1600, height: 900 } }], COMPOSER_VIDEO_ASPECT_RATIOS),
    "3:4",
  );
});
