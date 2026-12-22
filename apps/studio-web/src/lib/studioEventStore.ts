import { useSyncExternalStore } from "react";
import type { AgentRole, OpLogEntry } from "@solaris/engine-client";
import type { LightweightStudioEvent } from "./projectDelta.ts";

export type StudioEventStoreListener = () => void;

export type CommittedOpStudioEvent = Extract<
  LightweightStudioEvent,
  { event: "op_committed" }
>;

export interface StudioActivityEntry {
  id: string;
  agentId: string;
  role: AgentRole;
  summary: string;
  timecode: string;
}

export interface StudioEventStore {
  push: (event: LightweightStudioEvent) => void;
  clear: () => void;
  getEvents: () => readonly LightweightStudioEvent[];
  getCommittedOps: () => readonly CommittedOpStudioEvent[];
  subscribeEvents: (listener: StudioEventStoreListener) => () => void;
  subscribeCommittedOps: (listener: StudioEventStoreListener) => () => void;
}

const EMPTY_EVENTS: readonly LightweightStudioEvent[] = Object.freeze([]);
const EMPTY_COMMITTED_OPS: readonly CommittedOpStudioEvent[] = Object.freeze([]);

function normalizeMaxEntries(maxEntries: number): number {
  return Number.isFinite(maxEntries) ? Math.max(0, Math.floor(maxEntries)) : 120;
}

/**
 * Zero-dependency external store for lightweight WebSocket studio events
 * (`op_committed`, `cursor_pulse`, `playhead_seek`) with bounded ring-buffer
 * retention and separate notification channels:
 *
 * - `subscribeEvents` / `getEvents`: live cursor stream for `SwarmCursorLayer`
 *   (notified on every pushed event and on non-empty `clear`).
 * - `subscribeCommittedOps` / `getCommittedOps`: committed-op snapshot for
 *   `StudioWorkspace` activity log & role counts (notified ONLY on `op_committed`
 *   or when `clear` empties non-empty committed ops).
 */
export function createStudioEventStore(maxEntries = 120): StudioEventStore {
  const cap = normalizeMaxEntries(maxEntries);

  let eventsRing: LightweightStudioEvent[] = [];
  let eventsHead = 0;
  let eventsSize = 0;
  let eventsSnapshot: readonly LightweightStudioEvent[] | null = EMPTY_EVENTS;
  const eventListeners = new Set<StudioEventStoreListener>();

  let committedRing: CommittedOpStudioEvent[] = [];
  let committedHead = 0;
  let committedSize = 0;
  let committedSnapshot: readonly CommittedOpStudioEvent[] | null =
    EMPTY_COMMITTED_OPS;
  const committedListeners = new Set<StudioEventStoreListener>();

  const emitEvents = (): void => {
    for (const listener of eventListeners) {
      listener();
    }
  };

  const emitCommittedOps = (): void => {
    for (const listener of committedListeners) {
      listener();
    }
  };

  const getEvents = (): readonly LightweightStudioEvent[] => {
    if (eventsSnapshot !== null) {
      return eventsSnapshot;
    }
    if (eventsSize === 0) {
      eventsSnapshot = EMPTY_EVENTS;
      return eventsSnapshot;
    }
    const out = new Array<LightweightStudioEvent>(eventsSize);
    for (let i = 0; i < eventsSize; i += 1) {
      out[i] = eventsRing[(eventsHead + i) % cap];
    }
    eventsSnapshot = out;
    return eventsSnapshot;
  };

  const getCommittedOps = (): readonly CommittedOpStudioEvent[] => {
    if (committedSnapshot !== null) {
      return committedSnapshot;
    }
    if (committedSize === 0) {
      committedSnapshot = EMPTY_COMMITTED_OPS;
      return committedSnapshot;
    }
    const out = new Array<CommittedOpStudioEvent>(committedSize);
    for (let i = 0; i < committedSize; i += 1) {
      out[i] = committedRing[(committedHead + i) % cap];
    }
    committedSnapshot = out;
    return committedSnapshot;
  };

  const push = (event: LightweightStudioEvent): void => {
    if (cap === 0) {
      return;
    }

    if (eventsSize < cap) {
      eventsRing[(eventsHead + eventsSize) % cap] = event;
      eventsSize += 1;
    } else {
      eventsRing[eventsHead] = event;
      eventsHead = (eventsHead + 1) % cap;
    }
    eventsSnapshot = null;

    if (event.event === "op_committed") {
      if (committedSize < cap) {
        committedRing[(committedHead + committedSize) % cap] = event;
        committedSize += 1;
      } else {
        committedRing[committedHead] = event;
        committedHead = (committedHead + 1) % cap;
      }
      committedSnapshot = null;
      emitEvents();
      emitCommittedOps();
      return;
    }

    emitEvents();
  };

  const clear = (): void => {
    const hadEvents = eventsSize > 0;
    const hadCommitted = committedSize > 0;
    if (!hadEvents && !hadCommitted) {
      return;
    }

    if (hadEvents) {
      eventsRing = [];
      eventsHead = 0;
      eventsSize = 0;
      eventsSnapshot = EMPTY_EVENTS;
    }

    if (hadCommitted) {
      committedRing = [];
      committedHead = 0;
      committedSize = 0;
      committedSnapshot = EMPTY_COMMITTED_OPS;
    }

    if (hadEvents) {
      emitEvents();
    }
    if (hadCommitted) {
      emitCommittedOps();
    }
  };

  const subscribeEvents = (
    listener: StudioEventStoreListener,
  ): (() => void) => {
    eventListeners.add(listener);
    return () => {
      eventListeners.delete(listener);
    };
  };

  const subscribeCommittedOps = (
    listener: StudioEventStoreListener,
  ): (() => void) => {
    committedListeners.add(listener);
    return () => {
      committedListeners.delete(listener);
    };
  };

  return {
    push,
    clear,
    getEvents,
    getCommittedOps,
    subscribeEvents,
    subscribeCommittedOps,
  };
}

/**
 * React hook subscribing to the live studio event stream (`cursor_pulse`,
 * `op_committed`, `playhead_seek`). Intended for `SwarmCursorLayer`.
 */
export function useStudioEvents(
  store: StudioEventStore,
): readonly LightweightStudioEvent[] {
  return useSyncExternalStore(
    store.subscribeEvents,
    store.getEvents,
    store.getEvents,
  );
}

/**
 * React hook subscribing ONLY to the committed-op snapshot (`op_committed`
 * and `clear`). High-frequency `cursor_pulse` and `playhead_seek` events do
 * not trigger re-renders for subscribers of this hook.
 */
export function useCommittedStudioOps(
  store: StudioEventStore,
): readonly CommittedOpStudioEvent[] {
  return useSyncExternalStore(
    store.subscribeCommittedOps,
    store.getCommittedOps,
    store.getCommittedOps,
  );
}

/**
 * Merges `project.activity_log` with live `op_committed` studio events using
 * O(1) `Set` revision deduplication, returning the newest `limit` entries in
 * reverse chronological order.
 */
export function deriveActivityLog(
  projectActivityLog: readonly OpLogEntry[] | undefined,
  committedOps: readonly CommittedOpStudioEvent[],
  limit = 40,
): StudioActivityEntry[] {
  const projectEntries = projectActivityLog ?? [];
  const projectRevisions = new Set<number>();
  const fromProject: StudioActivityEntry[] = new Array(projectEntries.length);

  for (let i = 0; i < projectEntries.length; i += 1) {
    const entry = projectEntries[i];
    projectRevisions.add(entry.revision);
    fromProject[i] = {
      id: `rev-${entry.revision}`,
      agentId: entry.agent_id,
      role: entry.role,
      summary: entry.summary,
      timecode: entry.timestamp.slice(11, 19),
    };
  }

  const fromEvents: StudioActivityEntry[] = [];
  for (let i = 0; i < committedOps.length; i += 1) {
    const ev = committedOps[i];
    if (!projectRevisions.has(ev.revision)) {
      fromEvents.push({
        id: `rev-${ev.revision}`,
        agentId: ev.agent_id,
        role: ev.role,
        summary: ev.summary,
        timecode: ev.timestamp.slice(11, 19),
      });
    }
  }

  return [...fromProject, ...fromEvents].reverse().slice(0, limit);
}

/**
 * Computes per-role activity counts from a derived activity log.
 */
export function deriveSwarmRoleCounts(
  activityLog: readonly StudioActivityEntry[],
): Record<string, number> {
  const counts: Record<string, number> = {};
  for (let i = 0; i < activityLog.length; i += 1) {
    const role = activityLog[i].role;
    counts[role] = (counts[role] ?? 0) + 1;
  }
  return counts;
}
