// From BB Aura's lib/model.ts (MateoCerquetella/bb-plugins, plugins/aura, 8a64e13): the settings the
// renderer reads. Agentum keeps them as Aura's plugin settings on the hub (which checks them), so
// zod is gone, and the image URL comes from the hub's gallery. Videos are new in Agentum.
export const PATTERNS = ["noise", "warp", "dots", "wave", "ripple", "swirl", "sphere"] as const;
export const DITHERS = ["random", "2x2", "4x4", "8x8"] as const;
export const PHOTO_MOTIONS = ["wave", "ripple", "drift", "shimmer", "still"] as const;

export interface BackgroundSettings {
  enabled: boolean;
  newThreadOnly: boolean;
  dimmerEnabled: boolean;
  topbarBackground: boolean;
  activityOverview: boolean;
  effect: "pixels" | "none";
  pattern: (typeof PATTERNS)[number];
  dither: (typeof DITHERS)[number];
  photoMotion: (typeof PHOTO_MOTIONS)[number];
  fps: 15 | 30 | 60;
  quality: "performance" | "balanced" | "sharp";
  tint: "lavender" | "theme";
  intensity: number;
  imageOpacity: number;
  fit: "cover" | "contain";
  fade: number;
}

export const defaults: BackgroundSettings = {
  enabled: true, newThreadOnly: false, dimmerEnabled: true, topbarBackground: false, activityOverview: false, effect: "pixels", pattern: "noise", dither: "8x8", photoMotion: "wave", fps: 15, quality: "balanced", tint: "lavender", intensity: 0.5,
  imageOpacity: 0.7, fit: "cover", fade: 0.35,
};

/** What the Agentum adapter is handed: the settings, and the image or video in use (none: nothing is drawn). */
export interface Snapshot { settings: BackgroundSettings; image: string | null }

// The hub's URL carries a type hint (as BB's did for GIFs) so the renderer picks its path without
// fetching first.
export function isAnimatedImage(url: string | null): boolean {
  return url !== null && (url.startsWith("data:image/gif;") || url.endsWith("&type=gif"));
}
export function isVideo(url: string | null): boolean {
  return url !== null && (url.startsWith("data:video/") || url.endsWith("&type=video"));
}
