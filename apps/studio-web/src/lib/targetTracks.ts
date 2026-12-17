import type {
  Clip,
  MediaAsset,
  MediaKind,
  TimelineCommand,
  Track,
} from "@solaris/engine-client";

export type VideoTargetTrack = "auto" | "v1" | "v2";
export type AudioTargetTrack = "auto" | "a1" | "a2";
export type TargetMediaGroup = "video" | "audio";

export interface TargetTrackState {
  video: VideoTargetTrack;
  audio: AudioTargetTrack;
}

export interface TrackOption {
  value: string;
  label: string;
  disabled: boolean;
  locked: boolean;
}

export const DEFAULT_TARGET_TRACKS: TargetTrackState = {
  video: "auto",
  audio: "auto",
};

export const VIDEO_TRACK_IDS = ["v1", "v2"] as const;
export const AUDIO_TRACK_IDS = ["a1", "a2"] as const;

export function getMediaTargetGroup(
  kind: MediaKind | null | undefined,
): TargetMediaGroup | null {
  if (kind === "video" || kind === "image") return "video";
  if (kind === "audio") return "audio";
  return null;
}

export function getTrackTargetGroup(trackId: string): TargetMediaGroup | null {
  if (trackId === "v1" || trackId === "v2") return "video";
  if (trackId === "a1" || trackId === "a2") return "audio";
  return null;
}

export function getCompatibleTracks(
  tracks: Track[],
  group: TargetMediaGroup,
): Track[] {
  const allowedIds: readonly string[] =
    group === "video" ? VIDEO_TRACK_IDS : AUDIO_TRACK_IDS;
  const byId = new Map(tracks.map((t) => [t.id, t]));
  const result: Track[] = [];
  for (const id of allowedIds) {
    const found = byId.get(id);
    if (found) result.push(found);
  }
  return result;
}

export function formatTrackLabel(track: Pick<Track, "code" | "name">): string {
  return `${track.code} ${track.name}`;
}

export function formatTrackOptionLabel(
  track: Pick<Track, "code" | "name" | "locked">,
  options?: { prefix?: string },
): string {
  const prefix = options?.prefix ?? "";
  const base = `${prefix}${formatTrackLabel(track)}`;
  return track.locked ? `${base} (Locked)` : base;
}

export function buildTargetTrackOptions(
  tracks: Track[],
  group: TargetMediaGroup,
  options?: { prefix?: string },
): TrackOption[] {
  const prefix = options?.prefix ?? "";
  const compatible = getCompatibleTracks(tracks, group);
  return [
    {
      value: "auto",
      label: `${prefix}Auto (by role)`,
      disabled: false,
      locked: false,
    },
    ...compatible.map((track) => ({
      value: track.id,
      label: formatTrackOptionLabel(track, { prefix }),
      disabled: track.locked,
      locked: track.locked,
    })),
  ];
}

export function buildReassignTrackOptions(
  tracks: Track[],
  clip: Clip,
  currentTrackId: string,
): TrackOption[] {
  if (clip.payload.kind !== "media") return [];
  const group = getTrackTargetGroup(currentTrackId);
  if (!group) return [];

  const compatible = getCompatibleTracks(tracks, group);
  return compatible.map((track) => ({
    value: track.id,
    label: formatTrackOptionLabel(track),
    disabled: track.locked,
    locked: track.locked,
  }));
}

export function resolveDefaultTrackForMedia(
  item: Pick<MediaAsset, "kind" | "role_hint">,
): string | null {
  if (item.kind === "document") return null;
  if (item.kind === "audio") {
    return item.role_hint === "voice" || item.role_hint === "voiceover"
      ? "a1"
      : "a2";
  }
  return item.role_hint === "b_roll" ? "v2" : "v1";
}

export type ResolveTargetTrackResult =
  | { trackId: string; error?: undefined }
  | { trackId: null; error: string };

export function resolveTargetTrackForMedia(
  item: Pick<MediaAsset, "kind" | "role_hint">,
  targetTracks: TargetTrackState,
  tracks: Track[],
  explicitTrackId?: string,
): ResolveTargetTrackResult {
  const group = getMediaTargetGroup(item.kind);
  if (!group) {
    return {
      trackId: null,
      error:
        "Documents are reference briefs for the AI Director and cannot be placed on timeline tracks.",
    };
  }

  let candidate: string | null = null;
  if (explicitTrackId !== undefined && explicitTrackId !== "auto") {
    const explicitGroup = getTrackTargetGroup(explicitTrackId);
    if (explicitGroup !== group) {
      return {
        trackId: null,
        error: `Cannot place ${item.kind} media on incompatible track ${explicitTrackId.toUpperCase()}.`,
      };
    }
    candidate = explicitTrackId;
  } else {
    const selected = targetTracks[group];
    candidate =
      selected !== "auto" ? selected : resolveDefaultTrackForMedia(item);
  }

  if (!candidate) {
    return {
      trackId: null,
      error: `No compatible track found for ${item.kind} media.`,
    };
  }

  const track = tracks.find((t) => t.id === candidate);
  if (track?.locked) {
    return {
      trackId: null,
      error: `${formatTrackLabel(track)} is locked and cannot receive clips.`,
    };
  }

  return { trackId: candidate };
}

export type ReassignClipTrackResult =
  | {
      command: TimelineCommand;
      summary: string;
      announcement: string;
      error?: undefined;
    }
  | {
      command: null;
      error: string;
    };

export function buildReassignClipTrackBatch(params: {
  tracks: Track[];
  fromTrackId: string;
  toTrackId: string;
  clip: Clip;
}): ReassignClipTrackResult {
  const { tracks, fromTrackId, toTrackId, clip } = params;

  if (clip.payload.kind !== "media") {
    return {
      command: null,
      error: "Only media clips can be reassigned across video or audio tracks.",
    };
  }

  if (fromTrackId === toTrackId) {
    return {
      command: null,
      error: "Clip is already on the selected track.",
    };
  }

  const fromGroup = getTrackTargetGroup(fromTrackId);
  const toGroup = getTrackTargetGroup(toTrackId);
  if (!fromGroup || !toGroup || fromGroup !== toGroup) {
    return {
      command: null,
      error: `Cannot move '${clip.label}' between incompatible tracks (${fromTrackId.toUpperCase()} to ${toTrackId.toUpperCase()}).`,
    };
  }

  const fromTrack = tracks.find((t) => t.id === fromTrackId);
  const toTrack = tracks.find((t) => t.id === toTrackId);
  if (!fromTrack || !toTrack) {
    return {
      command: null,
      error: "Source or destination track was not found.",
    };
  }

  if (fromTrack.locked) {
    return {
      command: null,
      error: `${formatTrackLabel(fromTrack)} is locked and its clips cannot be moved.`,
    };
  }

  if (toTrack.locked) {
    return {
      command: null,
      error: `${formatTrackLabel(toTrack)} is locked and cannot receive clips.`,
    };
  }

  const summary = `Move '${clip.label}' from ${fromTrack.code} to ${toTrack.code}`;
  const announcement = `Moved ${clip.label} to ${formatTrackLabel(toTrack)}`;

  return {
    command: {
      type: "batch",
      commands: [
        {
          type: "delete_clip",
          track_id: fromTrackId,
          clip_id: clip.id,
        },
        {
          type: "place_clip",
          track_id: toTrackId,
          clip,
        },
      ],
      summary,
    },
    summary,
    announcement,
  };
}
