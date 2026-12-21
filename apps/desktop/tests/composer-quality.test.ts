import assert from "node:assert/strict";
import test from "node:test";
import {
  DEFAULT_COMPOSER_IMAGE_QUALITY,
  estimateImageMicrousd,
  resolveComposerImageQuality,
} from "@axiom/chat-ui/composerQuality";

test("Composer Mode defaults image quality to quality when available and fast otherwise", () => {
  assert.equal(DEFAULT_COMPOSER_IMAGE_QUALITY, "quality");

  // Paid account with quality modes enabled defaults to quality.
  assert.equal(
    resolveComposerImageQuality(DEFAULT_COMPOSER_IMAGE_QUALITY, {
      imageQualityModes: true,
      freeTier: false,
      imageUltraEnabled: false,
    }),
    "quality",
  );

  // Explicit user choice of fast is preserved on paid accounts.
  assert.equal(
    resolveComposerImageQuality("fast", {
      imageQualityModes: true,
      freeTier: false,
      imageUltraEnabled: true,
    }),
    "fast",
  );

  // Free tier forces fast regardless of draft state.
  assert.equal(
    resolveComposerImageQuality("quality", {
      imageQualityModes: true,
      freeTier: true,
      imageUltraEnabled: true,
    }),
    "fast",
  );

  // Legacy workers without quality modes stay on fast.
  assert.equal(
    resolveComposerImageQuality("quality", {
      imageQualityModes: false,
      freeTier: false,
      imageUltraEnabled: false,
    }),
    "fast",
  );

  // Ultra degrades to quality when the ultra flag is disabled.
  assert.equal(
    resolveComposerImageQuality("ultra", {
      imageQualityModes: true,
      freeTier: false,
      imageUltraEnabled: false,
    }),
    "quality",
  );
  assert.equal(
    resolveComposerImageQuality("ultra", {
      imageQualityModes: true,
      freeTier: false,
      imageUltraEnabled: true,
    }),
    "ultra",
  );

  // Integer ceiling pricing matches backend pool/pricing.py exactly.
  assert.equal(estimateImageMicrousd("1:1", "fast", 600), 7_865);
  assert.equal(estimateImageMicrousd("1:1", "quality", 600), 24_576);
  assert.equal(estimateImageMicrousd("1:1", "ultra", 600), 62_915);
});
