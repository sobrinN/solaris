import assert from "node:assert/strict";
import { afterEach, describe, it } from "node:test";
import type { Clip, MediaAsset, Track } from "@solaris/engine-client";
import {
  compileAudioTrackIndex,
  SolarisAudioEngine,
  computeAudioTrackSoloState,
} from "./audioEngine.ts";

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

describe("SolarisAudioEngine.sync slot state and pruning", () => {
  const g = globalThis as { window?: unknown; document?: unknown };
  const originalWindow = g.window;
  const originalDocument = g.document;

  afterEach(() => {
    if (originalWindow === undefined) {
      delete g.window;
    } else {
      g.window = originalWindow;
    }
    if (originalDocument === undefined) {
      delete g.document;
    } else {
      g.document = originalDocument;
    }
  });

  function makeMedia(id: string, kind: MediaAsset["kind"] = "audio"): MediaAsset {
    return {
      id,
      name: `${id}.wav`,
      kind,
      path: `/media/${id}.wav`,
      role_hint: null,
      intelligence: {
        duration_sec: 30,
        width: 0,
        height: 0,
        fps: 0,
        has_audio: true,
        proxy_path: null,
        waveform_peaks: [],
        integrated_lufs: -14,
        transcript: [],
        default_reframe: null,
      },
    } as unknown as MediaAsset;
  }

  function makeAudioClip(
    id: string,
    mediaId: string,
    startSec: number,
    durationSec: number,
    audioOpts: Partial<Clip["audio"]> = {},
  ): Clip {
    return {
      id,
      label: id,
      start_sec: startSec,
      duration_sec: durationSec,
      source_in_sec: 0,
      transform: { x: 0, y: 0, scale: 1, rotation_deg: 0, opacity: 1 },
      audio: {
        gain_db: audioOpts.gain_db ?? 0,
        ducking_enabled: audioOpts.ducking_enabled ?? false,
        duck_target_db: audioOpts.duck_target_db ?? -18,
        fade_in_sec: audioOpts.fade_in_sec ?? 0,
        fade_out_sec: audioOpts.fade_out_sec ?? 0,
      },
      payload: { kind: "media", media_id: mediaId, ken_burns: false },
    };
  }

  function installMockWebAudioDom() {
    interface MockGainCalls {
      cancelCalls: number;
      setTargetCalls: { value: number; time: number; tc: number }[];
    }
    interface MockAudioEl {
      src: string;
      crossOrigin: string;
      preload: string;
      paused: boolean;
      seeking: boolean;
      readyState: number;
      duration: number;
      currentTime: number;
      playbackRate: number;
      removedSrc: boolean;
      loadCalls: number;
      pauseCalls: number;
      playCalls: number;
      disconnected: boolean;
      gainCalls: MockGainCalls;
      addEventListener: (ev: string, fn: () => void) => void;
      removeEventListener: (ev: string, fn: () => void) => void;
      play: () => Promise<void>;
      pause: () => void;
      removeAttribute: (name: string) => void;
      load: () => void;
    }

    const elements: MockAudioEl[] = [];
    const elBySrc = new Map<string, MockAudioEl>();
    let currentTime = 1.0;

    g.document = {
      createElement: (tag: string) => {
        assert.equal(tag, "audio");
        const el: MockAudioEl = {
          src: "",
          crossOrigin: "",
          preload: "",
          paused: true,
          seeking: false,
          readyState: 4,
          duration: 30,
          currentTime: 0,
          playbackRate: 1,
          removedSrc: false,
          loadCalls: 0,
          pauseCalls: 0,
          playCalls: 0,
          disconnected: false,
          gainCalls: { cancelCalls: 0, setTargetCalls: [] },
          addEventListener: () => {},
          removeEventListener: () => {},
          play: () => {
            el.paused = false;
            el.playCalls += 1;
            return Promise.resolve();
          },
          pause: () => {
            el.paused = true;
            el.pauseCalls += 1;
          },
          removeAttribute: (name: string) => {
            if (name === "src") {
              el.removedSrc = true;
              el.src = "";
            }
          },
          load: () => {
            el.loadCalls += 1;
          },
        };
        elements.push(el);
        return el;
      },
    };

    class MockAudioContext {
      state: AudioContextState = "running";
      destination = {};
      get currentTime() {
        return currentTime;
      }

      createGain() {
        const gainCalls: MockGainCalls = { cancelCalls: 0, setTargetCalls: [] };
        const node = {
          gain: {
            value: 1,
            cancelScheduledValues: () => {
              gainCalls.cancelCalls += 1;
            },
            setTargetAtTime: (value: number, time: number, tc: number) => {
              gainCalls.setTargetCalls.push({ value, time, tc });
            },
          },
          _gainCalls: gainCalls,
          connect: () => {},
          disconnect: () => {},
        };
        return node;
      }

      createMediaElementSource(el: MockAudioEl) {
        elBySrc.set(el.src, el);
        return {
          connect: (dest: { _gainCalls?: MockGainCalls }) => {
            if (dest._gainCalls) {
              el.gainCalls = dest._gainCalls;
            }
          },
          disconnect: () => {
            el.disconnected = true;
          },
        };
      }

      createAnalyser() {
        return {
          fftSize: 0,
          connect: () => {},
          getFloatTimeDomainData: () => {},
        };
      }

      resume() {
        return Promise.resolve();
      }

      close() {
        return Promise.resolve();
      }
    }

    g.window = { AudioContext: MockAudioContext };

    return {
      elements,
      getByUrl: (url: string) => elBySrc.get(url),
      advanceClock: (dt: number) => {
        currentTime += dt;
      },
    };
  }

  it("avoids repeated AudioParam calls on already-silenced inactive or paused slots and destroys deleted clips when tracks change", () => {
    const mock = installMockWebAudioDom();
    const m1 = makeMedia("m1");
    const m2 = makeMedia("m2");
    const m3 = makeMedia("m3");
    const mediaById = new Map<string, MediaAsset>([
      [m1.id, m1],
      [m2.id, m2],
      [m3.id, m3],
    ]);

    const a1Track = makeTrack("a1", "voice");
    a1Track.clips = [
      makeAudioClip("c1", "m1", 0, 2),
      makeAudioClip("c2", "m2", 2, 2),
      makeAudioClip("c3", "m3", 4, 2),
    ];
    const tracks = [a1Track];
    const audioIndex = compileAudioTrackIndex(tracks);
    const engine = new SolarisAudioEngine();
    const getStreamUrl = (id: string) => `/stream/${id}`;

    // Activate c1 at t=0.5
    engine.sync({ tracks, mediaById, audioIndex, playheadSec: 0.5, isPlaying: true, getStreamUrl });
    const el1 = mock.getByUrl("/stream/m1")!;
    assert.ok(el1);
    assert.equal(el1.gainCalls.cancelCalls, 1);
    assert.equal(el1.gainCalls.setTargetCalls.length, 1);
    assert.equal(el1.gainCalls.setTargetCalls[0].value, 1);

    // Steady-state frames on c1 (no fade, constant gain) should schedule zero extra AudioParam calls
    for (let f = 1; f <= 30; f += 1) {
      mock.advanceClock(1 / 60);
      engine.sync({
        tracks,
        mediaById,
        audioIndex,
        playheadSec: 0.5 + f / 60,
        isPlaying: true,
        getStreamUrl,
      });
    }
    assert.equal(el1.gainCalls.cancelCalls, 1);
    assert.equal(el1.gainCalls.setTargetCalls.length, 1);

    // Move into c2 at t=2.5: c1 transitions to silenced ONCE, c2 activates ONCE
    mock.advanceClock(1 / 60);
    engine.sync({ tracks, mediaById, audioIndex, playheadSec: 2.5, isPlaying: true, getStreamUrl });
    const el2 = mock.getByUrl("/stream/m2")!;
    assert.ok(el2);
    assert.equal(el1.gainCalls.cancelCalls, 2);
    assert.equal(el1.gainCalls.setTargetCalls.length, 2);
    assert.equal(el1.gainCalls.setTargetCalls[1].value, 0);
    assert.equal(el1.paused, true);
    assert.equal(el2.gainCalls.cancelCalls, 1);
    assert.equal(el2.gainCalls.setTargetCalls.length, 1);

    // Subsequent 60 frames on c2: already-silenced c1 receives ZERO additional AudioParam calls
    for (let f = 1; f <= 60; f += 1) {
      mock.advanceClock(1 / 60);
      engine.sync({
        tracks,
        mediaById,
        audioIndex,
        playheadSec: 2.5 + f / 60,
        isPlaying: true,
        getStreamUrl,
      });
    }
    assert.equal(el1.gainCalls.cancelCalls, 2);
    assert.equal(el1.gainCalls.setTargetCalls.length, 2);
    assert.equal(el2.gainCalls.cancelCalls, 1);
    assert.equal(el2.gainCalls.setTargetCalls.length, 1);

    // Pause: active c2 transitions to silenced ONCE, already-silenced c1 receives ZERO calls
    mock.advanceClock(1 / 60);
    engine.sync({ tracks, mediaById, audioIndex, playheadSec: 3.5, isPlaying: false, getStreamUrl });
    assert.equal(el1.gainCalls.cancelCalls, 2);
    assert.equal(el2.gainCalls.cancelCalls, 2);
    assert.equal(el2.gainCalls.setTargetCalls[1].value, 0);

    // Repeated paused ticks (e.g. scrubbing while paused): ZERO additional AudioParam calls
    for (let f = 0; f < 20; f += 1) {
      mock.advanceClock(1 / 60);
      engine.sync({
        tracks,
        mediaById,
        audioIndex,
        playheadSec: 1.0 + f * 0.1,
        isPlaying: false,
        getStreamUrl,
      });
    }
    assert.equal(el1.gainCalls.cancelCalls, 2);
    assert.equal(el2.gainCalls.cancelCalls, 2);

    // Delete c1 from tracks (new tracks reference): c1 slot must be destroyed cleanly
    assert.equal(el1.disconnected, false);
    const updatedTrack: Track = { ...a1Track, clips: [a1Track.clips[1], a1Track.clips[2]] };
    const updatedTracks = [updatedTrack];
    engine.sync({
      tracks: updatedTracks,
      mediaById,
      playheadSec: 3.5,
      isPlaying: false,
      getStreamUrl,
    });
    assert.equal(el1.disconnected, true);
    assert.equal(el1.removedSrc, true);
    assert.equal(el2.disconnected, false);

    engine.dispose();
  });

  it("still schedules gain ramps when music ducking toggles or fades progress", () => {
    const mock = installMockWebAudioDom();
    const voiceMedia = makeMedia("voice");
    const musicMedia = makeMedia("music");
    const mediaPool = [voiceMedia, musicMedia];

    const a1Track = makeTrack("a1", "voice");
    a1Track.clips = [makeAudioClip("v-clip", "voice", 2, 2)];
    const a2Track = makeTrack("a2", "music");
    a2Track.clips = [
      makeAudioClip("m-clip", "music", 0, 6, {
        gain_db: 0,
        ducking_enabled: true,
        duck_target_db: -18,
      }),
    ];
    const tracks = [a1Track, a2Track];
    const engine = new SolarisAudioEngine();
    const getStreamUrl = (id: string) => `/stream/${id}`;

    // t=0.5: only music active (no ducking -> gain = 1.0) via mediaPool fallback
    engine.sync({ tracks, mediaPool, playheadSec: 0.5, isPlaying: true, getStreamUrl });
    const musicEl = mock.getByUrl("/stream/music")!;
    assert.ok(musicEl);
    assert.equal(musicEl.gainCalls.setTargetCalls.length, 1);
    assert.ok(Math.abs(musicEl.gainCalls.setTargetCalls[0].value - 1.0) < 1e-6);

    // t=2.5: voice enters -> music ducks to -18 dB (~0.1259)
    mock.advanceClock(2.0);
    engine.sync({ tracks, mediaPool, playheadSec: 2.5, isPlaying: true, getStreamUrl });
    assert.equal(musicEl.gainCalls.setTargetCalls.length, 2);
    assert.ok(musicEl.gainCalls.setTargetCalls[1].value < 0.2);

    // t=4.5: voice exits -> music restores to 1.0
    mock.advanceClock(2.0);
    engine.sync({ tracks, mediaPool, playheadSec: 4.5, isPlaying: true, getStreamUrl });
    assert.equal(musicEl.gainCalls.setTargetCalls.length, 3);
    assert.ok(Math.abs(musicEl.gainCalls.setTargetCalls[2].value - 1.0) < 1e-6);

    engine.dispose();
  });
});
