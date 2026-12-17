import { describe, it } from "node:test";
import assert from "node:assert/strict";
import type { Clip, Track } from "@solaris/engine-client";
import {
  buildReassignClipTrackBatch,
  buildReassignTrackOptions,
  buildTargetTrackOptions,
  DEFAULT_TARGET_TRACKS,
  getCompatibleTracks,
  getMediaTargetGroup,
  getTrackTargetGroup,
  resolveTargetTrackForMedia,
} from "./targetTracks.ts";

function makeTracks(lockedIds: string[] = []): Track[] {
  const locked = new Set(lockedIds);
  return [
    {
      id: "t1",
      code: "T1",
      name: "Captions",
      subtitle: "Word-synced captions",
      kind: "text",
      muted: false,
      solo: false,
      locked: locked.has("t1"),
      clips: [],
    },
    {
      id: "g1",
      code: "G1",
      name: "Graphics",
      subtitle: "Motion graphics",
      kind: "gfx",
      muted: false,
      solo: false,
      locked: locked.has("g1"),
      clips: [],
    },
    {
      id: "v2",
      code: "V2",
      name: "B-Roll",
      subtitle: "Overlay video",
      kind: "b_roll",
      muted: false,
      solo: false,
      locked: locked.has("v2"),
      clips: [],
    },
    {
      id: "v1",
      code: "V1",
      name: "Main",
      subtitle: "Primary video",
      kind: "a_roll",
      muted: false,
      solo: false,
      locked: locked.has("v1"),
      clips: [],
    },
    {
      id: "a1",
      code: "A1",
      name: "Voice",
      subtitle: "Dialogue & VO",
      kind: "voice",
      muted: false,
      solo: false,
      locked: locked.has("a1"),
      clips: [],
    },
    {
      id: "a2",
      code: "A2",
      name: "Music",
      subtitle: "Score & SFX",
      kind: "music",
      muted: false,
      solo: false,
      locked: locked.has("a2"),
      clips: [],
    },
  ];
}

function makeMediaClip(overrides: Partial<Clip> = {}): Clip {
  return {
    id: "clip-1",
    label: "studio_broll.mp4",
    start_sec: 4.2,
    duration_sec: 5.2,
    source_in_sec: 1.2,
    transform: {
      x: 12,
      y: -8,
      scale: 1.15,
      rotation_deg: 2,
      opacity: 0.9,
      smart_reframe: null,
    },
    audio: {
      gain_db: -3,
      ducking_enabled: false,
      duck_target_db: -18,
      fade_in_sec: 0.1,
      fade_out_sec: 0.2,
    },
    payload: {
      kind: "media",
      media_id: "media-1",
      ken_burns: false,
    },
    transition_in: { kind: "crossfade", duration_sec: 0.4 },
    playback_rate: 1.25,
    speed_ramp: "ease_in",
    ...overrides,
  };
}

describe("target track classification & compatibility filtering", () => {
  it("maps media kinds and track IDs to compatible groups", () => {
    assert.equal(getMediaTargetGroup("video"), "video");
    assert.equal(getMediaTargetGroup("image"), "video");
    assert.equal(getMediaTargetGroup("audio"), "audio");
    assert.equal(getMediaTargetGroup("document"), null);

    assert.equal(getTrackTargetGroup("v1"), "video");
    assert.equal(getTrackTargetGroup("v2"), "video");
    assert.equal(getTrackTargetGroup("a1"), "audio");
    assert.equal(getTrackTargetGroup("a2"), "audio");
    assert.equal(getTrackTargetGroup("t1"), null);
    assert.equal(getTrackTargetGroup("t2"), null);
    assert.equal(getTrackTargetGroup("g1"), null);
    assert.equal(getTrackTargetGroup("fx1"), null);
  });

  it("returns compatible tracks in canonical order and excludes captions/gfx", () => {
    const tracks = makeTracks();
    assert.deepEqual(
      getCompatibleTracks(tracks, "video").map((t) => t.id),
      ["v1", "v2"],
    );
    assert.deepEqual(
      getCompatibleTracks(tracks, "audio").map((t) => t.id),
      ["a1", "a2"],
    );
  });

  it("marks locked tracks as disabled with explicit (Locked) labels", () => {
    const tracks = makeTracks(["v2", "a1"]);
    const videoOptions = buildTargetTrackOptions(tracks, "video", {
      prefix: "Target: ",
    });
    assert.deepEqual(videoOptions, [
      {
        value: "auto",
        label: "Target: Auto (by role)",
        disabled: false,
        locked: false,
      },
      {
        value: "v1",
        label: "Target: V1 Main",
        disabled: false,
        locked: false,
      },
      {
        value: "v2",
        label: "Target: V2 B-Roll (Locked)",
        disabled: true,
        locked: true,
      },
    ]);

    const reassignAudio = buildReassignTrackOptions(
      tracks,
      makeMediaClip(),
      "a2",
    );
    assert.deepEqual(reassignAudio, [
      {
        value: "a1",
        label: "A1 Voice (Locked)",
        disabled: true,
        locked: true,
      },
      {
        value: "a2",
        label: "A2 Music",
        disabled: false,
        locked: false,
      },
    ]);
  });

  it("returns no reassignment options for non-media clips or non-media tracks", () => {
    const tracks = makeTracks();
    const captionClip = makeMediaClip({
      payload: {
        kind: "caption",
        caption: {
          words: [],
          preset: "neon_glow",
          font_family: "Sora",
          highlight_color: "#F7B733",
        },
      },
    });
    assert.deepEqual(buildReassignTrackOptions(tracks, captionClip, "t1"), []);
    assert.deepEqual(
      buildReassignTrackOptions(tracks, makeMediaClip(), "g1"),
      [],
    );
  });
});

describe("resolveTargetTrackForMedia", () => {
  it("preserves role_hint defaults when target track state is auto", () => {
    const tracks = makeTracks();
    assert.deepEqual(
      resolveTargetTrackForMedia(
        { kind: "video", role_hint: "a_roll" },
        DEFAULT_TARGET_TRACKS,
        tracks,
      ),
      { trackId: "v1" },
    );
    assert.deepEqual(
      resolveTargetTrackForMedia(
        { kind: "video", role_hint: "b_roll" },
        DEFAULT_TARGET_TRACKS,
        tracks,
      ),
      { trackId: "v2" },
    );
    assert.deepEqual(
      resolveTargetTrackForMedia(
        { kind: "image", role_hint: "a_roll" },
        DEFAULT_TARGET_TRACKS,
        tracks,
      ),
      { trackId: "v1" },
    );
    assert.deepEqual(
      resolveTargetTrackForMedia(
        { kind: "audio", role_hint: "voice" },
        DEFAULT_TARGET_TRACKS,
        tracks,
      ),
      { trackId: "a1" },
    );
    assert.deepEqual(
      resolveTargetTrackForMedia(
        { kind: "audio", role_hint: "music" },
        DEFAULT_TARGET_TRACKS,
        tracks,
      ),
      { trackId: "a2" },
    );
  });

  it("routes media to chosen workspace target track without mutating role_hint", () => {
    const tracks = makeTracks();
    const videoItem = { kind: "video" as const, role_hint: "a_roll" };
    const audioItem = { kind: "audio" as const, role_hint: "music" };

    assert.deepEqual(
      resolveTargetTrackForMedia(
        videoItem,
        { video: "v2", audio: "a1" },
        tracks,
      ),
      { trackId: "v2" },
    );
    assert.equal(videoItem.role_hint, "a_roll");

    assert.deepEqual(
      resolveTargetTrackForMedia(
        audioItem,
        { video: "v2", audio: "a1" },
        tracks,
      ),
      { trackId: "a1" },
    );
    assert.equal(audioItem.role_hint, "music");
  });

  it("rejects incompatible explicit tracks, documents, and locked tracks", () => {
    const tracks = makeTracks(["v2", "a2"]);

    const crossType = resolveTargetTrackForMedia(
      { kind: "video", role_hint: "a_roll" },
      DEFAULT_TARGET_TRACKS,
      tracks,
      "a1",
    );
    assert.equal(crossType.trackId, null);
    assert.match(crossType.error ?? "", /incompatible/i);

    const lockedTarget = resolveTargetTrackForMedia(
      { kind: "video", role_hint: "a_roll" },
      { video: "v2", audio: "auto" },
      tracks,
    );
    assert.equal(lockedTarget.trackId, null);
    assert.match(lockedTarget.error ?? "", /locked/i);

    const lockedDefault = resolveTargetTrackForMedia(
      { kind: "audio", role_hint: "music" },
      DEFAULT_TARGET_TRACKS,
      tracks,
    );
    assert.equal(lockedDefault.trackId, null);
    assert.match(lockedDefault.error ?? "", /A2 Music is locked/i);

    const docResult = resolveTargetTrackForMedia(
      { kind: "document", role_hint: "a_roll" },
      DEFAULT_TARGET_TRACKS,
      tracks,
    );
    assert.equal(docResult.trackId, null);
    assert.match(docResult.error ?? "", /Documents/i);
  });
});

describe("buildReassignClipTrackBatch", () => {
  it("builds an atomic delete_clip + place_clip batch preserving all clip fields", () => {
    const tracks = makeTracks();
    const clip = makeMediaClip();
    const res = buildReassignClipTrackBatch({
      tracks,
      fromTrackId: "v1",
      toTrackId: "v2",
      clip,
    });

    assert.ok(res.command);
    assert.equal(res.command.type, "batch");
    if (res.command.type === "batch") {
      assert.equal(res.command.commands.length, 2);
      assert.deepEqual(res.command.commands[0], {
        type: "delete_clip",
        track_id: "v1",
        clip_id: clip.id,
      });
      assert.deepEqual(res.command.commands[1], {
        type: "place_clip",
        track_id: "v2",
        clip,
      });
      assert.equal(res.command.summary, "Move 'studio_broll.mp4' from V1 to V2");
    }
    assert.equal(res.announcement, "Moved studio_broll.mp4 to V2 B-Roll");
  });

  it("blocks cross-type reassignment, locked source tracks, and locked destination tracks", () => {
    const clip = makeMediaClip();

    const crossType = buildReassignClipTrackBatch({
      tracks: makeTracks(),
      fromTrackId: "v1",
      toTrackId: "a1",
      clip,
    });
    assert.equal(crossType.command, null);
    assert.match(crossType.error ?? "", /incompatible/i);

    const lockedSource = buildReassignClipTrackBatch({
      tracks: makeTracks(["v1"]),
      fromTrackId: "v1",
      toTrackId: "v2",
      clip,
    });
    assert.equal(lockedSource.command, null);
    assert.match(lockedSource.error ?? "", /V1 Main is locked/i);

    const lockedDest = buildReassignClipTrackBatch({
      tracks: makeTracks(["v2"]),
      fromTrackId: "v1",
      toTrackId: "v2",
      clip,
    });
    assert.equal(lockedDest.command, null);
    assert.match(lockedDest.error ?? "", /V2 B-Roll is locked/i);

    const sameTrack = buildReassignClipTrackBatch({
      tracks: makeTracks(),
      fromTrackId: "v1",
      toTrackId: "v1",
      clip,
    });
    assert.equal(sameTrack.command, null);
  });
});
