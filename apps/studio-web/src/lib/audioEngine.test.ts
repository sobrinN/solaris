import assert from "node:assert/strict";
import { describe, it } from "node:test";
import type { Track } from "@solaris/engine-client";
import { computeAudioTrackSoloState } from "./audioEngine.ts";

function makeTrack(
  id: string,
  kind: Track["kind"],
  opts: { muted?: boolean; solo?: boolean } = {},
): Track {
  return {
    id,
    code: id.toUpperCase(),
    name: id,
    subtitle: "",
    kind,
    muted: opts.muted ?? false,
    solo: opts.solo ?? false,
    locked: false,
    clips: [],
  };
}

describe("computeAudioTrackSoloState", () => {
  it("makes all unmuted tracks audible when no track is soloed", () => {
    const tracks = [
      makeTrack("a1", "voice"),
      makeTrack("v1", "a_roll"),
      makeTrack("v2", "b_roll", { muted: true }),
      makeTrack("a2", "music"),
    ];
    const state = computeAudioTrackSoloState(tracks);
    assert.equal(state.anySolo, false);
    assert.equal(state.isAudible(state.a1), true);
    assert.equal(state.isAudible(state.v1), true);
    assert.equal(state.isAudible(state.v2), false);
    assert.equal(state.isAudible(state.a2), true);
  });

  it("mutes a1, v1, and a2 when v2 is soloed", () => {
    const tracks = [
      makeTrack("a1", "voice"),
      makeTrack("v1", "a_roll"),
      makeTrack("v2", "b_roll", { solo: true }),
      makeTrack("a2", "music"),
    ];
    const state = computeAudioTrackSoloState(tracks);
    assert.equal(state.anySolo, true);
    assert.equal(state.isAudible(state.a1), false);
    assert.equal(state.isAudible(state.v1), false);
    assert.equal(state.isAudible(state.v2), true);
    assert.equal(state.isAudible(state.a2), false);
  });

  it("respects muted flag even when a track is soloed", () => {
    const tracks = [
      makeTrack("a1", "voice", { solo: true, muted: true }),
      makeTrack("v2", "b_roll", { solo: true }),
    ];
    const state = computeAudioTrackSoloState(tracks);
    assert.equal(state.anySolo, true);
    assert.equal(state.isAudible(state.a1), false);
    assert.equal(state.isAudible(state.v2), true);
  });
});
