export type LivePoliteness = "polite" | "assertive";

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
 * Pure controller managing polite/assertive live-region state and throttled progress
 * announcements so screen readers are never flooded with rapid percentage updates.
 */
export class LiveAnnouncerController {
  private state: LiveAnnouncerState = {
    polite: "",
    assertive: "",
    politeSeq: 0,
    assertiveSeq: 0,
  };

  private progressBuckets = new Map<string, number>();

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
