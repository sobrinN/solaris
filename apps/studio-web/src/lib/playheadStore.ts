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
