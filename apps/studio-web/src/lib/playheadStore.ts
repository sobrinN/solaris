import { useSyncExternalStore } from "react";
import type { MediaAsset, Track } from "@solaris/engine-client";
import {
  collectActiveCaptionOverlays,
  collectActiveGfxOverlays,
  hasVisualTrackSolo,
  isVisualTrackActive,
} from "./overlayLayers.ts";

export type PlayheadListener = (timeSec: number) => void;

export interface PlayheadStore {
  getTime: () => number;
  setTime: (sec: number) => void;
  subscribe: (listener: PlayheadListener) => () => void;
}

function normalizeTimeSec(sec: number): number {
  return Number.isFinite(sec) ? Math.max(0, sec) : 0;
}

/**
 * Zero-dependency external store for the studio timeline playhead.
 * Allows 60Hz animation frames to update imperative consumers and leaf React
 * subscribers without re-rendering the root StudioWorkspace tree.
 */
export function createPlayheadStore(initialSec = 0): PlayheadStore {
  let current = normalizeTimeSec(initialSec);
  const listeners = new Set<PlayheadListener>();

  const getTime = (): number => current;

  const setTime = (sec: number): void => {
    const next = normalizeTimeSec(sec);
    if (Object.is(next, current)) return;
    current = next;
    for (const listener of listeners) {
      listener(next);
    }
  };

  const subscribe = (listener: PlayheadListener): (() => void) => {
    listeners.add(listener);
    return () => {
      listeners.delete(listener);
    };
  };

  return { getTime, setTime, subscribe };
}

/**
 * Leaf React hook subscribing to the raw playhead timestamp in seconds.
 */
export function usePlayheadTime(store: PlayheadStore): number {
  return useSyncExternalStore(store.subscribe, store.getTime, store.getTime);
}

/**
 * Leaf React hook subscribing to a derived primitive value from the playhead store.
 * Re-renders the calling component only when Object.is(prev, next) is false.
 */
export function usePlayheadSelector<T>(
  store: PlayheadStore,
  selector: (timeSec: number) => T,
): T {
  const getSnapshot = () => selector(store.getTime());
  return useSyncExternalStore(store.subscribe, getSnapshot, getSnapshot);
}

export interface BoundaryInterval {
  /** Inclusive lower bound of the boundary window. */
  start: number;
  /** Exclusive upper bound of the boundary window. */
  end: number;
}

export interface WorkspaceBoundaryIndex {
  readonly boundaries: Float64Array;
  readonly tracks: readonly Track[];
  readonly mediaById: ReadonlyMap<string, MediaAsset>;
  readonly anyVisualSolo: boolean;
  readonly includePausedAudio: boolean;
  findInterval: (playheadSec: number) => BoundaryInterval;
  computeSignature: (playheadSec: number) => string;
}

/**
 * Binary-searches a sorted unique array of boundary timestamps to locate the
 * half-open `[start, end)` interval containing `playheadSec`.
 */
export function findBoundaryInterval(
  boundaries: ArrayLike<number>,
  playheadSec: number,
): BoundaryInterval {
  const len = boundaries.length;
  if (len === 0) {
    return { start: -Infinity, end: Infinity };
  }
  let lo = 0;
  let hi = len;
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    if (boundaries[mid] <= playheadSec) {
      lo = mid + 1;
    } else {
      hi = mid;
    }
  }
  return {
    start: lo === 0 ? -Infinity : boundaries[lo - 1],
    end: lo === len ? Infinity : boundaries[lo],
  };
}

function pushFiniteBoundary(out: number[], t: number): void {
  if (Number.isFinite(t)) {
    out.push(t);
  }
}

/**
 * Precomputes sorted, unique boundary timestamps for `computeWorkspaceBoundarySignature`.
 * Includes active clip starts, exclusive clip ends, 3-second video preload lead-in
 * points (`Math.max(0, clip.start_sec - 3.0)`), FX grade bounds, and paused-audio
 * clip bounds when `includePausedAudio` is true.
 */
export function compileWorkspaceBoundaryIndex(
  tracks: readonly Track[],
  mediaById: ReadonlyMap<string, MediaAsset>,
  anyVisualSolo = hasVisualTrackSolo(tracks),
  includePausedAudio = false,
): WorkspaceBoundaryIndex {
  const raw: number[] = [];

  // 1 & 2. Active visual clips + 3-second video preload lead-in points on V1 and V2
  for (const trackId of ["v1", "v2"] as const) {
    if (!isVisualTrackActive(tracks, trackId, anyVisualSolo)) continue;
    const track = tracks.find((t) => t.id === trackId);
    if (!track) continue;
    for (let i = 0; i < track.clips.length; i += 1) {
      const clip = track.clips[i];
      if (clip.payload.kind !== "media") continue;
      const found = mediaById.get(clip.payload.media_id);
      if (!found) continue;
      if (clip.duration_sec > 0) {
        pushFiniteBoundary(raw, clip.start_sec);
        pushFiniteBoundary(raw, clip.start_sec + clip.duration_sec);
      }
      if (found.kind === "video" && found.path) {
        let leadIn = Math.max(0, clip.start_sec - 3.0);
        if (leadIn > 0 && clip.start_sec > leadIn + 3.0) {
          leadIn += Number.EPSILON * Math.max(1, Math.abs(leadIn));
        }
        pushFiniteBoundary(raw, leadIn);
        pushFiniteBoundary(raw, clip.start_sec);
      }
    }
  }

  // 3 & 4. Active GFX overlays (G1, T1, T2) and caption overlays (T1, T2)
  for (let i = 0; i < tracks.length; i += 1) {
    const track = tracks[i];
    if (track.kind !== "gfx" && track.kind !== "text") continue;
    if (track.muted || (anyVisualSolo && !track.solo)) continue;
    for (let j = 0; j < track.clips.length; j += 1) {
      const clip = track.clips[j];
      if (clip.duration_sec <= 0) continue;
      if (
        clip.payload.kind === "gfx" ||
        (track.kind === "text" && clip.payload.kind === "caption")
      ) {
        pushFiniteBoundary(raw, clip.start_sec);
        pushFiniteBoundary(raw, clip.start_sec + clip.duration_sec);
      }
    }
  }

  // 5. Active FX grade clips on unmuted FX track
  const fxTrack = tracks.find((t) => t.id === "fx" && !t.muted);
  if (fxTrack) {
    for (let i = 0; i < fxTrack.clips.length; i += 1) {
      const clip = fxTrack.clips[i];
      if (clip.payload.kind === "grade" && clip.duration_sec > 0) {
        pushFiniteBoundary(raw, clip.start_sec);
        pushFiniteBoundary(raw, clip.start_sec + clip.duration_sec);
      }
    }
  }

  // 6. Paused audio fallback clips (A1, V1, A2) for BroadcastScopes meters
  if (includePausedAudio) {
    const a1 = tracks.find((t) => t.id === "a1");
    const v1 = tracks.find((t) => t.id === "v1");
    const v2 = tracks.find((t) => t.id === "v2");
    const a2 = tracks.find((t) => t.id === "a2");
    const audioSolo = Boolean(a1?.solo || v1?.solo || v2?.solo || a2?.solo);
    const pausedTracks = [a1, v1, a2];
    for (let tIdx = 0; tIdx < pausedTracks.length; tIdx += 1) {
      const track = pausedTracks[tIdx];
      if (!track || track.muted || (audioSolo && !track.solo)) continue;
      for (let cIdx = 0; cIdx < track.clips.length; cIdx += 1) {
        const clip = track.clips[cIdx];
        if (clip.audio.gain_db > -80 && clip.duration_sec > 0) {
          pushFiniteBoundary(raw, clip.start_sec);
          pushFiniteBoundary(raw, clip.start_sec + clip.duration_sec);
        }
      }
    }
  }

  let boundaries: Float64Array;
  if (raw.length === 0) {
    boundaries = new Float64Array(0);
  } else {
    raw.sort((a, b) => a - b);
    let uniqueCount = 1;
    for (let i = 1; i < raw.length; i += 1) {
      if (raw[i] !== raw[i - 1]) {
        uniqueCount += 1;
      }
    }
    boundaries = new Float64Array(uniqueCount);
    boundaries[0] = raw[0];
    let writeIdx = 1;
    for (let i = 1; i < raw.length; i += 1) {
      if (raw[i] !== raw[i - 1]) {
        boundaries[writeIdx] = raw[i];
        writeIdx += 1;
      }
    }
  }

  return {
    boundaries,
    tracks,
    mediaById,
    anyVisualSolo,
    includePausedAudio,
    findInterval: (playheadSec: number) =>
      findBoundaryInterval(boundaries, playheadSec),
    computeSignature: (playheadSec: number) =>
      computeWorkspaceBoundarySignature(
        tracks,
        mediaById,
        playheadSec,
        anyVisualSolo,
        includePausedAudio,
      ),
  };
}

/**
 * Computes a deterministic boundary signature for all StudioWorkspace derivations
 * that depend on playheadSec (active V1/V2 layers, 3-second upcoming video layers,
 * active GFX/caption overlays, active FX grade clip, and optional paused audio meters).
 *
 * Returns the same string while the playhead remains inside the same clip and
 * preload boundaries, enabling zero-commit steady playback in StudioWorkspace.
 */
export function computeWorkspaceBoundarySignature(
  tracks: readonly Track[],
  mediaById: ReadonlyMap<string, MediaAsset>,
  playheadSec: number,
  anyVisualSolo = hasVisualTrackSolo(tracks),
  includePausedAudio = false,
): string {
  const parts: string[] = [];
  const activeVisualMediaIds = new Set<string>();

  // 1. Active visual clips on V1 and V2
  for (const trackId of ["v1", "v2"] as const) {
    if (!isVisualTrackActive(tracks, trackId, anyVisualSolo)) {
      parts.push(`${trackId}:`);
      continue;
    }
    const track = tracks.find((t) => t.id === trackId);
    const clip = track?.clips.find(
      (c) => playheadSec >= c.start_sec && playheadSec < c.start_sec + c.duration_sec,
    );
    if (clip && clip.payload.kind === "media") {
      const found = mediaById.get(clip.payload.media_id);
      if (found) {
        activeVisualMediaIds.add(found.id);
        parts.push(`${trackId}:${clip.id}`);
        continue;
      }
    }
    parts.push(`${trackId}:`);
  }

  // 2. Upcoming video clips within (playheadSec, playheadSec + 3.0]
  const seenUpcoming = new Set<string>(activeVisualMediaIds);
  const upcomingIds: string[] = [];
  for (const trackId of ["v1", "v2"] as const) {
    if (!isVisualTrackActive(tracks, trackId, anyVisualSolo)) continue;
    const track = tracks.find((t) => t.id === trackId);
    if (!track) continue;
    for (const clip of track.clips) {
      if (clip.start_sec <= playheadSec || clip.start_sec > playheadSec + 3.0) continue;
      if (clip.payload.kind !== "media") continue;
      const mediaId = clip.payload.media_id;
      if (seenUpcoming.has(mediaId)) continue;
      const found = mediaById.get(mediaId);
      if (!found || found.kind !== "video" || !found.path) continue;
      seenUpcoming.add(mediaId);
      upcomingIds.push(`${trackId}:${clip.id}`);
      if (upcomingIds.length >= 4) break;
    }
    if (upcomingIds.length >= 4) break;
  }
  parts.push(`up:${upcomingIds.join(",")}`);

  // 3. Active GFX overlays (G1, T1, T2)
  const gfx = collectActiveGfxOverlays(tracks, playheadSec, anyVisualSolo);
  parts.push(`gfx:${gfx.map((e) => `${e.trackId}:${e.clip.id}`).join(",")}`);

  // 4. Active caption overlays (T1, T2)
  const captions = collectActiveCaptionOverlays(tracks, playheadSec, anyVisualSolo);
  parts.push(`cap:${captions.map((e) => `${e.trackId}:${e.clip.id}`).join(",")}`);

  // 5. Active FX grade clip on unmuted FX track
  const fxTrack = tracks.find((t) => t.id === "fx" && !t.muted);
  const fxClip = fxTrack?.clips.find(
    (c) =>
      playheadSec >= c.start_sec &&
      playheadSec < c.start_sec + c.duration_sec &&
      c.payload.kind === "grade",
  );
  parts.push(`fx:${fxClip?.id ?? ""}`);

  // 6. Paused audio fallback clips (A1, V1, A2) for BroadcastScopes meters
  if (includePausedAudio) {
    const a1 = tracks.find((t) => t.id === "a1");
    const v1 = tracks.find((t) => t.id === "v1");
    const v2 = tracks.find((t) => t.id === "v2");
    const a2 = tracks.find((t) => t.id === "a2");
    const audioSolo = [a1, v1, v2, a2].some((t) => t?.solo);
    const audible = (t: Track | undefined) => Boolean(t && !t.muted && (!audioSolo || t.solo));
    const findAudio = (t: Track | undefined) =>
      audible(t)
        ? t?.clips.find(
            (c) =>
              playheadSec >= c.start_sec &&
              playheadSec < c.start_sec + c.duration_sec &&
              c.audio.gain_db > -80,
          )?.id ?? ""
        : "";
    parts.push(`aud:${findAudio(a1)},${findAudio(v1)},${findAudio(a2)}`);
  }

  return parts.join("|");
}
