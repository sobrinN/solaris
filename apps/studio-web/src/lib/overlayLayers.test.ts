import assert from "node:assert/strict";
import { describe, it } from "node:test";
import type { Clip, Track } from "@solaris/engine-client";
import {
  collectActiveCaptionOverlays,
  collectActiveGfxOverlays,
  hasVisualTrackSolo,
  isVisualTrackActive,
  resolvePrimaryCaptionEntry,
  resolveTargetCaptionTrackId,
} from "./overlayLayers.ts";

function baseClip(
  id: string,
  startSec: number,
  durationSec: number,
  payload: Clip["payload"],
): Clip {
  return {
    id,
    label: id,
    start_sec: startSec,
    duration_sec: durationSec,
    source_in_sec: 0,
    transform: { x: 0, y: 0, scale: 1, rotation_deg: 0, opacity: 1 },
    audio: {
      gain_db: 0,
      ducking_enabled: false,
      duck_target_db: -18,
      fade_in_sec: 0,
      fade_out_sec: 0,
    },
    payload,
  };
}

function gfxClip(id: string, startSec = 0, durationSec = 4): Clip {
  return baseClip(id, startSec, durationSec, {
    kind: "gfx",
    gfx: { asset_id: null, props: {}, inline_html: "<div>hi</div>" },
  });
}

function captionClip(id: string, startSec = 0, durationSec = 4): Clip {
  return baseClip(id, startSec, durationSec, {
    kind: "caption",
    caption: {
      words: [{ text: id, start_sec: startSec, end_sec: startSec + durationSec }],
      preset: "neon_glow",
      font_family: "Sora",
      highlight_color: "#F7B733",
    },
  });
}

function track(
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

describe("overlayLayers (T2 second text channel)", () => {
  it("collects GFX and captions in bottom-to-top G1 -> T1 -> T2 order", () => {
    const tracks: Track[] = [
      track("t2", "text", [gfxClip("t2-title"), captionClip("t2-cap")]),
      track("t1", "text", [captionClip("t1-cap"), gfxClip("t1-gfx")]),
      track("g1", "gfx", [gfxClip("g1-lower")]),
      track("v1", "a_roll", []),
    ];

    const gfx = collectActiveGfxOverlays(tracks, 1.0);
    assert.deepEqual(
      gfx.map((e) => `${e.trackId}:${e.clip.id}`),
      ["g1:g1-lower", "t1:t1-gfx", "t2:t2-title"],
    );

    const caps = collectActiveCaptionOverlays(tracks, 1.0);
    assert.deepEqual(
      caps.map((e) => `${e.trackId}:${e.clip.id}`),
      ["t1:t1-cap", "t2:t2-cap"],
    );
  });

  it("honors solo across t2, t1, g1, v2, and v1", () => {
    const tracks: Track[] = [
      track("t2", "text", [gfxClip("t2-gfx"), captionClip("t2-cap")], { solo: true }),
      track("t1", "text", [captionClip("t1-cap")]),
      track("g1", "gfx", [gfxClip("g1-gfx")]),
      track("v1", "a_roll", []),
    ];

    assert.equal(hasVisualTrackSolo(tracks), true);
    assert.equal(isVisualTrackActive(tracks, "t2"), true);
    assert.equal(isVisualTrackActive(tracks, "t1"), false);
    assert.equal(isVisualTrackActive(tracks, "g1"), false);
    assert.equal(isVisualTrackActive(tracks, "v1"), false);

    assert.deepEqual(
      collectActiveGfxOverlays(tracks, 1.0).map((e) => e.clip.id),
      ["t2-gfx"],
    );
    assert.deepEqual(
      collectActiveCaptionOverlays(tracks, 1.0).map((e) => e.clip.id),
      ["t2-cap"],
    );
  });

  it("honors muted tracks and exclusive end boundary", () => {
    const tracks: Track[] = [
      track("t2", "text", [gfxClip("t2-gfx", 0, 2)], { muted: true }),
      track("t1", "text", [captionClip("t1-cap", 0, 2)]),
      track("g1", "gfx", [gfxClip("g1-gfx", 2, 2)]),
    ];

    assert.deepEqual(collectActiveGfxOverlays(tracks, 1.0), []);
    assert.deepEqual(
      collectActiveGfxOverlays(tracks, 2.0).map((e) => e.clip.id),
      ["g1-gfx"],
    );
    assert.deepEqual(collectActiveCaptionOverlays(tracks, 2.0), []);
  });

  it("resolves primary caption and target track id with selected > t1 > active fallback", () => {
    const t1Cap = captionClip("t1-cap");
    const t2Cap = captionClip("t2-cap");
    const g1Gfx = gfxClip("g1-gfx");

    const both = [
      { trackId: "t1", clip: t1Cap },
      { trackId: "t2", clip: t2Cap },
    ];
    assert.equal(resolvePrimaryCaptionEntry(both)?.trackId, "t1");
    assert.equal(resolvePrimaryCaptionEntry([{ trackId: "t2", clip: t2Cap }])?.trackId, "t2");

    // Selected caption wins over active T1
    assert.equal(
      resolveTargetCaptionTrackId({ trackId: "t2", clip: t2Cap }, both),
      "t2",
    );
    // Selected non-caption falls back to active T1
    assert.equal(
      resolveTargetCaptionTrackId({ trackId: "g1", clip: g1Gfx }, both),
      "t1",
    );
    // Only T2 active falls back to T2
    assert.equal(
      resolveTargetCaptionTrackId(null, [{ trackId: "t2", clip: t2Cap }]),
      "t2",
    );
    // Nothing selected or active defaults to T1
    assert.equal(resolveTargetCaptionTrackId(null, []), "t1");
  });
});
