import { createRafCoalescer, type RafSchedulers } from "./rafCoalescer.ts";

export interface AnchorRectLike {
  left: number;
  top: number;
  right: number;
  bottom: number;
  width: number;
  height: number;
}

export interface AnchorElementLike {
  isConnected: boolean;
  getBoundingClientRect(): AnchorRectLike;
  querySelector<E extends AnchorElementLike = AnchorElementLike>(selector: string): E | null;
  contains?(other: unknown): boolean;
}

export interface AnchorDocumentLike {
  querySelector<E extends AnchorElementLike = AnchorElementLike>(selector: string): E | null;
  documentElement?: unknown;
  body?: unknown;
}

export interface AnchorWindowLike {
  innerWidth: number;
  innerHeight: number;
  addEventListener(
    type: string,
    listener: (event?: { target?: unknown }) => void,
    options?: boolean | AddEventListenerOptions,
  ): void;
  removeEventListener(
    type: string,
    listener: (event?: { target?: unknown }) => void,
    options?: boolean | EventListenerOptions,
  ): void;
}

export interface ResizeObserverEntryLike {
  target: AnchorElementLike;
}

export interface ResizeObserverLike {
  observe(target: AnchorElementLike): void;
  unobserve(target: AnchorElementLike): void;
  disconnect(): void;
}

export type ResizeObserverConstructorLike = new (
  callback: (entries: ReadonlyArray<ResizeObserverEntryLike>) => void,
) => ResizeObserverLike;

export interface CursorAnchorCacheOptions {
  document?: AnchorDocumentLike | null;
  window?: AnchorWindowLike | null;
  ResizeObserver?: ResizeObserverConstructorLike | null;
  schedulers?: RafSchedulers | null;
  random?: () => number;
  escapeSelector?: (value: string) => string;
  onGeometryRefresh?: () => void;
}

export interface CursorAnchorCacheStats {
  cachedEntries: number;
  observedElements: number;
  dirtyEntries: number;
}

export interface CursorAnchorCache {
  resolveAnchorCoordinates(
    anchor: string,
    xBias?: number,
    totalDurationSec?: number,
    microJitter?: boolean,
  ): { x: number; y: number } | null;
  invalidate(baseAnchor?: string): void;
  flushDirty(): boolean;
  getStats(): CursorAnchorCacheStats;
  dispose(): void;
}

interface CachedAnchorEntry {
  rawEl: AnchorElementLike;
  targetEl: AnchorElementLike;
  rect: AnchorRectLike;
  matchKind: "exact" | "fallback";
}

const DEFAULT_VIEWPORT_WIDTH = 1440;
const DEFAULT_VIEWPORT_HEIGHT = 900;

export function defaultEscapeAnchorSelector(value: string): string {
  if (typeof CSS !== "undefined" && typeof CSS.escape === "function") {
    return CSS.escape(value);
  }
  return value.replace(/["\\]/g, "\\$&");
}

function snapshotRect(rect: AnchorRectLike): AnchorRectLike {
  return {
    left: rect.left,
    top: rect.top,
    right: rect.right,
    bottom: rect.bottom,
    width: rect.width,
    height: rect.height,
  };
}

function rectsEqual(a: AnchorRectLike, b: AnchorRectLike): boolean {
  return (
    a.left === b.left &&
    a.top === b.top &&
    a.right === b.right &&
    a.bottom === b.bottom &&
    a.width === b.width &&
    a.height === b.height
  );
}

function computeTimecodeCoordinates(
  rect: AnchorRectLike,
  parsedSec: number,
  totalDurationSec: number,
  vw: number,
  vh: number,
  microJitter: boolean,
  random: () => number,
): { x: number; y: number } {
  const timelineSpan =
    totalDurationSec > 0 ? Math.max(12, Math.ceil(totalDurationSec + 2)) : 20;
  const ratio = Math.max(0.02, Math.min(0.95, parsedSec / timelineSpan));
  const minX = Math.max(12, rect.left + 6);
  const maxX = Math.max(minX, Math.min(rect.right - 140, vw - 200));
  const minY = Math.max(56, rect.top + 4);
  const maxY = Math.max(minY, Math.min(rect.bottom - 24, vh - 54));
  const dx = microJitter ? (random() - 0.5) * 28 : 0;
  const dy = microJitter ? (random() - 0.5) * 10 : 0;
  return {
    x: Math.max(minX, Math.min(maxX, rect.left + rect.width * ratio + dx)),
    y: Math.max(minY, Math.min(maxY, rect.top + rect.height * 0.45 + dy)),
  };
}

function computeAnchorCoordinates(
  rect: AnchorRectLike,
  xBias: number,
  vw: number,
  vh: number,
  microJitter: boolean,
  random: () => number,
): { x: number; y: number } {
  const spreadX = rect.width * (0.1 + xBias * 0.6);
  const jitterX = microJitter ? (random() - 0.5) * Math.min(rect.width * 0.16, 56) : 0;
  const jitterY = microJitter ? (random() - 0.5) * Math.min(rect.height * 0.35, 22) : 0;
  const minX = Math.max(12, rect.left + 8);
  const maxX = Math.max(minX, Math.min(rect.right - 150, vw - 210));
  const minY = Math.max(56, rect.top + 8);
  const maxY = Math.max(minY, Math.min(rect.bottom - 34, vh - 54));
  return {
    x: Math.max(minX, Math.min(maxX, rect.left + spreadX + jitterX)),
    y: Math.max(minY, Math.min(maxY, rect.top + rect.height * 0.5 + jitterY)),
  };
}

function resolveDefaultRafSchedulers(): RafSchedulers | null {
  if (
    typeof globalThis.requestAnimationFrame === "function" &&
    typeof globalThis.cancelAnimationFrame === "function"
  ) {
    return {
      requestFrame: (cb) => globalThis.requestAnimationFrame(cb),
      cancelFrame: (id) => globalThis.cancelAnimationFrame(id),
    };
  }
  return null;
}

/**
 * Caches resolved `[data-cursor-anchor]` / `[data-timeline-lane]` DOM elements,
 * their last measured `DOMRect` values, and viewport dimensions for SwarmCursorLayer.
 * Invalidates cached geometry only on ResizeObserver notifications, window resize,
 * passive capture-phase scroll events, or element disconnects, coalescing dirty
 * measurements into at most one `requestAnimationFrame` pass per frame.
 */
export function createCursorAnchorCache(
  options: CursorAnchorCacheOptions = {},
): CursorAnchorCache {
  const doc: AnchorDocumentLike | null =
    options.document !== undefined
      ? options.document
      : typeof document !== "undefined"
        ? (document as unknown as AnchorDocumentLike)
        : null;
  const win: AnchorWindowLike | null =
    options.window !== undefined
      ? options.window
      : typeof window !== "undefined"
        ? (window as unknown as AnchorWindowLike)
        : null;
  const ResizeObserverCtor: ResizeObserverConstructorLike | null =
    options.ResizeObserver !== undefined
      ? options.ResizeObserver
      : typeof ResizeObserver !== "undefined"
        ? (ResizeObserver as unknown as ResizeObserverConstructorLike)
        : null;
  const rafSchedulers: RafSchedulers | null =
    options.schedulers !== undefined ? options.schedulers : resolveDefaultRafSchedulers();
  const random = options.random ?? Math.random;
  const escapeSelector = options.escapeSelector ?? defaultEscapeAnchorSelector;
  const onGeometryRefresh = options.onGeometryRefresh;

  const entries = new Map<string, CachedAnchorEntry>();
  const elementToKeys = new Map<AnchorElementLike, Set<string>>();
  const dirtyKeys = new Set<string>();
  let viewportWidth = win ? win.innerWidth : DEFAULT_VIEWPORT_WIDTH;
  let viewportHeight = win ? win.innerHeight : DEFAULT_VIEWPORT_HEIGHT;
  let viewportDirty = false;
  let disposed = false;

  const observeElement = (el: AnchorElementLike, key: string) => {
    let keys = elementToKeys.get(el);
    if (!keys) {
      keys = new Set<string>();
      elementToKeys.set(el, keys);
      resizeObserver?.observe(el);
    }
    keys.add(key);
  };

  const unobserveElement = (el: AnchorElementLike, key: string) => {
    const keys = elementToKeys.get(el);
    if (!keys) return;
    keys.delete(key);
    if (keys.size === 0) {
      elementToKeys.delete(el);
      resizeObserver?.unobserve(el);
    }
  };

  const evictEntry = (key: string) => {
    const existing = entries.get(key);
    if (!existing) return;
    entries.delete(key);
    dirtyKeys.delete(key);
    unobserveElement(existing.targetEl, key);
  };

  const flushDirty = (): boolean => {
    if (disposed) return false;
    let geometryChanged = false;

    if (viewportDirty) {
      viewportDirty = false;
      if (win) {
        const nextW = win.innerWidth;
        const nextH = win.innerHeight;
        if (nextW !== viewportWidth || nextH !== viewportHeight) {
          viewportWidth = nextW;
          viewportHeight = nextH;
          geometryChanged = true;
        }
      }
    }

    if (dirtyKeys.size > 0) {
      const keysToRefresh = Array.from(dirtyKeys);
      dirtyKeys.clear();
      for (const key of keysToRefresh) {
        const entry = entries.get(key);
        if (!entry) continue;
        if (!entry.rawEl.isConnected || !entry.targetEl.isConnected) {
          evictEntry(key);
          geometryChanged = true;
          continue;
        }
        const nextRect = snapshotRect(entry.targetEl.getBoundingClientRect());
        if (!rectsEqual(entry.rect, nextRect)) {
          entry.rect = nextRect;
          geometryChanged = true;
        }
      }
    }

    if (geometryChanged && onGeometryRefresh) {
      onGeometryRefresh();
    }

    return geometryChanged;
  };

  const refreshCoalescer = rafSchedulers
    ? createRafCoalescer<true>(() => {
        flushDirty();
      }, rafSchedulers)
    : null;

  const scheduleRefresh = () => {
    if (disposed) return;
    if (refreshCoalescer) {
      refreshCoalescer.schedule(true);
    } else {
      flushDirty();
    }
  };

  const markAllDirty = (includeViewport: boolean) => {
    if (disposed) return;
    if (includeViewport) {
      viewportDirty = true;
    }
    for (const key of entries.keys()) {
      dirtyKeys.add(key);
    }
    if (includeViewport || dirtyKeys.size > 0) {
      scheduleRefresh();
    }
  };

  const resizeObserver: ResizeObserverLike | null = ResizeObserverCtor
    ? new ResizeObserverCtor((observerEntries) => {
        if (disposed) return;
        let marked = false;
        for (const obsEntry of observerEntries) {
          const keys = elementToKeys.get(obsEntry.target);
          if (!keys) continue;
          for (const key of keys) {
            dirtyKeys.add(key);
            marked = true;
          }
        }
        if (marked) {
          scheduleRefresh();
        }
      })
    : null;

  const handleWindowResize = () => {
    markAllDirty(true);
  };

  let domGeneration = 0;
  let lastMutationRefreshGen = 0;
  const mutationObserver =
    typeof MutationObserver !== "undefined" &&
    doc &&
    typeof Node !== "undefined" &&
    (doc.body instanceof Node || doc.documentElement instanceof Node)
      ? new MutationObserver(() => {
          domGeneration += 1;
          if (entries.size > 0) {
            markAllDirty(false);
          }
        })
      : null;
  if (mutationObserver && doc) {
    const rootNode = doc.body instanceof Node ? doc.body : (doc.documentElement as Node);
    mutationObserver.observe(rootNode, {
      childList: true,
      subtree: true,
      attributes: true,
      attributeFilter: ["class", "style", "hidden", "data-cursor-anchor"],
    });
  }

  const handleCaptureScroll = (event?: { target?: unknown }) => {
    if (disposed || entries.size === 0) return;
    const target = event?.target;
    if (
      !target ||
      target === win ||
      target === doc ||
      target === doc?.documentElement ||
      target === doc?.body ||
      typeof (target as AnchorElementLike).contains !== "function"
    ) {
      markAllDirty(false);
      return;
    }

    const scrollContainer = target as AnchorElementLike;
    let marked = false;
    for (const [key, entry] of entries) {
      if (
        scrollContainer === entry.targetEl ||
        scrollContainer === entry.rawEl ||
        scrollContainer.contains?.(entry.targetEl) ||
        scrollContainer.contains?.(entry.rawEl)
      ) {
        dirtyKeys.add(key);
        marked = true;
      }
    }
    if (marked) {
      scheduleRefresh();
    }
  };

  if (win) {
    win.addEventListener("resize", handleWindowResize);
    win.addEventListener("scroll", handleCaptureScroll, { capture: true, passive: true });
  }

  const queryAndCacheEntry = (baseAnchor: string): CachedAnchorEntry | null => {
    if (!doc) return null;

    let rawEl = doc.querySelector<AnchorElementLike>(
      `[data-cursor-anchor="${escapeSelector(baseAnchor)}"]`,
    );
    let matchKind: "exact" | "fallback" = "exact";

    if (!rawEl) {
      const prefix = baseAnchor.split(".").slice(0, 2).join(".");
      if (prefix !== baseAnchor) {
        rawEl = doc.querySelector<AnchorElementLike>(
          `[data-cursor-anchor="${escapeSelector(prefix)}"]`,
        );
      }
      if (!rawEl && baseAnchor !== "timeline" && prefix !== "timeline") {
        rawEl = doc.querySelector<AnchorElementLike>(`[data-cursor-anchor="timeline"]`);
      }
      if (!rawEl) return null;
      matchKind = "fallback";
    }

    // Target the timeline lane directly when anchoring to a track row so cursors never cover mute/solo/lock headers
    const targetEl = baseAnchor.startsWith("timeline.track.")
      ? (rawEl.querySelector<AnchorElementLike>("[data-timeline-lane]") ?? rawEl)
      : rawEl;

    const entry: CachedAnchorEntry = {
      rawEl,
      targetEl,
      rect: snapshotRect(targetEl.getBoundingClientRect()),
      matchKind,
    };

    entries.set(baseAnchor, entry);
    observeElement(targetEl, baseAnchor);
    return entry;
  };

  const getEntry = (baseAnchor: string): CachedAnchorEntry | null => {
    const cached = entries.get(baseAnchor);
    if (cached) {
      if (cached.matchKind === "fallback" && (!mutationObserver || domGeneration !== lastMutationRefreshGen)) {
        lastMutationRefreshGen = domGeneration;
        evictEntry(baseAnchor);
        return queryAndCacheEntry(baseAnchor);
      }
      if (cached.rawEl.isConnected && cached.targetEl.isConnected) {
        return cached;
      }
      evictEntry(baseAnchor);
    }
    return queryAndCacheEntry(baseAnchor);
  };

  const resolveAnchorCoordinates = (
    anchor: string,
    xBias = 0.5,
    totalDurationSec = 24,
    microJitter = false,
  ): { x: number; y: number } | null => {
    if (disposed) return null;

    const [baseAnchor, secStr] = anchor.split("@");
    const parsedSec = secStr !== undefined ? Number.parseFloat(secStr) : Number.NaN;
    const entry = getEntry(baseAnchor);
    if (!entry) return null;

    const { rect } = entry;
    if (rect.width === 0 || rect.height === 0) return null;

    // Exact timecode positioning on a timeline track lane (`timeline.track.g1@6.50`)
    if (
      entry.matchKind === "exact" &&
      baseAnchor.startsWith("timeline.track.") &&
      Number.isFinite(parsedSec) &&
      parsedSec >= 0 &&
      rect.width > 0 &&
      rect.height > 0
    ) {
      return computeTimecodeCoordinates(
        rect,
        parsedSec,
        totalDurationSec,
        viewportWidth,
        viewportHeight,
        microJitter,
        random,
      );
    }

    return computeAnchorCoordinates(
      rect,
      xBias,
      viewportWidth,
      viewportHeight,
      microJitter,
      random,
    );
  };

  const invalidate = (baseAnchor?: string) => {
    if (disposed) return;
    if (baseAnchor !== undefined) {
      if (entries.has(baseAnchor)) {
        dirtyKeys.add(baseAnchor);
        scheduleRefresh();
      }
      return;
    }
    markAllDirty(true);
  };

  const getStats = (): CursorAnchorCacheStats => ({
    cachedEntries: entries.size,
    observedElements: elementToKeys.size,
    dirtyEntries: dirtyKeys.size,
  });

  const dispose = () => {
    if (disposed) return;
    disposed = true;
    refreshCoalescer?.cancel();
    mutationObserver?.disconnect();
    resizeObserver?.disconnect();
    if (win) {
      win.removeEventListener("resize", handleWindowResize);
      win.removeEventListener("scroll", handleCaptureScroll, { capture: true });
    }
    entries.clear();
    elementToKeys.clear();
    dirtyKeys.clear();
  };

  return {
    resolveAnchorCoordinates,
    invalidate,
    flushDirty,
    getStats,
    dispose,
  };
}

/**
 * Deduplicates incoming cursor batch updates by `agentId`, keeping only the newest
 * update per agent so coordinate resolution runs at most once per agent per batch.
 */
export function deduplicateBatchCursorUpdates<T extends { agentId: string }>(
  updates: readonly T[],
): T[] {
  if (updates.length <= 1) return updates.slice();
  const latestByAgent = new Map<string, T>();
  for (let i = 0; i < updates.length; i++) {
    const upd = updates[i];
    latestByAgent.set(upd.agentId, upd);
  }
  return Array.from(latestByAgent.values());
}

export interface ParallelGfxIndex {
  hasParallelGfxFor(agentId: string): boolean;
}

/**
 * Computes an O(1) lookup for whether any parallel `gfx-*` cursor other than
 * `agentId` is currently active in `cursors`, replacing O(A * C) scans.
 */
export function buildParallelGfxIndex(
  cursors: Record<string, unknown>,
): ParallelGfxIndex {
  let gfxCount = 0;
  let singleGfxId: string | null = null;
  for (const key in cursors) {
    if (key.startsWith("gfx-")) {
      gfxCount += 1;
      singleGfxId = key;
      if (gfxCount > 1) break;
    }
  }
  return {
    hasParallelGfxFor(agentId: string): boolean {
      return gfxCount > 1 || (gfxCount === 1 && singleGfxId !== agentId);
    },
  };
}

export interface ChoreographyActorSpec {
  agentId: string;
  role: string;
  anchors: string[];
  xBias: number;
  label: string;
}

export interface CursorTimestampLike {
  lastUpdated: number;
}

/**
 * Pre-filters choreography actors before coordinate resolution so actors already
 * updated within `recencyThresholdMs`, already patched by drift, or suppressed
 * (`gfx-01` when parallel `gfx-*` cursors exist) skip anchor lookups altogether.
 */
export function selectChoreographyActorsToResolve<T extends ChoreographyActorSpec>(
  targetActors: readonly T[],
  snapshot: Record<string, CursorTimestampLike>,
  driftedAgentIds: ReadonlySet<string>,
  now: number,
  recencyThresholdMs = 520,
): T[] {
  const gfxIndex = buildParallelGfxIndex(snapshot);
  const selected: T[] = [];
  for (let i = 0; i < targetActors.length; i++) {
    const actor = targetActors[i];
    if (actor.role === "gfx" && gfxIndex.hasParallelGfxFor(actor.agentId)) {
      continue;
    }
    if (driftedAgentIds.has(actor.agentId)) {
      continue;
    }
    const existing = snapshot[actor.agentId];
    if (existing && now - existing.lastUpdated < recencyThresholdMs) {
      continue;
    }
    selected.push(actor);
  }
  return selected;
}
