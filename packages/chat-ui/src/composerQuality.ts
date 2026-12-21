export type ImageQuality = "fast" | "quality" | "ultra";

export const IMAGE_QUALITY_CONFIG: Record<ImageQuality, { steps: number; maxPixels: number }> = {
  fast: { steps: 8, maxPixels: 1280 * 1280 },
  quality: { steps: 25, maxPixels: 1280 * 1280 },
  ultra: { steps: 25, maxPixels: 2048 * 2048 },
};

export const DEFAULT_COMPOSER_IMAGE_QUALITY: ImageQuality = "quality";

export function resolveComposerImageQuality(
  selected: ImageQuality,
  options: { imageQualityModes: boolean; freeTier: boolean; imageUltraEnabled: boolean },
): ImageQuality {
  if (!options.imageQualityModes || options.freeTier) return "fast";
  return selected === "ultra" && !options.imageUltraEnabled ? "quality" : selected;
}

export function estimateImageMicrousd(
  aspectRatio: string,
  quality: ImageQuality,
  ratePerMpStep: number,
): number {
  const [rawW, rawH] = aspectRatio.split(":").map(Number);
  const rw = rawW || 1;
  const rh = rawH || 1;
  let a = rw;
  let b = rh;
  while (b !== 0) [a, b] = [b, a % b];
  const w = rw / a;
  const h = rh / a;
  const { steps, maxPixels } = IMAGE_QUALITY_CONFIG[quality];
  const scale = Math.floor(Math.sqrt(maxPixels / (1024 * w * h)));
  const pixels = scale > 0 ? (w * scale * 32) * (h * scale * 32) : maxPixels;
  return Math.floor((pixels * steps * ratePerMpStep + 999_999) / 1_000_000);
}
