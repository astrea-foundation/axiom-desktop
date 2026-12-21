/** The ratios the image tool accepts today. */
export const COMPOSER_IMAGE_ASPECT_RATIOS = ["1:1", "2:3", "3:2", "3:4", "4:3", "9:16", "16:9", "1:2", "2:1", "9:21", "21:9"] as const;
/** The ratios the video tool accepts today. */
export const COMPOSER_VIDEO_ASPECT_RATIOS = ["1:1", "16:9", "9:16", "4:3", "3:4", "3:2", "2:3"] as const;
/** Draft sentinel for automatically matching attached reference aspect ratios. */
export const COMPOSER_AUTO_ASPECT_RATIO = "auto" as const;
/** Zero-reference fallback ratio when Auto is selected. */
export const COMPOSER_AUTO_FALLBACK_ASPECT_RATIO = "3:4" as const;
const STANDARD_ASPECT_RATIO_ORDER = ["1:1", "3:4", "4:3", "2:3", "3:2", "9:16", "16:9", "1:2", "2:1", "9:21", "21:9"] as const;

export interface ReferenceDimensions {
  width: number;
  height: number;
}

export function ratioParts(ratio: string): [number, number] {
  const [width, height] = ratio.split(":").map(Number);
  return [width || 1, height || 1];
}

export function ratioShape(ratio: string): "square" | "portrait" | "landscape" {
  const [width, height] = ratioParts(ratio);
  return width === height ? "square" : width < height ? "portrait" : "landscape";
}

function fallbackAspectRatio(availableRatios: readonly string[]): string {
  if (availableRatios.length === 0) return COMPOSER_AUTO_FALLBACK_ASPECT_RATIO;
  return availableRatios.includes(COMPOSER_AUTO_FALLBACK_ASPECT_RATIO)
    ? COMPOSER_AUTO_FALLBACK_ASPECT_RATIO
    : availableRatios[0]!;
}

function standardAspectRatioRank(ratio: string): number {
  const index = STANDARD_ASPECT_RATIO_ORDER.indexOf(ratio as (typeof STANDARD_ASPECT_RATIO_ORDER)[number]);
  return index === -1 ? STANDARD_ASPECT_RATIO_ORDER.length : index;
}

/**
 * Resolves Auto aspect ratio from oriented reference dimensions in log-ratio space
 * so opposite orientations (e.g. 9:16 and 16:9) average symmetrically to 1:1.
 */
export function resolveAutoAspectRatio(
  dimensions: readonly ReferenceDimensions[],
  availableRatios: readonly string[],
): string {
  if (availableRatios.length === 0) return COMPOSER_AUTO_FALLBACK_ASPECT_RATIO;
  const valid = dimensions.filter((dim) =>
    Number.isFinite(dim.width) && Number.isFinite(dim.height) && dim.width > 0 && dim.height > 0);
  if (valid.length === 0) return fallbackAspectRatio(availableRatios);

  const targetLog = valid.reduce((sum, dim) => sum + Math.log(dim.width / dim.height), 0) / valid.length;
  let best = availableRatios[0]!;
  let bestDiff = Number.POSITIVE_INFINITY;
  for (const ratio of availableRatios) {
    const [rw, rh] = ratioParts(ratio);
    const diff = Math.abs(Math.log(rw / rh) - targetLog);
    if (
      diff < bestDiff - 1e-9
      || (Math.abs(diff - bestDiff) <= 1e-9 && standardAspectRatioRank(ratio) < standardAspectRatioRank(best))
    ) {
      best = ratio;
      bestDiff = diff;
    }
  }
  return best;
}

export function resolveDraftAspectRatio(
  selectedAspectRatio: string,
  references: readonly { dimensions?: ReferenceDimensions | null }[],
  availableRatios: readonly string[],
): string {
  if (selectedAspectRatio === COMPOSER_AUTO_ASPECT_RATIO) {
    const dims = references.flatMap((reference) => (reference.dimensions ? [reference.dimensions] : []));
    return resolveAutoAspectRatio(dims, availableRatios);
  }
  if (availableRatios.includes(selectedAspectRatio)) return selectedAspectRatio;
  return fallbackAspectRatio(availableRatios);
}
