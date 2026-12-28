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
  setProjectActivityLog: (
    projectActivityLog: readonly OpLogEntry[] | undefined,
  ) => void;
  clear: () => void;
  getEvents: () => readonly LightweightStudioEvent[];
  getCommittedOps: () => readonly CommittedOpStudioEvent[];
  getActivityLog: () => readonly StudioActivityEntry[];
  getSwarmRoleCounts: () => Readonly<Record<string, number>>;
  subscribeEvents: (listener: StudioEventStoreListener) => () => void;
  subscribeCommittedOps: (listener: StudioEventStoreListener) => () => void;
  subscribeActivityLog: (listener: StudioEventStoreListener) => () => void;
  subscribeSwarmRoleCounts: (listener: StudioEventStoreListener) => () => void;
}

export const TRACKED_SWARM_ROLES = [
  "caps",
  "b_roll",
  "grade",
  "razor",
  "gfx",
  "mix",
] as const;

const EMPTY_EVENTS: readonly LightweightStudioEvent[] = Object.freeze([]);
const EMPTY_COMMITTED_OPS: readonly CommittedOpStudioEvent[] = Object.freeze([]);
const EMPTY_PROJECT_ACTIVITY_LOG: readonly OpLogEntry[] = Object.freeze([]);
const EMPTY_ACTIVITY_LOG: readonly StudioActivityEntry[] = Object.freeze([]);
const EMPTY_ROLE_COUNTS: Readonly<Record<string, number>> = Object.freeze({});

function areTrackedRoleCountsEqual(
  a: Readonly<Record<string, number>>,
  b: Readonly<Record<string, number>>,
): boolean {
  for (let i = 0; i < TRACKED_SWARM_ROLES.length; i += 1) {
    const role = TRACKED_SWARM_ROLES[i];
    if ((a[role] ?? 0) !== (b[role] ?? 0)) {
      return false;
    }
  }
  return true;
}

function normalizeMaxEntries(maxEntries: number): number {
  return Number.isFinite(maxEntries) ? Math.max(0, Math.floor(maxEntries)) : 120;
}

/**
 * Zero-dependency external store for lightweight WebSocket studio events
 * (`op_committed`, `cursor_pulse`, `playhead_seek`) with bounded ring-buffer
 * retention, lazy derived telemetry caching, and separate notification channels:
 *
 * - `subscribeEvents` / `getEvents`: live cursor stream for `SwarmCursorLayer`
 *   (notified on every pushed event and on non-empty `clear`).
 * - `subscribeCommittedOps` / `getCommittedOps`: committed-op snapshot
 *   (notified ONLY on `op_committed` or when `clear` empties non-empty committed ops).
 * - `subscribeActivityLog` / `getActivityLog`: lazily cached merged activity log
 *   for `SwarmActivityPanel` (notified on `op_committed`, `setProjectActivityLog`,
 *   and non-empty `clear`).
 * - `subscribeSwarmRoleCounts` / `getSwarmRoleCounts`: lazily cached per-role
 *   counts for `SwarmRolesSummary` in `InspectorPanel`, preserving referential
 *   stability and suppressing notifications when the 6 tracked roles are unchanged.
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

  let projectActivityLog: readonly OpLogEntry[] = EMPTY_PROJECT_ACTIVITY_LOG;
  let activityLogSnapshot: readonly StudioActivityEntry[] | null =
    EMPTY_ACTIVITY_LOG;
  const activityLogListeners = new Set<StudioEventStoreListener>();

  let roleCountsSnapshot: Readonly<Record<string, number>> = EMPTY_ROLE_COUNTS;
  let roleCountsDirty = false;
  const roleCountListeners = new Set<StudioEventStoreListener>();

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

  const emitActivityLog = (): void => {
    for (const listener of activityLogListeners) {
      listener();
    }
  };

  const emitRoleCounts = (): void => {
    for (const listener of roleCountListeners) {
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

  const getActivityLog = (): readonly StudioActivityEntry[] => {
    if (activityLogSnapshot !== null) {
      return activityLogSnapshot;
    }
    if (projectActivityLog.length === 0 && committedSize === 0) {
      activityLogSnapshot = EMPTY_ACTIVITY_LOG;
      return activityLogSnapshot;
    }
    const derived = deriveActivityLog(projectActivityLog, getCommittedOps());
    activityLogSnapshot = derived.length === 0 ? EMPTY_ACTIVITY_LOG : derived;
    return activityLogSnapshot;
  };

  const getSwarmRoleCounts = (): Readonly<Record<string, number>> => {
    if (!roleCountsDirty) {
      return roleCountsSnapshot;
    }
    const log = getActivityLog();
    const nextCounts =
      log.length === 0 ? EMPTY_ROLE_COUNTS : deriveSwarmRoleCounts(log);
    if (!areTrackedRoleCountsEqual(roleCountsSnapshot, nextCounts)) {
      roleCountsSnapshot = nextCounts;
    }
    roleCountsDirty = false;
    return roleCountsSnapshot;
  };

  const notifyDerivedActivityChange = (): void => {
    activityLogSnapshot = null;
    roleCountsDirty = true;
    emitActivityLog();
    if (roleCountListeners.size > 0) {
      const prevCounts = roleCountsSnapshot;
      const nextCounts = getSwarmRoleCounts();
      if (!Object.is(prevCounts, nextCounts)) {
        emitRoleCounts();
      }
    }
  };

  const setProjectActivityLog = (
    next: readonly OpLogEntry[] | undefined,
  ): void => {
    const normalized =
      next && next.length > 0 ? next : EMPTY_PROJECT_ACTIVITY_LOG;
    if (Object.is(normalized, projectActivityLog)) {
      return;
    }
    projectActivityLog = normalized;
    notifyDerivedActivityChange();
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
      notifyDerivedActivityChange();
      return;
    }

    emitEvents();
  };

  const clear = (): void => {
    const hadEvents = eventsSize > 0;
    const hadCommitted = committedSize > 0;
    const hadProjectActivity = projectActivityLog.length > 0;
    if (!hadEvents && !hadCommitted && !hadProjectActivity) {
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

    const hadActivityChange = hadCommitted || hadProjectActivity;
    let roleCountsChanged = false;
    if (hadActivityChange) {
      projectActivityLog = EMPTY_PROJECT_ACTIVITY_LOG;
      activityLogSnapshot = EMPTY_ACTIVITY_LOG;
      const prevCounts = roleCountsSnapshot;
      roleCountsSnapshot = EMPTY_ROLE_COUNTS;
      roleCountsDirty = false;
      roleCountsChanged = !areTrackedRoleCountsEqual(
        prevCounts,
        EMPTY_ROLE_COUNTS,
      );
    }

    if (hadEvents) {
      emitEvents();
    }
    if (hadCommitted) {
      emitCommittedOps();
    }
    if (hadActivityChange) {
      emitActivityLog();
    }
    if (roleCountsChanged) {
      emitRoleCounts();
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

  const subscribeActivityLog = (
    listener: StudioEventStoreListener,
  ): (() => void) => {
    activityLogListeners.add(listener);
    return () => {
      activityLogListeners.delete(listener);
    };
  };

  const subscribeSwarmRoleCounts = (
    listener: StudioEventStoreListener,
  ): (() => void) => {
    roleCountListeners.add(listener);
    return () => {
      roleCountListeners.delete(listener);
    };
  };

  return {
    push,
    setProjectActivityLog,
    clear,
    getEvents,
    getCommittedOps,
    getActivityLog,
    getSwarmRoleCounts,
    subscribeEvents,
    subscribeCommittedOps,
    subscribeActivityLog,
    subscribeSwarmRoleCounts,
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
 * React hook subscribing to the lazily cached, deduplicated studio activity log.
 * Intended for `SwarmActivityPanel`.
 */
export function useStudioActivityLog(
  store: StudioEventStore,
): readonly StudioActivityEntry[] {
  return useSyncExternalStore(
    store.subscribeActivityLog,
    store.getActivityLog,
    store.getActivityLog,
  );
}

/**
 * React hook subscribing to the lazily cached Swarm role counts. Preserves
 * referential stability when counts for the 6 tracked summary roles do not change.
 * Intended for `SwarmRolesSummary` inside `InspectorPanel`.
 */
export function useSwarmRoleCounts(
  store: StudioEventStore,
): Readonly<Record<string, number>> {
  return useSyncExternalStore(
    store.subscribeSwarmRoleCounts,
    store.getSwarmRoleCounts,
    store.getSwarmRoleCounts,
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
