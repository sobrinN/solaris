import type { ColorGrade, RgbTriplet } from "@solaris/engine-client";

export interface ColorLookPreset {
  id: string;
  label: string;
  description: string;
  swatchColors: [string, string, string];
  grade: Omit<ColorGrade, "lut_path" | "lut_intensity">;
}

const ZERO_RGB: RgbTriplet = { r: 0, g: 0, b: 0 };

/**
 * Canonical look presets unified with `crates/media-engine/src/export.rs` `NAMED_LOOK_PRESETS`.
 * Presets other than `"natural"` store their additive/multiplicative delta values in `grade`
 * so `resolveEffectiveColorGrade` and Rust's `resolve_effective_color_grade` stay 1:1.
 */
export const COLOR_LOOK_PRESETS: readonly ColorLookPreset[] = [
  {
    id: "natural",
    label: "Natural",
    description: "Neutral reference grade",
    swatchColors: ["#1F1F1F", "#6B6560", "#F7F5EF"],
    grade: {
      lift: { ...ZERO_RGB },
      gamma: { ...ZERO_RGB },
      gain: { ...ZERO_RGB },
      temp: 0,
      tint: 0,
      contrast: 1,
      saturation: 1,
      exposure: 0,
      vignette: 0,
      grain: 0,
      look_preset: null,
    },
  },
  {
    id: "solar-warm",
    label: "Solar Warm",
    description: "Warm amber highlights with rich obsidian lows",
    swatchColors: ["#1A0E0E", "#F05A00", "#F7B733"],
    grade: {
      lift: { r: 0.01, g: 0, b: -0.02 },
      gamma: { r: 0.02, g: 0.01, b: -0.02 },
      gain: { r: 0.06, g: 0.02, b: -0.04 },
      temp: 0.35,
      tint: 0,
      contrast: 1.06,
      saturation: 1.1,
      exposure: 0,
      vignette: 0.15,
      grain: 0,
      look_preset: "solar-warm",
    },
  },
  {
    id: "teal-orange",
    label: "Teal & Orange",
    description: "Cool teal shadows with warm skin-tone highlights",
    swatchColors: ["#0F2933", "#38BDF8", "#F05A00"],
    grade: {
      lift: { r: -0.05, g: 0.02, b: 0.06 },
      gamma: { r: 0.01, g: 0, b: -0.01 },
      gain: { r: 0.07, g: 0.01, b: -0.05 },
      temp: 0.15,
      tint: -0.05,
      contrast: 1.1,
      saturation: 1.12,
      exposure: 0,
      vignette: 0.2,
      grain: 0,
      look_preset: "teal-orange",
    },
  },
  {
    id: "noir-contrast",
    label: "Noir Contrast",
    description: "Bold editorial contrast with controlled chroma and film grain",
    swatchColors: ["#080404", "#525252", "#F7F5EF"],
    grade: {
      lift: { r: -0.02, g: -0.02, b: -0.02 },
      gamma: { ...ZERO_RGB },
      gain: { r: 0.04, g: 0.04, b: 0.04 },
      temp: 0,
      tint: 0,
      contrast: 1.32,
      saturation: 0.12,
      exposure: -0.08,
      vignette: 0.45,
      grain: 0.25,
      look_preset: "noir-contrast",
    },
  },
  {
    id: "clean-editorial",
    label: "Clean Editorial",
    description: "Clean skin tones and balanced Rec.709 punch",
    swatchColors: ["#1F1F1F", "#60A5FA", "#34D399"],
    grade: {
      lift: { ...ZERO_RGB },
      gamma: { ...ZERO_RGB },
      gain: { r: 0.01, g: 0.01, b: 0.01 },
      temp: 0,
      tint: 0,
      contrast: 1.05,
      saturation: 1.03,
      exposure: 0.05,
      vignette: 0.05,
      grain: 0,
      look_preset: "clean-editorial",
    },
  },
  {
    id: "vintage-film",
    label: "Vintage Film",
    description: "Warm faded film print with organic grain and vignette",
    swatchColors: ["#2A1B14", "#D97706", "#FDE68A"],
    grade: {
      lift: { r: 0.03, g: 0.02, b: 0.01 },
      gamma: { r: 0.03, g: 0.01, b: -0.02 },
      gain: { r: 0.02, g: 0.01, b: -0.03 },
      temp: 0.2,
      tint: 0.05,
      contrast: 0.94,
      saturation: 0.85,
      exposure: 0,
      vignette: 0.3,
      grain: 0.35,
      look_preset: "vintage-film",
    },
  },
];

export const LEGACY_LOOK_ALIASES: Readonly<Record<string, string | null>> = {
  natural: null,
  solar_warm: "solar-warm",
  golden_hour: "solar-warm",
  teal_orange: "teal-orange",
  noir_contrast: "noir-contrast",
  obsidian_film: "noir-contrast",
  high_contrast: "noir-contrast",
  clean_editorial: "clean-editorial",
  crisp_broadcast: "clean-editorial",
  vintage_film: "vintage-film",
};

const CANONICAL_LOOK_IDS = new Set(
  COLOR_LOOK_PRESETS.filter((preset) => preset.id !== "natural").map((preset) => preset.id),
);

export function normalizeLookPresetId(id?: string | null): string | null {
  if (!id) return null;
  const trimmed = id.trim().toLowerCase();
  if (!trimmed) return null;
  if (Object.prototype.hasOwnProperty.call(LEGACY_LOOK_ALIASES, trimmed)) {
    return LEGACY_LOOK_ALIASES[trimmed] ?? null;
  }
  return CANONICAL_LOOK_IDS.has(trimmed) ? trimmed : null;
}

export function findColorLookPreset(id?: string | null): ColorLookPreset | undefined {
  if (!id) return undefined;
  const trimmed = id.trim().toLowerCase();
  if (trimmed === "natural") {
    return COLOR_LOOK_PRESETS.find((preset) => preset.id === "natural");
  }
  const normalized = normalizeLookPresetId(trimmed);
  if (!normalized) return undefined;
  return COLOR_LOOK_PRESETS.find((preset) => preset.id === normalized);
}

function clamp(v: number, min: number, max: number): number {
  return Math.max(min, Math.min(max, v));
}

/**
 * Resolves a `ColorGrade` with an active `look_preset` into its effective slider values,
 * matching `crates/media-engine/src/export.rs` `resolve_effective_color_grade`.
 */
export function resolveEffectiveColorGrade(grade: ColorGrade): ColorGrade {
  const presetId = normalizeLookPresetId(grade.look_preset);
  const spec = presetId
    ? COLOR_LOOK_PRESETS.find((preset) => preset.id === presetId)
    : undefined;
  if (!spec) return grade;
  return {
    ...grade,
    lift: {
      r: clamp(grade.lift.r + spec.grade.lift.r, -1, 1),
      g: clamp(grade.lift.g + spec.grade.lift.g, -1, 1),
      b: clamp(grade.lift.b + spec.grade.lift.b, -1, 1),
    },
    gamma: {
      r: clamp(grade.gamma.r + spec.grade.gamma.r, -1, 1),
      g: clamp(grade.gamma.g + spec.grade.gamma.g, -1, 1),
      b: clamp(grade.gamma.b + spec.grade.gamma.b, -1, 1),
    },
    gain: {
      r: clamp(grade.gain.r + spec.grade.gain.r, -1, 1),
      g: clamp(grade.gain.g + spec.grade.gain.g, -1, 1),
      b: clamp(grade.gain.b + spec.grade.gain.b, -1, 1),
    },
    temp: clamp(grade.temp + spec.grade.temp, -5, 5),
    tint: clamp(grade.tint + spec.grade.tint, -5, 5),
    contrast: clamp(grade.contrast * spec.grade.contrast, 0.4, 2.0),
    saturation: clamp(grade.saturation * spec.grade.saturation, 0, 3.0),
    exposure: clamp(grade.exposure + spec.grade.exposure, -3, 3),
    vignette:
      (grade.vignette ?? 0) > 0.001
        ? grade.vignette
        : (spec.grade.vignette ?? 0),
    grain:
      (grade.grain ?? 0) > 0.001 ? grade.grain : (spec.grade.grain ?? 0),
    look_preset: presetId,
  };
}

/**
 * Applies a look preset without double-applying its deltas: base sliders reset to neutral
 * while `look_preset`, `vignette`, `grain`, `lut_path`, and `lut_intensity` are set.
 */
export function applyColorLook(
  current: ColorGrade,
  preset: ColorLookPreset,
): ColorGrade {
  return {
    lift: { ...ZERO_RGB },
    gamma: { ...ZERO_RGB },
    gain: { ...ZERO_RGB },
    temp: 0,
    tint: 0,
    contrast: 1,
    saturation: 1,
    exposure: 0,
    brightness: 0,
    lut_path: current.lut_path ?? null,
    lut_intensity: current.lut_intensity,
    vignette: preset.grade.vignette ?? 0,
    grain: preset.grade.grain ?? 0,
    look_preset: preset.id === "natural" ? null : preset.id,
  };
}

function approxEq(a: number, b: number): boolean {
  return Math.abs(a - b) < 0.005;
}

export function matchingColorLookId(grade: ColorGrade): string | null {
  const normalizedPreset = normalizeLookPresetId(grade.look_preset);
  if (normalizedPreset) {
    return normalizedPreset;
  }
  for (const preset of COLOR_LOOK_PRESETS) {
    const g = preset.grade;
    if (
      approxEq(grade.temp, g.temp) &&
      approxEq(grade.tint, g.tint) &&
      approxEq(grade.contrast, g.contrast) &&
      approxEq(grade.saturation, g.saturation) &&
      approxEq(grade.exposure, g.exposure) &&
      approxEq(grade.brightness ?? 0, g.brightness ?? 0) &&
      approxEq(grade.vignette ?? 0, g.vignette ?? 0) &&
      approxEq(grade.grain ?? 0, g.grain ?? 0) &&
      approxEq(grade.lift.r, g.lift.r) &&
      approxEq(grade.lift.g, g.lift.g) &&
      approxEq(grade.lift.b, g.lift.b) &&
      approxEq(grade.gamma.r, g.gamma.r) &&
      approxEq(grade.gamma.g, g.gamma.g) &&
      approxEq(grade.gamma.b, g.gamma.b) &&
      approxEq(grade.gain.r, g.gain.r) &&
      approxEq(grade.gain.g, g.gain.g) &&
      approxEq(grade.gain.b, g.gain.b)
    ) {
      return preset.id;
    }
  }
  return null;
}

/**
 * Composes an active FX adjustment-layer grade on top of the project's base grade,
 * resolving both `base` and `fx` `look_preset` defaults first and clearing `look_preset`
 * so downstream `resolveEffectiveColorGrade` is idempotent.
 */
export function composeEffectiveGrade(
  base: ColorGrade,
  fx: ColorGrade | null,
): ColorGrade {
  if (!fx) return base;
  const effBase = resolveEffectiveColorGrade(base);
  const effFx = resolveEffectiveColorGrade(fx);
  const fxLut = effFx.lut_path?.trim() ? effFx.lut_path : null;
  return {
    lift: {
      r: effBase.lift.r + effFx.lift.r,
      g: effBase.lift.g + effFx.lift.g,
      b: effBase.lift.b + effFx.lift.b,
    },
    gamma: {
      r: effBase.gamma.r + effFx.gamma.r,
      g: effBase.gamma.g + effFx.gamma.g,
      b: effBase.gamma.b + effFx.gamma.b,
    },
    gain: {
      r: effBase.gain.r + effFx.gain.r,
      g: effBase.gain.g + effFx.gain.g,
      b: effBase.gain.b + effFx.gain.b,
    },
    temp: effBase.temp + effFx.temp,
    tint: effBase.tint + effFx.tint,
    contrast: effBase.contrast * effFx.contrast,
    saturation: effBase.saturation * effFx.saturation,
    exposure: effBase.exposure + effFx.exposure,
    brightness: (effBase.brightness ?? 0) + (effFx.brightness ?? 0),
    lut_path: fxLut ?? effBase.lut_path ?? null,
    lut_intensity: fxLut ? effFx.lut_intensity : effBase.lut_intensity,
    vignette: Math.min(1, (effBase.vignette ?? 0) + (effFx.vignette ?? 0)),
    grain: Math.min(1, (effBase.grain ?? 0) + (effFx.grain ?? 0)),
    look_preset: null,
  };
}

/**
 * Generates a linear-gradient CSS track fill from `neutral` to `value`
 * so NLE sliders visually communicate deviation from their resting point.
 */
export function sliderTrackGradient(
  value: number,
  min: number,
  max: number,
  neutral: number,
  fillHex = "#F05A00",
  baseTrack = "rgba(247, 245, 239, 0.14)",
): string {
  const span = max - min;
  if (!Number.isFinite(span) || span <= 0) {
    return baseTrack;
  }
  const clampPct = (v: number) =>
    Math.max(0, Math.min(100, ((v - min) / span) * 100));
  const vPct = clampPct(value);
  const nPct = clampPct(neutral);
  const lo = Math.min(vPct, nPct).toFixed(2);
  const hi = Math.max(vPct, nPct).toFixed(2);
  return `linear-gradient(to right, ${baseTrack} 0%, ${baseTrack} ${lo}%, ${fillHex} ${lo}%, ${fillHex} ${hi}%, ${baseTrack} ${hi}%, ${baseTrack} 100%)`;
}
