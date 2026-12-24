import type { RgbTriplet } from "@solaris/engine-client";

export const COLOR_WHEEL_MIN = -0.35;
export const COLOR_WHEEL_MAX = 0.35;
export const COLOR_WHEEL_STEP = 0.03;
export const COLOR_WHEEL_COARSE_STEP = 0.06;

export interface ColorWheelKeyResult {
  next: RgbTriplet;
  immediateCommit: boolean;
}

export function clampRgbChannel(value: number): number {
  if (!Number.isFinite(value)) return 0;
  const clamped = Math.max(COLOR_WHEEL_MIN, Math.min(COLOR_WHEEL_MAX, value));
  const rounded = Number(clamped.toFixed(3));
  return Object.is(rounded, -0) ? 0 : rounded;
}

export function parseRgbChannelInput(raw: string): number | null {
  const trimmed = raw.trim();
  if (trimmed === "" || trimmed === "-" || trimmed === "+" || trimmed === "." || trimmed === "-." || trimmed === "+.") {
    return null;
  }
  const parsed = Number(trimmed);
  if (!Number.isFinite(parsed)) return null;
  return clampRgbChannel(parsed);
}

export function isRgbOffset(value: RgbTriplet): boolean {
  return (
    Math.abs(value.r) > 0.0005 ||
    Math.abs(value.g) > 0.0005 ||
    Math.abs(value.b) > 0.0005
  );
}

function formatSignedRgbChannel(value: number): string {
  const clamped = clampRgbChannel(value);
  const rounded = Number(clamped.toFixed(2));
  if (rounded === 0) return "0.00";
  return `${rounded > 0 ? "+" : ""}${rounded.toFixed(2)}`;
}

export function getColorWheelAriaValueNow(value: RgbTriplet): number {
  const r = Math.abs(clampRgbChannel(value.r));
  const g = Math.abs(clampRgbChannel(value.g));
  const b = Math.abs(clampRgbChannel(value.b));
  return Math.max(r, g, b);
}

export function formatColorWheelValueText(value: RgbTriplet): string {
  const clamped: RgbTriplet = {
    r: clampRgbChannel(value.r),
    g: clampRgbChannel(value.g),
    b: clampRgbChannel(value.b),
  };
  if (!isRgbOffset(clamped)) {
    return "Neutral (Red 0.00, Green 0.00, Blue 0.00)";
  }
  return `Red ${formatSignedRgbChannel(clamped.r)}, Green ${formatSignedRgbChannel(clamped.g)}, Blue ${formatSignedRgbChannel(clamped.b)}`;
}

export function formatColorWheelAnnouncement(
  label: string,
  value: RgbTriplet,
  options?: { reset?: boolean },
): string {
  const trimmedLabel = label.trim();
  const prefix = trimmedLabel ? `${trimmedLabel} color wheel` : "Color wheel";
  if (options?.reset) {
    return `${prefix} reset to neutral`;
  }
  return `${prefix}: ${formatColorWheelValueText(value)}`;
}

export function stepColorWheelByKey(
  value: RgbTriplet,
  key: string,
): ColorWheelKeyResult | null {
  const step = COLOR_WHEEL_STEP;
  const coarse = COLOR_WHEEL_COARSE_STEP;

  switch (key) {
    case "0":
    case "Backspace":
    case "Home":
      return {
        next: { r: 0, g: 0, b: 0 },
        immediateCommit: true,
      };
    case "End":
      return {
        next: {
          r: COLOR_WHEEL_MAX,
          g: COLOR_WHEEL_MAX,
          b: COLOR_WHEEL_MAX,
        },
        immediateCommit: false,
      };
    case "ArrowRight":
      return {
        next: {
          r: clampRgbChannel(value.r + step),
          g: clampRgbChannel(value.g - step * 0.5),
          b: clampRgbChannel(value.b - step * 0.5),
        },
        immediateCommit: false,
      };
    case "ArrowLeft":
      return {
        next: {
          r: clampRgbChannel(value.r - step),
          g: clampRgbChannel(value.g + step * 0.5),
          b: clampRgbChannel(value.b + step * 0.5),
        },
        immediateCommit: false,
      };
    case "ArrowUp":
      return {
        next: {
          r: clampRgbChannel(value.r),
          g: clampRgbChannel(value.g - step),
          b: clampRgbChannel(value.b + step),
        },
        immediateCommit: false,
      };
    case "ArrowDown":
      return {
        next: {
          r: clampRgbChannel(value.r),
          g: clampRgbChannel(value.g + step),
          b: clampRgbChannel(value.b - step),
        },
        immediateCommit: false,
      };
    case "PageUp":
      return {
        next: {
          r: clampRgbChannel(value.r + coarse),
          g: clampRgbChannel(value.g + coarse),
          b: clampRgbChannel(value.b + coarse),
        },
        immediateCommit: false,
      };
    case "PageDown":
      return {
        next: {
          r: clampRgbChannel(value.r - coarse),
          g: clampRgbChannel(value.g - coarse),
          b: clampRgbChannel(value.b - coarse),
        },
        immediateCommit: false,
      };
    default:
      return null;
  }
}

export function formatWaveformAriaLabel(hasLiveFrame: boolean): string {
  return hasLiveFrame
    ? "Luma waveform scope, live WebGL2 graded pixel feed, 0 to 100 IRE"
    : "Luma waveform scope, Rec.709 0 to 100 IRE reference";
}

export function formatVectorscopeAriaLabel(hasLiveFrame: boolean): string {
  return hasLiveFrame
    ? "Vectorscope, live WebGL2 Rec.709 Cb/Cr chroma plot with 123 degree skin-tone line"
    : "Vectorscope, Rec.709 Cb/Cr chroma reference with 123 degree skin-tone line";
}

export function formatLoudnessMeterText(
  levelPct: number,
  lufsText: string,
): string {
  const clamped = Math.max(0, Math.min(100, Math.round(levelPct)));
  return `${clamped}% (${lufsText})`;
}

export function formatProgramStageAriaLabel(
  width: number,
  height: number,
): string {
  return `Program monitor video stage (${width}x${height})`;
}

export function formatGfxOverlayTitle(label?: string | null): string {
  const trimmed = label?.trim();
  return trimmed ? `Graphics overlay: ${trimmed}` : "Graphics overlay";
}

export function formatSourceMediaAriaLabel(
  kind: "video" | "audio",
  name?: string | null,
): string {
  const trimmed = name?.trim();
  const base = kind === "video" ? "Source video preview" : "Source audio preview";
  return trimmed ? `${base}: ${trimmed}` : base;
}

export function formatDiagnosticLogsAriaLabel(errorCount: number): string {
  const count =
    Number.isFinite(errorCount) && Number.isInteger(errorCount) && errorCount > 0
      ? errorCount
      : 0;
  if (count === 0) return "Diagnostic Logs";
  return count === 1
    ? "Diagnostic Logs, 1 error"
    : `Diagnostic Logs, ${count} errors`;
}

export const SINGLE_KEY_SPLIT_VISIBLE_LABEL = "S Key";

export function formatSingleKeySplitAriaLabel(): string {
  return `${SINGLE_KEY_SPLIT_VISIBLE_LABEL}, single-key split shortcut`;
}

export function formatCopyActionAriaLabel(
  copied: boolean,
  target?: string | null,
): string {
  const verb = copied ? "Copied" : "Copy";
  const trimmed = target?.trim();
  return trimmed ? `${verb} ${trimmed}` : verb;
}

export function formatAssetNotesAriaLabel(assetName?: string | null): string {
  const trimmed = assetName?.trim();
  return trimmed ? `Asset Notes for ${trimmed}` : "Asset Notes";
}

export function formatBrandFontRoleAriaLabel(
  role: "Display" | "Body",
  family?: string | null,
): string {
  const trimmed = family?.trim();
  return trimmed ? `${role} font: ${trimmed}` : `${role} font`;
}

export function formatMediaInspectAriaLabel(mediaName?: string | null): string {
  const trimmed = mediaName?.trim();
  return trimmed ? `Inspect ${trimmed}` : "Inspect";
}

export function formatMediaTimelineAriaLabel(mediaName?: string | null): string {
  const trimmed = mediaName?.trim();
  return trimmed ? `Timeline: add ${trimmed}` : "Timeline";
}

export function formatMediaTranscribeAriaLabel(
  wordCount: number,
  mediaName?: string | null,
): string {
  const count =
    Number.isFinite(wordCount) && Number.isInteger(wordCount) && wordCount > 0
      ? wordCount
      : 0;
  const trimmed = mediaName?.trim();
  if (count > 0) {
    return trimmed
      ? `${count}w transcript for ${trimmed}`
      : `${count}w transcript`;
  }
  return trimmed ? `Transcribe ${trimmed}` : "Transcribe";
}

export function formatMediaCaptionsAriaLabel(mediaName?: string | null): string {
  const trimmed = mediaName?.trim();
  return trimmed ? `Captions for ${trimmed}` : "Captions";
}

export function formatSectionResetAriaLabel(
  section: string,
  subject?: string | null,
): string {
  const trimmedSection = section.trim();
  const trimmedSubject = subject?.trim();
  if (!trimmedSection) {
    return trimmedSubject ? `Reset ${trimmedSubject}` : "Reset";
  }
  return trimmedSubject
    ? `Reset ${trimmedSection} for ${trimmedSubject}`
    : `Reset ${trimmedSection}`;
}
