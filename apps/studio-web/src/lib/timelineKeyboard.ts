import type { Clip, Track } from "@solaris/engine-client";
import { formatCompactDuration } from "./timelineFormat.ts";

export const MIN_CLIP_DURATION_SEC = 0.15;
export const TIMELINE_HEIGHT_MIN = 156;
export const TIMELINE_HEIGHT_MAX = 420;
export const SINGLE_KEY_SHORTCUTS_STORAGE_KEY = "solaris:singleKeyShortcuts";

export interface TimelineHeightPreset {
  id: "compact" | "standard" | "tall";
  label: "Compact" | "Standard" | "Tall";
  heightPx: number;
}

export const TIMELINE_HEIGHT_PRESETS: readonly TimelineHeightPreset[] = [
  { id: "compact", label: "Compact", heightPx: 176 },
  { id: "standard", label: "Standard", heightPx: 248 },
  { id: "tall", label: "Tall", heightPx: 360 },
] as const;

export interface ClipTimingPatch {
  new_start_sec?: number;
  new_duration_sec?: number;
  new_source_in_sec?: number;
}

export interface KeyboardClipEditResult {
  handled: boolean;
  locked?: boolean;
  isGroupMove?: boolean;
  groupDeltaSec?: number;
  patch?: ClipTimingPatch;
  announcement?: string;
}

function roundSec(value: number): number {
  return Math.round(value * 1000) / 1000;
}

export function formatClipAriaLabel(
  clip: Pick<Clip, "label" | "start_sec" | "duration_sec">,
  trackCode: string,
  locked: boolean,
): string {
  const start = Math.max(0, Number.isFinite(clip.start_sec) ? clip.start_sec : 0);
  const dur = Math.max(0, Number.isFinite(clip.duration_sec) ? clip.duration_sec : 0);
  return `${clip.label} ${formatCompactDuration(dur)}, track ${trackCode}, starts at ${start.toFixed(2)}s, duration ${dur.toFixed(2)}s${locked ? ", locked" : ""}`;
}

export function computeMaxClipDuration(
  sourceInSec: number,
  maxMediaDurationSec?: number | null,
): number {
  if (
    maxMediaDurationSec !== undefined &&
    maxMediaDurationSec !== null &&
    Number.isFinite(maxMediaDurationSec) &&
    maxMediaDurationSec > 0
  ) {
    return Math.max(MIN_CLIP_DURATION_SEC, roundSec(maxMediaDurationSec - Math.max(0, sourceInSec)));
  }
  return Infinity;
}

export function clampClipTimingEdit(
  clip: Pick<Clip, "start_sec" | "duration_sec" | "source_in_sec">,
  field: "start" | "duration" | "source_in",
  nextValueSec: number,
  maxMediaDurationSec?: number | null,
): ClipTimingPatch | null {
  if (!Number.isFinite(nextValueSec)) return null;

  if (field === "start") {
    const nextStart = roundSec(Math.max(0, nextValueSec));
    if (Math.abs(nextStart - clip.start_sec) < 0.001) return null;
    return { new_start_sec: nextStart };
  }

  if (field === "duration") {
    const maxDur = computeMaxClipDuration(clip.source_in_sec, maxMediaDurationSec);
    const nextDur = roundSec(Math.min(maxDur, Math.max(MIN_CLIP_DURATION_SEC, nextValueSec)));
    if (Math.abs(nextDur - clip.duration_sec) < 0.001) return null;
    return { new_duration_sec: nextDur };
  }

  // source_in
  const maxSourceIn =
    maxMediaDurationSec !== undefined &&
    maxMediaDurationSec !== null &&
    Number.isFinite(maxMediaDurationSec) &&
    maxMediaDurationSec > MIN_CLIP_DURATION_SEC
      ? roundSec(maxMediaDurationSec - MIN_CLIP_DURATION_SEC)
      : Infinity;
  const nextSourceIn = roundSec(Math.min(maxSourceIn, Math.max(0, nextValueSec)));
  const maxDurAfter = computeMaxClipDuration(nextSourceIn, maxMediaDurationSec);
  const clampedDur = roundSec(Math.min(maxDurAfter, clip.duration_sec));
  const patch: ClipTimingPatch = { new_source_in_sec: nextSourceIn };
  if (clampedDur !== roundSec(clip.duration_sec)) {
    patch.new_duration_sec = clampedDur;
  }
  if (
    Math.abs(nextSourceIn - clip.source_in_sec) < 0.001 &&
    patch.new_duration_sec === undefined
  ) {
    return null;
  }
  return patch;
}

/**
 * Computes a keyboard nudge or trim edit for a focused timeline clip.
 * - ArrowLeft / ArrowRight: move clip by ±0.1s (Shift: ±1s)
 * - Alt+ArrowLeft / Alt+ArrowRight: trim clip start (and source_in) by ±0.1s
 * - Alt+Shift+ArrowLeft / Alt+Shift+ArrowRight: trim clip duration by ±0.1s
 */
export function computeKeyboardClipEdit(
  clip: Pick<Clip, "id" | "label" | "start_sec" | "duration_sec" | "source_in_sec">,
  track: Pick<Track, "code" | "locked">,
  key: string,
  modifiers: { shiftKey: boolean; altKey: boolean; ctrlKey?: boolean; metaKey?: boolean },
  options: {
    maxMediaDurationSec?: number | null;
    isMultiSelected?: boolean;
  } = {},
): KeyboardClipEditResult {
  if (modifiers.ctrlKey || modifiers.metaKey) return { handled: false };
  if (key !== "ArrowLeft" && key !== "ArrowRight") return { handled: false };

  const dir = key === "ArrowRight" ? 1 : -1;

  // Move (no Alt)
  if (!modifiers.altKey) {
    const step = modifiers.shiftKey ? 1 : 0.1;
    const delta = roundSec(dir * step);

    if (options.isMultiSelected) {
      return {
        handled: true,
        isGroupMove: true,
        groupDeltaSec: delta,
        announcement: `Nudged selected clips by ${delta > 0 ? "+" : ""}${delta.toFixed(2)}s`,
      };
    }

    if (track.locked) {
      return {
        handled: true,
        locked: true,
        announcement: `Track ${track.code} is locked`,
      };
    }

    const nextStart = roundSec(Math.max(0, clip.start_sec + delta));
    if (Math.abs(nextStart - clip.start_sec) < 0.001) {
      return {
        handled: true,
        announcement: `${clip.label} at ${nextStart.toFixed(2)}s, duration ${clip.duration_sec.toFixed(2)}s`,
      };
    }
    return {
      handled: true,
      patch: { new_start_sec: nextStart },
      announcement: `${clip.label} moved to ${nextStart.toFixed(2)}s, duration ${clip.duration_sec.toFixed(2)}s`,
    };
  }

  // Trim requires unlocked track
  if (track.locked) {
    return {
      handled: true,
      locked: true,
      announcement: `Track ${track.code} is locked`,
    };
  }

  const trimDelta = roundSec(dir * 0.1);

  // Alt+Shift+Arrow: trim duration (right edge)
  if (modifiers.shiftKey) {
    const maxDur = computeMaxClipDuration(clip.source_in_sec, options.maxMediaDurationSec);
    const nextDur = roundSec(
      Math.min(maxDur, Math.max(MIN_CLIP_DURATION_SEC, clip.duration_sec + trimDelta)),
    );
    if (Math.abs(nextDur - clip.duration_sec) < 0.001) {
      return {
        handled: true,
        announcement: `${clip.label} start ${clip.start_sec.toFixed(2)}s, duration ${nextDur.toFixed(2)}s`,
      };
    }
    return {
      handled: true,
      patch: { new_duration_sec: nextDur },
      announcement: `${clip.label} trimmed to duration ${nextDur.toFixed(2)}s, start ${clip.start_sec.toFixed(2)}s`,
    };
  }

  // Alt+Arrow: trim start (left edge)
  const maxShift = clip.duration_sec - MIN_CLIP_DURATION_SEC;
  const minShift = Math.max(-clip.start_sec, -clip.source_in_sec);
  const shift = roundSec(Math.max(minShift, Math.min(maxShift, trimDelta)));
  if (Math.abs(shift) < 0.001) {
    return {
      handled: true,
      announcement: `${clip.label} start ${clip.start_sec.toFixed(2)}s, duration ${clip.duration_sec.toFixed(2)}s`,
    };
  }
  const nextStart = roundSec(clip.start_sec + shift);
  const nextDur = roundSec(clip.duration_sec - shift);
  const nextSourceIn = roundSec(Math.max(0, clip.source_in_sec + shift));
  return {
    handled: true,
    patch: {
      new_start_sec: nextStart,
      new_duration_sec: nextDur,
      new_source_in_sec: nextSourceIn,
    },
    announcement: `${clip.label} trimmed: start ${nextStart.toFixed(2)}s, duration ${nextDur.toFixed(2)}s`,
  };
}

export function computePlayheadKeySeek(
  currentSec: number,
  timelineSpan: number,
  key: string,
  shiftKey: boolean,
): number | null {
  const safeSpan = Math.max(0, Number.isFinite(timelineSpan) ? timelineSpan : 0);
  const safeCur = Math.max(0, Math.min(safeSpan, Number.isFinite(currentSec) ? currentSec : 0));
  const step = shiftKey ? 1 : 0.1;

  switch (key) {
    case "ArrowLeft":
    case "ArrowDown":
      return roundSec(Math.max(0, safeCur - step));
    case "ArrowRight":
    case "ArrowUp":
      return roundSec(Math.min(safeSpan, safeCur + step));
    case "PageDown":
      return roundSec(Math.max(0, safeCur - 5));
    case "PageUp":
      return roundSec(Math.min(safeSpan, safeCur + 5));
    case "Home":
      return 0;
    case "End":
      return roundSec(safeSpan);
    default:
      return null;
  }
}

export function getTimelineHeightPreset(heightPx: number): TimelineHeightPreset {
  if (heightPx <= 212) return TIMELINE_HEIGHT_PRESETS[0];
  if (heightPx <= 304) return TIMELINE_HEIGHT_PRESETS[1];
  return TIMELINE_HEIGHT_PRESETS[2];
}

export function nextTimelineHeightPreset(heightPx: number): TimelineHeightPreset {
  const current = getTimelineHeightPreset(heightPx);
  const idx = TIMELINE_HEIGHT_PRESETS.findIndex((p) => p.id === current.id);
  return TIMELINE_HEIGHT_PRESETS[(idx + 1) % TIMELINE_HEIGHT_PRESETS.length];
}

export function computeSplitterKeyHeight(
  currentHeightPx: number,
  key: string,
  shiftKey: boolean,
): number | null {
  const step = shiftKey ? 32 : 16;
  switch (key) {
    case "ArrowUp":
      return Math.min(TIMELINE_HEIGHT_MAX, Math.max(TIMELINE_HEIGHT_MIN, currentHeightPx + step));
    case "ArrowDown":
      return Math.min(TIMELINE_HEIGHT_MAX, Math.max(TIMELINE_HEIGHT_MIN, currentHeightPx - step));
    case "Home":
      return TIMELINE_HEIGHT_MIN;
    case "End":
      return TIMELINE_HEIGHT_MAX;
    default:
      return null;
  }
}

const TEXT_INPUT_TAGS = new Set(["INPUT", "TEXTAREA", "SELECT"]);
const NON_TEXT_INPUT_TYPES = new Set(["range", "color", "checkbox", "radio", "button", "submit", "reset"]);
const SPACE_ACTIVATED_INPUT_TYPES = new Set(["checkbox", "radio", "color", "button", "submit", "reset"]);
const MEDIA_ELEMENT_TAGS = new Set(["VIDEO", "AUDIO"]);
const SPACE_INTERACTIVE_ROLES = new Set([
  "button",
  "tab",
  "switch",
  "menuitem",
  "checkbox",
  "radio",
  "combobox",
  "listbox",
]);
const SPLIT_ADDITIONAL_ROLES = new Set(["link", "slider", "separator"]);

export const SPACE_INTERACTIVE_CONTROL_SELECTOR = [
  "button",
  "a[href]",
  'input[type="color"]',
  'input[type="button"]',
  'input[type="submit"]',
  'input[type="reset"]',
  '[role="button"]:not([data-timeline-clip-id])',
  '[role="tab"]',
  '[role="switch"]',
  '[role="menuitem"]',
  '[role="checkbox"]',
  '[role="radio"]',
  '[role="combobox"]',
  '[role="listbox"]',
].join(", ");

const SPLIT_ADDITIONAL_CONTROL_SELECTOR = [
  "a",
  'input[type="range"]',
  '[role="link"]',
  '[role="slider"]',
  '[role="separator"]',
].join(", ");

export interface ShortcutTargetLike {
  tagName?: string;
  type?: string;
  isContentEditable?: boolean;
  getAttribute?: (name: string) => string | null;
  closest?: (selector: string) => unknown;
}

export function isTextInputTarget(target: ShortcutTargetLike | null): boolean {
  if (!target) return false;
  if (target.isContentEditable) return true;
  const tagName = target.tagName?.toUpperCase();
  if (!tagName || !TEXT_INPUT_TAGS.has(tagName)) return false;
  if (tagName === "INPUT" && target.type && NON_TEXT_INPUT_TYPES.has(target.type.toLowerCase())) {
    return false;
  }
  return true;
}

export function shouldIgnoreSpaceShortcut(target: ShortcutTargetLike | null): boolean {
  if (!target) return false;
  if (isTextInputTarget(target)) return true;
  const tagName = target.tagName?.toUpperCase();
  if (tagName === "BUTTON") return true;
  if (tagName === "A" && (!target.getAttribute || target.getAttribute("href") !== null)) {
    return true;
  }
  if (
    tagName === "INPUT" &&
    target.type &&
    SPACE_ACTIVATED_INPUT_TYPES.has(target.type.toLowerCase())
  ) {
    return true;
  }
  if (tagName && MEDIA_ELEMENT_TAGS.has(tagName)) return true;
  const role = target.getAttribute?.("role")?.toLowerCase();
  if (role && SPACE_INTERACTIVE_ROLES.has(role)) {
    if (role !== "button" || !target.getAttribute?.("data-timeline-clip-id")) {
      return true;
    }
  }
  if (target.closest?.(SPACE_INTERACTIVE_CONTROL_SELECTOR)) return true;
  return false;
}

export function shouldIgnoreSplitShortcut(target: ShortcutTargetLike | null): boolean {
  if (!target) return false;
  if (shouldIgnoreSpaceShortcut(target)) return true;
  const tagName = target.tagName?.toUpperCase();
  if (tagName === "A") return true;
  if (tagName === "INPUT" && target.type?.toLowerCase() === "range") return true;
  const role = target.getAttribute?.("role")?.toLowerCase();
  if (role && SPLIT_ADDITIONAL_ROLES.has(role)) return true;
  if (target.closest?.(SPLIT_ADDITIONAL_CONTROL_SELECTOR)) return true;
  return false;
}

export function matchesSplitShortcut(
  event: { key: string; shiftKey: boolean; metaKey: boolean; ctrlKey: boolean; altKey: boolean },
  singleKeyShortcutsEnabled: boolean,
): boolean {
  if (event.altKey) return false;
  if (event.key.toLowerCase() !== "s") return false;
  if (event.metaKey || event.ctrlKey) {
    return event.shiftKey;
  }
  if (event.shiftKey) return false;
  return singleKeyShortcutsEnabled;
}
