import assert from "node:assert/strict";
import { performance } from "node:perf_hooks";
import {
  createCursorAnchorCache,
  deduplicateBatchCursorUpdates,
  selectChoreographyActorsToResolve,
  type AnchorDocumentLike,
  type AnchorElementLike,
  type AnchorRectLike,
  type AnchorWindowLike,
  type ChoreographyActorSpec,
  type ResizeObserverEntryLike,
  type ResizeObserverLike,
} from "./cursorAnchorCache.ts";

const EVENTS_PER_BATCH = 24;
const WS_BATCH_COUNT = 5;
const CHOREOGRAPHY_TICKS = 10;

const ACTORS: ChoreographyActorSpec[] = [
  { agentId: "razor-01", role: "razor", anchors: ["timeline.track.v1"], xBias: 0.22, label: "trimming breath" },
  { agentId: "caps-01", role: "caps", anchors: ["timeline.track.t1", "captions.inspector"], xBias: 0.36, label: "syncing captions" },
  { agentId: "grade-01", role: "grade", anchors: ["color.inspector", "scopes.panel"], xBias: 0.42, label: "balancing grade" },
  { agentId: "gfx-01", role: "gfx", anchors: ["timeline.track.g1", "timeline.track.t2"], xBias: 0.48, label: "crafting motion" },
  { agentId: "inspector-01", role: "inspector", anchors: ["program.stage", "timeline.track.g1"], xBias: 0.56, label: "inspecting QA 80+" },
  { agentId: "broll-01", role: "b_roll", anchors: ["timeline.track.v2", "media.pool"], xBias: 0.62, label: "syncing insert" },
  { agentId: "mix-01", role: "mix", anchors: ["timeline.track.a2", "audio.mixer"], xBias: 0.72, label: "ducking -18 dB" },
];

const ACTIVE_CURSORS = [
  { agentId: "gfx-02", anchor: "timeline.track.g1@2.50" },
  { agentId: "gfx-03", anchor: "timeline.track.g1@6.20" },
  { agentId: "gfx-04", anchor: "timeline.track.g1@10.00" },
  { agentId: "razor-01", anchor: "timeline.track.v1@3.10" },
  { agentId: "caps-01", anchor: "timeline.track.t1@4.80" },
  { agentId: "grade-01", anchor: "color.inspector" },
  { agentId: "broll-01", anchor: "timeline.track.v2@8.40" },
  { agentId: "mix-01", anchor: "timeline.track.a2@12.00" },
];

interface BenchElement extends AnchorElementLike {
  rect: AnchorRectLike;
  lane: BenchElement | null;
  children: Set<BenchElement>;
}

function makeRect(left: number, top: number, width: number, height: number): AnchorRectLike {
  return { left, top, right: left + width, bottom: top + height, width, height };
}

function buildBenchDom() {
  let querySelectorCalls = 0;
  let rectReadCalls = 0;

  const makeEl = (rect: AnchorRectLike, lane: BenchElement | null = null): BenchElement => {
    const children = new Set<BenchElement>();
    if (lane) children.add(lane);
    const el: BenchElement = {
      isConnected: true,
      rect,
      lane,
      children,
      getBoundingClientRect() {
        rectReadCalls += 1;
        return { ...el.rect };
      },
      querySelector<E extends AnchorElementLike = AnchorElementLike>(selector: string): E | null {
        querySelectorCalls += 1;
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
  };

  const timelineContainer = makeEl(makeRect(40, 540, 1360, 320));
  const anchorMap = new Map<string, BenchElement>();
  const trackIds = ["v1", "v2", "t1", "t2", "g1", "a2"];
  for (let i = 0; i < trackIds.length; i++) {
    const lane = makeEl(makeRect(220, 560 + i * 44, 1140, 40));
    const track = makeEl(makeRect(40, 560 + i * 44, 1320, 40), lane);
    timelineContainer.children.add(track);
    anchorMap.set(`timeline.track.${trackIds[i]}`, track);
  }
  anchorMap.set("timeline", timelineContainer);
  anchorMap.set("program.stage", makeEl(makeRect(120, 72, 780, 440)));
  anchorMap.set("color.inspector", makeEl(makeRect(960, 72, 440, 440)));
  anchorMap.set("captions.inspector", makeEl(makeRect(960, 72, 440, 440)));
  anchorMap.set("scopes.panel", makeEl(makeRect(960, 300, 440, 210)));
  anchorMap.set("media.pool", makeEl(makeRect(40, 72, 260, 440)));
  anchorMap.set("audio.mixer", makeEl(makeRect(960, 260, 440, 250)));

  const document: AnchorDocumentLike = {
    querySelector<E extends AnchorElementLike = AnchorElementLike>(selector: string): E | null {
      querySelectorCalls += 1;
      const match = /^\[data-cursor-anchor="(.+)"\]$/.exec(selector);
      if (!match) return null;
      return (anchorMap.get(match[1]) ?? null) as unknown as E | null;
    },
    documentElement: {},
    body: {},
  };

  const listeners = new Map<string, Set<(event?: { target?: unknown }) => void>>();
  const window: AnchorWindowLike & { dispatch(type: string, event?: { target?: unknown }): void } = {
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
      for (const fn of listeners.get(type) ?? []) fn(event);
    },
  };

  let observerCbs: Array<(entries: ReadonlyArray<ResizeObserverEntryLike>) => void> = [];
  class BenchResizeObserver implements ResizeObserverLike {
    private readonly cb: (entries: ReadonlyArray<ResizeObserverEntryLike>) => void;
    constructor(cb: (entries: ReadonlyArray<ResizeObserverEntryLike>) => void) {
      this.cb = cb;
      observerCbs.push(cb);
    }
    observe() {}
    unobserve() {}
    disconnect() {
      observerCbs = observerCbs.filter((fn) => fn !== this.cb);
    }
  }

  let nextId = 1;
  const rafCallbacks = new Map<number, () => void>();
  const schedulers = {
    requestFrame: (cb: () => void) => {
      const id = nextId++;
      rafCallbacks.set(id, cb);
      return id;
    },
    cancelFrame: (id: number) => {
      rafCallbacks.delete(id);
    },
  };
  const runFrame = () => {
    const cbs = Array.from(rafCallbacks.values());
    rafCallbacks.clear();
    for (const cb of cbs) cb();
  };

  return {
    document,
    window,
    timelineContainer,
    ResizeObserver: BenchResizeObserver,
    schedulers,
    runFrame,
    getCounts: () => ({ querySelectorCalls, rectReadCalls }),
    resetCounts: () => {
      querySelectorCalls = 0;
      rectReadCalls = 0;
    },
  };
}

function uncachedResolveAnchorCoordinates(
  doc: AnchorDocumentLike,
  win: AnchorWindowLike,
  anchor: string,
  xBias = 0.5,
  totalDurationSec = 24,
): { x: number; y: number } | null {
  const [baseAnchor, secStr] = anchor.split("@");
  const parsedSec = secStr !== undefined ? Number.parseFloat(secStr) : Number.NaN;
  const vw = win.innerWidth;
  const vh = win.innerHeight;

  if (baseAnchor.startsWith("timeline.track.") && Number.isFinite(parsedSec) && parsedSec >= 0) {
    const trackEl = doc.querySelector(`[data-cursor-anchor="${baseAnchor}"]`);
    const laneEl = trackEl?.querySelector("[data-timeline-lane]") ?? trackEl;
    if (laneEl) {
      const rect = laneEl.getBoundingClientRect();
      if (rect.width > 0 && rect.height > 0) {
        const timelineSpan = Math.max(12, Math.ceil(totalDurationSec + 2));
        const ratio = Math.max(0.02, Math.min(0.95, parsedSec / timelineSpan));
        const minX = Math.max(12, rect.left + 6);
        const maxX = Math.max(minX, Math.min(rect.right - 140, vw - 200));
        const minY = Math.max(56, rect.top + 4);
        const maxY = Math.max(minY, Math.min(rect.bottom - 24, vh - 54));
        return {
          x: Math.max(minX, Math.min(maxX, rect.left + rect.width * ratio)),
          y: Math.max(minY, Math.min(maxY, rect.top + rect.height * 0.45)),
        };
      }
    }
  }

  const prefix = baseAnchor.split(".").slice(0, 2).join(".");
  const rawEl =
    doc.querySelector(`[data-cursor-anchor="${baseAnchor}"]`) ??
    doc.querySelector(`[data-cursor-anchor="${prefix}"]`) ??
    doc.querySelector(`[data-cursor-anchor="timeline"]`);
  if (!rawEl) return null;
  const el = baseAnchor.startsWith("timeline.track.")
    ? (rawEl.querySelector("[data-timeline-lane]") ?? rawEl)
    : rawEl;
  const rect = el.getBoundingClientRect();
  if (rect.width === 0 || rect.height === 0) return null;
  const spreadX = rect.width * (0.1 + xBias * 0.6);
  return {
    x: Math.max(12, Math.min(vw - 210, rect.left + spreadX)),
    y: Math.max(56, Math.min(vh - 54, rect.top + rect.height * 0.5)),
  };
}

function buildWsBatch(batchIdx: number) {
  return Array.from({ length: EVENTS_PER_BATCH }, (_, i) => {
    const cursor = ACTIVE_CURSORS[i % ACTIVE_CURSORS.length];
    const anchor = cursor.anchor.includes("@")
      ? `${cursor.anchor.split("@")[0]}@${((batchIdx * 2 + i * 0.5) % 20).toFixed(2)}`
      : cursor.anchor;
    return {
      agentId: cursor.agentId,
      anchor,
    };
  });
}

function runScenario(mode: "baseline" | "cached-steady" | "cached-invalidated") {
  const env = buildBenchDom();
  const cache =
    mode === "baseline"
      ? null
      : createCursorAnchorCache({
          document: env.document,
          window: env.window,
          ResizeObserver: env.ResizeObserver,
          schedulers: env.schedulers,
          random: () => 0.5,
        });

  const now = 10_000;
  const snapshot: Record<string, { lastUpdated: number }> = {};
  for (const cur of ACTIVE_CURSORS) {
    snapshot[cur.agentId] = { lastUpdated: now - 600 };
  }

  const runWsBatch = (batchIdx: number) => {
    const batch = buildWsBatch(batchIdx);
    const updates = mode === "baseline" ? batch : deduplicateBatchCursorUpdates(batch);
    for (const upd of updates) {
      if (mode === "baseline") {
        uncachedResolveAnchorCoordinates(env.document, env.window, upd.anchor, 0.5, 24);
      } else {
        cache!.resolveAnchorCoordinates(upd.anchor, 0.5, 24, false);
      }
    }
  };

  const runChoreographyTick = (tick: number) => {
    if (mode === "cached-invalidated" && (tick === 3 || tick === 7)) {
      env.window.dispatch("scroll", { target: env.timelineContainer });
      env.window.dispatch("scroll", { target: env.timelineContainer });
      if (tick === 7) {
        env.window.innerWidth = 1280;
        env.window.dispatch("resize");
      }
      env.runFrame();
    }

    const drifted = new Set<string>();
    for (const cur of ACTIVE_CURSORS) {
      if (mode === "baseline") {
        uncachedResolveAnchorCoordinates(env.document, env.window, cur.anchor, 0.5, 24);
      } else {
        cache!.resolveAnchorCoordinates(cur.anchor, 0.5, 24, true);
        drifted.add(cur.agentId);
      }
    }

    const actors =
      mode === "baseline"
        ? ACTORS
        : selectChoreographyActorsToResolve(ACTORS, snapshot, drifted, now, 520);

    for (const actor of actors) {
      const anchor = actor.anchors[tick % actor.anchors.length];
      if (mode === "baseline") {
        uncachedResolveAnchorCoordinates(env.document, env.window, anchor, actor.xBias, 24);
      } else {
        cache!.resolveAnchorCoordinates(anchor, actor.xBias, 24, true);
      }
    }
  };

  const startMs = performance.now();

  // Cold-start batch + initial choreography tick
  runWsBatch(0);
  runChoreographyTick(0);
  const coldCounts = env.getCounts();

  if (mode === "cached-steady") {
    env.resetCounts();
  }

  for (let batchIdx = 1; batchIdx < WS_BATCH_COUNT; batchIdx++) {
    runWsBatch(batchIdx);
  }
  for (let tick = 1; tick < CHOREOGRAPHY_TICKS; tick++) {
    runChoreographyTick(tick);
  }

  const elapsedMs = performance.now() - startMs;
  const finalCounts = env.getCounts();
  cache?.dispose();

  return {
    coldQuerySelectorCalls: coldCounts.querySelectorCalls,
    coldRectReadCalls: coldCounts.rectReadCalls,
    querySelectorCalls: finalCounts.querySelectorCalls,
    rectReadCalls: finalCounts.rectReadCalls,
    elapsedMs: Number(elapsedMs.toFixed(3)),
  };
}

function main() {
  const baseline = runScenario("baseline");
  const cachedSteady = runScenario("cached-steady");
  const cachedInvalidated = runScenario("cached-invalidated");

  console.log(
    `=== SwarmCursorLayer Anchor Geometry Benchmark (${WS_BATCH_COUNT}x${EVENTS_PER_BATCH} WS events + ${CHOREOGRAPHY_TICKS} choreography ticks, ${ACTORS.length} actors, ${ACTIVE_CURSORS.length} cursors) ===`,
  );
  console.table({
    "Baseline (uncached)": {
      querySelectorCalls: baseline.querySelectorCalls,
      getBoundingClientRectCalls: baseline.rectReadCalls,
      elapsedMs: baseline.elapsedMs,
    },
    "Cached (cold start: batch 0 + tick 0)": {
      querySelectorCalls: cachedSteady.coldQuerySelectorCalls,
      getBoundingClientRectCalls: cachedSteady.coldRectReadCalls,
      elapsedMs: cachedSteady.elapsedMs,
    },
    "Cached (warm steady-state: remaining batches + ticks)": {
      querySelectorCalls: cachedSteady.querySelectorCalls,
      getBoundingClientRectCalls: cachedSteady.rectReadCalls,
      elapsedMs: cachedSteady.elapsedMs,
    },
    "Cached (total with scroll + resize invalidations)": {
      querySelectorCalls: cachedInvalidated.querySelectorCalls,
      getBoundingClientRectCalls: cachedInvalidated.rectReadCalls,
      elapsedMs: cachedInvalidated.elapsedMs,
    },
  });

  assert.equal(
    cachedSteady.querySelectorCalls,
    0,
    "Expected zero querySelector calls on warm steady-state batches and ticks",
  );
  assert.equal(
    cachedSteady.rectReadCalls,
    0,
    "Expected zero getBoundingClientRect calls on warm steady-state batches and ticks",
  );
  assert.ok(
    cachedInvalidated.rectReadCalls < baseline.rectReadCalls * 0.15,
    `Expected >85% reduction in getBoundingClientRect calls even with scroll/resize invalidations (baseline=${baseline.rectReadCalls}, cached=${cachedInvalidated.rectReadCalls})`,
  );
}

main();
