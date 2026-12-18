import assert from "node:assert/strict";
import { describe, it } from "node:test";
import type { LogEntry, LogLevel } from "@solaris/engine-client";
import { createLogStore } from "./logStore.ts";

function makeLog(
  id: string,
  level: LogLevel = "info",
  overrides: Partial<LogEntry> = {},
): LogEntry {
  return {
    id,
    timestamp: overrides.timestamp ?? `2026-01-01T00:00:${id.padStart(2, "0")}Z`,
    level,
    source: overrides.source ?? "swarm",
    project_id: "project_id" in overrides ? overrides.project_id : "proj-1",
    run_id: overrides.run_id ?? null,
    agent_id: overrides.agent_id ?? null,
    message: overrides.message ?? `Log message ${id}`,
    details: overrides.details ?? null,
  };
}

describe("LogStore", () => {
  it("deduplicates entries by id in O(1) and notifies zero listeners on duplicate append", () => {
    const store = createLogStore();
    let notifications = 0;
    const unsubscribe = store.subscribe(() => {
      notifications += 1;
    });

    const first = makeLog("1", "info");
    store.append(first);
    assert.equal(notifications, 1);
    assert.equal(store.getEntries().length, 1);

    // Duplicate ID must be a no-op with zero listener notifications
    store.append(makeLog("1", "error", { message: "duplicate with different level" }));
    assert.equal(notifications, 1);
    assert.equal(store.getEntries().length, 1);
    assert.equal(store.getErrorCount(), 0);
    assert.equal(store.getEntries()[0].message, "Log message 1");

    unsubscribe();
  });

  it("keeps getErrorCount() unchanged on non-error appends and tracks warnCount accurately", () => {
    const store = createLogStore();
    store.append(makeLog("1", "debug"));
    store.append(makeLog("2", "info"));
    store.append(makeLog("3", "warn"));

    assert.equal(store.getErrorCount(), 0);
    assert.equal(store.getWarnCount(), 1);

    store.append(makeLog("4", "error"));
    assert.equal(store.getErrorCount(), 1);
    assert.equal(store.getWarnCount(), 1);

    store.append(makeLog("5", "info"));
    assert.equal(store.getErrorCount(), 1);
    assert.equal(store.getWarnCount(), 1);
  });

  it("caps buffer at 400 entries by default and updates counters on eviction", () => {
    const store = createLogStore();

    // First 10 are errors, next 15 are warnings, next 375 are info => 400 total
    for (let i = 0; i < 400; i += 1) {
      const level: LogLevel = i < 10 ? "error" : i < 25 ? "warn" : "info";
      store.append(
        makeLog(`e-${i}`, level, {
          timestamp: `2026-01-01T00:00:${String(i).padStart(4, "0")}Z`,
        }),
      );
    }

    assert.equal(store.getEntries().length, 400);
    assert.equal(store.getErrorCount(), 10);
    assert.equal(store.getWarnCount(), 15);
    assert.equal(store.getEntries()[0].id, "e-0");
    assert.equal(store.getEntries()[399].id, "e-399");

    // Append 15 more info entries: evicts all 10 errors and 5 warnings
    for (let i = 400; i < 415; i += 1) {
      store.append(makeLog(`e-${i}`, "info"));
    }

    assert.equal(store.getEntries().length, 400);
    assert.equal(store.getErrorCount(), 0);
    assert.equal(store.getWarnCount(), 10);
    assert.equal(store.getEntries()[0].id, "e-15");
    assert.equal(store.getEntries()[399].id, "e-414");

    // An evicted ID can be appended again cleanly because it was removed from seenIds
    store.append(makeLog("e-0", "error"));
    assert.equal(store.getEntries().length, 400);
    assert.equal(store.getErrorCount(), 1);
    assert.equal(store.getWarnCount(), 9);
    assert.equal(store.getEntries()[399].id, "e-0");
  });

  it("supports custom maxEntries including cap of 1", () => {
    const store = createLogStore(1);
    store.append(makeLog("a", "error"));
    assert.equal(store.getEntries().map((e) => e.id).join(","), "a");
    assert.equal(store.getErrorCount(), 1);

    store.append(makeLog("b", "warn"));
    assert.equal(store.getEntries().map((e) => e.id).join(","), "b");
    assert.equal(store.getErrorCount(), 0);
    assert.equal(store.getWarnCount(), 1);
  });

  it("merges entries with timestamp.localeCompare sorting, ID replacement, and 400-entry cap", () => {
    const store = createLogStore(4);
    store.append(makeLog("b", "info", { timestamp: "2026-01-01T00:00:02Z", message: "old b" }));
    store.append(makeLog("d", "warn", { timestamp: "2026-01-01T00:00:04Z" }));

    store.merge([
      makeLog("a", "error", { timestamp: "2026-01-01T00:00:01Z" }),
      makeLog("c", "error", { timestamp: "2026-01-01T00:00:03Z" }),
      makeLog("b", "error", { timestamp: "2026-01-01T00:00:02Z", message: "updated b" }),
      makeLog("e", "info", { timestamp: "2026-01-01T00:00:05Z" }),
    ]);

    // 5 unique entries sorted by timestamp -> capped to latest 4: b, c, d, e (a evicted)
    const entries = store.getEntries();
    assert.deepEqual(
      entries.map((e) => e.id),
      ["b", "c", "d", "e"],
    );
    assert.equal(entries[0].message, "updated b");
    assert.equal(store.getErrorCount(), 2);
    assert.equal(store.getWarnCount(), 1);

    // Subsequent append after merge must not mutate previously returned snapshot
    store.append(makeLog("f", "info", { timestamp: "2026-01-01T00:00:06Z" }));
    assert.deepEqual(
      entries.map((e) => e.id),
      ["b", "c", "d", "e"],
    );
    assert.deepEqual(
      store.getEntries().map((e) => e.id),
      ["c", "d", "e", "f"],
    );
    assert.equal(store.getErrorCount(), 1);
    assert.equal(store.getWarnCount(), 1);
  });

  it("does not notify listeners on empty merge, empty clear, or non-matching clearProject", () => {
    const store = createLogStore();
    let notifications = 0;
    store.subscribe(() => {
      notifications += 1;
    });

    store.clear();
    store.merge([]);
    store.clearProject("proj-missing");
    assert.equal(notifications, 0);

    store.append(makeLog("1", "error", { project_id: "proj-1" }));
    assert.equal(notifications, 1);

    store.clearProject("proj-other");
    assert.equal(notifications, 1);
    assert.equal(store.getEntries().length, 1);
  });

  it("clears only matching project entries on clearProject and recomputes counters", () => {
    const store = createLogStore();
    store.append(makeLog("1", "error", { project_id: "proj-1" }));
    store.append(makeLog("2", "warn", { project_id: "proj-2" }));
    store.append(makeLog("3", "error", { project_id: null }));
    store.append(makeLog("4", "warn", { project_id: "proj-1" }));

    assert.equal(store.getErrorCount(), 2);
    assert.equal(store.getWarnCount(), 2);

    store.clearProject("proj-1");
    assert.deepEqual(
      store.getEntries().map((e) => e.id),
      ["2", "3"],
    );
    assert.equal(store.getErrorCount(), 1);
    assert.equal(store.getWarnCount(), 1);

    store.clear();
    assert.equal(store.getEntries().length, 0);
    assert.equal(store.getErrorCount(), 0);
    assert.equal(store.getWarnCount(), 0);
  });

  it("returns referentially stable snapshots between mutations and supports multiple subscribers", () => {
    const store = createLogStore();
    let a = 0;
    let b = 0;
    const unsubA = store.subscribe(() => {
      a += 1;
    });
    const unsubB = store.subscribe(() => {
      b += 1;
    });

    const emptySnap1 = store.getEntries();
    const emptySnap2 = store.getEntries();
    assert.equal(emptySnap1, emptySnap2);

    store.append(makeLog("1", "info"));
    assert.equal(a, 1);
    assert.equal(b, 1);

    const snap1 = store.getEntries();
    const snap2 = store.getEntries();
    assert.equal(snap1, snap2);

    unsubA();
    store.append(makeLog("2", "info"));
    assert.equal(a, 1);
    assert.equal(b, 2);
    assert.notEqual(store.getEntries(), snap1);

    unsubB();
    store.append(makeLog("3", "info"));
    assert.equal(a, 1);
    assert.equal(b, 2);
  });
});
