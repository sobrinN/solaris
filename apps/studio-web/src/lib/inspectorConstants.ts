import type { CaptionPreset, ColorGrade } from "@solaris/engine-client";

export const CAPTION_PRESETS: Array<{ id: CaptionPreset; label: string }> = [
  { id: "neon_glow", label: "Neon Glow" },
  { id: "mono_caps", label: "Mono Caps" },
  { id: "karaoke", label: "Karaoke" },
  { id: "minimal", label: "Minimal" },
  { id: "editorial_serif", label: "Editorial Serif" },
];

export const CAPTION_FONTS = [
  "Sora",
  "Instrument Serif",
  "Inter",
  "JetBrains Mono",
] as const;

const SORA_CAPTION_STACK =
  '"Sora Variable", "Sora", -apple-system, BlinkMacSystemFont, sans-serif';
const INTER_CAPTION_STACK =
  '"Inter Variable", "Inter", -apple-system, BlinkMacSystemFont, sans-serif';
const JETBRAINS_MONO_CAPTION_STACK =
  '"JetBrains Mono Variable", "JetBrains Mono", ui-monospace, monospace';
const INSTRUMENT_SERIF_CAPTION_STACK =
  '"Instrument Serif", Georgia, "Times New Roman", serif';

/** Resolves a caption font family string and preset into a bundled CSS font stack matching `gfx_render.rs`. */
export function resolveCaptionFontFamily(
  fontFamily?: string,
  preset?: CaptionPreset,
): string {
  const trimmed = fontFamily?.trim();
  const lower = trimmed?.toLowerCase() ?? "";

  if (
    preset === "editorial_serif" &&
    (!trimmed || lower === "sora" || lower === "sora variable")
  ) {
    return INSTRUMENT_SERIF_CAPTION_STACK;
  }

  if (!trimmed || lower === "sora" || lower === "sora variable") {
    return SORA_CAPTION_STACK;
  }
  if (lower === "inter" || lower === "inter variable") {
    return INTER_CAPTION_STACK;
  }
  if (lower === "jetbrains mono" || lower === "jetbrains mono variable") {
    return JETBRAINS_MONO_CAPTION_STACK;
  }
  if (lower === "instrument serif") {
    return INSTRUMENT_SERIF_CAPTION_STACK;
  }

  const safe = trimmed.replace(/"/g, "");
  if (!safe) {
    return preset === "editorial_serif"
      ? INSTRUMENT_SERIF_CAPTION_STACK
      : SORA_CAPTION_STACK;
  }
  return preset === "editorial_serif"
    ? `"${safe}", ${INSTRUMENT_SERIF_CAPTION_STACK}`
    : `"${safe}", ${SORA_CAPTION_STACK}`;
}

/** Returns the default editorial font family when switching an empty/Sora caption to `editorial_serif`. */
export function resolveCaptionFontForPreset(
  currentFontFamily: string | undefined | null,
  preset: CaptionPreset,
): string | undefined {
  if (preset !== "editorial_serif") return undefined;
  const trimmed = currentFontFamily?.trim() ?? "";
  if (trimmed === "" || trimmed.toLowerCase() === "sora") {
    return "Instrument Serif";
  }
  return undefined;
}

/** Normalizes a caption's stored font family for the Inspector font selector. */
export function resolveSelectedCaptionFont(
  fontFamily?: string | null,
  preset?: CaptionPreset | null,
): string {
  const trimmed = fontFamily?.trim();
  const lower = trimmed?.toLowerCase() ?? "";
  if (
    preset === "editorial_serif" &&
    (!trimmed || lower === "sora" || lower === "sora variable")
  ) {
    return "Instrument Serif";
  }
  return trimmed ? trimmed : "Sora";
}

/** Preserves legacy/custom caption font values inside the `<select>` options list. */
export function getCaptionFontOptions(currentFont?: string | null): string[] {
  const selected = resolveSelectedCaptionFont(currentFont);
  if ((CAPTION_FONTS as readonly string[]).includes(selected)) {
    return [...CAPTION_FONTS];
  }
  return [selected, ...CAPTION_FONTS];
}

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

/** Maps non-positive highpass frequencies to `null` (disabled). */
export function normalizeHighpassHz(value: number): number | null {
  return value <= 0 ? null : value;
}

/** Formats highpass frequency for the Audio inspector readout (`"Off"` when disabled). */
export function formatHighpassHz(value: number | null | undefined): string {
  return value && value > 0 ? `${Math.round(value)}` : "Off";
}

/** Maps near-zero presence EQ values (`|dB| < 0.05`) to `null` (neutral/disabled). */
export function normalizePresenceDb(value: number): number | null {
  return Math.abs(value) < 0.05 ? null : value;
}

/** Resolves `vignette` or `grain` with fallback to `effectiveGrade` when `grade[field] <= 0.001`. */
export function resolveColorEffectValue(
  grade: Pick<ColorGrade, "vignette" | "grain">,
  effectiveGrade: Pick<ColorGrade, "vignette" | "grain">,
  field: "vignette" | "grain",
): number {
  const rawVal = grade[field] ?? 0;
  return rawVal > 0.001 ? rawVal : (effectiveGrade[field] ?? 0);
}
