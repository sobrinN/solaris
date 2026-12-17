import assert from "node:assert/strict";
import { describe, it } from "node:test";
import type { Clip, MediaAsset, Track } from "@solaris/engine-client";
import {
  compileWorkspaceBoundaryIndex,
  computeWorkspaceBoundarySignature,
  createPlayheadStore,
  findBoundaryInterval,
} from "./playheadStore.ts";

function makeMedia(
  id: string,
  kind: MediaAsset["kind"] = "video",
  durationSec = 10,
): MediaAsset {
  return {
    id,
    name: `${id}.mp4`,
    kind,
    path: `/media/${id}.mp4`,
    role_hint: null,
    intelligence: {
      duration_sec: durationSec,
      width: 1920,
      height: 1080,
      fps: 30,
      has_audio: true,
      proxy_path: null,
      waveform_peaks: [],
      integrated_lufs: -14,
      transcript: [],
      default_reframe: null,
    },
  } as unknown as MediaAsset;
}

function makeClip(
  id: string,
  startSec: number,
  durationSec: number,
  payload: Clip["payload"],
  gainDb = 0,
): Clip {
  return {
    id,
    label: id,
    start_sec: startSec,
    duration_sec: durationSec,
    source_in_sec: 0,
    transform: { x: 0, y: 0, scale: 1, rotation_deg: 0, opacity: 1 },
    audio: {
      gain_db: gainDb,
      ducking_enabled: false,
      duck_target_db: -18,
      fade_in_sec: 0,
      fade_out_sec: 0,
    },
    payload,
  };
}

function makeTrack(
  id: string,
  kind: Track["kind"],
  clips: Clip[] = [],
  flags: Partial<Pick<Track, "muted" | "solo" | "locked">> = {},
): Track {
  return {
    id,
    code: id.toUpperCase(),
    name: id.toUpperCase(),
    subtitle: "",
    kind,
    muted: flags.muted ?? false,
    solo: flags.solo ?? false,
    locked: flags.locked ?? false,
    clips,
  };
}

describe("PlayheadStore", () => {
  it("stores initial time, clamps invalid inputs, and notifies subscribers only on change", () => {
    const store = createPlayheadStore(-5);
    assert.equal(store.getTime(), 0);

    const seen: number[] = [];
    const unsubscribe = store.subscribe((t) => seen.push(t));

    store.setTime(1.25);
    store.setTime(1.25); // duplicate no-op
    store.setTime(-3); // clamped to 0
    store.setTime(Number.NaN); // clamped to 0 (already 0 -> no-op)
    store.setTime(4.5);

    assert.deepEqual(seen, [1.25, 0, 4.5]);
    assert.equal(store.getTime(), 4.5);

    unsubscribe();
    store.setTime(9.0);
    assert.deepEqual(seen, [1.25, 0, 4.5]);
    assert.equal(store.getTime(), 9.0);
  });

  it("supports multiple independent subscribers and clean unsubscription", () => {
    const store = createPlayheadStore(2);
    let a = 0;
    let b = 0;
    const unsubA = store.subscribe(() => {
      a += 1;
    });
    const unsubB = store.subscribe(() => {
      b += 1;
    });

    store.setTime(3);
    assert.equal(a, 1);
    assert.equal(b, 1);

    unsubA();
    store.setTime(4);
    assert.equal(a, 1);
    assert.equal(b, 2);

    unsubB();
    store.setTime(5);
    assert.equal(a, 1);
    assert.equal(b, 2);
  });
});

describe("computeWorkspaceBoundarySignature", () => {
  it("stays stable during steady playback frames inside clip boundaries and changes on boundaries", () => {
    const m1 = makeMedia("m1", "video", 10);
    const m2 = makeMedia("m2", "video", 10);
    const mediaById = new Map<string, MediaAsset>([
      [m1.id, m1],
      [m2.id, m2],
    ]);

    const tracks: Track[] = [
      makeTrack("v1", "a_roll", [
        makeClip("v1-a", 0, 10, { kind: "media", media_id: "m1", ken_burns: false }),
        makeClip("v1-b", 10, 8, { kind: "media", media_id: "m2", ken_burns: false }),
      ]),
      makeTrack("g1", "gfx", [
        makeClip("gfx-1", 4, 2, {
          kind: "gfx",
          gfx: { asset_id: null, props: {}, inline_html: "<div>hi</div>" },
        }),
      ]),
      makeTrack("t1", "text", [
        makeClip("cap-1", 0, 4, {
          kind: "caption",
          caption: {
            words: [{ text: "hello", start_sec: 0, end_sec: 4 }],
            preset: "neon_glow",
            font_family: "Sora",
            highlight_color: "#F7B733",
          },
        }),
      ]),
      makeTrack("fx", "grade", [
        makeClip("fx-1", 6, 3, {
          kind: "grade",
          grade: {
            lift: { r: 0, g: 0, b: 0 },
            gamma: { r: 0, g: 0, b: 0 },
            gain: { r: 0, g: 0, b: 0 },
            temp: 0,
            tint: 0,
            contrast: 1,
            saturation: 1,
            exposure: 0,
            brightness: 0,
            lut_path: null,
            lut_intensity: 0.85,
            vignette: 0,
            grain: 0,
            look_preset: null,
          },
        }),
      ]),
    ];

    // Inside [0.1, 3.9] no clip boundary or 3s upcoming boundary (v1-b starts at 10 -> 3s window starts at 7) is crossed
    const baseSig = computeWorkspaceBoundarySignature(tracks, mediaById, 0.1, false, false);
    for (let f = 1; f <= 200; f += 1) {
      const t = 0.1 + f * (1 / 60);
      const sig = computeWorkspaceBoundarySignature(tracks, mediaById, t, false, false);
      assert.equal(sig, baseSig, `expected zero boundary change at t=${t.toFixed(3)}`);
    }

    // Crossing t=4.0 exits cap-1 and enters gfx-1
    const at4 = computeWorkspaceBoundarySignature(tracks, mediaById, 4.0, false, false);
    assert.notEqual(at4, baseSig);

    // Crossing t=6.0 exits gfx-1 and enters fx-1
    const at6 = computeWorkspaceBoundarySignature(tracks, mediaById, 6.0, false, false);
    assert.notEqual(at6, at4);

    // Crossing t=7.0 brings v1-b (starts at 10.0) into the 3-second upcoming preload window
    const at699 = computeWorkspaceBoundarySignature(tracks, mediaById, 6.99, false, false);
    const at701 = computeWorkspaceBoundarySignature(tracks, mediaById, 7.01, false, false);
    assert.notEqual(at701, at699);

    // Crossing t=10.0 transitions active v1 clip from v1-a to v1-b
    const at10 = computeWorkspaceBoundarySignature(tracks, mediaById, 10.0, false, false);
    assert.notEqual(at10, at701);
  });

  it("tracks paused audio clip boundaries only when includePausedAudio is true", () => {
    const m1 = makeMedia("m1", "audio", 10);
    const mediaById = new Map<string, MediaAsset>([[m1.id, m1]]);
    const tracks: Track[] = [
      makeTrack("a1", "voice", [
        makeClip("a1-1", 2, 3, { kind: "media", media_id: "m1", ken_burns: false }, 0),
      ]),
    ];

    // During playback (includePausedAudio=false), audio clip boundary does not trigger workspace commit
    const playBefore = computeWorkspaceBoundarySignature(tracks, mediaById, 1.5, false, false);
    const playInside = computeWorkspaceBoundarySignature(tracks, mediaById, 2.5, false, false);
    assert.equal(playBefore, playInside);

    // When paused (includePausedAudio=true), scrubbing onto a1-1 updates paused BroadcastScopes meters
    const pauseBefore = computeWorkspaceBoundarySignature(tracks, mediaById, 1.5, false, true);
    const pauseInside = computeWorkspaceBoundarySignature(tracks, mediaById, 2.5, false, true);
    assert.notEqual(pauseBefore, pauseInside);
  });
});

describe("compileWorkspaceBoundaryIndex", () => {
  it("produces the exact same boundary transitions as full computeWorkspaceBoundarySignature across playback, scrubbing, wrap-around, and paused states", () => {
    const m1 = makeMedia("m1", "video", 10);
    const m2 = makeMedia("m2", "video", 8);
    const m3 = makeMedia("m3", "video", 6);
    const a1Media = makeMedia("a1-media", "audio", 10);
    const a2Media = makeMedia("a2-media", "audio", 20);
    const mediaById = new Map<string, MediaAsset>([
      [m1.id, m1],
      [m2.id, m2],
      [m3.id, m3],
      [a1Media.id, a1Media],
      [a2Media.id, a2Media],
    ]);

    const tracks: Track[] = [
      makeTrack("t2", "text", [
        makeClip("cap-2", 5.5, 3.0, {
          kind: "caption",
          caption: {
            words: [{ text: "world", start_sec: 5.5, end_sec: 8.5 }],
            preset: "neon_glow",
            font_family: "Sora",
            highlight_color: "#F7B733",
          },
        }),
      ]),
      makeTrack("t1", "text", [
        makeClip("cap-1", 0, 4.0, {
          kind: "caption",
          caption: {
            words: [{ text: "hello", start_sec: 0, end_sec: 4.0 }],
            preset: "neon_glow",
            font_family: "Sora",
            highlight_color: "#F7B733",
          },
        }),
      ]),
      makeTrack("g1", "gfx", [
        makeClip("gfx-1", 3.5, 2.5, {
          kind: "gfx",
          gfx: { asset_id: null, props: {}, inline_html: "<div>overlay</div>" },
        }),
      ]),
      makeTrack("v2", "b_roll", [
        makeClip("v2-a", 8.0, 4.0, { kind: "media", media_id: "m3", ken_burns: false }),
      ]),
      makeTrack("v1", "a_roll", [
        makeClip("v1-a", 0, 10.0, { kind: "media", media_id: "m1", ken_burns: false }),
        makeClip("v1-b", 10.0, 8.0, { kind: "media", media_id: "m2", ken_burns: false }),
      ]),
      makeTrack("fx", "grade", [
        makeClip("fx-1", 6.0, 3.0, {
          kind: "grade",
          grade: {
            lift: { r: 0, g: 0, b: 0 },
            gamma: { r: 0, g: 0, b: 0 },
            gain: { r: 0, g: 0, b: 0 },
            temp: 0,
            tint: 0,
            contrast: 1,
            saturation: 1,
            exposure: 0,
            brightness: 0,
            lut_path: null,
            lut_intensity: 0.85,
            vignette: 0,
            grain: 0,
            look_preset: null,
          },
        }),
      ]),
      makeTrack("a1", "voice", [
        makeClip("a1-1", 1.25, 2.5, { kind: "media", media_id: "a1-media", ken_burns: false }, 0),
      ]),
      makeTrack("a2", "music", [
        makeClip("a2-1", 0, 18.0, { kind: "media", media_id: "a2-media", ken_burns: false }, -6),
      ]),
    ];

    // Sequence covering 60Hz forward playback, wrap-around to 0, and random scrubs
    const playbackSeq: number[] = [];
    for (let f = 0; f <= 1140; f += 1) {
      playbackSeq.push(f / 60); // 0s..19s at 60Hz
    }
    // Wrap-around to 0 and continue
    for (let f = 0; f <= 120; f += 1) {
      playbackSeq.push(f / 60);
    }
    // Random scrubs & exact boundary hits
    const scrubPoints = [
      15.2, 6.999, 7.0, 7.001, 5.0, 4.999, 3.5, 4.0, 6.0, 8.0, 10.0,
      12.0, 18.0, 1.25, 3.75, 0.0, 9.9999, 10.0, 0.0, 17.99, 25.0,
    ];
    playbackSeq.push(...scrubPoints);

    for (const includePausedAudio of [false, true]) {
      const index = compileWorkspaceBoundaryIndex(
        tracks,
        mediaById,
        false,
        includePausedAudio,
      );

      let interval = index.findInterval(playbackSeq[0]);
      let indexedSig = index.computeSignature(playbackSeq[0]);
      let fullSig = computeWorkspaceBoundarySignature(
        tracks,
        mediaById,
        playbackSeq[0],
        false,
        includePausedAudio,
      );
      assert.equal(indexedSig, fullSig);

      let indexedTransitions = 0;
      let fullTransitions = 0;
      let recomputeCount = 0;

      for (let i = 1; i < playbackSeq.length; i += 1) {
        const t = playbackSeq[i];
        const nextFullSig = computeWorkspaceBoundarySignature(
          tracks,
          mediaById,
          t,
          false,
          includePausedAudio,
        );
        const fullChanged = nextFullSig !== fullSig;
        if (fullChanged) {
          fullTransitions += 1;
          fullSig = nextFullSig;
        }

        let indexedChanged = false;
        if (t < interval.start || t >= interval.end) {
          recomputeCount += 1;
          interval = index.findInterval(t);
          const nextIndexedSig = index.computeSignature(t);
          if (nextIndexedSig !== indexedSig) {
            indexedChanged = true;
            indexedTransitions += 1;
            indexedSig = nextIndexedSig;
          }
        }

        assert.equal(
          indexedChanged,
          fullChanged,
          `mismatch at step=${i}, t=${t}, includePausedAudio=${includePausedAudio}`,
        );
        assert.equal(
          indexedSig,
          fullSig,
          `signature diverged at step=${i}, t=${t}, includePausedAudio=${includePausedAudio}`,
        );
      }

      assert.equal(indexedTransitions, fullTransitions);
      assert.ok(indexedTransitions > 5, "expected multiple boundary transitions");
      assert.ok(
        recomputeCount < playbackSeq.length / 10,
        `expected steady-state O(1) skips (recomputed ${recomputeCount}/${playbackSeq.length})`,
      );
    }

    // Empty boundary array always returns [-Infinity, Infinity)
    assert.deepEqual(findBoundaryInterval(new Float64Array(0), 5.0), {
      start: -Infinity,
      end: Infinity,
    });
  });
});
