export interface RafSchedulers {
  requestFrame: (cb: () => void) => number;
  cancelFrame: (id: number) => void;
}

export interface RafCoalescer<T> {
  /** Schedule `value` to be emitted on the next animation frame, replacing any pending value. */
  schedule: (value: T) => void;
  /** Cancel any pending animation frame and immediately emit the latest pending value (if any). */
  flush: () => T | undefined;
  /** Cancel any pending animation frame and discard any pending value without emitting. */
  cancel: () => void;
  /** Returns whether a pending value is currently queued. */
  hasPending: () => boolean;
}

const DEFAULT_SCHEDULERS: RafSchedulers = {
  requestFrame: (cb) => requestAnimationFrame(cb),
  cancelFrame: (id) => cancelAnimationFrame(id),
};

/**
 * Coalesces high-frequency pointermove updates to at most one emission per
 * animation frame, with synchronous `flush()` on pointerup so final values
 * always match the pointer release position.
 */
export function createRafCoalescer<T>(
  onEmit: (value: T) => void,
  schedulers: RafSchedulers = DEFAULT_SCHEDULERS,
): RafCoalescer<T> {
  let frameId: number | null = null;
  let hasValue = false;
  let pendingValue: T | undefined;

  const schedule = (value: T) => {
    pendingValue = value;
    hasValue = true;
    if (frameId === null) {
      frameId = schedulers.requestFrame(() => {
        frameId = null;
        if (!hasValue) return;
        const next = pendingValue as T;
        hasValue = false;
        pendingValue = undefined;
        onEmit(next);
      });
    }
  };

  const flush = (): T | undefined => {
    if (frameId !== null) {
      schedulers.cancelFrame(frameId);
      frameId = null;
    }
    if (!hasValue) return undefined;
    const next = pendingValue as T;
    hasValue = false;
    pendingValue = undefined;
    onEmit(next);
    return next;
  };

  const cancel = () => {
    if (frameId !== null) {
      schedulers.cancelFrame(frameId);
      frameId = null;
    }
    hasValue = false;
    pendingValue = undefined;
  };

  const hasPending = () => hasValue;

  return { schedule, flush, cancel, hasPending };
}
