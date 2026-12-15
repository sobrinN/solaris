import assert from "node:assert/strict";
import { afterEach, describe, it } from "node:test";
import type { Track } from "@solaris/engine-client";
import { SolarisAudioEngine, computeAudioTrackSoloState } from "./audioEngine.ts";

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

describe("SolarisAudioEngine.unlock", () => {
  const globalWithWindow = globalThis as { window?: unknown };
  const originalWindow = globalWithWindow.window;

  afterEach(() => {
    if (originalWindow === undefined) {
      delete globalWithWindow.window;
    } else {
      globalWithWindow.window = originalWindow;
    }
  });

  function createMockAudioContextClass() {
    let constructed = 0;
    let resumed = 0;
    let connectedEdges = 0;

    class MockAudioContext {
      state: AudioContextState = "suspended";
      destination = {};

      constructor() {
        constructed += 1;
      }

      createGain() {
        return {
          connect: () => {
            connectedEdges += 1;
          },
        };
      }

      createAnalyser() {
        return {
          fftSize: 0,
          connect: () => {
            connectedEdges += 1;
          },
        };
      }

      resume() {
        resumed += 1;
        this.state = "running";
        return Promise.resolve();
      }
    }

    return {
      MockAudioContext,
      getConstructed: () => constructed,
      getResumed: () => resumed,
      getConnectedEdges: () => connectedEdges,
    };
  }

  it("constructs and resumes window.AudioContext when present", () => {
    const mock = createMockAudioContextClass();
    globalWithWindow.window = { AudioContext: mock.MockAudioContext };

    const engine = new SolarisAudioEngine();
    engine.unlock();
    engine.unlock();

    assert.equal(mock.getConstructed(), 1);
    assert.equal(mock.getResumed(), 1);
    assert.equal(mock.getConnectedEdges(), 4);
  });

  it("is a safe no-op when window or window.AudioContext is absent", () => {
    delete globalWithWindow.window;
    const engineNoWindow = new SolarisAudioEngine();
    assert.doesNotThrow(() => engineNoWindow.unlock());

    globalWithWindow.window = {};
    const engineNoAudioContext = new SolarisAudioEngine();
    assert.doesNotThrow(() => engineNoAudioContext.unlock());
  });

  it("ignores window.webkitAudioContext when window.AudioContext is absent", () => {
    const mock = createMockAudioContextClass();
    globalWithWindow.window = {
      webkitAudioContext: mock.MockAudioContext,
    };

    const engine = new SolarisAudioEngine();
    assert.doesNotThrow(() => engine.unlock());
    assert.equal(mock.getConstructed(), 0);
    assert.equal(mock.getResumed(), 0);
  });
});
