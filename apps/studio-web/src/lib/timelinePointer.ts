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
  active: boolean;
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
export const MARQUEE_ACTIVATION_THRESHOLD_PX = 4;
export const CLIP_DRAG_ACTIVATION_THRESHOLD_PX = MARQUEE_ACTIVATION_THRESHOLD_PX;
export const PLAYHEAD_SCRUB_ACTIVATION_THRESHOLD_PX = MARQUEE_ACTIVATION_THRESHOLD_PX;
export const PLAYHEAD_SCRUB_VERTICAL_ABORT_PX = 80;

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
 * `curSourceIn`, `groupDeltaSec`, or drag `active` state) actually changed.
 * Micro-movements within `CLIP_DRAG_ACTIVATION_THRESHOLD_PX` do not activate
 * a drag.
 */
export function computeClipDragStep(
  st: ClipDragPreview,
  clientX: number,
  options: ClipDragStepOptions,
): { next: ClipDragPreview; changed: boolean } {
  const dx = clientX - st.originX;
  const isNowActive = st.active || Math.abs(dx) > CLIP_DRAG_ACTIVATION_THRESHOLD_PX;
  if (!isNowActive) {
    return { next: st, changed: false };
  }

  const deltaSec = (dx / st.laneWidth) * options.timelineSpan;
  const activatedNow = !st.active && isNowActive;

  if (st.mode === "group-move") {
    const snappedDelta = options.snapEnabled
      ? Math.round(deltaSec * 10) / 10
      : deltaSec;
    const clamped = clampGroupDelta(options.unlockedSelectedClips, snappedDelta);
    const rounded = Math.round(clamped * 1000) / 1000;
    const nextGroupMoved = st.groupMoved || Math.abs(dx) > 3;
    const valueChanged = rounded !== st.groupDeltaSec;
    const changed = activatedNow || valueChanged;
    if (!changed && nextGroupMoved === st.groupMoved) {
      return { next: st, changed: false };
    }
    return {
      next: {
        ...st,
        active: true,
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
  const valueChanged =
    curStart !== st.curStart ||
    curDur !== st.curDur ||
    curSourceIn !== st.curSourceIn;
  const changed = activatedNow || valueChanged;

  if (!changed) {
    return { next: st, changed: false };
  }

  return {
    next: {
      ...st,
      active: true,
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
 * state commit per animation frame, defers activation until pointer movement
 * exceeds `CLIP_DRAG_ACTIVATION_THRESHOLD_PX`, skips unchanged snapped values,
 * flushes synchronously on pointerup, and cancels pending frames on
 * pointercancel, Escape, or unmount.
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
    active = { ...initial, active: false };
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
    const wasActive = finalState.active;
    active = null;
    if (wasActive) {
      options.onPreviewChange(null);
    }
    return finalState;
  };

  const cancel = (): boolean => {
    if (!active) {
      coalescer.cancel();
      return false;
    }
    const wasActive = active.active;
    coalescer.cancel();
    active = null;
    if (wasActive) {
      options.onPreviewChange(null);
    }
    return true;
  };

  const dispose = () => {
    coalescer.cancel();
    active = null;
  };

  const getCurrent = () => active;

  return { begin, move, finish, cancel, dispose, getCurrent };
}

export interface PlayheadScrubState {
  initialTimeSec: number;
  previewTimeSec: number;
  originX: number;
  originY: number;
  rect: CachedContainerRect;
  timelineSpan: number;
  active: boolean;
  outOfBand: boolean;
}

export interface PlayheadScrubFinishResult {
  committed: boolean;
  aborted: boolean;
  initialTimeSec: number;
  finalTimeSec: number;
  wasScrubbing: boolean;
}

export interface PlayheadScrubControllerOptions {
  onPreviewTime: (timeSec: number) => void;
  verticalAbortPx?: number;
  schedulers?: RafSchedulers;
}

export interface PlayheadScrubController {
  begin: (
    rect: CachedContainerRect,
    initialTimeSec: number,
    clientX: number,
    clientY: number,
    timelineSpan: number,
  ) => boolean;
  move: (clientX: number, clientY: number) => boolean;
  finish: (clientX: number, clientY: number) => PlayheadScrubFinishResult | null;
  cancel: () => number | null;
  dispose: () => void;
  isActive: () => boolean;
  isScrubbing: () => boolean;
  getCurrent: () => PlayheadScrubState | null;
}

function computeTimeSecFromRulerRect(
  rect: CachedContainerRect,
  clientX: number,
  timelineSpan: number,
): number {
  if (rect.width <= 0 || timelineSpan <= 0) return 0;
  const ratio = Math.max(0, Math.min(1, (clientX - rect.left) / rect.width));
  return Math.min(timelineSpan, ratio * timelineSpan);
}

/**
 * Pure rAF-coalesced playhead scrub controller that defers `onSeek` from
 * `pointerdown` to `pointerup`, promotes drags past 4px to smooth compositor
 * preview with zero per-move layout reads, and supports aborting via vertical
 * off-band release, `pointercancel`, or `Escape`.
 */
export function createPlayheadScrubController(
  options: PlayheadScrubControllerOptions,
): PlayheadScrubController {
  const verticalAbortPx =
    options.verticalAbortPx !== undefined &&
    Number.isFinite(options.verticalAbortPx) &&
    options.verticalAbortPx >= 0
      ? options.verticalAbortPx
      : PLAYHEAD_SCRUB_VERTICAL_ABORT_PX;

  let current: PlayheadScrubState | null = null;
  const coalescer = createRafCoalescer<number>(
    (sec) => {
      options.onPreviewTime(sec);
    },
    options.schedulers,
  );

  const isWithinVerticalBand = (rect: CachedContainerRect, clientY: number): boolean =>
    clientY >= rect.top - verticalAbortPx &&
    clientY <= rect.top + rect.height + verticalAbortPx;

  const begin = (
    rect: CachedContainerRect,
    initialTimeSec: number,
    clientX: number,
    clientY: number,
    timelineSpan: number,
  ): boolean => {
    coalescer.cancel();
    if (rect.width <= 0) {
      current = null;
      return false;
    }
    current = {
      initialTimeSec,
      previewTimeSec: initialTimeSec,
      originX: clientX,
      originY: clientY,
      rect: {
        left: rect.left,
        top: rect.top,
        width: rect.width,
        height: rect.height,
      },
      timelineSpan,
      active: false,
      outOfBand: false,
    };
    return true;
  };

  const move = (clientX: number, clientY: number): boolean => {
    if (!current) return false;
    const isNowActive =
      current.active ||
      Math.hypot(clientX - current.originX, clientY - current.originY) >
        PLAYHEAD_SCRUB_ACTIVATION_THRESHOLD_PX;
    if (!isNowActive) {
      return false;
    }

    const outOfBand = !isWithinVerticalBand(current.rect, clientY);
    const nextPreviewSec = outOfBand
      ? current.initialTimeSec
      : computeTimeSecFromRulerRect(current.rect, clientX, current.timelineSpan);

    const changed =
      !current.active ||
      outOfBand !== current.outOfBand ||
      nextPreviewSec !== current.previewTimeSec;
    if (!changed) {
      return false;
    }

    current = {
      ...current,
      active: true,
      outOfBand,
      previewTimeSec: nextPreviewSec,
    };
    coalescer.schedule(nextPreviewSec);
    return true;
  };

  const finish = (
    clientX: number,
    clientY: number,
  ): PlayheadScrubFinishResult | null => {
    if (!current) return null;
    coalescer.cancel();
    const snapshot = current;
    current = null;

    if (!isWithinVerticalBand(snapshot.rect, clientY)) {
      return {
        committed: false,
        aborted: true,
        initialTimeSec: snapshot.initialTimeSec,
        finalTimeSec: snapshot.initialTimeSec,
        wasScrubbing: snapshot.active,
      };
    }

    const finalTimeSec = computeTimeSecFromRulerRect(
      snapshot.rect,
      clientX,
      snapshot.timelineSpan,
    );
    return {
      committed: true,
      aborted: false,
      initialTimeSec: snapshot.initialTimeSec,
      finalTimeSec,
      wasScrubbing: snapshot.active,
    };
  };

  const cancel = (): number | null => {
    if (!current) {
      coalescer.cancel();
      return null;
    }
    const initialTimeSec = current.initialTimeSec;
    coalescer.cancel();
    current = null;
    return initialTimeSec;
  };

  const dispose = () => {
    coalescer.cancel();
    current = null;
  };

  const isActive = () => current !== null;
  const isScrubbing = () => current !== null && current.active;
  const getCurrent = () => current;

  return {
    begin,
    move,
    finish,
    cancel,
    dispose,
    isActive,
    isScrubbing,
    getCurrent,
  };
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
