import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { describe, it } from "node:test";
import { fileURLToPath } from "node:url";
import {
  buildParallelGfxIndex,
  createCursorAnchorCache,
  deduplicateBatchCursorUpdates,
  selectChoreographyActorsToResolve,
  type AnchorDocumentLike,
  type AnchorElementLike,
  type AnchorRectLike,
  type AnchorWindowLike,
  type ResizeObserverEntryLike,
  type ResizeObserverLike,
} from "./cursorAnchorCache.ts";

interface MockElement extends AnchorElementLike {
  rect: AnchorRectLike;
  lane: MockElement | null;
  children: Set<MockElement>;
  getBoundingClientRectCalls: number;
  querySelectorCalls: number;
}

function makeRect(left: number, top: number, width: number, height: number): AnchorRectLike {
  return {
    left,
    top,
    right: left + width,
    bottom: top + height,
    width,
    height,
  };
}

function createMockElement(
  initialRect: AnchorRectLike,
  lane: MockElement | null = null,
): MockElement {
  const children = new Set<MockElement>();
  if (lane) children.add(lane);
  const el: MockElement = {
    isConnected: true,
    rect: initialRect,
    lane,
    children,
    getBoundingClientRectCalls: 0,
    querySelectorCalls: 0,
    getBoundingClientRect() {
      el.getBoundingClientRectCalls += 1;
      return { ...el.rect };
    },
    querySelector<E extends AnchorElementLike = AnchorElementLike>(selector: string): E | null {
      el.querySelectorCalls += 1;
      if (selector === "[data-timeline-lane]") {
        return el.lane as unknown as E | null;
      }
      return null;
    },
    contains(other: unknown) {
      if (other === el) return true;
      for (const child of el.children) {
        if (child === other || child.contains?.(other)) return true;
      }
      return false;
    },
  };
  return el;
}

function createMockDomEnv() {
  const anchorMap = new Map<string, MockElement>();
  let docQuerySelectorCalls = 0;

  const document: AnchorDocumentLike = {
    querySelector<E extends AnchorElementLike = AnchorElementLike>(selector: string): E | null {
      docQuerySelectorCalls += 1;
      const match = /^\[data-cursor-anchor="(.+)"\]$/.exec(selector);
      if (!match) return null;
      const key = match[1].replace(/\\(["\\])/g, "$1");
      const el = anchorMap.get(key) ?? null;
      return (el && el.isConnected ? el : null) as unknown as E | null;
    },
    documentElement: {},
    body: {},
  };

  const listeners = new Map<string, Set<(event?: { target?: unknown }) => void>>();
  const window: AnchorWindowLike & {
    dispatch(type: string, event?: { target?: unknown }): void;
    listenerCount(type: string): number;
  } = {
    innerWidth: 1440,
    innerHeight: 900,
    addEventListener(type, listener) {
      let set = listeners.get(type);
      if (!set) {
        set = new Set();
        listeners.set(type, set);
      }
      set.add(listener);
    },
    removeEventListener(type, listener) {
      listeners.get(type)?.delete(listener);
    },
    dispatch(type, event) {
      for (const fn of listeners.get(type) ?? []) {
        fn(event);
      }
    },
    listenerCount(type) {
      return listeners.get(type)?.size ?? 0;
    },
  };

  const observed = new Set<AnchorElementLike>();
  let observerCallbacks: Array<(entries: ReadonlyArray<ResizeObserverEntryLike>) => void> = [];
  let disconnectedCount = 0;

  class MockResizeObserver implements ResizeObserverLike {
    private readonly cb: (entries: ReadonlyArray<ResizeObserverEntryLike>) => void;
    constructor(cb: (entries: ReadonlyArray<ResizeObserverEntryLike>) => void) {
      this.cb = cb;
      observerCallbacks.push(cb);
    }
    observe(target: AnchorElementLike) {
      observed.add(target);
    }
    unobserve(target: AnchorElementLike) {
      observed.delete(target);
    }
    disconnect() {
      disconnectedCount += 1;
      observed.clear();
      observerCallbacks = observerCallbacks.filter((fn) => fn !== this.cb);
    }
  }

  let nextFrameId = 1;
  const rafQueue = new Map<number, () => void>();
  let cancelledFrames = 0;

  const schedulers = {
    requestFrame: (cb: () => void) => {
      const id = nextFrameId++;
      rafQueue.set(id, cb);
      return id;
    },
    cancelFrame: (id: number) => {
      if (rafQueue.delete(id)) {
        cancelledFrames += 1;
      }
    },
  };

  const runFrame = () => {
    const callbacks = Array.from(rafQueue.values());
    rafQueue.clear();
    for (const cb of callbacks) cb();
  };

  const triggerResize = (targets: AnchorElementLike[]) => {
    const entries = targets.map((target) => ({ target }));
    for (const cb of observerCallbacks) {
      cb(entries);
    }
  };

  const totalRectReads = () => {
    let total = 0;
    const seen = new Set<MockElement>();
    for (const el of anchorMap.values()) {
      if (!seen.has(el)) {
        seen.add(el);
        total += el.getBoundingClientRectCalls;
      }
      if (el.lane && !seen.has(el.lane)) {
        seen.add(el.lane);
        total += el.lane.getBoundingClientRectCalls;
      }
    }
    return total;
  };

  const totalQuerySelectorCalls = () => {
    let total = docQuerySelectorCalls;
    const seen = new Set<MockElement>();
    for (const el of anchorMap.values()) {
      if (!seen.has(el)) {
        seen.add(el);
        total += el.querySelectorCalls;
      }
    }
    return total;
  };

  return {
    anchorMap,
    document,
    window,
    ResizeObserver: MockResizeObserver,
    schedulers,
    runFrame,
    pendingRafCount: () => rafQueue.size,
    cancelledFrames: () => cancelledFrames,
    observed,
    disconnectedCount: () => disconnectedCount,
    triggerResize,
    totalRectReads,
    totalQuerySelectorCalls,
    resetCounters: () => {
      docQuerySelectorCalls = 0;
      for (const el of anchorMap.values()) {
        el.getBoundingClientRectCalls = 0;
        el.querySelectorCalls = 0;
        if (el.lane) {
          el.lane.getBoundingClientRectCalls = 0;
          el.lane.querySelectorCalls = 0;
        }
      }
    },
  };
}

describe("createCursorAnchorCache", () => {
  it("preserves exact fallback order, lane targeting, and coordinate math including @sec and jitter", () => {
    const env = createMockDomEnv();
    const laneG1 = createMockElement(makeRect(220, 620, 1000, 44));
    const trackG1 = createMockElement(makeRect(40, 620, 1180, 44), laneG1);
    const colorPanel = createMockElement(makeRect(980, 120, 420, 460));
    const timeline = createMockElement(makeRect(40, 560, 1360, 300));

    env.anchorMap.set("timeline.track.g1", trackG1);
    env.anchorMap.set("color.inspector", colorPanel);
    env.anchorMap.set("timeline", timeline);

    const cache = createCursorAnchorCache({
      document: env.document,
      window: env.window,
      ResizeObserver: env.ResizeObserver,
      schedulers: env.schedulers,
      random: () => 0.75,
    });

    // Exact @sec timecode positioning on timeline track lane
    const tcCoords = cache.resolveAnchorCoordinates("timeline.track.g1@6.50", 0.48, 24, false);
    assert.ok(tcCoords);
    // timelineSpan = max(12, ceil(24 + 2)) = 26, ratio = 6.5 / 26 = 0.25
    assert.equal(tcCoords.x, 220 + 1000 * 0.25);
    assert.equal(tcCoords.y, 620 + 44 * 0.45);

    // Exact @sec with microJitter (random=0.75 => +0.25 * 28 = +7, +0.25 * 10 = +2.5; y clamps at rect.bottom - 24 = 640)
    const tcJitterCoords = cache.resolveAnchorCoordinates("timeline.track.g1@6.50", 0.48, 24, true);
    assert.ok(tcJitterCoords);
    assert.equal(tcJitterCoords.x, 220 + 1000 * 0.25 + 7);
    assert.equal(tcJitterCoords.y, 640);

    // Two-segment prefix fallback (`color.inspector.wheels` -> `color.inspector`)
    const prefixCoords = cache.resolveAnchorCoordinates("color.inspector.wheels", 0.42, 24, false);
    assert.ok(prefixCoords);
    // spreadX = 420 * (0.1 + 0.42 * 0.6) = 147.84, maxX = min(1400 - 150, 1440 - 210) = 1230
    assert.equal(prefixCoords.x, 980 + 420 * (0.1 + 0.42 * 0.6));
    assert.equal(prefixCoords.y, 120 + 460 * 0.5);

    // Final `timeline` fallback when neither baseAnchor nor prefix exists
    const fallbackCoords = cache.resolveAnchorCoordinates("unknown.panel.sub", 0.5, 24, false);
    assert.ok(fallbackCoords);
    assert.equal(fallbackCoords.x, 40 + 1360 * (0.1 + 0.5 * 0.6));
    assert.equal(fallbackCoords.y, 560 + 300 * 0.5);

    // Fallback track with @sec must NOT use @sec timecode math because exact track did not match
    const missingTrackTc = cache.resolveAnchorCoordinates("timeline.track.missing@6.50", 0.5, 24, false);
    assert.ok(missingTrackTc);
    assert.equal(missingTrackTc.x, 40 + 1360 * (0.1 + 0.5 * 0.6));

    cache.dispose();
  });

  it("performs zero querySelector and zero getBoundingClientRect calls on warm cache hits", () => {
    const env = createMockDomEnv();
    const laneV1 = createMockElement(makeRect(220, 600, 1000, 44));
    const trackV1 = createMockElement(makeRect(40, 600, 1180, 44), laneV1);
    const stage = createMockElement(makeRect(100, 80, 800, 450));

    env.anchorMap.set("timeline.track.v1", trackV1);
    env.anchorMap.set("program.stage", stage);

    const cache = createCursorAnchorCache({
      document: env.document,
      window: env.window,
      ResizeObserver: env.ResizeObserver,
      schedulers: env.schedulers,
      random: () => 0.5,
    });

    // Cold lookups populate cache
    assert.ok(cache.resolveAnchorCoordinates("timeline.track.v1@3.0", 0.22, 24, false));
    assert.ok(cache.resolveAnchorCoordinates("program.stage", 0.56, 24, true));
    assert.equal(cache.getStats().cachedEntries, 2);
    assert.equal(cache.getStats().observedElements, 2);

    // Reset counters and run warm batch + choreography lookups
    env.resetCounters();
    for (let i = 0; i < 50; i++) {
      assert.ok(cache.resolveAnchorCoordinates(`timeline.track.v1@${(i % 10) + 1}`, 0.22, 24, true));
      assert.ok(cache.resolveAnchorCoordinates("program.stage", 0.56, 24, true));
    }

    assert.equal(env.totalQuerySelectorCalls(), 0);
    assert.equal(env.totalRectReads(), 0);

    cache.dispose();
  });

  it("coalesces ResizeObserver, scroll, and window resize invalidations into a single rAF measurement pass", () => {
    const env = createMockDomEnv();
    const timelineContainer = createMockElement(makeRect(40, 560, 1360, 300));
    const laneG1 = createMockElement(makeRect(220, 620, 1000, 44));
    const trackG1 = createMockElement(makeRect(40, 620, 1180, 44), laneG1);
    const stage = createMockElement(makeRect(100, 80, 800, 450));
    timelineContainer.children.add(trackG1);

    env.anchorMap.set("timeline.track.g1", trackG1);
    env.anchorMap.set("program.stage", stage);

    let refreshNotifications = 0;
    const cache = createCursorAnchorCache({
      document: env.document,
      window: env.window,
      ResizeObserver: env.ResizeObserver,
      schedulers: env.schedulers,
      random: () => 0.5,
      onGeometryRefresh: () => {
        refreshNotifications += 1;
      },
    });

    const initialG1 = cache.resolveAnchorCoordinates("timeline.track.g1@6.5", 0.48, 24, false);
    const initialStage = cache.resolveAnchorCoordinates("program.stage", 0.56, 24, false);
    assert.ok(initialG1 && initialStage);
    env.resetCounters();

    // Burst of scroll + ResizeObserver notifications in the same frame
    laneG1.rect = makeRect(220, 580, 1200, 44);
    env.window.dispatch("scroll", { target: timelineContainer });
    env.window.dispatch("scroll", { target: timelineContainer });
    env.triggerResize([laneG1]);
    env.triggerResize([laneG1]);

    // Still coalesced into a single rAF; zero synchronous layout reads during event burst
    assert.equal(env.pendingRafCount(), 1);
    assert.equal(env.totalRectReads(), 0);
    assert.equal(env.totalQuerySelectorCalls(), 0);

    // Run animation frame: only affected laneG1 is re-measured (stage was untouched)
    env.runFrame();
    assert.equal(env.pendingRafCount(), 0);
    assert.equal(laneG1.getBoundingClientRectCalls, 1);
    assert.equal(stage.getBoundingClientRectCalls, 0);
    assert.equal(env.totalQuerySelectorCalls(), 0);
    assert.equal(refreshNotifications, 1);

    const updatedG1 = cache.resolveAnchorCoordinates("timeline.track.g1@6.5", 0.48, 24, false);
    assert.ok(updatedG1);
    assert.equal(updatedG1.x, 220 + 1200 * 0.25);
    assert.equal(updatedG1.y, 580 + 44 * 0.45);

    // Window resize marks viewport + all cached anchors dirty and refreshes in one frame
    env.resetCounters();
    env.window.innerWidth = 1024;
    env.window.innerHeight = 768;
    stage.rect = makeRect(80, 70, 600, 400);
    env.window.dispatch("resize");
    env.window.dispatch("resize");
    assert.equal(env.pendingRafCount(), 1);
    assert.equal(env.totalRectReads(), 0);

    env.runFrame();
    assert.equal(laneG1.getBoundingClientRectCalls, 1);
    assert.equal(stage.getBoundingClientRectCalls, 1);
    assert.equal(refreshNotifications, 2);

    const updatedStage = cache.resolveAnchorCoordinates("program.stage", 0.56, 24, false);
    assert.ok(updatedStage);
    assert.equal(updatedStage.x, 80 + 600 * (0.1 + 0.56 * 0.6));
    assert.equal(updatedStage.y, 70 + 400 * 0.5);

    cache.dispose();
  });

  it("evicts disconnected track nodes and re-resolves cleanly on next lookup", () => {
    const env = createMockDomEnv();
    const laneOld = createMockElement(makeRect(220, 600, 1000, 44));
    const trackOld = createMockElement(makeRect(40, 600, 1180, 44), laneOld);
    env.anchorMap.set("timeline.track.g1", trackOld);

    const cache = createCursorAnchorCache({
      document: env.document,
      window: env.window,
      ResizeObserver: env.ResizeObserver,
      schedulers: env.schedulers,
      random: () => 0.5,
    });

    const first = cache.resolveAnchorCoordinates("timeline.track.g1@13", 0.5, 24, false);
    assert.ok(first);
    assert.equal(first.x, 220 + 1000 * 0.5);
    assert.equal(env.observed.has(laneOld), true);

    // Unmount old track and mount replacement track at a new offset
    trackOld.isConnected = false;
    laneOld.isConnected = false;
    const laneNew = createMockElement(makeRect(260, 700, 800, 44));
    const trackNew = createMockElement(makeRect(40, 700, 1020, 44), laneNew);
    env.anchorMap.set("timeline.track.g1", trackNew);

    const second = cache.resolveAnchorCoordinates("timeline.track.g1@13", 0.5, 24, false);
    assert.ok(second);
    assert.equal(second.x, 260 + 800 * 0.5);
    assert.equal(second.y, 700 + 44 * 0.45);
    assert.equal(env.observed.has(laneOld), false);
    assert.equal(env.observed.has(laneNew), true);

    cache.dispose();
  });

  it("degrades cleanly when ResizeObserver or requestAnimationFrame is unavailable and cleans up on dispose", () => {
    const env = createMockDomEnv();
    const stage = createMockElement(makeRect(100, 80, 800, 450));
    env.anchorMap.set("program.stage", stage);

    const cacheNoObsNoRaf = createCursorAnchorCache({
      document: env.document,
      window: env.window,
      ResizeObserver: null,
      schedulers: null,
      random: () => 0.5,
    });

    assert.ok(cacheNoObsNoRaf.resolveAnchorCoordinates("program.stage", 0.5, 24, false));
    stage.rect = makeRect(150, 90, 700, 400);
    // Without rAF, resize refreshes synchronously without throwing
    env.window.dispatch("resize");
    const afterResize = cacheNoObsNoRaf.resolveAnchorCoordinates("program.stage", 0.5, 24, false);
    assert.ok(afterResize);
    assert.equal(afterResize.x, 150 + 700 * (0.1 + 0.5 * 0.6));
    cacheNoObsNoRaf.dispose();
    assert.equal(env.window.listenerCount("resize"), 0);
    assert.equal(env.window.listenerCount("scroll"), 0);

    // Verify full cleanup when ResizeObserver + rAF are active
    const cacheFull = createCursorAnchorCache({
      document: env.document,
      window: env.window,
      ResizeObserver: env.ResizeObserver,
      schedulers: env.schedulers,
    });
    assert.ok(cacheFull.resolveAnchorCoordinates("program.stage", 0.5, 24, false));
    env.window.dispatch("resize");
    assert.equal(env.pendingRafCount(), 1);
    assert.equal(env.window.listenerCount("resize"), 1);
    assert.equal(env.window.listenerCount("scroll"), 1);

    cacheFull.dispose();
    assert.equal(env.pendingRafCount(), 0);
    assert.equal(env.cancelledFrames(), 1);
    assert.equal(env.disconnectedCount(), 1);
    assert.equal(env.window.listenerCount("resize"), 0);
    assert.equal(env.window.listenerCount("scroll"), 0);
    assert.equal(cacheFull.getStats().cachedEntries, 0);
  });
});

describe("Swarm cursor batch and choreography helpers", () => {
  it("deduplicates incoming batchUpdates by agentId keeping only the newest anchor", () => {
    const deduped = deduplicateBatchCursorUpdates([
      { agentId: "gfx-02", anchor: "timeline.track.g1@1.0", label: "step 1" },
      { agentId: "razor-01", anchor: "timeline.track.v1@2.0", label: "trim 1" },
      { agentId: "gfx-02", anchor: "timeline.track.g1@4.5", label: "step 2" },
      { agentId: "gfx-02", anchor: "timeline.track.g1@8.0", label: "step 3" },
      { agentId: "razor-01", anchor: "timeline.track.v1@5.0", label: "trim 2" },
    ]);

    assert.deepEqual(deduped, [
      { agentId: "gfx-02", anchor: "timeline.track.g1@8.0", label: "step 3" },
      { agentId: "razor-01", anchor: "timeline.track.v1@5.0", label: "trim 2" },
    ]);
  });

  it("pre-filters skipped choreography actors by 520ms recency and parallel gfx cursors", () => {
    const actors = [
      { agentId: "razor-01", role: "razor", anchors: ["timeline.track.v1"], xBias: 0.22, label: "trim" },
      { agentId: "gfx-01", role: "gfx", anchors: ["timeline.track.g1"], xBias: 0.48, label: "motion" },
      { agentId: "mix-01", role: "mix", anchors: ["timeline.track.a2"], xBias: 0.72, label: "duck" },
      { agentId: "grade-01", role: "grade", anchors: ["color.inspector"], xBias: 0.42, label: "grade" },
    ];
    const now = 10_000;
    const snapshot = {
      "razor-01": { lastUpdated: now - 200 }, // recent (<520ms) -> skip
      "gfx-02": { lastUpdated: now - 100 }, // parallel gfx -> suppresses gfx-01
      "mix-01": { lastUpdated: now - 800 }, // stale and drifted -> skip
    };
    const drifted = new Set(["mix-01"]);

    const selected = selectChoreographyActorsToResolve(actors, snapshot, drifted, now, 520);
    assert.deepEqual(
      selected.map((a) => a.agentId),
      ["grade-01"],
    );

    // Without parallel gfx-02, gfx-01 is eligible
    const gfxOnlyIndex = buildParallelGfxIndex({ "gfx-01": { lastUpdated: now } });
    assert.equal(gfxOnlyIndex.hasParallelGfxFor("gfx-01"), false);
    assert.equal(gfxOnlyIndex.hasParallelGfxFor("gfx-02"), true);
  });
});

describe("SwarmCursorLayer regression guard", () => {
  it("prevents reverting to uncached querySelector/getBoundingClientRect, O(A*C) scan, or unconditional idle timer", () => {
    const dir = path.dirname(fileURLToPath(import.meta.url));
    const source = fs.readFileSync(
      path.resolve(dir, "../components/studio/SwarmCursorLayer.tsx"),
      "utf8",
    );

    assert.equal(
      source.includes("createCursorAnchorCache"),
      true,
      "SwarmCursorLayer must use createCursorAnchorCache",
    );
    assert.equal(
      source.includes("document.querySelector"),
      false,
      "SwarmCursorLayer must not call uncached document.querySelector directly",
    );
    assert.equal(
      source.includes("getBoundingClientRect"),
      false,
      "SwarmCursorLayer must not call uncached getBoundingClientRect directly",
    );
    assert.equal(
      source.includes("Object.keys(next).some"),
      false,
      "SwarmCursorLayer must not perform O(A * C) Object.keys(next).some scans",
    );
    assert.equal(
      source.includes("deduplicateBatchCursorUpdates"),
      true,
      "SwarmCursorLayer must deduplicate incoming batchUpdates by agentId",
    );
    assert.equal(
      source.includes("if (!hasActiveCursors) return;"),
      true,
      "SwarmCursorLayer must pause the 1200ms idle pruning interval when cursors is empty",
    );
  });
});
