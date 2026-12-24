/**
 * Pure helpers for compositor-only timeline playhead positioning and
 * accessibility attribute gating.
 */

export const PLAYHEAD_ARIA_THROTTLE_MS = 250; // At most 4Hz while focused during playback

export interface PlayheadAriaGateInput {
  isPlaying: boolean;
  isSliderFocused: boolean;
  forceImmediate: boolean;
  nowMs: number;
  lastWriteMs: number;
  throttleMs?: number;
}

/**
 * Computes the horizontal pixel offset for the playhead given the current
 * timeline time, total timeline span, and cached rendered lane width.
 */
export function computePlayheadOffsetPx(
  timeSec: number,
  timelineSpan: number,
  laneWidthPx: number,
): number {
  if (
    !Number.isFinite(timelineSpan) ||
    timelineSpan <= 0 ||
    !Number.isFinite(laneWidthPx) ||
    laneWidthPx <= 0
  ) {
    return 0;
  }
  const safeTime = Number.isFinite(timeSec) ? timeSec : 0;
  const ratio = Math.min(1, Math.max(0, safeTime / timelineSpan));
  return Math.round(ratio * laneWidthPx * 100) / 100;
}

/**
 * Formats a GPU-composited translate3d transform for a horizontal pixel offset.
 */
export function formatPlayheadTransform(xPx: number): string {
  const safeX = Number.isFinite(xPx) && xPx > 0 ? Math.round(xPx * 100) / 100 : 0;
  return `translate3d(${safeX}px, 0, 0)`;
}

/**
 * Determines whether `aria-valuenow` and `aria-valuetext` should be written to
 * the playhead slider element.
 *
 * - Always writes on explicit immediate triggers (mount, span/fps change,
 *   slider focus, pointer scrub, keyboard seek, pause).
 * - Always writes when paused (`isPlaying === false`).
 * - Writes nothing during unfocused active playback (0 DOM mutations/sec).
 * - Throttles to at most 4Hz (`PLAYHEAD_ARIA_THROTTLE_MS`) while focused during
 *   active playback.
 */
export function shouldSyncPlayheadAria(input: PlayheadAriaGateInput): boolean {
  if (input.forceImmediate) return true;
  if (!input.isPlaying) return true;
  if (!input.isSliderFocused) return false;
  const throttleMs =
    input.throttleMs !== undefined && Number.isFinite(input.throttleMs) && input.throttleMs >= 0
      ? input.throttleMs
      : PLAYHEAD_ARIA_THROTTLE_MS;
  return input.nowMs - input.lastWriteMs >= throttleMs;
}
