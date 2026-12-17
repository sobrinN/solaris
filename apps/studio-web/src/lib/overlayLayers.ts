import type { Clip, Track } from "@solaris/engine-client";

export interface StageOverlayClip {
  trackId: string;
  clip: Clip;
}

export function hasVisualTrackSolo(tracks: readonly Track[]): boolean {
  return tracks.some(
    (t) =>
      (t.id === "v1" || t.id === "v2" || t.id === "g1" || t.kind === "text") &&
      t.solo,
  );
}

function isTrackVisuallyActive(track: Track, anyVisualSolo: boolean): boolean {
  if (track.muted) return false;
  return !anyVisualSolo || track.solo;
}

export function isVisualTrackActive(
  tracks: readonly Track[],
  trackId: string,
  anyVisualSolo = hasVisualTrackSolo(tracks),
): boolean {
  const track = tracks.find((t) => t.id === trackId);
  if (!track) return false;
  return isTrackVisuallyActive(track, anyVisualSolo);
}

function isClipActiveAt(clip: Clip, playheadSec: number): boolean {
  return (
    playheadSec >= clip.start_sec &&
    playheadSec < clip.start_sec + clip.duration_sec
  );
}

/**
 * Collects active GFX clips across `g1`, `t1`, and `t2` in bottom-to-top Z-order.
 */
export function collectActiveGfxOverlays(
  tracks: readonly Track[],
  playheadSec: number,
  anyVisualSolo = hasVisualTrackSolo(tracks),
): StageOverlayClip[] {
  const out: StageOverlayClip[] = [];
  for (let i = tracks.length - 1; i >= 0; i -= 1) {
    const track = tracks[i];
    if (track.kind !== "gfx" && track.kind !== "text") continue;
    if (!isTrackVisuallyActive(track, anyVisualSolo)) continue;
    for (let j = 0; j < track.clips.length; j += 1) {
      const clip = track.clips[j];
      if (clip.payload.kind === "gfx" && isClipActiveAt(clip, playheadSec)) {
        out.push({ trackId: track.id, clip });
      }
    }
  }
  return out;
}

/**
 * Collects active caption clips across text tracks (`t1`, `t2`) in bottom-to-top Z-order.
 */
export function collectActiveCaptionOverlays(
  tracks: readonly Track[],
  playheadSec: number,
  anyVisualSolo = hasVisualTrackSolo(tracks),
): StageOverlayClip[] {
  const out: StageOverlayClip[] = [];
  for (let i = tracks.length - 1; i >= 0; i -= 1) {
    const track = tracks[i];
    if (track.kind !== "text") continue;
    if (!isTrackVisuallyActive(track, anyVisualSolo)) continue;
    for (let j = 0; j < track.clips.length; j += 1) {
      const clip = track.clips[j];
      if (clip.payload.kind === "caption" && isClipActiveAt(clip, playheadSec)) {
        out.push({ trackId: track.id, clip });
      }
    }
  }
  return out;
}

export function resolvePrimaryCaptionEntry(
  activeCaptionClips: readonly StageOverlayClip[],
): StageOverlayClip | null {
  return (
    activeCaptionClips.find((entry) => entry.trackId === "t1") ??
    activeCaptionClips[0] ??
    null
  );
}

export function resolveTargetCaptionTrackId(
  selectedClip: { trackId: string; clip: Clip } | null,
  activeCaptionClips: readonly StageOverlayClip[],
): string {
  if (selectedClip?.clip.payload.kind === "caption") {
    return selectedClip.trackId;
  }
  return resolvePrimaryCaptionEntry(activeCaptionClips)?.trackId ?? "t1";
}
