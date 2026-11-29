import type { Clip } from "@solaris/engine-client";

export interface ClipSourceTiming {
  sourceSec: number;
  instantaneousRate: number;
}

const MIN_PLAYBACK_RATE = 0.25;
const MAX_PLAYBACK_RATE = 4.0;
const PULSE_MEAN = 0.75 + 1.2 / Math.PI;

function clampRate(rate: number): number {
  return Math.min(MAX_PLAYBACK_RATE, Math.max(MIN_PLAYBACK_RATE, rate));
}

/**
 * Maps timeline `playheadSec` to source media time and instantaneous playback rate
 * matching `crates/media-engine/src/export.rs` `build_video_setpts_expr`.
 */
export function computeClipSourceTiming(
  clip: Pick<
    Clip,
    "start_sec" | "duration_sec" | "source_in_sec" | "playback_rate" | "speed_ramp"
  >,
  playheadSec: number,
): ClipSourceTiming {
  const baseRate =
    clip.playback_rate != null && Number.isFinite(clip.playback_rate)
      ? clampRate(clip.playback_rate)
      : 1.0;
  const startSec = Number.isFinite(clip.start_sec) ? clip.start_sec : 0;
  const rawDuration = Number.isFinite(clip.duration_sec) ? clip.duration_sec : 0.05;
  const dur = Math.max(0.05, rawDuration);
  const sourceInSec = Number.isFinite(clip.source_in_sec) ? clip.source_in_sec : 0;
  const safePlayhead = Number.isFinite(playheadSec) ? playheadSec : startSec;
  const localT = Math.max(0, Math.min(dur, safePlayhead - startSec));
  const u = localT / dur;

  let sourceOffset: number;
  let rawRate: number;

  switch (clip.speed_ramp ?? "uniform") {
    case "ease_in":
      sourceOffset = baseRate * dur * (0.65 * u + 0.35 * u * u);
      rawRate = baseRate * (0.65 + 0.7 * u);
      break;
    case "ease_out":
      sourceOffset = baseRate * dur * (1.35 * u - 0.35 * u * u);
      rawRate = baseRate * (1.35 - 0.7 * u);
      break;
    case "pulse": {
      const factor =
        (0.75 * u + (0.6 / Math.PI) * (1 - Math.cos(Math.PI * u))) / PULSE_MEAN;
      sourceOffset = baseRate * dur * factor;
      rawRate = baseRate * ((0.75 + 0.6 * Math.sin(Math.PI * u)) / PULSE_MEAN);
      break;
    }
    case "uniform":
    default:
      sourceOffset = baseRate * localT;
      rawRate = baseRate;
      break;
  }

  return {
    sourceSec: Math.max(0, sourceInSec + sourceOffset),
    instantaneousRate: clampRate(rawRate),
  };
}
