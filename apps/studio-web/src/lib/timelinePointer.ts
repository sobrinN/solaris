import type { Clip, MediaAsset } from "@solaris/engine-client";
import { createRafCoalescer, type RafSchedulers } from "./rafCoalescer.ts";
import { snapTimeSec } from "./timelineFormat.ts";
import {
  clampGroupDelta,
  snapshotMarqueeClipRects,
  type MarqueeContainerLike,
  type MarqueeRect,
} from "./timelineSelection.ts";

export interface ClipDragPreview {
  trackId: string;
  clipId: string;
  mode: "move" | "trim-left" | "trim-right" | "group-move";
  originX: number;
  laneWidth: number;
  origStart: number;
  origDur: number;
  origSourceIn: number;
  maxDur: number;
  curStart: number;
  curDur: number;
  curSourceIn: number;
  groupDeltaSec: number;
  groupMoved: boolean;
}

export interface MarqueeDraft {
  originX: number;
  originY: number;
  curX: number;
  curY: number;
  additive: boolean;
  baseIds: string[];
  active: boolean;
}

export interface CachedContainerRect {
  left: number;
  top: number;
  width: number;
  height: number;
}

export interface ClipDragStepOptions {
  timelineSpan: number;
  snapEnabled: boolean;
  unlockedSelectedClips: readonly Pick<Clip, "start_sec">[];
}

const MIN_CLIP_DURATION_SEC = 0.15;
const MARQUEE_ACTIVATION_THRESHOLD_PX = 4;

/**
 * Snapshots a clip's maximum allowed trim-right duration from its media asset
 * once on drag start so `trim-right` pointer moves do not scan tracks or clips.
 */
export function computeClipMaxDurationSec(
  clip: Pick<Clip, "source_in_sec" | "payload">,
  mediaById: ReadonlyMap<string, MediaAsset>,
): number {
  if (clip.payload.kind !== "media") return Infinity;
  const asset = mediaById.get(clip.payload.media_id);
  if (
    asset &&
    (asset.kind === "video" || asset.kind === "audio") &&
    asset.intelligence.duration_sec > 0
  ) {
    return Math.max(
      MIN_CLIP_DURATION_SEC,
      asset.intelligence.duration_sec - clip.source_in_sec,
    );
  }
  return Infinity;
}

/**
 * Computes the next snapped/clamped drag preview state for a pointer move and
 * reports whether any rendered preview value (`curStart`, `curDur`,
 * `curSourceIn`, or `groupDeltaSec`) actually changed.
 */
export function computeClipDragStep(
  st: ClipDragPreview,
  clientX: number,
  options: ClipDragStepOptions,
): { next: ClipDragPreview; changed: boolean } {
  const dx = clientX - st.originX;
  const deltaSec = (dx / st.laneWidth) * options.timelineSpan;

  if (st.mode === "group-move") {
    const snappedDelta = options.snapEnabled
      ? Math.round(deltaSec * 10) / 10
      : deltaSec;
    const clamped = clampGroupDelta(options.unlockedSelectedClips, snappedDelta);
    const rounded = Math.round(clamped * 1000) / 1000;
    const nextGroupMoved = st.groupMoved || Math.abs(dx) > 3;
    const changed = rounded !== st.groupDeltaSec;
    if (!changed && nextGroupMoved === st.groupMoved) {
      return { next: st, changed: false };
    }
    return {
      next: {
        ...st,
        groupDeltaSec: rounded,
        groupMoved: nextGroupMoved,
      },
      changed,
    };
  }

  let nextStart = st.origStart;
  let nextDur = st.origDur;
  let nextSourceIn = st.origSourceIn;

  if (st.mode === "move") {
    nextStart = snapTimeSec(Math.max(0, st.origStart + deltaSec), options.snapEnabled);
  } else if (st.mode === "trim-right") {
    const snappedEnd = snapTimeSec(
      Math.max(st.origStart + MIN_CLIP_DURATION_SEC, st.origStart + st.origDur + deltaSec),
      options.snapEnabled,
    );
    nextDur = Math.min(
      st.maxDur,
      Math.max(MIN_CLIP_DURATION_SEC, Number((snappedEnd - st.origStart).toFixed(3))),
    );
  } else if (st.mode === "trim-left") {
    const maxShift = st.origDur - MIN_CLIP_DURATION_SEC;
    const minShift = Math.max(-st.origStart, -st.origSourceIn);
    const rawStart = Math.max(0, st.origStart + deltaSec);
    const snappedStart = snapTimeSec(rawStart, options.snapEnabled);
    const shift = Math.max(minShift, Math.min(maxShift, snappedStart - st.origStart));
    nextStart = st.origStart + shift;
    nextDur = st.origDur - shift;
    nextSourceIn = Math.max(0, st.origSourceIn + shift);
  }

  const curStart = Number(nextStart.toFixed(3));
  const curDur = Number(nextDur.toFixed(3));
  const curSourceIn = Number(nextSourceIn.toFixed(3));
  const changed =
    curStart !== st.curStart ||
    curDur !== st.curDur ||
    curSourceIn !== st.curSourceIn;

  if (!changed) {
    return { next: st, changed: false };
  }

  return {
    next: {
      ...st,
      curStart,
      curDur,
      curSourceIn,
    },
    changed: true,
  };
}

export interface ClipDragControllerOptions {
  onPreviewChange: (preview: ClipDragPreview | null) => void;
  schedulers?: RafSchedulers;
}

export interface ClipDragController {
  begin: (initial: ClipDragPreview) => void;
  move: (clientX: number, options: ClipDragStepOptions) => boolean;
  finish: () => ClipDragPreview | null;
  cancel: () => boolean;
  dispose: () => void;
  getCurrent: () => ClipDragPreview | null;
}

/**
 * Coalesces clip drag/trim/group-move preview updates to at most one React
 * state commit per animation frame, skips unchanged snapped values, flushes
 * synchronously on pointerup, and cancels pending frames on pointercancel or
 * unmount.
 */
export function createClipDragController(
  options: ClipDragControllerOptions,
): ClipDragController {
  let active: ClipDragPreview | null = null;
  const coalescer = createRafCoalescer<ClipDragPreview>(
    (preview) => {
      options.onPreviewChange(preview);
    },
    options.schedulers,
  );

  const begin = (initial: ClipDragPreview) => {
    coalescer.cancel();
    active = initial;
    options.onPreviewChange(initial);
  };

  const move = (clientX: number, stepOptions: ClipDragStepOptions): boolean => {
    if (!active) return false;
    const { next, changed } = computeClipDragStep(active, clientX, stepOptions);
    active = next;
    if (!changed) return false;
    coalescer.schedule(next);
    return true;
  };

  const finish = (): ClipDragPreview | null => {
    if (!active) return null;
    const flushed = coalescer.flush();
    const finalState = flushed ?? active;
    active = null;
    options.onPreviewChange(null);
    return finalState;
  };

  const cancel = (): boolean => {
    if (!active) {
      coalescer.cancel();
      return false;
    }
    coalescer.cancel();
    active = null;
    options.onPreviewChange(null);
    return true;
  };

  const dispose = () => {
    coalescer.cancel();
    active = null;
  };

  const getCurrent = () => active;

  return { begin, move, finish, cancel, dispose, getCurrent };
}

export interface MarqueeControllerOptions {
  onMarqueeEmit: (draft: MarqueeDraft) => void;
  onMarqueeClear: () => void;
  schedulers?: RafSchedulers;
}

export interface MarqueeController {
  begin: (
    container: MarqueeContainerLike,
    clientX: number,
    clientY: number,
    additive: boolean,
    baseIds: string[],
  ) => MarqueeDraft;
  move: (
    clientX: number,
    clientY: number,
    scrollLeft: number,
    scrollTop: number,
  ) => boolean;
  finish: () => MarqueeDraft | null;
  cancel: () => boolean;
  dispose: () => void;
  getClipRects: () => readonly MarqueeRect[];
  isActive: () => boolean;
}

/**
 * Caches `containerRect` and clip rects once on pointerdown, computes marquee
 * coordinates from the cached rect plus live scroll offsets with zero per-move
 * layout reads, coalesces state/selection updates to one per animation frame,
 * flushes synchronously on pointerup, and cancels pending frames on
 * pointercancel or unmount.
 */
export function createMarqueeController(
  options: MarqueeControllerOptions,
): MarqueeController {
  let active: MarqueeDraft | null = null;
  let containerRect: CachedContainerRect | null = null;
  let clipRects: MarqueeRect[] = [];

  const coalescer = createRafCoalescer<MarqueeDraft>(
    (draft) => {
      options.onMarqueeEmit(draft);
    },
    options.schedulers,
  );

  const begin = (
    container: MarqueeContainerLike,
    clientX: number,
    clientY: number,
    additive: boolean,
    baseIds: string[],
  ): MarqueeDraft => {
    coalescer.cancel();
    const snapshot = snapshotMarqueeClipRects(container);
    containerRect = snapshot.containerRect;
    clipRects = snapshot.clipRects;
    const x = clientX - containerRect.left + container.scrollLeft;
    const y = clientY - containerRect.top + container.scrollTop;
    const draft: MarqueeDraft = {
      originX: x,
      originY: y,
      curX: x,
      curY: y,
      additive,
      baseIds,
      active: false,
    };
    active = draft;
    return draft;
  };

  const move = (
    clientX: number,
    clientY: number,
    scrollLeft: number,
    scrollTop: number,
  ): boolean => {
    if (!active || !containerRect) return false;
    const x = clientX - containerRect.left + scrollLeft;
    const y = clientY - containerRect.top + scrollTop;
    const isNowActive =
      active.active ||
      Math.hypot(x - active.originX, y - active.originY) >
        MARQUEE_ACTIVATION_THRESHOLD_PX;
    if (
      x === active.curX &&
      y === active.curY &&
      isNowActive === active.active
    ) {
      return false;
    }
    const next: MarqueeDraft = {
      ...active,
      curX: x,
      curY: y,
      active: isNowActive,
    };
    active = next;
    if (!isNowActive) {
      return false;
    }
    coalescer.schedule(next);
    return true;
  };

  const finish = (): MarqueeDraft | null => {
    if (!active) return null;
    const flushed = coalescer.flush();
    const finalDraft = flushed ?? active;
    active = null;
    containerRect = null;
    clipRects = [];
    options.onMarqueeClear();
    return finalDraft;
  };

  const cancel = (): boolean => {
    if (!active) {
      coalescer.cancel();
      return false;
    }
    coalescer.cancel();
    active = null;
    containerRect = null;
    clipRects = [];
    options.onMarqueeClear();
    return true;
  };

  const dispose = () => {
    coalescer.cancel();
    active = null;
    containerRect = null;
    clipRects = [];
  };

  const getClipRects = () => clipRects;
  const isActive = () => active !== null;

  return {
    begin,
    move,
    finish,
    cancel,
    dispose,
    getClipRects,
    isActive,
  };
}
