import assert from "node:assert/strict";
import test from "node:test";
import type {
  CanvasConfig,
  ColorGrade,
  EngineEventEnvelope,
  MediaAsset,
  Project,
  ProjectDelta,
  Track,
} from "@solaris/engine-client";
import {
  applyProjectDelta,
  toLightweightStudioEvent,
} from "./projectDelta.ts";

function makeBaseProject(): Project {
  const tracks: Track[] = [
    {
      id: "v1",
      code: "V1",
      name: "MAIN",
      subtitle: "a-roll",
      kind: "a_roll",
      muted: false,
      solo: false,
      locked: false,
      clips: [],
    },
    {
      id: "g1",
      code: "G1",
      name: "GFX",
      subtitle: "overlays",
      kind: "gfx",
      muted: false,
      solo: false,
      locked: false,
      clips: [],
    },
  ];

  const activeGrade: ColorGrade = {
    lift: { r: 0, g: 0, b: 0 },
    gamma: { r: 1, g: 1, b: 1 },
    gain: { r: 1, g: 1, b: 1 },
    temp: 0,
    tint: 0,
    contrast: 1,
    saturation: 1,
    exposure: 0,
    brightness: 0,
    lut_intensity: 0,
    vignette: 0,
    grain: 0,
  };

  return {
    id: "proj-1",
    name: "Test Project",
    prompt: "Make a launch reel",
    created_at: "2026-12-14T00:00:00Z",
    updated_at: "2026-12-14T00:00:00Z",
    revision: 0,
    canvas: {
      aspect_preset: "landscape16x9",
      width: 1920,
      height: 1080,
      fps_num: 30,
      fps_den: 1,
    },
    brand_playbook_id: "solaris-default",
    media_pool: [],
    tracks,
    active_grade: activeGrade,
    activity_log: [],
  };
}

function makeMediaAsset(id: string, analyzed = false): MediaAsset {
  return {
    id,
    name: `${id}.mp4`,
    kind: "video",
    role_hint: "a_roll",
    path: `/tmp/${id}.mp4`,
    added_at: "2026-12-14T00:00:01Z",
    intelligence: {
      analyzed,
      duration_sec: analyzed ? 10.5 : 0,
      width: analyzed ? 1920 : undefined,
      height: analyzed ? 1080 : undefined,
      is_log_footage: false,
      waveform_peaks: analyzed ? [0.1, 0.5, 0.8] : [],
      silences: [],
      beats: [],
      scene_cuts: [],
      transcript: analyzed
        ? [{ word: "hello", start_sec: 0.1, end_sec: 0.4 }]
        : [],
      has_audio: analyzed,
    },
  };
}

test("applyProjectDelta merges media, intelligence, clip, track, grade, canvas, playbook, and batch deltas accurately", () => {
  let project: Project | null = makeBaseProject();

  // 1. Add media
  const m1 = makeMediaAsset("m1", false);
  const deltaAddMedia: ProjectDelta = {
    base_revision: 0,
    revision: 1,
    updated_at: "2026-12-14T00:00:01Z",
    activity_entry: {
      revision: 1,
      timestamp: "2026-12-14T00:00:01Z",
      agent_id: "user",
      role: "user",
      command_kind: "add_media",
      summary: "added media 'm1.mp4'",
      ui_anchor: "media.pool",
    },
    upserted_media: [m1],
  };
  let res = applyProjectDelta(project, deltaAddMedia);
  assert.equal(res.needsResync, false);
  project = res.project;
  assert.equal(project?.revision, 1);
  assert.equal(project?.media_pool.length, 1);
  assert.equal(project?.media_pool[0].intelligence.analyzed, false);

  // 2. UpdateMediaIntelligence updates only the affected asset
  const m1Analyzed = makeMediaAsset("m1", true);
  res = applyProjectDelta(project, {
    base_revision: 1,
    revision: 2,
    updated_at: "2026-12-14T00:00:02Z",
    activity_entry: {
      revision: 2,
      timestamp: "2026-12-14T00:00:02Z",
      agent_id: "user",
      role: "user",
      command_kind: "update_media_intelligence",
      summary: "analyzed 'm1.mp4'",
      ui_anchor: "media.pool.m1",
    },
    upserted_media: [m1Analyzed],
  });
  assert.equal(res.needsResync, false);
  project = res.project;
  assert.equal(project?.media_pool.length, 1);
  assert.equal(project?.media_pool[0].intelligence.analyzed, true);
  assert.equal(project?.media_pool[0].intelligence.transcript.length, 1);

  // 3. Place clip on v1 (delta omits media_pool completely)
  const updatedV1: Track = {
    ...project!.tracks[0],
    clips: [
      {
        id: "c1",
        label: "Hook",
        start_sec: 0,
        duration_sec: 4,
        source_in_sec: 0,
        transform: { x: 0, y: 0, scale: 1, rotation_deg: 0, opacity: 1 },
        audio: {
          gain_db: 0,
          ducking_enabled: false,
          duck_target_db: -18,
          fade_in_sec: 0,
          fade_out_sec: 0,
        },
        payload: { kind: "media", media_id: "m1", ken_burns: false },
      },
    ],
  };
  res = applyProjectDelta(project, {
    base_revision: 2,
    revision: 3,
    updated_at: "2026-12-14T00:00:03Z",
    activity_entry: {
      revision: 3,
      timestamp: "2026-12-14T00:00:03Z",
      agent_id: "director",
      role: "director",
      command_kind: "place_clip",
      summary: "placed 'Hook' on V1",
      ui_anchor: "timeline.track.v1",
    },
    updated_tracks: [updatedV1],
  });
  assert.equal(res.needsResync, false);
  project = res.project;
  assert.equal(project?.tracks[0].clips.length, 1);
  assert.equal(project?.media_pool[0].intelligence.waveform_peaks.length, 3);

  // 4. Batch updating grade, canvas, brand playbook, and g1 track flags simultaneously
  const nextGrade: ColorGrade = { ...project!.active_grade, contrast: 1.3 };
  const nextCanvas: CanvasConfig = {
    aspect_preset: "vertical9x16",
    width: 1080,
    height: 1920,
    fps_num: 30,
    fps_den: 1,
  };
  const updatedG1: Track = { ...project!.tracks[1], muted: true };
  res = applyProjectDelta(project, {
    base_revision: 3,
    revision: 4,
    updated_at: "2026-12-14T00:00:04Z",
    activity_entry: {
      revision: 4,
      timestamp: "2026-12-14T00:00:04Z",
      agent_id: "grade",
      role: "grade",
      command_kind: "batch",
      summary: "batch grade + canvas + flags",
      ui_anchor: "timeline",
    },
    updated_tracks: [updatedG1],
    active_grade: nextGrade,
    canvas: nextCanvas,
    brand_playbook_id: "acme-brand",
  });
  assert.equal(res.needsResync, false);
  project = res.project;
  assert.equal(project?.active_grade.contrast, 1.3);
  assert.equal(project?.canvas.width, 1080);
  assert.equal(project?.brand_playbook_id, "acme-brand");
  assert.equal(project?.tracks[1].muted, true);
  assert.equal(project?.tracks[0].clips.length, 1);

  // 5. RemoveMedia removes asset and clears v1 clips
  res = applyProjectDelta(project, {
    base_revision: 4,
    revision: 5,
    updated_at: "2026-12-14T00:00:05Z",
    activity_entry: {
      revision: 5,
      timestamp: "2026-12-14T00:00:05Z",
      agent_id: "user",
      role: "user",
      command_kind: "remove_media",
      summary: "removed media 'm1.mp4' and 1 clip(s)",
      ui_anchor: "media.pool",
    },
    removed_media_ids: ["m1"],
    updated_tracks: [{ ...project!.tracks[0], clips: [] }],
  });
  assert.equal(res.needsResync, false);
  project = res.project;
  assert.equal(project?.media_pool.length, 0);
  assert.equal(project?.tracks[0].clips.length, 0);
  assert.equal(project?.activity_log?.length, 5);
});

test("applyProjectDelta is idempotent on duplicate/older revisions and triggers resync on revision gaps", () => {
  const base = makeBaseProject();
  base.revision = 5;

  // Duplicate revision (5 <= 5) -> idempotent no-op, no resync
  const dup = applyProjectDelta(base, {
    base_revision: 4,
    revision: 5,
    updated_at: "2026-12-14T00:00:05Z",
    activity_entry: {
      revision: 5,
      timestamp: "2026-12-14T00:00:05Z",
      agent_id: "user",
      role: "user",
      command_kind: "set_track_flags",
      summary: "dup",
      ui_anchor: "timeline.track.v1",
    },
  });
  assert.equal(dup.needsResync, false);
  assert.strictEqual(dup.project, base);

  // Missing revision (base_revision 7 !== 5) -> signals needsResync for client.getProject(pid)
  let resyncRequestedFor: string | null = null;
  const gap = applyProjectDelta(base, {
    base_revision: 7,
    revision: 8,
    updated_at: "2026-12-14T00:00:08Z",
    activity_entry: {
      revision: 8,
      timestamp: "2026-12-14T00:00:08Z",
      agent_id: "director",
      role: "director",
      command_kind: "place_clip",
      summary: "gap op",
      ui_anchor: "timeline.track.v1",
    },
  });
  if (gap.needsResync) {
    resyncRequestedFor = base.id;
  }
  assert.equal(gap.needsResync, true);
  assert.equal(resyncRequestedFor, "proj-1");
  assert.strictEqual(gap.project, base);
});

test("toLightweightStudioEvent retains only lightweight metadata without project or delta payloads", () => {
  const opEnvelope: EngineEventEnvelope = {
    timestamp: "2026-12-14T12:00:00Z",
    payload: {
      event: "op_committed",
      project_id: "proj-1",
      revision: 9,
      agent_id: "razor-1",
      role: "razor",
      command_kind: "split_clip",
      summary: "split 'Hook' at 2.00s",
      ui_anchor: "timeline.clip.c1",
      delta: {
        base_revision: 8,
        revision: 9,
        updated_at: "2026-12-14T12:00:00Z",
        activity_entry: {
          revision: 9,
          timestamp: "2026-12-14T12:00:00Z",
          agent_id: "razor-1",
          role: "razor",
          command_kind: "split_clip",
          summary: "split 'Hook' at 2.00s",
          ui_anchor: "timeline.clip.c1",
        },
        updated_tracks: makeBaseProject().tracks,
      },
    },
  };

  const light = toLightweightStudioEvent(opEnvelope);
  assert.deepEqual(light, {
    timestamp: "2026-12-14T12:00:00Z",
    event: "op_committed",
    revision: 9,
    agent_id: "razor-1",
    role: "razor",
    summary: "split 'Hook' at 2.00s",
    ui_anchor: "timeline.clip.c1",
  });
  assert.equal("delta" in (light as Record<string, unknown>), false);
  assert.equal("project" in (light as Record<string, unknown>), false);

  const pulseLight = toLightweightStudioEvent({
    timestamp: "2026-12-14T12:00:01Z",
    payload: {
      event: "cursor_pulse",
      project_id: "proj-1",
      agent_id: "gfx-01",
      role: "gfx",
      ui_anchor: "timeline.track.g1@1.50",
      label: "placed title card",
    },
  });
  assert.deepEqual(pulseLight, {
    timestamp: "2026-12-14T12:00:01Z",
    event: "cursor_pulse",
    agent_id: "gfx-01",
    role: "gfx",
    ui_anchor: "timeline.track.g1@1.50",
    label: "placed title card",
  });

  const seekLight = toLightweightStudioEvent({
    timestamp: "2026-12-14T12:00:02Z",
    payload: {
      event: "playhead_seek",
      project_id: "proj-1",
      agent_id: "inspector-1",
      role: "inspector",
      time_sec: 4.25,
    },
  });
  assert.deepEqual(seekLight, {
    timestamp: "2026-12-14T12:00:02Z",
    event: "playhead_seek",
    agent_id: "inspector-1",
    role: "inspector",
    time_sec: 4.25,
  });

  const resetLight = toLightweightStudioEvent({
    timestamp: "2026-12-14T12:00:03Z",
    payload: {
      event: "project_reset",
      project_id: "proj-1",
      revision: 10,
      reason: "undo",
      project: makeBaseProject(),
    },
  });
  assert.equal(resetLight, null);
});
