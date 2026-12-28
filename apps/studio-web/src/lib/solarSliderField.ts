import { formatHighpassHz } from "./inspectorConstants.ts";

export type AudioSliderFieldName =
  | "gain_db"
  | "duck_target_db"
  | "fade_in_sec"
  | "fade_out_sec"
  | "highpass_hz"
  | "presence_db";

export type TransformSliderFieldName = "x" | "y" | "scale" | "rotation_deg" | "opacity";

export interface ResolveSliderAriaValueTextOptions {
  value: number;
  min: number;
  max: number;
  mixed?: boolean;
  hasDraft?: boolean;
  ariaValueText?: string;
  formatValueText?: (value: number) => string;
}

export interface ResolveSolarSliderPropsOptions extends ResolveSliderAriaValueTextOptions {
  sliderId: string;
  ariaLabel?: string;
  ariaDescribedBy?: string;
}

export interface SolarSliderInputAriaProps {
  id: string;
  value: number;
  "aria-label"?: string;
  "aria-valuetext"?: string;
  "aria-describedby"?: string;
}

/** Clamps a numeric slider value to `[min, max]`, falling back to `min` when non-finite. */
export function clampSliderValue(value: number, min: number, max: number): number {
  const lower = Math.min(min, max);
  const upper = Math.max(min, max);
  if (!Number.isFinite(value)) return lower;
  return Math.max(lower, Math.min(upper, value));
}

/**
 * Resolves the `aria-valuetext` string for a `SolarSliderField` range input.
 * When `mixed` is true and no active draft exists, always returns `"Mixed"` so
 * assistive technology announces mixed multi-clip state instead of a fallback number.
 */
export function resolveSliderAriaValueText({
  value,
  min,
  max,
  mixed = false,
  hasDraft = false,
  ariaValueText,
  formatValueText,
}: ResolveSliderAriaValueTextOptions): string | undefined {
  if (mixed && !hasDraft) {
    return "Mixed";
  }
  if (ariaValueText !== undefined) {
    return ariaValueText;
  }
  if (formatValueText) {
    return formatValueText(clampSliderValue(value, min, max));
  }
  return undefined;
}

/**
 * Computes deterministic DOM/ARIA props for the native `<input type="range">`
 * rendered by `SolarSliderField`.
 */
export function resolveSolarSliderProps({
  sliderId,
  value,
  min,
  max,
  mixed = false,
  hasDraft = false,
  ariaLabel,
  ariaValueText,
  ariaDescribedBy,
  formatValueText,
}: ResolveSolarSliderPropsOptions): SolarSliderInputAriaProps {
  const clampedValue = clampSliderValue(value, min, max);
  const resolvedValueText = resolveSliderAriaValueText({
    value: clampedValue,
    min,
    max,
    mixed,
    hasDraft,
    ariaValueText,
    formatValueText,
  });

  const trimmedLabel = ariaLabel?.trim();
  const trimmedDescribedBy = ariaDescribedBy?.trim();

  return {
    id: sliderId,
    value: clampedValue,
    ...(trimmedLabel ? { "aria-label": trimmedLabel } : {}),
    ...(resolvedValueText !== undefined ? { "aria-valuetext": resolvedValueText } : {}),
    ...(trimmedDescribedBy ? { "aria-describedby": trimmedDescribedBy } : {}),
  };
}

/** Formats single-clip or batch audio slider values with explicit units or `"Off"`. */
export function formatAudioSliderAriaValueText(
  field: AudioSliderFieldName,
  value: number | null | undefined,
): string {
  if (field === "highpass_hz") {
    const formatted = formatHighpassHz(value);
    return formatted === "Off" ? "Off" : `${formatted} Hz`;
  }
  const numeric = typeof value === "number" && Number.isFinite(value) ? value : 0;
  if (field === "fade_in_sec" || field === "fade_out_sec") {
    return `${numeric.toFixed(1)} s`;
  }
  return `${numeric.toFixed(1)} dB`;
}

/** Formats Transform2D slider values (`°` for rotation, 2-decimal precision otherwise). */
export function formatTransformSliderAriaValueText(
  field: TransformSliderFieldName,
  value: number,
): string {
  const numeric = Number.isFinite(value) ? value : 0;
  return field === "rotation_deg" ? `${Math.round(numeric)}°` : numeric.toFixed(2);
}

/** Formats a `0..1` LUT mix intensity as a rounded percentage string (e.g. `"85%"`). */
export function formatLutMixPercent(value: number): string {
  const clamped = clampSliderValue(value, 0, 1);
  return `${Math.round(clamped * 100)}%`;
}

/** Formats a transition duration in seconds for `aria-valuetext` (e.g. `"1.50 s"`). */
export function formatTransitionDurationText(seconds: number): string {
  const numeric = Number.isFinite(seconds) ? seconds : 0;
  return `${numeric.toFixed(2)} s`;
}

/** Formats a clip playback rate for `aria-valuetext` (e.g. `"1.25×"`). */
export function formatPlaybackRateText(rate: number): string {
  const numeric = Number.isFinite(rate) ? rate : 1;
  return `${numeric.toFixed(2)}×`;
}
