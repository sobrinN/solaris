export type LivePoliteness = "polite" | "assertive";

export const DEFAULT_DEBOUNCE_MS = 150;

export interface DebouncedAnnouncementOptions {
  /** Politeness level for the announcement. Defaults to "polite". */
  politeness?: LivePoliteness;
  /** Trailing debounce delay in milliseconds. Defaults to 150ms. */
  delayMs?: number;
}

export interface DebounceTimerAdapter {
  setTimeout: (fn: () => void, ms: number) => ReturnType<typeof setTimeout>;
  clearTimeout: (handle: ReturnType<typeof setTimeout>) => void;
}

const DEFAULT_TIMER_ADAPTER: DebounceTimerAdapter = {
  setTimeout: (fn, ms) => globalThis.setTimeout(fn, ms),
  clearTimeout: (handle) => globalThis.clearTimeout(handle),
};

export interface ProgressAnnouncementOptions {
  /** Minimum percentage increment between announcements. Defaults to 25. */
  step?: number;
  /** Force announcement for terminal states (completed, failed, cancelled). */
  terminal?: boolean;
  /** Politeness level for the announcement. Defaults to "polite". */
  politeness?: LivePoliteness;
}

export interface LiveAnnouncementEvent {
  politeness: LivePoliteness;
  message: string;
  /** Incremented whenever the same message is re-announced so DOM updates trigger AT speech. */
  sequence: number;
}

export interface LiveAnnouncerState {
  polite: string;
  assertive: string;
  politeSeq: number;
  assertiveSeq: number;
}

/**
 * Pure controller managing polite/assertive live-region state, keyed trailing-debounce
 * announcements, and throttled progress announcements so screen readers are never
 * flooded with rapid updates.
 */
export class LiveAnnouncerController {
  private state: LiveAnnouncerState = {
    polite: "",
    assertive: "",
    politeSeq: 0,
    assertiveSeq: 0,
  };

  private progressBuckets = new Map<string, number>();
  private debounceTimers = new Map<string, ReturnType<typeof setTimeout>>();
  private readonly timers: DebounceTimerAdapter;

  constructor(timers: DebounceTimerAdapter = DEFAULT_TIMER_ADAPTER) {
    this.timers = timers;
  }

  getState(): LiveAnnouncerState {
    return { ...this.state };
  }

  announce(
    rawMessage: string,
    politeness: LivePoliteness = "polite",
  ): LiveAnnouncementEvent | null {
    const message = rawMessage.trim();
    if (!message) return null;

    if (politeness === "assertive") {
      this.state = {
        ...this.state,
        assertive: message,
        assertiveSeq: this.state.assertiveSeq + 1,
      };
      return {
        politeness: "assertive",
        message,
        sequence: this.state.assertiveSeq,
      };
    }

    this.state = {
      ...this.state,
      polite: message,
      politeSeq: this.state.politeSeq + 1,
    };
    return {
      politeness: "polite",
      message,
      sequence: this.state.politeSeq,
    };
  }

  /**
   * Coalesces rapid announcements under the same key with a trailing debounce
   * (default 150ms) so high-frequency interactions (e.g. keyboard nudges or pointer trims)
   * announce only the settled value.
   */
  announceDebounced(
    key: string,
    rawMessage: string,
    onEmit: (event: LiveAnnouncementEvent) => void,
    options: DebouncedAnnouncementOptions = {},
  ): void {
    const message = rawMessage.trim();
    if (!message) return;

    this.cancelDebounced(key);

    const politeness = options.politeness ?? "polite";
    const delayMs =
      options.delayMs !== undefined && Number.isFinite(options.delayMs)
        ? Math.max(0, options.delayMs)
        : DEFAULT_DEBOUNCE_MS;

    if (delayMs === 0) {
      const event = this.announce(message, politeness);
      if (event) {
        onEmit(event);
      }
      return;
    }

    const handle = this.timers.setTimeout(() => {
      this.debounceTimers.delete(key);
      const event = this.announce(message, politeness);
      if (event) {
        onEmit(event);
      }
    }, delayMs);
    this.debounceTimers.set(key, handle);
  }

  /**
   * Cancels a pending debounced announcement for `key`, or all pending debounced
   * announcements when `key` is omitted.
   */
  cancelDebounced(key?: string): void {
    if (key !== undefined) {
      const existing = this.debounceTimers.get(key);
      if (existing !== undefined) {
        this.timers.clearTimeout(existing);
        this.debounceTimers.delete(key);
      }
      return;
    }

    for (const handle of this.debounceTimers.values()) {
      this.timers.clearTimeout(handle);
    }
    this.debounceTimers.clear();
  }

  /**
   * Throttles progress announcements to fixed percentage buckets (default 25%)
   * while always allowing terminal states through.
   */
  announceProgress(
    key: string,
    percent: number,
    message: string,
    options: ProgressAnnouncementOptions = {},
  ): LiveAnnouncementEvent | null {
    const step = Math.max(1, Math.round(options.step ?? 25));
    const politeness = options.politeness ?? "polite";
    const clamped = Number.isFinite(percent)
      ? Math.max(0, Math.min(100, Math.round(percent)))
      : 0;
    const bucket = Math.floor(clamped / step) * step;

    if (options.terminal) {
      this.progressBuckets.delete(key);
      return this.announce(message, politeness);
    }

    const lastBucket = this.progressBuckets.get(key);
    // Reset tracking if a new run starts at a lower percentage bucket than the previous one.
    if (lastBucket !== undefined && bucket < lastBucket) {
      this.progressBuckets.set(key, bucket);
      return this.announce(message, politeness);
    }

    if (lastBucket !== undefined && bucket <= lastBucket) {
      return null;
    }

    this.progressBuckets.set(key, bucket);
    return this.announce(message, politeness);
  }

  resetProgress(key: string): void {
    this.progressBuckets.delete(key);
  }

  clear(politeness?: LivePoliteness): void {
    if (!politeness || politeness === "polite") {
      this.state = { ...this.state, polite: "" };
    }
    if (!politeness || politeness === "assertive") {
      this.state = { ...this.state, assertive: "" };
    }
  }
}

export interface LiveAnnouncementSink {
  commit: (politeness: LivePoliteness, message: string) => void;
  clear: () => void;
}

interface RegisteredLiveSink {
  id: string;
  sink: LiveAnnouncementSink;
}

/**
 * LIFO stack of active dialog-scoped live region sinks.
 * When a native <dialog> is promoted to the browser top layer via showModal(),
 * root live regions become inert; routing to the topmost active dialog sink
 * keeps announcements reachable by assistive technology.
 */
export class LiveSinkRegistry {
  private stack: RegisteredLiveSink[] = [];

  register(id: string, sink: LiveAnnouncementSink): void {
    const existingIndex = this.stack.findIndex((entry) => entry.id === id);
    if (existingIndex !== -1) {
      this.stack.splice(existingIndex, 1);
    }
    this.stack.push({ id, sink });
  }

  unregister(id: string): void {
    const existingIndex = this.stack.findIndex((entry) => entry.id === id);
    if (existingIndex !== -1) {
      this.stack.splice(existingIndex, 1);
    }
  }

  getActiveSink(fallback: LiveAnnouncementSink): LiveAnnouncementSink {
    if (this.stack.length === 0) {
      return fallback;
    }
    return this.stack[this.stack.length - 1].sink;
  }

  has(id: string): boolean {
    return this.stack.some((entry) => entry.id === id);
  }

  size(): number {
    return this.stack.length;
  }
}
