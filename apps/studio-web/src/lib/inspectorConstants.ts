import type { CaptionPreset } from "@solaris/engine-client";

export const CAPTION_PRESETS: Array<{ id: CaptionPreset; label: string }> = [
  { id: "neon_glow", label: "Neon Glow" },
  { id: "mono_caps", label: "Mono Caps" },
  { id: "karaoke", label: "Karaoke" },
  { id: "minimal", label: "Minimal" },
];

export const SLIDER_COMMIT_KEYS = new Set([
  "ArrowLeft",
  "ArrowRight",
  "ArrowUp",
  "ArrowDown",
  "Home",
  "End",
  "PageUp",
  "PageDown",
]);
