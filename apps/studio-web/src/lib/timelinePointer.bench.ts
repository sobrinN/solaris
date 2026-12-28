import assert from "node:assert/strict";
import { performance } from "node:perf_hooks";
import type { Clip, MediaAsset, Track } from "@solaris/engine-client";
import { snapTimeSec } from "./timelineFormat.ts";
import {
  computeClipMaxDurationSec,
  createClipDragController,
  createMarqueeController,
  type ClipDragPreview,
  type MarqueeDraft,
} from "./timelinePointer.ts";
import {
  computeNextMarqueeSelection,
  snapshotMarqueeClipRects,
  type MarqueeContainerLike,
} from "./timelineSelection.ts";

const TRACK_COUNT = 7;
const CLIP_COUNT = 60;
const POINTER_MOVES_PER_SEC = 240;
const FRAMES_PER_SEC = 60;
const MOVES_PER_FRAME = POINTER_MOVES_PER_SEC / FRAMES_PER_SEC; // 4 moves per 16.6ms frame
const TIMELINE_SPAN_SEC = 60;
const LANE_WIDTH_PX = 1200;

function makeFakeRaf() {
  let nextId = 1;
  const callbacks = new Map<number, () => void>();
  return {
    schedulers: {
      requestFrame: (cb: () => void) => {
        const id = nextId++;
        callbacks.set(id, cb);
        return id;
      },
      cancelFrame: (id: number) => {
        callbacks.delete(id);
      },
    },
    runFrame: () => {
      const entries = Array.from(callbacks.entries());
      callbacks.clear();
      for (const [, cb] of entries) {
        cb();
      }
    },
  };
}

function buildFixture(): {
  tracks: Track[];
  mediaById: Map<string, MediaAsset>;
  targetTrack: Track;
  targetClip: Clip;
} {
  const tracks: Track[] = [];
  const mediaById = new Map<string, MediaAsset>();
  const kinds: Track["kind"][] = [
    "text",
    "gfx",
    "b_roll",
    "a_roll",
    "grade",
    "voice",
    "music",
  ];

  let clipIndex = 0;
  for (let t = 0; t < TRACK_COUNT; t++) {
    const clipsForTrack =
      Math.floor(CLIP_COUNT / TRACK_COUNT) + (t < CLIP_COUNT % TRACK_COUNT ? 1 : 0);
    const clips: Clip[] = [];
    for (let c = 0; c < clipsForTrack; c++) {
      clipIndex += 1;
      const id = `clip-${clipIndex}`;
      const mediaId = `media-${clipIndex}`;
      mediaById.set(mediaId, {
        id: mediaId,
        name: `${mediaId}.mp4`,
        kind: t >= 5 ? "audio" : "video",
        role_hint: "a_roll",
        source_path: `/tmp/${mediaId}`,
        intelligence: {
          duration_sec: 18,
          width: 1920,
          height: 1080,
          fps: 30,
          has_audio: true,
          waveform_peaks: Array.from({ length: 120 }, (_, i) => (i % 10) / 10),
          transcript: [],
          beats_sec: [],
          energy_curve: [],
          silence_ranges: [],
        },
      } as unknown as MediaAsset);

      clips.push({
        id,
        label: `Clip ${clipIndex}`,
        start_sec: c * 5.5,
        duration_sec: 4.5,
        source_in_sec: 0.5,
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
      id: `t${t + 1}`,
      code: `T${t + 1}`,
      name: `Track ${t + 1}`,
      subtitle: "",
      kind: kinds[t],
      muted: false,
      solo: false,
      locked: false,
      clips,
    });
  }

  // Target the last clip on the last track to exercise worst-case linear scan in baseline
  const targetTrack = tracks[tracks.length - 1];
  const targetClip = targetTrack.clips[targetTrack.clips.length - 1];
  return { tracks, mediaById, targetTrack, targetClip };
}

function runTrimRightBenchmark(mode: "baseline" | "optimized") {
  const { tracks, mediaById, targetTrack, targetClip } = buildFixture();
  let previewCommits = 0;
  let linearScanSteps = 0;

  const startMs = performance.now();

  if (mode === "baseline") {
    let preview: ClipDragPreview = {
      trackId: targetTrack.id,
      clipId: targetClip.id,
      mode: "trim-right",
      originX: 200,
      laneWidth: LANE_WIDTH_PX,
      origStart: targetClip.start_sec,
      origDur: targetClip.duration_sec,
      origSourceIn: targetClip.source_in_sec,
      maxDur: Infinity,
      curStart: targetClip.start_sec,
      curDur: targetClip.duration_sec,
      curSourceIn: targetClip.source_in_sec,
      groupDeltaSec: 0,
      groupMoved: false,
      active: true,
    };

    for (let moveIdx = 1; moveIdx <= POINTER_MOVES_PER_SEC; moveIdx++) {
      const clientX = 200 + moveIdx * 1.25;
      const dx = clientX - preview.originX;
      const deltaSec = (dx / preview.laneWidth) * TIMELINE_SPAN_SEC;

      const trackObj = tracks.find((t) => {
        linearScanSteps += 1;
        return t.id === preview.trackId;
      });
      const clipObj = trackObj?.clips.find((c) => {
        linearScanSteps += 1;
        return c.id === preview.clipId;
      });
      let maxDur = Infinity;
      if (clipObj?.payload.kind === "media") {
        const asset = mediaById.get(clipObj.payload.media_id);
        if (
          asset &&
          (asset.kind === "video" || asset.kind === "audio") &&
          asset.intelligence.duration_sec > 0
        ) {
          maxDur = Math.max(0.15, asset.intelligence.duration_sec - preview.origSourceIn);
        }
      }
      const snappedEnd = snapTimeSec(
        Math.max(preview.origStart + 0.15, preview.origStart + preview.origDur + deltaSec),
        true,
      );
      const nextDur = Math.min(
        maxDur,
        Math.max(0.15, Number((snappedEnd - preview.origStart).toFixed(3))),
      );
      preview = { ...preview, curDur: Number(nextDur.toFixed(3)) };
      previewCommits += 1;
    }

    return {
      previewCommits,
      linearScanSteps,
      finalDur: preview.curDur,
      elapsedMs: performance.now() - startMs,
    };
  }

  const raf = makeFakeRaf();
  const controller = createClipDragController({
    onPreviewChange: (p) => {
      if (p) previewCommits += 1;
    },
    schedulers: raf.schedulers,
  });

  controller.begin({
    trackId: targetTrack.id,
    clipId: targetClip.id,
    mode: "trim-right",
    originX: 200,
    laneWidth: LANE_WIDTH_PX,
    origStart: targetClip.start_sec,
    origDur: targetClip.duration_sec,
    origSourceIn: targetClip.source_in_sec,
    maxDur: computeClipMaxDurationSec(targetClip, mediaById),
    curStart: targetClip.start_sec,
    curDur: targetClip.duration_sec,
    curSourceIn: targetClip.source_in_sec,
    groupDeltaSec: 0,
    groupMoved: false,
    active: false,
  });
  // Exclude initial pointerdown commit so move commits are compared apples-to-apples
  previewCommits = 0;

  for (let moveIdx = 1; moveIdx <= POINTER_MOVES_PER_SEC; moveIdx++) {
    const clientX = 200 + moveIdx * 1.25;
    controller.move(clientX, {
      timelineSpan: TIMELINE_SPAN_SEC,
      snapEnabled: true,
      unlockedSelectedClips: [],
    });
    if (moveIdx % MOVES_PER_FRAME === 0) {
      raf.runFrame();
    }
  }
  const finalState = controller.finish();

  return {
    previewCommits,
    linearScanSteps,
    finalDur: finalState?.curDur ?? targetClip.duration_sec,
    elapsedMs: performance.now() - startMs,
  };
}

function runMarqueeBenchmark(mode: "baseline" | "optimized") {
  const { tracks } = buildFixture();
  let perMoveRectReads = 0;
  let marqueeCommits = 0;
  let isMoving = false;

  const clipNodes = tracks.flatMap((track, trackIdx) =>
    track.clips.map((clip, clipIdx) => ({
      dataset: { timelineClipId: clip.id },
      getBoundingClientRect: () => ({
        left: 200 + clipIdx * 110,
        top: 100 + trackIdx * 28,
        width: 95,
        height: 24,
      }),
    })),
  );

  const container: MarqueeContainerLike = {
    scrollLeft: 0,
    scrollTop: 0,
    getBoundingClientRect: () => {
      if (isMoving) perMoveRectReads += 1;
      return { left: 176, top: 80, width: LANE_WIDTH_PX, height: 260 };
    },
    querySelectorAll: () => clipNodes,
  };

  const startMs = performance.now();

  if (mode === "baseline") {
    const { containerRect, clipRects } = snapshotMarqueeClipRects(container);
    let lastSelection: string[] = [];
    let draft: MarqueeDraft = {
      originX: 200 - containerRect.left,
      originY: 100 - containerRect.top,
      curX: 200 - containerRect.left,
      curY: 100 - containerRect.top,
      additive: false,
      baseIds: [],
      active: false,
    };

    isMoving = true;
    for (let moveIdx = 1; moveIdx <= POINTER_MOVES_PER_SEC; moveIdx++) {
      const clientX = 200 + moveIdx * 3;
      const clientY = 100 + moveIdx * 0.8;
      const rect = container.getBoundingClientRect();
      const x = clientX - rect.left + container.scrollLeft;
      const y = clientY - rect.top + container.scrollTop;
      const active = draft.active || Math.hypot(x - draft.originX, y - draft.originY) > 4;
      draft = { ...draft, curX: x, curY: y, active };
      marqueeCommits += 1;
      if (active) {
        const next = computeNextMarqueeSelection(
          clipRects,
          {
            x: draft.originX,
            y: draft.originY,
            width: draft.curX - draft.originX,
            height: draft.curY - draft.originY,
          },
          draft.additive,
          draft.baseIds,
          lastSelection,
        );
        if (next) lastSelection = next.ids;
      }
    }
    isMoving = false;

    return {
      marqueeCommits,
      perMoveRectReads,
      selectedCount: lastSelection.length,
      elapsedMs: performance.now() - startMs,
    };
  }

  const raf = makeFakeRaf();
  let lastSelection: string[] = [];
  const controller = createMarqueeController({
    onMarqueeEmit: (draft) => {
      marqueeCommits += 1;
      if (draft.active) {
        const next = computeNextMarqueeSelection(
          controller.getClipRects(),
          {
            x: draft.originX,
            y: draft.originY,
            width: draft.curX - draft.originX,
            height: draft.curY - draft.originY,
          },
          draft.additive,
          draft.baseIds,
          lastSelection,
        );
        if (next) lastSelection = next.ids;
      }
    },
    onMarqueeClear: () => {},
    schedulers: raf.schedulers,
  });

  controller.begin(container, 200, 100, false, []);
  isMoving = true;
  for (let moveIdx = 1; moveIdx <= POINTER_MOVES_PER_SEC; moveIdx++) {
    const clientX = 200 + moveIdx * 3;
    const clientY = 100 + moveIdx * 0.8;
    controller.move(clientX, clientY, container.scrollLeft, container.scrollTop);
    if (moveIdx % MOVES_PER_FRAME === 0) {
      raf.runFrame();
    }
  }
  isMoving = false;
  controller.finish();

  return {
    marqueeCommits,
    perMoveRectReads,
    selectedCount: lastSelection.length,
    elapsedMs: performance.now() - startMs,
  };
}

function main() {
  const baselineTrim = runTrimRightBenchmark("baseline");
  const optimizedTrim = runTrimRightBenchmark("optimized");
  const baselineMarquee = runMarqueeBenchmark("baseline");
  const optimizedMarquee = runMarqueeBenchmark("optimized");

  const trimCommitReduction =
    baselineTrim.previewCommits / Math.max(1, optimizedTrim.previewCommits);
  const marqueeCommitReduction =
    baselineMarquee.marqueeCommits / Math.max(1, optimizedMarquee.marqueeCommits);

  console.log(
    `=== Timeline Pointer Benchmark (${TRACK_COUNT} tracks, ${CLIP_COUNT} clips, ${POINTER_MOVES_PER_SEC} moves/sec @ ${FRAMES_PER_SEC}fps) ===`,
  );
  console.table({
    "Trim-Right - Baseline": {
      previewCommits: baselineTrim.previewCommits,
      linearScanSteps: baselineTrim.linearScanSteps,
      finalDur: baselineTrim.finalDur,
      elapsedMs: Number(baselineTrim.elapsedMs.toFixed(3)),
    },
    "Trim-Right - Optimized": {
      previewCommits: optimizedTrim.previewCommits,
      linearScanSteps: optimizedTrim.linearScanSteps,
      finalDur: optimizedTrim.finalDur,
      elapsedMs: Number(optimizedTrim.elapsedMs.toFixed(3)),
    },
    "Marquee - Baseline": {
      marqueeCommits: baselineMarquee.marqueeCommits,
      perMoveRectReads: baselineMarquee.perMoveRectReads,
      selectedCount: baselineMarquee.selectedCount,
      elapsedMs: Number(baselineMarquee.elapsedMs.toFixed(3)),
    },
    "Marquee - Optimized": {
      marqueeCommits: optimizedMarquee.marqueeCommits,
      perMoveRectReads: optimizedMarquee.perMoveRectReads,
      selectedCount: optimizedMarquee.selectedCount,
      elapsedMs: Number(optimizedMarquee.elapsedMs.toFixed(3)),
    },
  });
  console.log(
    `Drag preview commit reduction: ${trimCommitReduction.toFixed(2)}x (target >= 4.00x)`,
  );
  console.log(
    `Marquee commit reduction: ${marqueeCommitReduction.toFixed(2)}x (target >= 4.00x)`,
  );

  assert.equal(
    optimizedTrim.finalDur,
    baselineTrim.finalDur,
    "Optimized trim-right must match exact final duration",
  );
  assert.ok(
    trimCommitReduction >= 4,
    `Expected >= 4x reduction in drag preview commits, got ${trimCommitReduction.toFixed(2)}x`,
  );
  assert.equal(
    optimizedTrim.linearScanSteps,
    0,
    "Expected zero linear tracks/clips scans per trim-right move",
  );
  assert.equal(
    optimizedMarquee.perMoveRectReads,
    0,
    "Expected zero per-move getBoundingClientRect calls during marquee drags",
  );
  assert.equal(
    optimizedMarquee.selectedCount,
    baselineMarquee.selectedCount,
    "Optimized marquee must select the exact same clips as baseline",
  );
  assert.ok(
    marqueeCommitReduction >= 4,
    `Expected >= 4x reduction in marquee commits, got ${marqueeCommitReduction.toFixed(2)}x`,
  );
}

main();
