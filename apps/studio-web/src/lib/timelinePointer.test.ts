import { describe, it } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import type { Clip, MediaAsset } from "@solaris/engine-client";
import {
  computeClipDragStep,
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
    assert.equal(previews.length, 1);

    // 4 raw pointer moves within a single animation frame (timelineSpan = 20s => 50px = 1s)
    const stepOpts = { timelineSpan: 20, snapEnabled: true, unlockedSelectedClips: [] };
    controller.move(110, stepOpts); // +0.2s -> 2.2
    controller.move(120, stepOpts); // +0.4s -> 2.4
    controller.move(130, stepOpts); // +0.6s -> 2.6
    controller.move(150, stepOpts); // +1.0s -> 3.0

    assert.equal(raf.pendingCount(), 1, "should schedule at most one rAF per frame");
    assert.equal(previews.length, 1, "should not commit synchronously before rAF");

    raf.runFrame();
    assert.equal(previews.length, 2, "should commit once on rAF");
    assert.equal(previews[1]?.curStart, 3);

    // Move again and release pointer before the next rAF fires
    controller.move(200, stepOpts); // +2.0s -> 4.0
    assert.equal(raf.pendingCount(), 1);
    const finalState = controller.finish();

    assert.equal(raf.pendingCount(), 0, "finish should cancel pending rAF");
    assert.equal(finalState?.curStart, 4, "finish should flush final pointer coordinates");
    assert.equal(previews[2]?.curStart, 4, "flush should emit final preview synchronously");
    assert.equal(previews[3], null, "finish should clear preview to null");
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
      [2, null],
    );

    // Verify unmount dispose cancels pending rAF without emitting
    controller.begin(makeDragPreview());
    controller.move(200, stepOpts);
    assert.equal(raf.pendingCount(), 1);
    controller.dispose();
    assert.equal(raf.pendingCount(), 0);
    raf.runFrame();
    assert.equal(controller.getCurrent(), null);
    assert.equal(previews.length, 3); // only begin's initial emit, no stale rAF emit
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

    // Tiny sub-grid movements (1px = 0.02s, snaps to 2.0s) must not schedule rAF
    assert.equal(controller.move(101, stepOpts), false);
    assert.equal(controller.move(102, stepOpts), false);
    assert.equal(raf.pendingCount(), 0);

    // Cross the 0.1s snap grid (5px = 0.1s -> 2.1s)
    assert.equal(controller.move(105, stepOpts), true);
    assert.equal(raf.pendingCount(), 1);
    raf.runFrame();
    assert.equal(previews.length, 2);
    assert.equal(previews[1]?.curStart, 2.1);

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
    assert.equal(previews.length, 2);
    assert.equal(previews[1]?.groupDeltaSec, -1);

    // Dragging further left stays clamped at -1s -> suppressed
    assert.equal(controller.move(50, stepOpts), false);
    assert.equal(controller.move(10, stepOpts), false);
    assert.equal(raf.pendingCount(), 0);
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
    assert.match(panelSource, /createMarqueeController/);
    assert.match(panelSource, /dragControllerRef\.current\?\.dispose\(\)/);
    assert.match(panelSource, /marqueeControllerRef\.current\?\.dispose\(\)/);
    assert.match(panelSource, /onPointerCancel=\{cancelLanePointer\}/);
    assert.match(panelSource, /onPointerCancel=\{onCancelClipDrag\}/);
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
