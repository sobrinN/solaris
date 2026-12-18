import { useSyncExternalStore } from "react";
import type { LogEntry } from "@solaris/engine-client";

export type LogStoreListener = () => void;

export interface LogStore {
  append: (entry: LogEntry) => void;
  merge: (entries: readonly LogEntry[]) => void;
  clear: () => void;
  clearProject: (projectId: string) => void;
  getEntries: () => readonly LogEntry[];
  getErrorCount: () => number;
  getWarnCount: () => number;
  subscribe: (listener: LogStoreListener) => () => void;
}

const EMPTY_ENTRIES: readonly LogEntry[] = Object.freeze([]);

function normalizeMaxEntries(maxEntries: number): number {
  return Number.isFinite(maxEntries) ? Math.max(0, Math.floor(maxEntries)) : 400;
}

/**
 * Zero-dependency external store for diagnostic logs with O(1) deduplicated
 * ring-buffer appends and precomputed error/warn counters.
 * Allows high-volume `log_emitted` WebSocket events to update leaf React
 * subscribers without re-rendering App, StudioWorkspace, or closed LogsDrawer.
 */
export function createLogStore(maxEntries = 400): LogStore {
  const cap = normalizeMaxEntries(maxEntries);
  let ring: LogEntry[] = [];
  let head = 0;
  let size = 0;
  const seenIds = new Set<string>();
  let errorCount = 0;
  let warnCount = 0;
  let snapshot: readonly LogEntry[] | null = EMPTY_ENTRIES;
  const listeners = new Set<LogStoreListener>();

  const emit = (): void => {
    for (const listener of listeners) {
      listener();
    }
  };

  const resetFromOrdered = (ordered: LogEntry[]): void => {
    ring = ordered.slice();
    head = 0;
    size = ordered.length;
    seenIds.clear();
    errorCount = 0;
    warnCount = 0;
    for (let i = 0; i < ordered.length; i += 1) {
      const entry = ordered[i];
      seenIds.add(entry.id);
      if (entry.level === "error") {
        errorCount += 1;
      } else if (entry.level === "warn") {
        warnCount += 1;
      }
    }
    snapshot = ordered.length === 0 ? EMPTY_ENTRIES : ordered;
  };

  const getEntries = (): readonly LogEntry[] => {
    if (snapshot !== null) {
      return snapshot;
    }
    if (size === 0) {
      snapshot = EMPTY_ENTRIES;
      return snapshot;
    }
    const out = new Array<LogEntry>(size);
    for (let i = 0; i < size; i += 1) {
      out[i] = ring[(head + i) % cap];
    }
    snapshot = out;
    return snapshot;
  };

  const getErrorCount = (): number => errorCount;

  const getWarnCount = (): number => warnCount;

  const append = (entry: LogEntry): void => {
    if (cap === 0 || seenIds.has(entry.id)) {
      return;
    }
    if (size < cap) {
      ring[(head + size) % cap] = entry;
      size += 1;
    } else {
      const evicted = ring[head];
      seenIds.delete(evicted.id);
      if (evicted.level === "error") {
        errorCount -= 1;
      } else if (evicted.level === "warn") {
        warnCount -= 1;
      }
      ring[head] = entry;
      head = (head + 1) % cap;
    }
    seenIds.add(entry.id);
    if (entry.level === "error") {
      errorCount += 1;
    } else if (entry.level === "warn") {
      warnCount += 1;
    }
    snapshot = null;
    emit();
  };

  const merge = (incoming: readonly LogEntry[]): void => {
    if (cap === 0 || incoming.length === 0) {
      return;
    }
    const byId = new Map<string, LogEntry>();
    for (let i = 0; i < size; i += 1) {
      const existing = ring[(head + i) % cap];
      byId.set(existing.id, existing);
    }
    for (let i = 0; i < incoming.length; i += 1) {
      const entry = incoming[i];
      byId.set(entry.id, entry);
    }
    const merged = Array.from(byId.values());
    merged.sort((a, b) => a.timestamp.localeCompare(b.timestamp));
    const bounded = merged.length > cap ? merged.slice(-cap) : merged;
    resetFromOrdered(bounded);
    emit();
  };

  const clear = (): void => {
    if (size === 0) {
      return;
    }
    ring = [];
    head = 0;
    size = 0;
    seenIds.clear();
    errorCount = 0;
    warnCount = 0;
    snapshot = EMPTY_ENTRIES;
    emit();
  };

  const clearProject = (projectId: string): void => {
    if (size === 0) {
      return;
    }
    const kept: LogEntry[] = [];
    for (let i = 0; i < size; i += 1) {
      const entry = ring[(head + i) % cap];
      if (entry.project_id !== projectId) {
        kept.push(entry);
      }
    }
    if (kept.length === size) {
      return;
    }
    resetFromOrdered(kept);
    emit();
  };

  const subscribe = (listener: LogStoreListener): (() => void) => {
    listeners.add(listener);
    return () => {
      listeners.delete(listener);
    };
  };

  return {
    append,
    merge,
    clear,
    clearProject,
    getEntries,
    getErrorCount,
    getWarnCount,
    subscribe,
  };
}

/**
 * React hook subscribing to the full diagnostic log buffer snapshot.
 */
export function useLogEntries(store: LogStore): readonly LogEntry[] {
  return useSyncExternalStore(store.subscribe, store.getEntries, store.getEntries);
}

/**
 * Leaf React hook subscribing to the precomputed error log count.
 * Re-renders the calling component only when errorCount changes.
 */
export function useLogErrorCount(store: LogStore): number {
  return useSyncExternalStore(
    store.subscribe,
    store.getErrorCount,
    store.getErrorCount,
  );
}

/**
 * Leaf React hook subscribing to the precomputed warning log count.
 * Re-renders the calling component only when warnCount changes.
 */
export function useLogWarnCount(store: LogStore): number {
  return useSyncExternalStore(
    store.subscribe,
    store.getWarnCount,
    store.getWarnCount,
  );
}
