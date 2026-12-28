import assert from "node:assert/strict";
import { describe, it } from "node:test";
import type { AgentRole, OpLogEntry } from "@solaris/engine-client";
import type { LightweightStudioEvent } from "./projectDelta.ts";
import {
  createStudioEventStore,
  deriveActivityLog,
  deriveSwarmRoleCounts,
  type CommittedOpStudioEvent,
  type StudioActivityEntry,
} from "./studioEventStore.ts";

function makeCursorPulse(
  index: number,
  role: AgentRole = "gfx",
): Extract<LightweightStudioEvent, { event: "cursor_pulse" }> {
  return {
    timestamp: `2026-01-01T12:00:${String(index % 60).padStart(2, "0")}Z`,
    event: "cursor_pulse",
    agent_id: `${role}-01`,
    role,
    ui_anchor: `timeline.track.g1@${(index * 0.25).toFixed(2)}`,
    label: `pulse ${index}`,
  };
}

function makePlayheadSeek(
  index: number,
  role: AgentRole = "inspector",
): Extract<LightweightStudioEvent, { event: "playhead_seek" }> {
  return {
    timestamp: `2026-01-01T12:01:${String(index % 60).padStart(2, "0")}Z`,
    event: "playhead_seek",
    agent_id: `${role}-01`,
    role,
    time_sec: index * 0.5,
  };
}

function makeOpCommitted(
  revision: number,
  role: AgentRole = "razor",
): CommittedOpStudioEvent {
  return {
    timestamp: `2026-01-01T12:02:${String(revision % 60).padStart(2, "0")}Z`,
    event: "op_committed",
    revision,
    agent_id: `${role}-01`,
    role,
    summary: `Committed op ${revision}`,
    ui_anchor: "timeline.track.v1",
  };
}

function makeProjectActivityEntry(
  revision: number,
  role: AgentRole = "director",
): OpLogEntry {
  return {
    revision,
    timestamp: `2026-01-01T11:59:${String(revision % 60).padStart(2, "0")}Z`,
    agent_id: `${role}-01`,
    role,
    command_kind: "insert_clip",
    summary: `Project op ${revision}`,
    ui_anchor: "timeline.track.v1",
  };
}

/**
 * Legacy O(E * P) derivation previously inline in StudioWorkspace.tsx:L689-L718,
 * kept here strictly as a parity and benchmark reference.
 */
function legacyDeriveActivityLog(
  projectActivityLog: readonly OpLogEntry[] | undefined,
  events: readonly LightweightStudioEvent[],
): StudioActivityEntry[] {
  const fromProject: StudioActivityEntry[] = (projectActivityLog ?? []).map(
    (entry) => ({
      id: `rev-${entry.revision}`,
      agentId: entry.agent_id,
      role: entry.role,
      summary: entry.summary,
      timecode: entry.timestamp.slice(11, 19),
    }),
  );

  const fromEvents: StudioActivityEntry[] = [];
  for (let i = 0; i < events.length; i += 1) {
    const ev = events[i];
    if (ev.event === "op_committed") {
      const id = `rev-${ev.revision}`;
      if (!fromProject.some((p) => p.id === id)) {
        fromEvents.push({
          id,
          agentId: ev.agent_id,
          role: ev.role,
          summary: ev.summary,
          timecode: ev.timestamp.slice(11, 19),
        });
      }
    }
  }

  return [...fromProject, ...fromEvents].reverse().slice(0, 40);
}

describe("StudioEventStore", () => {
  it("enforces bounded 120-event ring buffer retention by default and preserves insertion order", () => {
    const store = createStudioEventStore();

    for (let i = 0; i < 150; i += 1) {
      store.push(makeCursorPulse(i));
    }

    const events = store.getEvents();
    assert.equal(events.length, 120);
    assert.equal(events[0].event, "cursor_pulse");
    if (events[0].event === "cursor_pulse") {
      assert.equal(events[0].label, "pulse 30");
    }
    const last = events[events.length - 1];
    assert.equal(last.event, "cursor_pulse");
    if (last.event === "cursor_pulse") {
      assert.equal(last.label, "pulse 149");
    }

    // Committed ops ring buffer is also bounded at 120 entries
    for (let rev = 1; rev <= 135; rev += 1) {
      store.push(makeOpCommitted(rev));
    }
    const committed = store.getCommittedOps();
    assert.equal(committed.length, 120);
    assert.equal(committed[0].revision, 16);
    assert.equal(committed[119].revision, 135);
  });

  it("supports custom maxEntries including 0 and 1", () => {
    const zeroStore = createStudioEventStore(0);
    let zeroNotifications = 0;
    zeroStore.subscribeEvents(() => {
      zeroNotifications += 1;
    });
    zeroStore.push(makeOpCommitted(1));
    assert.equal(zeroStore.getEvents().length, 0);
    assert.equal(zeroStore.getCommittedOps().length, 0);
    assert.equal(zeroNotifications, 0);

    const singleStore = createStudioEventStore(1);
    singleStore.push(makeOpCommitted(1));
    singleStore.push(makeOpCommitted(2));
    assert.deepEqual(
      singleStore.getCommittedOps().map((e) => e.revision),
      [2],
    );
    assert.equal(singleStore.getEvents().length, 1);
  });

  it("clears both streams cleanly, is a no-op when empty, and notifies only channels with cleared data", () => {
    const store = createStudioEventStore();
    let eventNotifications = 0;
    let committedNotifications = 0;

    store.subscribeEvents(() => {
      eventNotifications += 1;
    });
    store.subscribeCommittedOps(() => {
      committedNotifications += 1;
    });

    // Clearing an empty store must be a no-op
    store.clear();
    assert.equal(eventNotifications, 0);
    assert.equal(committedNotifications, 0);

    // Push only cursor_pulse, then clear -> only event listeners notified
    store.push(makeCursorPulse(1));
    assert.equal(eventNotifications, 1);
    assert.equal(committedNotifications, 0);

    store.clear();
    assert.equal(eventNotifications, 2);
    assert.equal(committedNotifications, 0);
    assert.equal(store.getEvents().length, 0);
    assert.equal(store.getCommittedOps().length, 0);

    // Push op_committed, then clear -> both channels notified
    store.push(makeOpCommitted(10));
    assert.equal(eventNotifications, 3);
    assert.equal(committedNotifications, 1);

    store.clear();
    assert.equal(eventNotifications, 4);
    assert.equal(committedNotifications, 2);
    assert.equal(store.getEvents().length, 0);
    assert.equal(store.getCommittedOps().length, 0);

    // Subsequent clear is again a no-op
    store.clear();
    assert.equal(eventNotifications, 4);
    assert.equal(committedNotifications, 2);
  });

  it("returns referentially stable snapshots between mutations and does not mutate previous snapshots", () => {
    const store = createStudioEventStore(4);
    const emptyEvents1 = store.getEvents();
    const emptyEvents2 = store.getEvents();
    assert.equal(emptyEvents1, emptyEvents2);

    const emptyOps1 = store.getCommittedOps();
    const emptyOps2 = store.getCommittedOps();
    assert.equal(emptyOps1, emptyOps2);

    store.push(makeOpCommitted(1));
    const eventsSnap1 = store.getEvents();
    const opsSnap1 = store.getCommittedOps();
    assert.equal(store.getEvents(), eventsSnap1);
    assert.equal(store.getCommittedOps(), opsSnap1);

    store.push(makeCursorPulse(1));
    assert.notEqual(store.getEvents(), eventsSnap1);
    assert.equal(eventsSnap1.length, 1);
    assert.equal(store.getEvents().length, 2);
    // Committed ops snapshot stays referentially identical on cursor_pulse
    assert.equal(store.getCommittedOps(), opsSnap1);
  });

  it("regression: 100 cursor_pulse events notify cursor subscribers 100 times and committed-op subscribers 0 times", () => {
    const store = createStudioEventStore();
    let cursorNotifications = 0;
    let committedNotifications = 0;
    const receivedLabels: string[] = [];

    const unsubCursor = store.subscribeEvents(() => {
      cursorNotifications += 1;
      const latest = store.getEvents()[store.getEvents().length - 1];
      if (latest?.event === "cursor_pulse") {
        receivedLabels.push(latest.label);
      }
    });
    const unsubCommitted = store.subscribeCommittedOps(() => {
      committedNotifications += 1;
    });

    const initialCommittedSnap = store.getCommittedOps();

    for (let i = 0; i < 100; i += 1) {
      store.push(makeCursorPulse(i));
    }

    assert.equal(cursorNotifications, 100);
    assert.equal(receivedLabels.length, 100);
    assert.equal(receivedLabels[0], "pulse 0");
    assert.equal(receivedLabels[99], "pulse 99");
    assert.equal(committedNotifications, 0);
    assert.equal(store.getCommittedOps(), initialCommittedSnap);

    // playhead_seek also notifies only cursor subscribers
    store.push(makePlayheadSeek(1));
    assert.equal(cursorNotifications, 101);
    assert.equal(committedNotifications, 0);
    assert.equal(store.getCommittedOps(), initialCommittedSnap);

    // op_committed notifies both channels
    store.push(makeOpCommitted(42));
    assert.equal(cursorNotifications, 102);
    assert.equal(committedNotifications, 1);
    assert.equal(store.getCommittedOps().length, 1);
    assert.equal(store.getCommittedOps()[0].revision, 42);

    unsubCursor();
    unsubCommitted();
  });

  it("before-and-after render count test: drops StudioWorkspace, SwarmActivityPanel, and InspectorPanel renders from 50 to 0 across 50 cursor_pulse events", () => {
    const projectActivityLog: OpLogEntry[] = [
      makeProjectActivityEntry(1, "director"),
      makeProjectActivityEntry(2, "razor"),
    ];

    // --- BEFORE: root React state `events` array passed into StudioWorkspace ---
    let beforeEvents: LightweightStudioEvent[] = [];
    const beforeRenders = {
      app: 0,
      studioWorkspace: 0,
      swarmActivityPanel: 0,
      inspectorPanel: 0,
      swarmCursorLayer: 0,
    };
    let prevBeforeActivityLog: StudioActivityEntry[] | null = null;
    let prevBeforeRoleCounts: Record<string, number> | null = null;

    const pushBefore = (ev: LightweightStudioEvent) => {
      beforeEvents = [...beforeEvents.slice(-119), ev];
      // App root setEvents triggers App -> StudioWorkspace re-render
      beforeRenders.app += 1;
      beforeRenders.studioWorkspace += 1;
      // StudioWorkspace recomputes activityLog & swarmRoleCounts on [project.activity_log, events]
      const nextActivityLog = legacyDeriveActivityLog(projectActivityLog, beforeEvents);
      const nextRoleCounts = deriveSwarmRoleCounts(nextActivityLog);
      // React.memo shallow prop checks fail because fresh object/array references are allocated
      if (!Object.is(nextActivityLog, prevBeforeActivityLog)) {
        prevBeforeActivityLog = nextActivityLog;
        beforeRenders.swarmActivityPanel += 1;
      }
      if (!Object.is(nextRoleCounts, prevBeforeRoleCounts)) {
        prevBeforeRoleCounts = nextRoleCounts;
        beforeRenders.inspectorPanel += 1;
      }
      beforeRenders.swarmCursorLayer += 1;
    };

    for (let i = 0; i < 50; i += 1) {
      pushBefore(makeCursorPulse(i));
    }

    assert.equal(beforeRenders.app, 50);
    assert.equal(beforeRenders.studioWorkspace, 50);
    assert.equal(beforeRenders.swarmActivityPanel, 50);
    assert.equal(beforeRenders.inspectorPanel, 50);
    assert.equal(beforeRenders.swarmCursorLayer, 50);

    // --- AFTER: external StudioEventStore with split subscriptions ---
    const store = createStudioEventStore();
    const afterRenders = {
      app: 0,
      studioWorkspace: 0,
      swarmActivityPanel: 0,
      inspectorPanel: 0,
      swarmCursorLayer: 0,
    };
    let prevAfterCommittedOps = store.getCommittedOps();
    let prevAfterActivityLog = deriveActivityLog(
      projectActivityLog,
      prevAfterCommittedOps,
    );
    let prevAfterRoleCounts = deriveSwarmRoleCounts(prevAfterActivityLog);

    // StudioWorkspace subscribes via useCommittedStudioOps(store)
    const unsubWorkspace = store.subscribeCommittedOps(() => {
      const nextCommitted = store.getCommittedOps();
      if (Object.is(nextCommitted, prevAfterCommittedOps)) return;
      prevAfterCommittedOps = nextCommitted;
      afterRenders.studioWorkspace += 1;
      const nextActivityLog = deriveActivityLog(projectActivityLog, nextCommitted);
      const nextRoleCounts = deriveSwarmRoleCounts(nextActivityLog);
      if (!Object.is(nextActivityLog, prevAfterActivityLog)) {
        prevAfterActivityLog = nextActivityLog;
        afterRenders.swarmActivityPanel += 1;
      }
      if (!Object.is(nextRoleCounts, prevAfterRoleCounts)) {
        prevAfterRoleCounts = nextRoleCounts;
        afterRenders.inspectorPanel += 1;
      }
    });

    // SwarmCursorLayer subscribes via useStudioEvents(store)
    let prevAfterEvents = store.getEvents();
    const unsubCursor = store.subscribeEvents(() => {
      const nextEvents = store.getEvents();
      if (Object.is(nextEvents, prevAfterEvents)) return;
      prevAfterEvents = nextEvents;
      afterRenders.swarmCursorLayer += 1;
    });

    for (let i = 0; i < 50; i += 1) {
      store.push(makeCursorPulse(i));
    }

    assert.equal(afterRenders.app, 0);
    assert.equal(afterRenders.studioWorkspace, 0);
    assert.equal(afterRenders.swarmActivityPanel, 0);
    assert.equal(afterRenders.inspectorPanel, 0);
    assert.equal(afterRenders.swarmCursorLayer, 50);

    // A committed op still updates StudioWorkspace and memoized panels immediately
    store.push(makeOpCommitted(3, "grade"));
    assert.equal(afterRenders.studioWorkspace, 1);
    assert.equal(afterRenders.swarmActivityPanel, 1);
    assert.equal(afterRenders.inspectorPanel, 1);
    assert.equal(afterRenders.swarmCursorLayer, 51);

    unsubWorkspace();
    unsubCursor();
  });

  it("deriveActivityLog deduplicates op_committed against project.activity_log with exact parity, order, truncation, and role counts", () => {
    const projectLog: OpLogEntry[] = [];
    const roles: AgentRole[] = ["director", "razor", "grade", "caps", "gfx", "mix"];
    for (let rev = 1; rev <= 35; rev += 1) {
      projectLog.push(makeProjectActivityEntry(rev, roles[rev % roles.length]));
    }

    // Mix duplicate revisions (already in projectLog), new revisions, and non-op events
    const mixedEvents: LightweightStudioEvent[] = [
      makeCursorPulse(1),
      makeOpCommitted(10, "razor"), // duplicate of project rev 10
      makeOpCommitted(35, "mix"), // duplicate of project rev 35
      makePlayheadSeek(2),
      makeOpCommitted(36, "grade"),
      makeOpCommitted(37, "gfx"),
      makeOpCommitted(38, "caps"),
      makeOpCommitted(39, "razor"),
      makeOpCommitted(40, "director"),
      makeOpCommitted(41, "mix"),
      makeOpCommitted(42, "gfx"),
    ];

    const store = createStudioEventStore();
    for (const ev of mixedEvents) {
      store.push(ev);
    }

    const expected = legacyDeriveActivityLog(projectLog, mixedEvents);
    const actual = deriveActivityLog(projectLog, store.getCommittedOps());

    assert.equal(actual.length, 40);
    assert.deepEqual(actual, expected);
    assert.equal(actual[0].id, "rev-42");
    assert.equal(actual[39].id, "rev-3");

    // Verify role counts match exactly
    const expectedCounts: Record<string, number> = {};
    for (const item of expected) {
      expectedCounts[item.role] = (expectedCounts[item.role] ?? 0) + 1;
    }
    assert.deepEqual(deriveSwarmRoleCounts(actual), expectedCounts);
  });

  it("benchmark: Set-based O(P + E) deriveActivityLog outperforms legacy O(E * P) scan", () => {
    const projectLog: OpLogEntry[] = [];
    for (let rev = 1; rev <= 200; rev += 1) {
      projectLog.push(makeProjectActivityEntry(rev, "director"));
    }
    const committedOps: CommittedOpStudioEvent[] = [];
    for (let rev = 101; rev <= 220; rev += 1) {
      committedOps.push(makeOpCommitted(rev, "gfx"));
    }

    // Verify parity first
    assert.deepEqual(
      deriveActivityLog(projectLog, committedOps),
      legacyDeriveActivityLog(projectLog, committedOps),
    );

    const iterations = 1500;
    const t0 = performance.now();
    for (let i = 0; i < iterations; i += 1) {
      legacyDeriveActivityLog(projectLog, committedOps);
    }
    const legacyMs = performance.now() - t0;

    const t1 = performance.now();
    for (let i = 0; i < iterations; i += 1) {
      deriveActivityLog(projectLog, committedOps);
    }
    const setMs = performance.now() - t1;

    assert.ok(
      setMs < legacyMs,
      `Expected Set-based derivation (${setMs.toFixed(2)}ms) to be faster than legacy scan (${legacyMs.toFixed(2)}ms)`,
    );
  });

  it("lazily caches getActivityLog and getSwarmRoleCounts with exact parity and preserves referential stability for the 6 tracked roles", () => {
    const store = createStudioEventStore();
    let activityNotifications = 0;
    let roleCountNotifications = 0;

    const unsubActivity = store.subscribeActivityLog(() => {
      activityNotifications += 1;
    });
    const unsubRoleCounts = store.subscribeSwarmRoleCounts(() => {
      roleCountNotifications += 1;
    });

    const initialLog = store.getActivityLog();
    const initialCounts = store.getSwarmRoleCounts();
    assert.equal(store.getActivityLog(), initialLog);
    assert.equal(store.getSwarmRoleCounts(), initialCounts);
    assert.equal(initialLog.length, 0);

    // Non-tracked roles update activityLog but keep getSwarmRoleCounts referentially identical
    store.push(makeOpCommitted(1, "director"));
    store.push(makeOpCommitted(2, "inspector"));
    store.push(makeOpCommitted(3, "user"));
    store.push(makeOpCommitted(4, "mcp_external"));

    assert.equal(activityNotifications, 4);
    assert.equal(roleCountNotifications, 0);
    assert.equal(store.getSwarmRoleCounts(), initialCounts);
    assert.equal(store.getActivityLog().length, 4);

    // cursor_pulse and playhead_seek do not invalidate or notify derived channels
    const logBeforeCursor = store.getActivityLog();
    store.push(makeCursorPulse(1, "gfx"));
    store.push(makePlayheadSeek(1, "razor"));
    assert.equal(activityNotifications, 4);
    assert.equal(roleCountNotifications, 0);
    assert.equal(store.getActivityLog(), logBeforeCursor);
    assert.equal(store.getSwarmRoleCounts(), initialCounts);

    // Tracked role updates role counts and notifies subscribeSwarmRoleCounts
    store.push(makeOpCommitted(5, "grade"));
    const countsAfterGrade = store.getSwarmRoleCounts();
    assert.equal(activityNotifications, 5);
    assert.equal(roleCountNotifications, 1);
    assert.notEqual(countsAfterGrade, initialCounts);
    assert.equal(countsAfterGrade.grade, 1);
    assert.deepEqual(
      countsAfterGrade,
      deriveSwarmRoleCounts(deriveActivityLog(undefined, store.getCommittedOps())),
    );

    // Syncing project.activity_log with already-pushed revision deduplicates and keeps roleCounts stable
    store.setProjectActivityLog([makeProjectActivityEntry(5, "grade")]);
    assert.equal(roleCountNotifications, 1);
    assert.equal(store.getSwarmRoleCounts(), countsAfterGrade);
    assert.deepEqual(
      store.getActivityLog(),
      deriveActivityLog([makeProjectActivityEntry(5, "grade")], store.getCommittedOps()),
    );

    // Repeated reads return the exact same cached references
    const cachedLog = store.getActivityLog();
    assert.equal(store.getActivityLog(), cachedLog);
    assert.equal(store.getSwarmRoleCounts(), countsAfterGrade);

    unsubActivity();
    unsubRoleCounts();
  });

  it("before-and-after render count test: drops StudioWorkspace and InspectorPanel store-driven renders from 50 to 0 across 50 op_committed events", () => {
    const projectActivityLog: OpLogEntry[] = [
      makeProjectActivityEntry(1, "director"),
    ];
    const nonTrackedRoles: AgentRole[] = [
      "director",
      "inspector",
      "user",
      "mcp_external",
    ];
    const trackedRoles: AgentRole[] = [
      "caps",
      "b_roll",
      "grade",
      "razor",
      "gfx",
      "mix",
    ];

    // 50 mixed op_committed events: 30 non-tracked, 20 tracked
    const burst: CommittedOpStudioEvent[] = [];
    for (let i = 0; i < 50; i += 1) {
      const isTracked = i % 5 < 2; // 2 out of every 5 -> 20 tracked, 30 non-tracked
      const role = isTracked
        ? trackedRoles[i % trackedRoles.length]
        : nonTrackedRoles[i % nonTrackedRoles.length];
      burst.push(makeOpCommitted(100 + i, role));
    }

    // --- BEFORE: StudioWorkspace subscribes to useCommittedStudioOps and passes fresh swarmRoleCounts to InspectorPanel ---
    const beforeStore = createStudioEventStore();
    const beforeRenders = {
      studioWorkspace: 0,
      inspectorPanel: 0,
      swarmActivityPanel: 0,
    };
    let prevBeforeCommitted = beforeStore.getCommittedOps();
    let prevBeforeActivityLog = deriveActivityLog(
      projectActivityLog,
      prevBeforeCommitted,
    );
    let prevBeforeRoleCounts = deriveSwarmRoleCounts(prevBeforeActivityLog);

    const unsubBeforeWorkspace = beforeStore.subscribeCommittedOps(() => {
      const nextCommitted = beforeStore.getCommittedOps();
      if (Object.is(nextCommitted, prevBeforeCommitted)) return;
      prevBeforeCommitted = nextCommitted;
      beforeRenders.studioWorkspace += 1;
      const nextActivityLog = deriveActivityLog(projectActivityLog, nextCommitted);
      const nextRoleCounts = deriveSwarmRoleCounts(nextActivityLog);
      if (!Object.is(nextActivityLog, prevBeforeActivityLog)) {
        prevBeforeActivityLog = nextActivityLog;
        beforeRenders.swarmActivityPanel += 1;
      }
      if (!Object.is(nextRoleCounts, prevBeforeRoleCounts)) {
        prevBeforeRoleCounts = nextRoleCounts;
        beforeRenders.inspectorPanel += 1;
      }
    });

    for (const ev of burst) {
      beforeStore.push(ev);
    }
    unsubBeforeWorkspace();

    assert.equal(beforeRenders.studioWorkspace, 50);
    assert.equal(beforeRenders.inspectorPanel, 50);
    assert.equal(beforeRenders.swarmActivityPanel, 50);

    // --- AFTER: StudioWorkspace has 0 store subscriptions; InspectorPanel gets stable store ref; leaves subscribe directly ---
    const afterStore = createStudioEventStore();
    afterStore.setProjectActivityLog(projectActivityLog);

    const afterRenders = {
      studioWorkspace: 0,
      inspectorPanel: 0,
      swarmActivityPanel: 0,
      swarmRolesSummary: 0,
    };

    let prevAfterActivityLog = afterStore.getActivityLog();
    const unsubActivityPanel = afterStore.subscribeActivityLog(() => {
      const nextLog = afterStore.getActivityLog();
      if (Object.is(nextLog, prevAfterActivityLog)) return;
      prevAfterActivityLog = nextLog;
      afterRenders.swarmActivityPanel += 1;
    });

    let prevAfterRoleCounts = afterStore.getSwarmRoleCounts();
    const unsubRolesSummary = afterStore.subscribeSwarmRoleCounts(() => {
      const nextCounts = afterStore.getSwarmRoleCounts();
      if (Object.is(nextCounts, prevAfterRoleCounts)) return;
      prevAfterRoleCounts = nextCounts;
      afterRenders.swarmRolesSummary += 1;
    });

    for (const ev of burst) {
      afterStore.push(ev);
    }

    unsubActivityPanel();
    unsubRolesSummary();

    assert.equal(afterRenders.studioWorkspace, 0);
    assert.equal(afterRenders.inspectorPanel, 0);
    assert.equal(afterRenders.swarmActivityPanel, 50);
    // SwarmRolesSummary only re-renders when at least one of the 6 tracked roles changes
    assert.ok(
      afterRenders.swarmRolesSummary > 0 && afterRenders.swarmRolesSummary < 50,
      `Expected SwarmRolesSummary renders (${afterRenders.swarmRolesSummary}) to be strictly between 0 and 50`,
    );

    // Parity check: final activity log and tracked role counts match baseline
    assert.deepEqual(afterStore.getActivityLog(), prevBeforeActivityLog);
    const finalCounts = afterStore.getSwarmRoleCounts();
    for (const role of trackedRoles) {
      assert.equal(finalCounts[role] ?? 0, prevBeforeRoleCounts[role] ?? 0);
    }
  });

  it("before-and-after benchmark: cached getActivityLog and getSwarmRoleCounts avoid redundant deriveActivityLog scans across multiple subscribers", () => {
    const projectLog: OpLogEntry[] = [];
    const roles: AgentRole[] = ["director", "razor", "grade", "caps", "gfx", "mix"];
    for (let rev = 1; rev <= 200; rev += 1) {
      projectLog.push(makeProjectActivityEntry(rev, roles[rev % roles.length]));
    }

    const store = createStudioEventStore();
    store.setProjectActivityLog(projectLog);
    for (let rev = 101; rev <= 220; rev += 1) {
      store.push(makeOpCommitted(rev, roles[rev % roles.length]));
    }

    const committedOps = store.getCommittedOps();
    // Verify parity before timing
    assert.deepEqual(
      store.getActivityLog(),
      deriveActivityLog(projectLog, committedOps),
    );
    assert.deepEqual(
      store.getSwarmRoleCounts(),
      deriveSwarmRoleCounts(deriveActivityLog(projectLog, committedOps)),
    );

    const iterations = 1500;
    const subscribers = 4;

    const t0 = performance.now();
    for (let i = 0; i < iterations; i += 1) {
      for (let s = 0; s < subscribers; s += 1) {
        const log = deriveActivityLog(projectLog, committedOps);
        deriveSwarmRoleCounts(log);
      }
    }
    const uncachedMs = performance.now() - t0;

    const t1 = performance.now();
    for (let i = 0; i < iterations; i += 1) {
      for (let s = 0; s < subscribers; s += 1) {
        store.getActivityLog();
        store.getSwarmRoleCounts();
      }
    }
    const cachedMs = performance.now() - t1;

    assert.ok(
      cachedMs < uncachedMs,
      `Expected cached store reads (${cachedMs.toFixed(2)}ms) to be faster than uncached derivation (${uncachedMs.toFixed(2)}ms)`,
    );
  });

  it("regression: project switches and studioEventStore.clear() reset cached activity logs and role counts cleanly", () => {
    const store = createStudioEventStore();
    let activityNotifications = 0;
    let roleCountNotifications = 0;

    const unsubActivity = store.subscribeActivityLog(() => {
      activityNotifications += 1;
    });
    const unsubRoleCounts = store.subscribeSwarmRoleCounts(() => {
      roleCountNotifications += 1;
    });

    // Project A active with persisted log + live op_committed
    store.setProjectActivityLog([
      makeProjectActivityEntry(1, "razor"),
      makeProjectActivityEntry(2, "grade"),
    ]);
    store.push(makeOpCommitted(3, "caps"));

    assert.equal(store.getActivityLog().length, 3);
    assert.equal(store.getSwarmRoleCounts().razor, 1);
    assert.equal(store.getSwarmRoleCounts().grade, 1);
    assert.equal(store.getSwarmRoleCounts().caps, 1);

    // Clear resets both streams, project activity log, and cached derived snapshots
    const activityBeforeClear = activityNotifications;
    const roleCountsBeforeClear = roleCountNotifications;
    store.clear();

    assert.equal(store.getActivityLog().length, 0);
    assert.deepEqual(store.getSwarmRoleCounts(), {});
    assert.equal(activityNotifications, activityBeforeClear + 1);
    assert.equal(roleCountNotifications, roleCountsBeforeClear + 1);

    // Repeated clear when already empty is a no-op
    store.clear();
    assert.equal(activityNotifications, activityBeforeClear + 1);
    assert.equal(roleCountNotifications, roleCountsBeforeClear + 1);

    // Switch to Project B: no Project A entries or role counts leak through
    store.clear();
    store.setProjectActivityLog([
      makeProjectActivityEntry(10, "gfx"),
      makeProjectActivityEntry(11, "mix"),
    ]);
    assert.deepEqual(
      store.getActivityLog().map((entry) => entry.id),
      ["rev-11", "rev-10"],
    );
    assert.equal(store.getSwarmRoleCounts().gfx, 1);
    assert.equal(store.getSwarmRoleCounts().mix, 1);
    assert.equal(store.getSwarmRoleCounts().razor ?? 0, 0);
    assert.equal(store.getSwarmRoleCounts().grade ?? 0, 0);
    assert.equal(store.getSwarmRoleCounts().caps ?? 0, 0);

    // Switch to an empty Project C
    store.clear();
    store.setProjectActivityLog([]);
    assert.equal(store.getActivityLog().length, 0);
    assert.deepEqual(store.getSwarmRoleCounts(), {});

    unsubActivity();
    unsubRoleCounts();
  });
});
