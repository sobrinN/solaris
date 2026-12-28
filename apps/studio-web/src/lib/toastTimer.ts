export const DEFAULT_STATUS_TOAST_DURATION_MS = 6000;

export interface WindowEscapeEventTargetLike {
  closest?: (selector: string) => unknown;
}

export interface WindowEscapeEventLike {
  key: string;
  defaultPrevented?: boolean;
  isComposing?: boolean;
  altKey?: boolean;
  ctrlKey?: boolean;
  metaKey?: boolean;
  shiftKey?: boolean;
  target?: EventTarget | WindowEscapeEventTargetLike | null;
}

export interface WindowEscapeDocumentLike {
  querySelector?: (selector: string) => unknown;
}

const DIALOG_TARGET_SELECTOR = '[role="dialog"], [aria-modal="true"], dialog[open]';

/**
 * Pure guard for global `window` Escape dismissal of `SolarToast` (WCAG 2.2 SC 2.4.11 Note 2).
 *
 * Returns true only for an unmodified Escape keydown event that has not already
 * been handled (`defaultPrevented === false`) and is not owned by an open modal
 * dialog (`dialog[open]`) or dialog target (`[role="dialog"]`, `[aria-modal="true"]`).
 */
export function shouldDismissToastOnWindowEscape(
  event: WindowEscapeEventLike,
  doc: WindowEscapeDocumentLike | null = typeof document !== "undefined" ? document : null,
): boolean {
  if (event.key !== "Escape") return false;
  if (event.defaultPrevented || event.isComposing) return false;
  if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return false;
  if (doc?.querySelector?.("dialog[open]")) return false;
  const target = event.target as WindowEscapeEventTargetLike | null | undefined;
  if (target && typeof target.closest === "function" && target.closest(DIALOG_TARGET_SELECTOR)) {
    return false;
  }
  return true;
}

export type ToastPauseReason = "hover" | "focus";

export type ToastTimerHandle = ReturnType<typeof setTimeout>;

export interface ToastTimerScheduler {
  now: () => number;
  setTimeout: (callback: () => void, delayMs: number) => ToastTimerHandle;
  clearTimeout: (handle: ToastTimerHandle) => void;
}

export interface ToastTimerOptions {
  /** Auto-dismiss duration in milliseconds, or `null` to disable auto-dismissal. */
  durationMs: number | null;
  /** Called once when an active countdown reaches 0ms. */
  onExpire: () => void;
  /** Optional injectable clock and timeout primitives for deterministic testing. */
  scheduler?: Partial<ToastTimerScheduler>;
}

export interface ToastTimerResetOptions {
  /** When true, also clears active hover/focus pause reasons. Defaults to false. */
  clearPauseReasons?: boolean;
}

export interface ToastTimerSnapshot {
  durationMs: number | null;
  remainingMs: number | null;
  running: boolean;
  paused: boolean;
  pinned: boolean;
  expired: boolean;
  pauseReasons: ReadonlyArray<ToastPauseReason>;
}

const DEFAULT_SCHEDULER: ToastTimerScheduler = {
  now: () => Date.now(),
  setTimeout: (callback, delayMs) => globalThis.setTimeout(callback, delayMs),
  clearTimeout: (handle) => globalThis.clearTimeout(handle),
};

function normalizeDuration(durationMs: number | null): number | null {
  if (durationMs === null) return null;
  if (!Number.isFinite(durationMs)) return null;
  return Math.max(0, Math.round(durationMs));
}

/**
 * Pure pausable countdown controller for auto-dismissing toasts.
 *
 * - Pauses when hover or focus is active and resumes from the remaining time
 *   only when all pause reasons clear (WCAG 2.2 SC 2.2.1 / Technique G4).
 * - Cancels auto-dismissal while `pinned` is true (WCAG 2.2 Technique G198).
 * - Disables auto-dismissal entirely when `durationMs` is `null` (e.g. error toasts).
 */
export class ToastTimerController {
  private readonly onExpire: () => void;
  private readonly scheduler: ToastTimerScheduler;
  private durationMs: number | null;
  private remainingMs: number | null;
  private readonly pauseReasons = new Set<ToastPauseReason>();
  private pinned = false;
  private expired = false;
  private disposed = false;
  private timerHandle: ToastTimerHandle | null = null;
  private startedAt: number | null = null;

  constructor(options: ToastTimerOptions) {
    this.onExpire = options.onExpire;
    this.scheduler = {
      now: options.scheduler?.now ?? DEFAULT_SCHEDULER.now,
      setTimeout: options.scheduler?.setTimeout ?? DEFAULT_SCHEDULER.setTimeout,
      clearTimeout: options.scheduler?.clearTimeout ?? DEFAULT_SCHEDULER.clearTimeout,
    };
    this.durationMs = normalizeDuration(options.durationMs);
    this.remainingMs = this.durationMs;
  }

  private clearActiveTimeout(): void {
    if (this.timerHandle !== null) {
      this.scheduler.clearTimeout(this.timerHandle);
      this.timerHandle = null;
    }
  }

  private syncElapsed(): void {
    if (this.startedAt === null || this.remainingMs === null) return;
    const elapsed = Math.max(0, this.scheduler.now() - this.startedAt);
    this.remainingMs = Math.max(0, this.remainingMs - elapsed);
    this.startedAt = null;
  }

  private canRun(): boolean {
    return (
      !this.disposed &&
      !this.expired &&
      !this.pinned &&
      this.durationMs !== null &&
      this.remainingMs !== null &&
      this.pauseReasons.size === 0
    );
  }

  private handleExpire(): void {
    this.timerHandle = null;
    this.startedAt = null;
    if (this.disposed || this.expired || this.pinned || this.pauseReasons.size > 0) {
      return;
    }
    this.remainingMs = 0;
    this.expired = true;
    this.onExpire();
  }

  start(): void {
    if (!this.canRun() || this.timerHandle !== null || this.remainingMs === null) {
      return;
    }
    if (this.remainingMs <= 0) {
      this.handleExpire();
      return;
    }
    this.startedAt = this.scheduler.now();
    this.timerHandle = this.scheduler.setTimeout(() => {
      this.handleExpire();
    }, this.remainingMs);
  }

  pause(reason: ToastPauseReason): void {
    if (this.disposed) return;
    this.pauseReasons.add(reason);
    if (this.timerHandle !== null) {
      this.syncElapsed();
      this.clearActiveTimeout();
    }
  }

  resume(reason: ToastPauseReason): void {
    if (this.disposed) return;
    this.pauseReasons.delete(reason);
    if (this.canRun()) {
      this.start();
    }
  }

  setPinned(pinned: boolean): void {
    if (this.disposed || this.pinned === pinned) return;
    this.pinned = pinned;
    if (pinned) {
      if (this.timerHandle !== null) {
        this.syncElapsed();
        this.clearActiveTimeout();
      }
    } else if (this.canRun()) {
      this.start();
    }
  }

  togglePinned(): boolean {
    this.setPinned(!this.pinned);
    return this.pinned;
  }

  reset(nextDurationMs?: number | null, options?: ToastTimerResetOptions): void {
    if (this.disposed) return;
    this.clearActiveTimeout();
    this.startedAt = null;
    this.expired = false;
    this.pinned = false;
    if (options?.clearPauseReasons) {
      this.pauseReasons.clear();
    }
    if (nextDurationMs !== undefined) {
      this.durationMs = normalizeDuration(nextDurationMs);
    }
    this.remainingMs = this.durationMs;
    if (this.canRun()) {
      this.start();
    }
  }

  dispose(): void {
    if (this.disposed) return;
    this.disposed = true;
    this.clearActiveTimeout();
    this.startedAt = null;
  }

  getSnapshot(): ToastTimerSnapshot {
    let liveRemaining = this.remainingMs;
    if (this.timerHandle !== null && this.startedAt !== null && liveRemaining !== null) {
      const elapsed = Math.max(0, this.scheduler.now() - this.startedAt);
      liveRemaining = Math.max(0, liveRemaining - elapsed);
    }
    return {
      durationMs: this.durationMs,
      remainingMs: liveRemaining,
      running: this.timerHandle !== null,
      paused: this.pauseReasons.size > 0,
      pinned: this.pinned,
      expired: this.expired,
      pauseReasons: Array.from(this.pauseReasons),
    };
  }
}
