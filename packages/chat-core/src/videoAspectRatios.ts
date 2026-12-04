export const VIDEO_ASPECT_RATIOS = {
  "1:1": "Square · 1:1 (768 × 768)",
  "16:9": "Landscape · 16:9 (1024 × 576)",
  "9:16": "Portrait · 9:16 (576 × 1024)",
} as const;

export type VideoAspectRatio = keyof typeof VIDEO_ASPECT_RATIOS;

export function isVideoAspectRatio(value: unknown): value is VideoAspectRatio {
  return typeof value === "string" && Object.hasOwn(VIDEO_ASPECT_RATIOS, value);
}
