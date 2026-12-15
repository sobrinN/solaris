import type {
  AgentRole,
  EngineEventEnvelope,
  Project,
  ProjectDelta,
} from "@solaris/engine-client";

export interface ApplyProjectDeltaResult {
  project: Project | null;
  needsResync: boolean;
}

/**
 * Applies an incremental `ProjectDelta` onto the current local `Project` state.
 *
 * - Idempotently returns `prev` when `delta.revision <= prev.revision`.
 * - Signals `needsResync: true` when `prev` is null or `delta.base_revision !== prev.revision`
 *   so the caller can fetch the authoritative snapshot from `GET /api/v1/projects/{id}`.
 */
export function applyProjectDelta(
  prev: Project | null,
  delta: ProjectDelta,
): ApplyProjectDeltaResult {
  if (!prev) {
    return { project: null, needsResync: true };
  }
  if (delta.revision <= prev.revision) {
    return { project: prev, needsResync: false };
  }
  if (delta.base_revision !== prev.revision) {
    return { project: prev, needsResync: true };
  }

  let mediaPool = prev.media_pool;
  if (delta.removed_media_ids && delta.removed_media_ids.length > 0) {
    const removedSet = new Set(delta.removed_media_ids);
    mediaPool = mediaPool.filter((m) => !removedSet.has(m.id));
  }
  if (delta.upserted_media && delta.upserted_media.length > 0) {
    const nextPool = mediaPool === prev.media_pool ? [...mediaPool] : mediaPool;
    for (const asset of delta.upserted_media) {
      const idx = nextPool.findIndex((m) => m.id === asset.id);
      if (idx >= 0) {
        nextPool[idx] = asset;
      } else {
        nextPool.push(asset);
      }
    }
    mediaPool = nextPool;
  }

  let tracks = prev.tracks;
  if (delta.updated_tracks && delta.updated_tracks.length > 0) {
    const nextTracks = [...prev.tracks];
    for (const updatedTrack of delta.updated_tracks) {
      const idx = nextTracks.findIndex((t) => t.id === updatedTrack.id);
      if (idx >= 0) {
        nextTracks[idx] = updatedTrack;
      } else {
        nextTracks.push(updatedTrack);
      }
    }
    tracks = nextTracks;
  }

  const nextActivityLog = [...(prev.activity_log ?? []), delta.activity_entry];
  const cappedActivityLog =
    nextActivityLog.length > 200
      ? nextActivityLog.slice(nextActivityLog.length - 200)
      : nextActivityLog;

  const nextProject: Project = {
    ...prev,
    revision: delta.revision,
    updated_at: delta.updated_at,
    media_pool: mediaPool,
    tracks,
    active_grade: delta.active_grade ?? prev.active_grade,
    canvas: delta.canvas ?? prev.canvas,
    brand_playbook_id: delta.brand_playbook_id ?? prev.brand_playbook_id,
    activity_log: cappedActivityLog,
  };

  return { project: nextProject, needsResync: false };
}

/**
 * Lightweight UI event metadata retained in React `events` state so
 * `StudioWorkspace` and `SwarmCursorLayer` keep exact behavior without
 * retaining `Project` or `ProjectDelta` payloads in memory.
 */
export type LightweightStudioEvent =
  | {
      timestamp: string;
      event: "op_committed";
      revision: number;
      agent_id: string;
      role: AgentRole;
      summary: string;
      ui_anchor: string;
    }
  | {
      timestamp: string;
      event: "cursor_pulse";
      agent_id: string;
      role: AgentRole;
      ui_anchor: string;
      label: string;
    }
  | {
      timestamp: string;
      event: "playhead_seek";
      agent_id: string;
      role: AgentRole;
      time_sec: number;
    };

export function toLightweightStudioEvent(
  envelope: EngineEventEnvelope,
): LightweightStudioEvent | null {
  const p = envelope.payload;
  if (p.event === "op_committed") {
    return {
      timestamp: envelope.timestamp,
      event: "op_committed",
      revision: p.revision,
      agent_id: p.agent_id,
      role: p.role,
      summary: p.summary,
      ui_anchor: p.ui_anchor,
    };
  }
  if (p.event === "cursor_pulse") {
    return {
      timestamp: envelope.timestamp,
      event: "cursor_pulse",
      agent_id: p.agent_id,
      role: p.role,
      ui_anchor: p.ui_anchor,
      label: p.label,
    };
  }
  if (p.event === "playhead_seek") {
    return {
      timestamp: envelope.timestamp,
      event: "playhead_seek",
      agent_id: p.agent_id,
      role: p.role,
      time_sec: p.time_sec,
    };
  }
  return null;
}
