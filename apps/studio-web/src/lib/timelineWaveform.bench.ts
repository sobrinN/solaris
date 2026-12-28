import assert from "node:assert/strict";
import { performance } from "node:perf_hooks";
import type { Clip, MediaAsset, Track } from "@solaris/engine-client";
import { buildWaveformPath, sliceWaveformPeaks } from "./timelineWaveform.ts";

const MEDIA_CLIP_COUNT = 60;
const PEAKS_PER_ASSET = 240;
const TRACK_EDITS = 50;
const EMPTY_PEAKS: readonly number[] = [];

type Mode = "baseline" | "optimized";

interface ClipItemState {
  prevProps: {
    track: Track;
    clip: Clip;
    baseWaveformPeaks?: readonly number[];
    rawWaveformPeaks?: readonly number[];
    mediaDurationSec: number;
  } | null;
  memoDeps: readonly unknown[] | null;
  slicedPeaks: readonly number[];
  svgPrevPeaks: readonly number[] | null;
  svgPath: string;
}

interface BenchmarkMetrics {
  sliceCalls: number;
  buildPathCalls: number;
  clipItemRenders: number;
  waveformSvgRenders: number;
  elapsedMs: number;
  finalPathsByClipId: Map<string, string>;
}

function buildMultiTrackFixture(): {
  tracks: Track[];
  mediaById: Map<string, MediaAsset>;
} {
  const mediaById = new Map<string, MediaAsset>();
  const waveformTrackKinds: Array<{ id: string; code: string; kind: Track["kind"] }> = [
    { id: "v1", code: "V1", kind: "a_roll" },
    { id: "a1", code: "A1", kind: "voice" },
    { id: "a2", code: "A2", kind: "music" },
  ];

  const tracks: Track[] = [
    {
      id: "t1",
      code: "T1",
      name: "Captions",
      subtitle: "Text",
      kind: "text",
      muted: false,
      solo: false,
      locked: false,
      clips: Array.from({ length: 10 }, (_, idx) => ({
        id: `text-${idx + 1}`,
        label: `Caption ${idx + 1}`,
        start_sec: idx * 3,
        duration_sec: 2.5,
        source_in_sec: 0,
        transform: { x: 0, y: 0, scale: 1, rotation_deg: 0, opacity: 1, smart_reframe: null },
        audio: {
          gain_db: 0,
          ducking_enabled: false,
          duck_target_db: -18,
          fade_in_sec: 0,
          fade_out_sec: 0,
        },
        payload: { kind: "text", text: `Caption ${idx + 1}` },
      })) as unknown as Clip[],
    },
  ];

  const clipsPerWaveTrack = MEDIA_CLIP_COUNT / waveformTrackKinds.length;
  let clipIndex = 0;

  for (const spec of waveformTrackKinds) {
    const clips: Clip[] = [];
    for (let c = 0; c < clipsPerWaveTrack; c++) {
      clipIndex += 1;
      const id = `media-clip-${clipIndex}`;
      const mediaId = `asset-${clipIndex}`;
      const peaks = Array.from({ length: PEAKS_PER_ASSET }, (_, i) =>
        Number((0.1 + (((i + clipIndex) * 13) % 90) / 100).toFixed(3)),
      );
      mediaById.set(mediaId, {
        id: mediaId,
        name: `${mediaId}.mp4`,
        kind: spec.kind === "a_roll" ? "video" : "audio",
        role_hint: spec.kind,
        source_path: `/tmp/${mediaId}`,
        intelligence: {
          duration_sec: 24,
          width: 1920,
          height: 1080,
          fps: 30,
          has_audio: true,
          waveform_peaks: peaks,
          transcript: [],
          beats_sec: [],
          energy_curve: [],
          silence_ranges: [],
        },
      } as unknown as MediaAsset);

      clips.push({
        id,
        label: `Media ${clipIndex}`,
        start_sec: c * 5,
        duration_sec: 4.5,
        source_in_sec: 1.0,
        transform: { x: 0, y: 0, scale: 1, rotation_deg: 0, opacity: 1, smart_reframe: null },
        audio: {
          gain_db: 0,
          ducking_enabled: false,
          duck_target_db: -18,
          fade_in_sec: 0,
          fade_out_sec: 0,
        },
        payload: { kind: "media", media_id: mediaId },
      });
    }

    tracks.push({
      id: spec.id,
      code: spec.code,
      name: spec.code,
      subtitle: "",
      kind: spec.kind,
      muted: false,
      solo: false,
      locked: false,
      clips,
    });
  }

  return { tracks, mediaById };
}

function shallowEqualDeps(a: readonly unknown[] | null, b: readonly unknown[]): boolean {
  if (!a || a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) {
    if (!Object.is(a[i], b[i])) return false;
  }
  return true;
}

function shallowEqualClipProps(
  a: ClipItemState["prevProps"],
  b: NonNullable<ClipItemState["prevProps"]>,
): boolean {
  if (!a) return false;
  return (
    Object.is(a.track, b.track) &&
    Object.is(a.clip, b.clip) &&
    Object.is(a.baseWaveformPeaks, b.baseWaveformPeaks) &&
    Object.is(a.rawWaveformPeaks, b.rawWaveformPeaks) &&
    Object.is(a.mediaDurationSec, b.mediaDurationSec)
  );
}

function runScenario(
  mode: Mode,
  scenario: "unrelated-track-edits" | "clip-moves" | "single-clip-trims",
): BenchmarkMetrics {
  const fixture = buildMultiTrackFixture();
  let tracks = fixture.tracks;
  const mediaById = fixture.mediaById;
  const clipStates = new Map<string, ClipItemState>();

  let sliceCalls = 0;
  let buildPathCalls = 0;
  let clipItemRenders = 0;
  let waveformSvgRenders = 0;

  const renderTimeline = (recordMetrics: boolean) => {
    let waveformPeaksByClipId: Map<string, number[]> | null = null;
    if (mode === "baseline") {
      waveformPeaksByClipId = new Map<string, number[]>();
      for (const track of tracks) {
        if (track.kind !== "a_roll" && track.kind !== "voice" && track.kind !== "music") {
          continue;
        }
        for (const clip of track.clips) {
          if (clip.payload.kind !== "media") continue;
          const asset = mediaById.get(clip.payload.media_id);
          const rawPeaks = asset?.intelligence.waveform_peaks ?? [];
          if (rawPeaks.length === 0) continue;
          if (recordMetrics) sliceCalls += 1;
          waveformPeaksByClipId.set(
            clip.id,
            sliceWaveformPeaks(
              rawPeaks,
              asset?.intelligence.duration_sec ?? 0,
              clip.source_in_sec,
              clip.duration_sec,
            ),
          );
        }
      }
    }

    for (const track of tracks) {
      const canShowWave =
        track.kind === "a_roll" || track.kind === "voice" || track.kind === "music";
      for (const clip of track.clips) {
        const mediaAsset =
          clip.payload.kind === "media" ? mediaById.get(clip.payload.media_id) : undefined;
        const rawWaveformPeaks =
          canShowWave && clip.payload.kind === "media"
            ? mediaAsset?.intelligence.waveform_peaks
            : undefined;
        const mediaDurationSec = mediaAsset?.intelligence.duration_sec ?? 0;

        const nextProps: NonNullable<ClipItemState["prevProps"]> = {
          track,
          clip,
          baseWaveformPeaks:
            mode === "baseline" ? waveformPeaksByClipId?.get(clip.id) : undefined,
          rawWaveformPeaks,
          mediaDurationSec,
        };

        let state = clipStates.get(clip.id);
        if (!state) {
          state = {
            prevProps: null,
            memoDeps: null,
            slicedPeaks: EMPTY_PEAKS,
            svgPrevPeaks: null,
            svgPath: "",
          };
          clipStates.set(clip.id, state);
        }

        // React.memo(TimelineClipItem) shallow prop comparison
        if (shallowEqualClipProps(state.prevProps, nextProps)) {
          continue;
        }
        state.prevProps = nextProps;
        if (recordMetrics) clipItemRenders += 1;

        if (mode === "baseline") {
          const deps = [
            nextProps.baseWaveformPeaks,
            nextProps.rawWaveformPeaks,
            nextProps.mediaDurationSec,
            clip.source_in_sec,
            clip.duration_sec,
          ];
          if (!shallowEqualDeps(state.memoDeps, deps)) {
            state.memoDeps = deps;
            state.slicedPeaks = nextProps.baseWaveformPeaks ?? EMPTY_PEAKS;
          }
        } else {
          const deps = [
            nextProps.rawWaveformPeaks,
            nextProps.mediaDurationSec,
            clip.source_in_sec,
            clip.duration_sec,
          ];
          if (!shallowEqualDeps(state.memoDeps, deps)) {
            state.memoDeps = deps;
            if (!nextProps.rawWaveformPeaks || nextProps.rawWaveformPeaks.length === 0) {
              state.slicedPeaks = EMPTY_PEAKS;
            } else {
              if (recordMetrics) sliceCalls += 1;
              state.slicedPeaks = sliceWaveformPeaks(
                nextProps.rawWaveformPeaks,
                nextProps.mediaDurationSec,
                clip.source_in_sec,
                clip.duration_sec,
              );
            }
          }
        }

        // React.memo(ClipWaveformSvg) + useMemo(() => buildWaveformPath(peaks), [peaks])
        if (state.slicedPeaks.length > 0 && !Object.is(state.svgPrevPeaks, state.slicedPeaks)) {
          state.svgPrevPeaks = state.slicedPeaks;
          if (recordMetrics) {
            waveformSvgRenders += 1;
            buildPathCalls += 1;
          }
          state.svgPath = buildWaveformPath(state.slicedPeaks);
        }
      }
    }
  };

  // Initial mount (excluded from edit metrics)
  renderTimeline(false);

  const startMs = performance.now();
  for (let edit = 1; edit <= TRACK_EDITS; edit++) {
    if (scenario === "unrelated-track-edits") {
      // Mutate only the captions track (t1), preserving references for v1, a1, a2
      const captionTrack = tracks[0];
      const nextCaptionClips = captionTrack.clips.map((c, idx) =>
        idx === 0 ? { ...c, start_sec: Number((c.start_sec + 0.1).toFixed(3)) } : c,
      );
      tracks = [{ ...captionTrack, clips: nextCaptionClips }, ...tracks.slice(1)];
    } else if (scenario === "clip-moves") {
      // Move a single media clip on v1 without changing source_in_sec or duration_sec
      const v1 = tracks[1];
      const nextV1Clips = v1.clips.map((c, idx) =>
        idx === 0 ? { ...c, start_sec: Number((c.start_sec + 0.1).toFixed(3)) } : c,
      );
      tracks = [tracks[0], { ...v1, clips: nextV1Clips }, ...tracks.slice(2)];
    } else {
      // Trim a single media clip on v1 (changes duration_sec)
      const v1 = tracks[1];
      const nextV1Clips = v1.clips.map((c, idx) =>
        idx === 0
          ? { ...c, duration_sec: Number((4.5 + (edit % 10) * 0.1).toFixed(3)) }
          : c,
      );
      tracks = [tracks[0], { ...v1, clips: nextV1Clips }, ...tracks.slice(2)];
    }
    renderTimeline(true);
  }
  const elapsedMs = performance.now() - startMs;

  const finalPathsByClipId = new Map<string, string>();
  for (const [clipId, state] of clipStates) {
    if (state.svgPath) {
      finalPathsByClipId.set(clipId, state.svgPath);
    }
  }

  return {
    sliceCalls,
    buildPathCalls,
    clipItemRenders,
    waveformSvgRenders,
    elapsedMs,
    finalPathsByClipId,
  };
}

function main() {
  const scenarios = [
    "unrelated-track-edits",
    "clip-moves",
    "single-clip-trims",
  ] as const;

  const table: Record<string, Record<string, number>> = {};

  for (const scenario of scenarios) {
    const baseline = runScenario("baseline", scenario);
    const optimized = runScenario("optimized", scenario);

    assert.deepEqual(
      optimized.finalPathsByClipId,
      baseline.finalPathsByClipId,
      `Output SVG paths diverged in scenario: ${scenario}`,
    );

    table[`${scenario} (baseline)`] = {
      sliceCalls: baseline.sliceCalls,
      buildPathCalls: baseline.buildPathCalls,
      clipItemRenders: baseline.clipItemRenders,
      waveformSvgRenders: baseline.waveformSvgRenders,
      elapsedMs: Number(baseline.elapsedMs.toFixed(3)),
    };
    table[`${scenario} (optimized)`] = {
      sliceCalls: optimized.sliceCalls,
      buildPathCalls: optimized.buildPathCalls,
      clipItemRenders: optimized.clipItemRenders,
      waveformSvgRenders: optimized.waveformSvgRenders,
      elapsedMs: Number(optimized.elapsedMs.toFixed(3)),
    };

    if (scenario === "unrelated-track-edits") {
      assert.equal(baseline.sliceCalls, MEDIA_CLIP_COUNT * TRACK_EDITS);
      assert.equal(optimized.sliceCalls, 0);
      assert.equal(optimized.buildPathCalls, 0);
      assert.equal(optimized.waveformSvgRenders, 0);
    } else if (scenario === "clip-moves") {
      assert.equal(baseline.sliceCalls, MEDIA_CLIP_COUNT * TRACK_EDITS);
      assert.equal(optimized.sliceCalls, 0);
      assert.equal(optimized.buildPathCalls, 0);
      assert.equal(optimized.waveformSvgRenders, 0);
    } else {
      assert.equal(baseline.sliceCalls, MEDIA_CLIP_COUNT * TRACK_EDITS);
      assert.equal(optimized.sliceCalls, TRACK_EDITS);
      assert.equal(optimized.buildPathCalls, TRACK_EDITS);
      assert.equal(optimized.waveformSvgRenders, TRACK_EDITS);
    }
  }

  console.log(
    `=== Timeline Waveform Benchmark (${MEDIA_CLIP_COUNT} media clips, ${PEAKS_PER_ASSET} peaks/clip, ${TRACK_EDITS} track edits) ===`,
  );
  console.table(table);
}

main();
