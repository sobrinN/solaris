import assert from "node:assert/strict";
import { afterEach, describe, it } from "node:test";
import type { Clip, MediaAsset, Track } from "@solaris/engine-client";
import {
  compileAudioTrackIndex,
  DEFAULT_MAX_AUDIO_SLOTS,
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
      gainDisconnected: boolean;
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
    let liveElements = 0;
    let peakLiveElements = 0;
    let liveSlotNodes = 0;
    let peakLiveSlotNodes = 0;

    g.document = {
      createElement: (tag: string) => {
        assert.equal(tag, "audio");
        liveElements += 1;
        if (liveElements > peakLiveElements) {
          peakLiveElements = liveElements;
        }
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
          gainDisconnected: false,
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
              if (!el.removedSrc) {
                liveElements -= 1;
              }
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
        let attachedEl: MockAudioEl | null = null;
        let disconnected = false;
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
          _attachSlotEl: (el: MockAudioEl) => {
            attachedEl = el;
            liveSlotNodes += 1;
            if (liveSlotNodes > peakLiveSlotNodes) {
              peakLiveSlotNodes = liveSlotNodes;
            }
          },
          connect: () => {},
          disconnect: () => {
            if (attachedEl && !disconnected) {
              disconnected = true;
              attachedEl.gainDisconnected = true;
              liveSlotNodes -= 1;
            }
          },
        };
        return node;
      }

      createMediaElementSource(el: MockAudioEl) {
        elBySrc.set(el.src, el);
        liveSlotNodes += 1;
        if (liveSlotNodes > peakLiveSlotNodes) {
          peakLiveSlotNodes = liveSlotNodes;
        }
        let disconnected = false;
        return {
          connect: (dest: {
            _gainCalls?: MockGainCalls;
            _attachSlotEl?: (target: MockAudioEl) => void;
          }) => {
            if (dest._gainCalls) {
              el.gainCalls = dest._gainCalls;
            }
            if (dest._attachSlotEl) {
              dest._attachSlotEl(el);
            }
          },
          disconnect: () => {
            if (!disconnected) {
              disconnected = true;
              el.disconnected = true;
              liveSlotNodes -= 1;
            }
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
      getLiveElements: () => liveElements,
      getPeakLiveElements: () => peakLiveElements,
      getLiveSlotNodes: () => liveSlotNodes,
      getPeakLiveSlotNodes: () => peakLiveSlotNodes,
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

  it("bounds slots at maxSlots (default 16) across 80 sequential jump-cut clips and tears down evicted slots", () => {
    const mock = installMockWebAudioDom();
    const clipCount = 80;
    const mediaById = new Map<string, MediaAsset>();
    const a1Track = makeTrack("a1", "voice");

    for (let i = 0; i < clipCount; i += 1) {
      const m = makeMedia(`m${i}`);
      mediaById.set(m.id, m);
      a1Track.clips.push(makeAudioClip(`c${i}`, m.id, i, 1));
    }

    const tracks = [a1Track];
    const audioIndex = compileAudioTrackIndex(tracks);
    const engine = new SolarisAudioEngine();
    const getStreamUrl = (id: string) => `/stream/${id}`;

    for (let i = 0; i < clipCount; i += 1) {
      mock.advanceClock(1.0);
      engine.sync({
        tracks,
        mediaById,
        audioIndex,
        playheadSec: i + 0.5,
        isPlaying: true,
        getStreamUrl,
      });
      assert.ok(
        engine.getSlotCount() <= DEFAULT_MAX_AUDIO_SLOTS,
        `expected slot count <= ${DEFAULT_MAX_AUDIO_SLOTS} at clip ${i}, got ${engine.getSlotCount()}`,
      );
    }

    assert.equal(engine.getSlotCount(), DEFAULT_MAX_AUDIO_SLOTS);
    assert.equal(mock.elements.length, clipCount);

    // First 64 slots were evicted in LRU order and torn down completely
    const evictedCount = clipCount - DEFAULT_MAX_AUDIO_SLOTS;
    for (let i = 0; i < evictedCount; i += 1) {
      const el = mock.elements[i];
      assert.equal(el.removedSrc, true, `evicted clip ${i} should strip src`);
      assert.equal(el.loadCalls, 1, `evicted clip ${i} should call load()`);
      assert.equal(el.disconnected, true, `evicted clip ${i} should disconnect sourceNode`);
      assert.equal(el.gainDisconnected, true, `evicted clip ${i} should disconnect gainNode`);
    }

    // Most recent 16 slots remain live in cache
    for (let i = evictedCount; i < clipCount; i += 1) {
      const el = mock.elements[i];
      assert.equal(el.removedSrc, false, `retained clip ${i} should keep src`);
      assert.equal(el.disconnected, false, `retained clip ${i} should remain connected`);
      assert.equal(el.gainDisconnected, false, `retained clip ${i} gainNode should remain connected`);
    }

    engine.dispose();
    assert.equal(engine.getSlotCount(), 0);
  });

  it("never evicts simultaneously active clips exceeding maxSlots and reclaims inactive slots once playback moves past them", () => {
    const mock = installMockWebAudioDom();
    const simultaneousCount = 20;
    const mediaById = new Map<string, MediaAsset>();
    const a1Track = makeTrack("a1", "voice");

    for (let i = 0; i < simultaneousCount; i += 1) {
      const m = makeMedia(`sim-${i}`);
      mediaById.set(m.id, m);
      a1Track.clips.push(makeAudioClip(`sim-c-${i}`, m.id, 0, 2));
    }

    const tracks = [a1Track];
    const audioIndex = compileAudioTrackIndex(tracks);
    const engine = new SolarisAudioEngine({ maxSlots: 16 });
    const getStreamUrl = (id: string) => `/stream/${id}`;

    // All 20 clips are active at t=0.5 -> zero active slots may be evicted
    engine.sync({
      tracks,
      mediaById,
      audioIndex,
      playheadSec: 0.5,
      isPlaying: true,
      getStreamUrl,
    });

    assert.equal(engine.getSlotCount(), simultaneousCount);
    for (let i = 0; i < simultaneousCount; i += 1) {
      const el = mock.elements[i];
      assert.equal(el.removedSrc, false);
      assert.equal(el.disconnected, false);
      assert.equal(el.gainDisconnected, false);
    }

    // Move playback past all 20 clips -> inactive slots are reclaimed down to 16
    mock.advanceClock(2.5);
    engine.sync({
      tracks,
      mediaById,
      audioIndex,
      playheadSec: 3.0,
      isPlaying: true,
      getStreamUrl,
    });

    assert.equal(engine.getSlotCount(), 16);
    const evicted = mock.elements.filter((el) => el.removedSrc);
    assert.equal(evicted.length, 4);
    for (const el of evicted) {
      assert.equal(el.loadCalls, 1);
      assert.equal(el.disconnected, true);
      assert.equal(el.gainDisconnected, true);
    }

    engine.dispose();
  });

  it("keeps recently played clips warm when scrubbing between 4 adjacent clips and refreshes LRU recency", () => {
    const mock = installMockWebAudioDom();
    const mediaById = new Map<string, MediaAsset>();
    const a1Track = makeTrack("a1", "voice");

    for (let i = 0; i < 4; i += 1) {
      const m = makeMedia(`scrub-${i}`);
      mediaById.set(m.id, m);
      a1Track.clips.push(makeAudioClip(`scrub-c-${i}`, m.id, i, 1));
    }

    const tracks = [a1Track];
    const audioIndex = compileAudioTrackIndex(tracks);
    const engine = new SolarisAudioEngine({ maxSlots: 16 });
    const getStreamUrl = (id: string) => `/stream/${id}`;

    const scrubOrder = [0, 1, 2, 3, 2, 1, 0, 1, 3, 2, 0, 3];
    for (const idx of scrubOrder) {
      mock.advanceClock(0.25);
      engine.sync({
        tracks,
        mediaById,
        audioIndex,
        playheadSec: idx + 0.5,
        isPlaying: true,
        getStreamUrl,
      });
    }

    // Exactly 4 <audio> elements created; none recreated or evicted
    assert.equal(mock.elements.length, 4);
    assert.equal(engine.getSlotCount(), 4);
    for (const el of mock.elements) {
      assert.equal(el.removedSrc, false);
      assert.equal(el.disconnected, false);
    }
    engine.dispose();

    // Verify LRU recency refresh: with maxSlots=3, revisiting c0 makes c1 the LRU victim when c3 enters
    const lruMock = installMockWebAudioDom();
    const lruEngine = new SolarisAudioEngine({ maxSlots: 3 });
    for (const idx of [0, 1, 2, 0, 3]) {
      lruMock.advanceClock(0.5);
      lruEngine.sync({
        tracks,
        mediaById,
        audioIndex,
        playheadSec: idx + 0.5,
        isPlaying: true,
        getStreamUrl,
      });
    }
    assert.equal(lruEngine.getSlotCount(), 3);
    assert.equal(lruMock.getByUrl("/stream/scrub-0")!.removedSrc, false);
    assert.equal(lruMock.getByUrl("/stream/scrub-1")!.removedSrc, true);
    assert.equal(lruMock.getByUrl("/stream/scrub-2")!.removedSrc, false);
    assert.equal(lruMock.getByUrl("/stream/scrub-3")!.removedSrc, false);

    lruEngine.dispose();
  });

  it("defers destroying slots silenced within 100ms when older inactive slots exist, and reclaims under hard cap pressure", () => {
    const mock = installMockWebAudioDom();
    const mediaById = new Map<string, MediaAsset>();
    const a1Track = makeTrack("a1", "voice");
    for (let i = 0; i < 4; i += 1) {
      const m = makeMedia(`grace-${i}`);
      mediaById.set(m.id, m);
    }
    // c0: [0, 2], c1: [0, 1], c2: [0, 2], c3: [2, 3]
    a1Track.clips = [
      makeAudioClip("g0", "grace-0", 0, 2),
      makeAudioClip("g1", "grace-1", 0, 1),
      makeAudioClip("g2", "grace-2", 0, 2),
      makeAudioClip("g3", "grace-3", 2, 1),
    ];
    const tracks = [a1Track];
    const audioIndex = compileAudioTrackIndex(tracks);
    const engine = new SolarisAudioEngine({ maxSlots: 3 });
    const getStreamUrl = (id: string) => `/stream/${id}`;

    // t=0.5 (clock 1.0s): g0, g1, g2 active
    engine.sync({ tracks, mediaById, audioIndex, playheadSec: 0.5, isPlaying: true, getStreamUrl });
    assert.equal(engine.getSlotCount(), 3);

    // t=1.5 (clock 1.2s): g1 ends and is silenced at 1200ms; g0 and g2 remain active
    mock.advanceClock(0.2);
    engine.sync({ tracks, mediaById, audioIndex, playheadSec: 1.5, isPlaying: true, getStreamUrl });
    assert.equal(engine.getSlotCount(), 3);

    // t=2.1 (clock 1.4s): g0 and g2 are silenced at 1400ms (0ms ago); g1 was silenced 200ms ago (>=100ms).
    // g3 enters -> g1 must be evicted while recently-silenced g0 and g2 are preserved.
    mock.advanceClock(0.2);
    engine.sync({ tracks, mediaById, audioIndex, playheadSec: 2.1, isPlaying: true, getStreamUrl });
    assert.equal(engine.getSlotCount(), 3);
    assert.equal(mock.getByUrl("/stream/grace-1")!.removedSrc, true);
    assert.equal(mock.getByUrl("/stream/grace-0")!.removedSrc, false);
    assert.equal(mock.getByUrl("/stream/grace-2")!.removedSrc, false);
    assert.equal(mock.getByUrl("/stream/grace-3")!.removedSrc, false);
    engine.dispose();

    // Hard cap pressure: all inactive slots silenced < 100ms ago still reclaim to stay within maxSlots
    const pressureMock = installMockWebAudioDom();
    const pressureTrack = makeTrack("a1", "voice");
    const pressureMedia = new Map<string, MediaAsset>();
    for (let i = 0; i < 4; i += 1) {
      const m = makeMedia(`press-${i}`);
      pressureMedia.set(m.id, m);
      pressureTrack.clips.push(makeAudioClip(`p${i}`, m.id, i, 1));
    }
    const pressureTracks = [pressureTrack];
    const pressureIndex = compileAudioTrackIndex(pressureTracks);
    const pressureEngine = new SolarisAudioEngine({ maxSlots: 2 });

    // Rapid cuts only 10ms apart (< 100ms grace window)
    for (let i = 0; i < 4; i += 1) {
      pressureMock.advanceClock(0.01);
      pressureEngine.sync({
        tracks: pressureTracks,
        mediaById: pressureMedia,
        audioIndex: pressureIndex,
        playheadSec: i + 0.5,
        isPlaying: true,
        getStreamUrl,
      });
      assert.ok(pressureEngine.getSlotCount() <= 2);
    }
    assert.equal(pressureEngine.getSlotCount(), 2);
    pressureEngine.dispose();
  });

  it("benchmark: drops peak live <audio> elements from 80 to <=16 and Web Audio nodes from 160 to <=32 across an 80-clip pass", () => {
    const clipCount = 80;
    const mediaById = new Map<string, MediaAsset>();
    const a1Track = makeTrack("a1", "voice");
    for (let i = 0; i < clipCount; i += 1) {
      const m = makeMedia(`bench-${i}`);
      mediaById.set(m.id, m);
      a1Track.clips.push(makeAudioClip(`bench-c-${i}`, m.id, i, 1));
    }
    const tracks = [a1Track];
    const audioIndex = compileAudioTrackIndex(tracks);
    const getStreamUrl = (id: string) => `/stream/${id}`;

    const runPass = (engine: SolarisAudioEngine) => {
      const mock = installMockWebAudioDom();
      for (let i = 0; i < clipCount; i += 1) {
        mock.advanceClock(1.0);
        engine.sync({
          tracks,
          mediaById,
          audioIndex,
          playheadSec: i + 0.5,
          isPlaying: true,
          getStreamUrl,
        });
      }
      const peakElements = mock.getPeakLiveElements();
      const peakNodes = mock.getPeakLiveSlotNodes();
      const endSlotCount = engine.getSlotCount();
      engine.dispose();
      return { peakElements, peakNodes, endSlotCount };
    };

    // Before: unbounded slot retention
    const before = runPass(new SolarisAudioEngine({ maxSlots: Number.POSITIVE_INFINITY }));
    assert.equal(before.peakElements, 80);
    assert.equal(before.peakNodes, 160);
    assert.equal(before.endSlotCount, 80);

    // After: bounded LRU eviction (default maxSlots = 16)
    const after = runPass(new SolarisAudioEngine());
    assert.ok(
      after.peakElements <= DEFAULT_MAX_AUDIO_SLOTS,
      `expected peak live elements <= ${DEFAULT_MAX_AUDIO_SLOTS}, got ${after.peakElements}`,
    );
    assert.ok(
      after.peakNodes <= DEFAULT_MAX_AUDIO_SLOTS * 2,
      `expected peak live Web Audio nodes <= ${DEFAULT_MAX_AUDIO_SLOTS * 2}, got ${after.peakNodes}`,
    );
    assert.equal(after.endSlotCount, DEFAULT_MAX_AUDIO_SLOTS);
  });
});
