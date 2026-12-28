import { describe, it } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import type { Clip, MediaAsset } from "@solaris/engine-client";
import {
  CLIP_DRAG_ACTIVATION_THRESHOLD_PX,
  PLAYHEAD_SCRUB_VERTICAL_ABORT_PX,
  computeClipDragStep,
  computeClipMaxDurationSec,
  createClipDragController,
  createMarqueeController,
  createPlayheadScrubController,
  type ClipDragPreview,
  type MarqueeDraft,
} from "./timelinePointer.ts";
import {
  computeNextMarqueeSelection,
  snapshotMarqueeClipRects,
  type MarqueeContainerLike,
} from "./timelineSelection.ts";

function makeFakeRaf() {
  let nextId = 1;
  const callbacks = new Map<number, () => void>();
  const cancelled: number[] = [];
  return {
    schedulers: {
      requestFrame: (cb: () => void) => {
        const id = nextId++;
        callbacks.set(id, cb);
        return id;
      },
      cancelFrame: (id: number) => {
        cancelled.push(id);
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
    pendingCount: () => callbacks.size,
    cancelled,
  };
}

function makeMediaClip(
  id: string,
  mediaId: string,
  startSec: number,
  durationSec: number,
  sourceInSec = 0,
): Clip {
  return {
    id,
    label: id,
    start_sec: startSec,
    duration_sec: durationSec,
    source_in_sec: sourceInSec,
    transform: { x: 0, y: 0, scale: 1, rotation_deg: 0, opacity: 1, smart_reframe: null },
    audio: {
      gain_db: 0,
      ducking_enabled: false,
      duck_target_db: -18,
      fade_in_sec: 0,
      fade_out_sec: 0,
    },
    payload: { kind: "media", media_id: mediaId },
  };
}

function makeMediaAsset(
  id: string,
  kind: "video" | "audio" | "image",
  durationSec: number,
): MediaAsset {
  return {
    id,
    name: `${id}.mp4`,
    kind,
    role_hint: kind === "audio" ? "voice" : "a_roll",
    source_path: `/tmp/${id}`,
    intelligence: {
      duration_sec: durationSec,
      width: 1920,
      height: 1080,
      fps: 30,
      has_audio: true,
      waveform_peaks: [],
      transcript: [],
      beats_sec: [],
      energy_curve: [],
      silence_ranges: [],
    },
  } as unknown as MediaAsset;
}

function makeDragPreview(
  overrides: Partial<ClipDragPreview> = {},
): ClipDragPreview {
  return {
    trackId: "v1",
    clipId: "c1",
    mode: "move",
    originX: 100,
    laneWidth: 1000,
    origStart: 2,
    origDur: 3,
    origSourceIn: 1,
    maxDur: Infinity,
    curStart: 2,
    curDur: 3,
    curSourceIn: 1,
    groupDeltaSec: 0,
    groupMoved: false,
    active: false,
    ...overrides,
  };
}

describe("createClipDragController", () => {
  it("coalesces burst pointer moves to one commit per frame and flushes final coordinates on pointerup", () => {
    const raf = makeFakeRaf();
    const previews: Array<ClipDragPreview | null> = [];
    const controller = createClipDragController({
      onPreviewChange: (p) => previews.push(p),
      schedulers: raf.schedulers,
    });

    controller.begin(makeDragPreview({ originX: 100, laneWidth: 1000, origStart: 2, curStart: 2 }));
    assert.equal(previews.length, 0, "pointerdown must not mutate preview state before drag threshold");

    // 4 raw pointer moves within a single animation frame (timelineSpan = 20s => 50px = 1s)
    const stepOpts = { timelineSpan: 20, snapEnabled: true, unlockedSelectedClips: [] };
    controller.move(110, stepOpts); // +0.2s -> 2.2
    controller.move(120, stepOpts); // +0.4s -> 2.4
    controller.move(130, stepOpts); // +0.6s -> 2.6
    controller.move(150, stepOpts); // +1.0s -> 3.0

    assert.equal(raf.pendingCount(), 1, "should schedule at most one rAF per frame");
    assert.equal(previews.length, 0, "should not commit synchronously before rAF");

    raf.runFrame();
    assert.equal(previews.length, 1, "should commit once on rAF");
    assert.equal(previews[0]?.active, true);
    assert.equal(previews[0]?.curStart, 3);

    // Move again and release pointer before the next rAF fires
    controller.move(200, stepOpts); // +2.0s -> 4.0
    assert.equal(raf.pendingCount(), 1);
    const finalState = controller.finish();

    assert.equal(raf.pendingCount(), 0, "finish should cancel pending rAF");
    assert.equal(finalState?.active, true);
    assert.equal(finalState?.curStart, 4, "finish should flush final pointer coordinates");
    assert.equal(previews[1]?.curStart, 4, "flush should emit final preview synchronously");
    assert.equal(previews[2], null, "finish should clear preview to null");
  });

  it("does not activate drag for micro-movements within threshold so taps resolve on up-event", () => {
    const raf = makeFakeRaf();
    const previews: Array<ClipDragPreview | null> = [];
    const controller = createClipDragController({
      onPreviewChange: (p) => previews.push(p),
      schedulers: raf.schedulers,
    });

    const stepOpts = { timelineSpan: 20, snapEnabled: false, unlockedSelectedClips: [] };
    controller.begin(makeDragPreview({ originX: 100, laneWidth: 1000, origStart: 2, curStart: 2 }));

    // Movements within 4px threshold must not activate drag even with snap disabled
    assert.equal(controller.move(102, stepOpts), false);
    assert.equal(controller.move(100 + CLIP_DRAG_ACTIVATION_THRESHOLD_PX, stepOpts), false);
    assert.equal(controller.move(100 - CLIP_DRAG_ACTIVATION_THRESHOLD_PX, stepOpts), false);
    assert.equal(raf.pendingCount(), 0);
    assert.equal(previews.length, 0);

    const tapFinal = controller.finish();
    assert.equal(tapFinal?.active, false, "micro-movement release stays inactive for click selection");
    assert.equal(tapFinal?.curStart, 2);
    assert.equal(previews.length, 0, "tap without drag emits zero preview state updates");
  });

  it("cancels pending frames without emitting on pointercancel and dispose", () => {
    const raf = makeFakeRaf();
    const previews: Array<ClipDragPreview | null> = [];
    const controller = createClipDragController({
      onPreviewChange: (p) => previews.push(p),
      schedulers: raf.schedulers,
    });

    const stepOpts = { timelineSpan: 20, snapEnabled: true, unlockedSelectedClips: [] };
    controller.begin(makeDragPreview());
    controller.move(150, stepOpts);
    assert.equal(raf.pendingCount(), 1);

    const cancelled = controller.cancel();
    assert.equal(cancelled, true);
    assert.equal(raf.pendingCount(), 0);
    assert.equal(raf.cancelled.length, 1);
    assert.equal(controller.getCurrent(), null);

    // Firing frame after cancel must not emit stale preview
    raf.runFrame();
    assert.deepEqual(
      previews.map((p) => p?.curStart ?? null),
      [null],
    );

    // Verify unmount dispose cancels pending rAF without emitting
    controller.begin(makeDragPreview());
    controller.move(200, stepOpts);
    assert.equal(raf.pendingCount(), 1);
    controller.dispose();
    assert.equal(raf.pendingCount(), 0);
    raf.runFrame();
    assert.equal(controller.getCurrent(), null);
    assert.equal(previews.length, 1);
  });

  it("suppresses duplicate state updates when snapped values do not change", () => {
    const raf = makeFakeRaf();
    const previews: Array<ClipDragPreview | null> = [];
    const controller = createClipDragController({
      onPreviewChange: (p) => previews.push(p),
      schedulers: raf.schedulers,
    });

    const stepOpts = { timelineSpan: 20, snapEnabled: true, unlockedSelectedClips: [] };
    controller.begin(makeDragPreview({ originX: 100, laneWidth: 1000, origStart: 2, curStart: 2 }));

    // Tiny sub-threshold movements (1px..4px) must not schedule rAF
    assert.equal(controller.move(101, stepOpts), false);
    assert.equal(controller.move(102, stepOpts), false);
    assert.equal(raf.pendingCount(), 0);

    // Cross the 4px threshold and 0.1s snap grid (5px = 0.1s -> 2.1s)
    assert.equal(controller.move(105, stepOpts), true);
    assert.equal(raf.pendingCount(), 1);
    raf.runFrame();
    assert.equal(previews.length, 1);
    assert.equal(previews[0]?.curStart, 2.1);

    // Further movements within the same 2.1s snap bucket do not schedule
    assert.equal(controller.move(106, stepOpts), false);
    assert.equal(controller.move(104, stepOpts), false);
    assert.equal(raf.pendingCount(), 0);
  });

  it("suppresses duplicate group-move updates when snapped clamped delta is unchanged", () => {
    const raf = makeFakeRaf();
    const previews: Array<ClipDragPreview | null> = [];
    const controller = createClipDragController({
      onPreviewChange: (p) => previews.push(p),
      schedulers: raf.schedulers,
    });

    const stepOpts = {
      timelineSpan: 20,
      snapEnabled: true,
      unlockedSelectedClips: [{ start_sec: 1 }, { start_sec: 4 }],
    };
    controller.begin(makeDragPreview({ mode: "group-move", originX: 200, laneWidth: 1000 }));

    // Drag left past 0 -> clamps to -1s
    assert.equal(controller.move(100, stepOpts), true); // -2s -> clamped -1s
    raf.runFrame();
    assert.equal(previews.length, 1);
    assert.equal(previews[0]?.groupDeltaSec, -1);

    // Dragging further left stays clamped at -1s -> suppressed
    assert.equal(controller.move(50, stepOpts), false);
    assert.equal(controller.move(10, stepOpts), false);
    assert.equal(raf.pendingCount(), 0);
  });
});

describe("createPlayheadScrubController", () => {
  const rulerRect = { left: 100, top: 500, width: 1000, height: 24 };

  it("defers seek on pointerdown and commits on pointerup inside the vertical tolerance band", () => {
    const raf = makeFakeRaf();
    const previewTimes: number[] = [];
    const controller = createPlayheadScrubController({
      onPreviewTime: (sec) => previewTimes.push(sec),
      schedulers: raf.schedulers,
    });

    assert.equal(controller.begin(rulerRect, 2.5, 600, 512, 20), true);
    assert.equal(previewTimes.length, 0, "pointerdown must not emit preview or seek");
    assert.equal(controller.isActive(), true);
    assert.equal(controller.isScrubbing(), false);

    // Micro-movement stays below 4px threshold
    assert.equal(controller.move(602, 512), false);
    assert.equal(raf.pendingCount(), 0);

    // Releasing inside the ruler commits seek to the release timestamp
    const result = controller.finish(600, 512);
    assert.deepEqual(result, {
      committed: true,
      aborted: false,
      initialTimeSec: 2.5,
      finalTimeSec: 10,
      wasScrubbing: false,
    });
    assert.equal(controller.isActive(), false);
  });

  it("coalesces horizontal scrub preview to one update per frame and aborts when released outside vertical band", () => {
    const raf = makeFakeRaf();
    const previewTimes: number[] = [];
    const controller = createPlayheadScrubController({
      onPreviewTime: (sec) => previewTimes.push(sec),
      schedulers: raf.schedulers,
    });

    controller.begin(rulerRect, 3, 200, 512, 20);
    // Burst horizontal moves beyond 4px threshold
    controller.move(250, 512);
    controller.move(350, 512);
    controller.move(600, 512); // (600-100)/1000 * 20 = 10s
    assert.equal(controller.isScrubbing(), true);
    assert.equal(raf.pendingCount(), 1, "should coalesce to one rAF per frame");
    raf.runFrame();
    assert.deepEqual(previewTimes, [10]);

    // Drag outside vertical abort band -> previews initial time (3s)
    const outsideY = rulerRect.top - PLAYHEAD_SCRUB_VERTICAL_ABORT_PX - 10;
    assert.equal(controller.move(700, outsideY), true);
    raf.runFrame();
    assert.deepEqual(previewTimes, [10, 3]);

    // Release outside vertical band -> aborts without committing seek
    const result = controller.finish(700, outsideY);
    assert.deepEqual(result, {
      committed: false,
      aborted: true,
      initialTimeSec: 3,
      finalTimeSec: 3,
      wasScrubbing: true,
    });
  });

  it("cancels pending frames and returns initial time on cancel (pointercancel / Escape)", () => {
    const raf = makeFakeRaf();
    const previewTimes: number[] = [];
    const controller = createPlayheadScrubController({
      onPreviewTime: (sec) => previewTimes.push(sec),
      schedulers: raf.schedulers,
    });

    controller.begin(rulerRect, 4.25, 200, 512, 20);
    controller.move(500, 512);
    assert.equal(raf.pendingCount(), 1);

    const restored = controller.cancel();
    assert.equal(restored, 4.25);
    assert.equal(raf.pendingCount(), 0);
    assert.equal(controller.isActive(), false);
    raf.runFrame();
    assert.equal(previewTimes.length, 0, "cancelled scrub must not emit stale preview");
  });
});

describe("trim-right precomputed media duration bounds", () => {
  it("computes maxDur once from media asset duration minus source_in_sec and clamps trim-right", () => {
    const clip = makeMediaClip("c1", "m1", 2, 3, 1.5);
    const mediaById = new Map<string, MediaAsset>([
      ["m1", makeMediaAsset("m1", "video", 6.0)],
    ]);

    const maxDur = computeClipMaxDurationSec(clip, mediaById);
    assert.equal(maxDur, 4.5);

    const initial = makeDragPreview({
      mode: "trim-right",
      originX: 100,
      laneWidth: 1000,
      origStart: clip.start_sec,
      origDur: clip.duration_sec,
      origSourceIn: clip.source_in_sec,
      curStart: clip.start_sec,
      curDur: clip.duration_sec,
      curSourceIn: clip.source_in_sec,
      maxDur,
    });

    // Attempt to trim +5s (would be 8s duration), must clamp to 4.5s
    const { next, changed } = computeClipDragStep(initial, 350, {
      timelineSpan: 20,
      snapEnabled: true,
      unlockedSelectedClips: [],
    });
    assert.equal(changed, true);
    assert.equal(next.curDur, 4.5);

    // Attempt to trim even further right stays clamped at 4.5s and reports unchanged
    const second = computeClipDragStep(next, 500, {
      timelineSpan: 20,
      snapEnabled: true,
      unlockedSelectedClips: [],
    });
    assert.equal(second.changed, false);
    assert.equal(second.next.curDur, 4.5);

    // Attempt to trim below minimum 0.15s clamps to 0.15s
    const minTrim = computeClipDragStep(initial, -100, {
      timelineSpan: 20,
      snapEnabled: true,
      unlockedSelectedClips: [],
    });
    assert.equal(minTrim.next.curDur, 0.15);
  });

  it("returns Infinity for images and non-media clips", () => {
    const imgClip = makeMediaClip("c-img", "img1", 0, 4, 0);
    const mediaById = new Map<string, MediaAsset>([
      ["img1", makeMediaAsset("img1", "image", 0)],
    ]);
    assert.equal(computeClipMaxDurationSec(imgClip, mediaById), Infinity);
  });
});

describe("createMarqueeController", () => {
  it("performs zero getBoundingClientRect calls on move and matches snapshotMarqueeClipRects hit testing", () => {
    const raf = makeFakeRaf();
    let containerRectReads = 0;
    let clipRectReads = 0;

    const container: MarqueeContainerLike = {
      scrollLeft: 0,
      scrollTop: 0,
      getBoundingClientRect: () => {
        containerRectReads += 1;
        return { left: 100, top: 200, width: 800, height: 300 };
      },
      querySelectorAll: () => [
        {
          dataset: { timelineClipId: "c1" },
          getBoundingClientRect: () => {
            clipRectReads += 1;
            return { left: 150, top: 220, width: 100, height: 24 };
          },
        },
        {
          dataset: { timelineClipId: "c2" },
          getBoundingClientRect: () => {
            clipRectReads += 1;
            return { left: 320, top: 260, width: 120, height: 24 };
          },
        },
      ],
    };

    // Baseline snapshot for equivalence verification
    const expectedSnapshot = snapshotMarqueeClipRects(container);
    containerRectReads = 0;
    clipRectReads = 0;

    const emittedDrafts: MarqueeDraft[] = [];
    let cleared = 0;
    let lastSelection: string[] = [];
    const selectionUpdates: string[][] = [];

    const controller = createMarqueeController({
      onMarqueeEmit: (draft) => {
        emittedDrafts.push(draft);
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
          if (next) {
            lastSelection = next.ids;
            selectionUpdates.push(next.ids);
          }
        }
      },
      onMarqueeClear: () => {
        cleared += 1;
      },
      schedulers: raf.schedulers,
    });

    controller.begin(container, 140, 210, false, []);
    assert.equal(containerRectReads, 1, "begin snapshots containerRect once");
    assert.equal(clipRectReads, 2, "begin snapshots clipRects once");
    assert.deepEqual(controller.getClipRects(), expectedSnapshot.clipRects);

    // Simulate 10 pointer moves including a horizontal scroll mid-drag
    for (let i = 1; i <= 10; i++) {
      controller.move(140 + i * 20, 210 + i * 6, 40, 0);
    }
    assert.equal(containerRectReads, 1, "move must perform zero getBoundingClientRect calls");
    assert.equal(clipRectReads, 2, "move must perform zero clip getBoundingClientRect calls");
    assert.equal(raf.pendingCount(), 1, "moves coalesce into one animation frame");

    // Flush on pointerup without running rAF first
    const finalDraft = controller.finish();
    assert.equal(finalDraft?.active, true);
    assert.equal(cleared, 1);
    assert.equal(emittedDrafts.length, 1);
    // Final box: origin (40, 10) -> cur (140 + 200 - 100 + 40 = 280, 210 + 60 - 200 = 70)
    // c1 is at (50..150, 20..44) => hit; c2 is at (220..340, 60..84) => hit
    assert.deepEqual(lastSelection, ["c1", "c2"]);
    assert.deepEqual(selectionUpdates, [["c1", "c2"]]);
  });

  it("preserves click-to-seek when drag distance stays within 4px and cancels cleanly on pointercancel", () => {
    const raf = makeFakeRaf();
    const container: MarqueeContainerLike = {
      scrollLeft: 0,
      scrollTop: 0,
      getBoundingClientRect: () => ({ left: 0, top: 0, width: 500, height: 200 }),
      querySelectorAll: () => [],
    };
    const emitted: MarqueeDraft[] = [];
    const controller = createMarqueeController({
      onMarqueeEmit: (d) => emitted.push(d),
      onMarqueeClear: () => {},
      schedulers: raf.schedulers,
    });

    controller.begin(container, 100, 50, false, []);
    controller.move(102, 52, 0, 0); // hypot(2, 2) = 2.83 <= 4
    const finalClick = controller.finish();
    assert.equal(finalClick?.active, false, "small pointer movement stays inactive for click-to-seek");
    assert.equal(emitted.length, 0);

    // pointercancel drops pending marquee frame without emitting
    controller.begin(container, 100, 50, false, []);
    controller.move(180, 120, 0, 0);
    assert.equal(raf.pendingCount(), 1);
    controller.cancel();
    assert.equal(raf.pendingCount(), 0);
    raf.runFrame();
    assert.equal(emitted.length, 0);
  });
});

describe("TimelinePanel optimization regression guards", () => {
  const __dirname = path.dirname(fileURLToPath(import.meta.url));
  const panelPath = path.resolve(__dirname, "../components/studio/TimelinePanel.tsx");
  const panelSource = fs.readFileSync(panelPath, "utf8");

  it("uses rAF-coalesced controllers and cancels on pointercancel and unmount", () => {
    assert.match(panelSource, /createClipDragController/);
    assert.match(panelSource, /createPlayheadScrubController/);
    assert.match(panelSource, /createMarqueeController/);
    assert.match(panelSource, /dragControllerRef\.current\?\.dispose\(\)/);
    assert.match(panelSource, /playheadScrubControllerRef\.current\?\.dispose\(\)/);
    assert.match(panelSource, /marqueeControllerRef\.current\?\.dispose\(\)/);
    assert.match(panelSource, /onPointerCancel=\{cancelLanePointer\}/);
    assert.match(panelSource, /onPointerCancel=\{onCancelClipDrag\}/);
    assert.match(panelSource, /onPointerUp=\{finishPlayheadScrub\}/);
    assert.match(panelSource, /onPointerCancel=\{cancelPlayheadScrub\}/);

    const beginClipDragMatch = panelSource.match(
      /const beginClipDrag = useCallback\([\s\S]*?\n\s*\);/,
    );
    assert.ok(beginClipDragMatch, "expected beginClipDrag callback");
    assert.doesNotMatch(
      beginClipDragMatch[0],
      /emitSelection\(/,
      "beginClipDrag must not mutate clip selection on pointerdown",
    );
  });

  it("does not perform linear tracks.find scans in updateClipDrag or getBoundingClientRect in updateLanePointerMove", () => {
    assert.doesNotMatch(panelSource, /tracks\.find\(\(t\) => t\.id === st\.trackId\)/);
    const laneMoveMatch = panelSource.match(
      /const updateLanePointerMove = useCallback\([\s\S]*?\n\s*\);/,
    );
    assert.ok(laneMoveMatch, "expected updateLanePointerMove callback");
    assert.doesNotMatch(laneMoveMatch[0], /getBoundingClientRect/);
  });

  it("memoizes TimelineClipItem and renders a single memoized TimelineGridlinesLayer", () => {
    assert.match(panelSource, /const TimelineClipItem = memo\(/);
    assert.match(panelSource, /const TimelineGridlinesLayer = memo\(/);
    assert.match(panelSource, /<TimelineGridlinesLayer ticks=\{rulerTicks\} zoom=\{zoom\} \/>/);
    // Ensure rulerTicks.map is not duplicated inside track lanes (only once in timecode ruler)
    const rulerTickMaps = panelSource.match(/rulerTicks\.map\(/g) ?? [];
    assert.equal(
      rulerTickMaps.length,
      1,
      `expected rulerTicks.map only once (in ruler), found ${rulerTickMaps.length}`,
    );
  });

  it("uses a single compositor TimelinePlayheadOverlay with ResizeObserver pixel transforms and gated ARIA updates", () => {
    assert.doesNotMatch(
      panelSource,
      /--playhead-pct/,
      "TimelinePanel must not mutate or reference --playhead-pct",
    );
    assert.match(panelSource, /const TimelinePlayheadOverlay = memo\(/);
    assert.match(
      panelSource,
      /<TimelinePlayheadOverlay zoom=\{zoom\} lineRef=\{tracksPlayheadRef\} \/>/,
    );
    assert.match(panelSource, /new ResizeObserver\(/);
    assert.match(panelSource, /formatPlayheadTransform/);
    assert.match(panelSource, /shouldSyncPlayheadAria/);
    assert.match(panelSource, /will-change-transform/);

    // Ensure no playhead line is rendered inside visibleTracks.map
    const visibleTracksMapMatch = panelSource.match(
      /visibleTracks\.map\([\s\S]*?<TimelineGridlinesLayer/,
    );
    assert.ok(visibleTracksMapMatch, "expected visibleTracks.map block before TimelineGridlinesLayer");
    assert.doesNotMatch(
      visibleTracksMapMatch[0],
      /data-timeline-playhead-line|Playhead Line|bg-laranja-criacao shadow-\[0_0_8px_rgba\(240,90,0,0\.85\)\]/,
      "must not render per-track playhead lines inside visibleTracks.map",
    );

    // Ensure applyPlayheadTransform performs no layout reads (getBoundingClientRect / clientWidth)
    const transformCbMatch = panelSource.match(
      /const applyPlayheadTransform = useCallback\([\s\S]*?\n\s*\);/,
    );
    assert.ok(transformCbMatch, "expected applyPlayheadTransform callback");
    assert.doesNotMatch(transformCbMatch[0], /getBoundingClientRect|clientWidth|offsetWidth/);
  });
});
