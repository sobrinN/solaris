import assert from "node:assert/strict";
import test from "node:test";
import {
  DEFAULT_DEBOUNCE_MS,
  FILTER_DEBOUNCE_MS,
  SUSPENSE_ANNOUNCE_DELAY_MS,
  FilterAnnouncementTracker,
  LiveAnnouncerController,
  LiveSinkRegistry,
  formatFilterResultsAnnouncement,
  resolveSuspenseAnnouncement,
  type DebounceTimerAdapter,
  type LiveAnnouncementEvent,
  type LiveAnnouncementSink,
  type LivePoliteness,
} from "./liveAnnouncer.ts";

function createFakeTimers() {
  let nextId = 1;
  let now = 0;
  const tasks = new Map<number, { dueAt: number; fn: () => void }>();

  const adapter: DebounceTimerAdapter = {
    setTimeout(fn, ms) {
      const id = nextId++;
      tasks.set(id, { dueAt: now + ms, fn });
      return id as unknown as ReturnType<typeof setTimeout>;
    },
    clearTimeout(handle) {
      tasks.delete(handle as unknown as number);
    },
  };

  const advance = (ms: number) => {
    now += ms;
    while (true) {
      let nextTask: [number, { dueAt: number; fn: () => void }] | null = null;
      for (const entry of tasks.entries()) {
        if (entry[1].dueAt <= now) {
          if (!nextTask || entry[1].dueAt < nextTask[1].dueAt) {
            nextTask = entry;
          }
        }
      }
      if (!nextTask) break;
      tasks.delete(nextTask[0]);
      nextTask[1].fn();
    }
  };

  return {
    adapter,
    advance,
    pendingCount: () => tasks.size,
  };
}

function createMockSink() {
  const commits: Array<{ politeness: LivePoliteness; message: string }> = [];
  let clearCount = 0;
  const sink: LiveAnnouncementSink = {
    commit(politeness, message) {
      commits.push({ politeness, message });
    },
    clear() {
      clearCount += 1;
    },
  };
  return {
    sink,
    commits,
    get clearCount() {
      return clearCount;
    },
  };
}

test("LiveAnnouncerController routes polite and assertive announcements independently", () => {
  const controller = new LiveAnnouncerController();

  const politeEvent = controller.announce("Copied to clipboard", "polite");
  assert.deepEqual(politeEvent, {
    politeness: "polite",
    message: "Copied to clipboard",
    sequence: 1,
  });

  const assertiveEvent = controller.announce("Export failed", "assertive");
  assert.deepEqual(assertiveEvent, {
    politeness: "assertive",
    message: "Export failed",
    sequence: 1,
  });

  assert.deepEqual(controller.getState(), {
    polite: "Copied to clipboard",
    assertive: "Export failed",
    politeSeq: 1,
    assertiveSeq: 1,
  });
});

test("LiveAnnouncerController increments sequence for repeated identical messages and ignores blank input", () => {
  const controller = new LiveAnnouncerController();

  assert.equal(controller.announce("   ", "polite"), null);

  const first = controller.announce("Logs copied", "polite");
  const second = controller.announce("Logs copied", "polite");

  assert.equal(first?.sequence, 1);
  assert.equal(second?.sequence, 2);
});

test("LiveAnnouncerController throttles rapid progress updates to 25% increments and always announces terminal states", () => {
  const controller = new LiveAnnouncerController();

  // 0% bucket announces
  const p0 = controller.announceProgress("export:1", 4, "Exporting 4%");
  assert.equal(p0?.message, "Exporting 4%");

  // Still inside 0..24% bucket -> suppressed
  assert.equal(controller.announceProgress("export:1", 12, "Exporting 12%"), null);
  assert.equal(controller.announceProgress("export:1", 24, "Exporting 24%"), null);

  // Crosses 25% bucket -> announces
  const p25 = controller.announceProgress("export:1", 25, "Exporting 25%");
  assert.equal(p25?.message, "Exporting 25%");

  // 49% still in 25% bucket -> suppressed
  assert.equal(controller.announceProgress("export:1", 49, "Exporting 49%"), null);

  // Crosses 50% bucket -> announces
  const p50 = controller.announceProgress("export:1", 52, "Exporting 52%");
  assert.equal(p50?.message, "Exporting 52%");

  // Terminal state (e.g. failed at 55%) always announces even inside same bucket
  const failed = controller.announceProgress("export:1", 55, "Export failed", {
    terminal: true,
    politeness: "assertive",
  });
  assert.deepEqual(failed, {
    politeness: "assertive",
    message: "Export failed",
    sequence: 1,
  });

  // After terminal state clears tracking, a new run at 10% announces again
  const restart = controller.announceProgress("export:1", 10, "Exporting 10%");
  assert.equal(restart?.message, "Exporting 10%");
});

test("LiveSinkRegistry routes to root fallback when no dialog sink is registered", () => {
  const registry = new LiveSinkRegistry();
  const root = createMockSink();

  assert.equal(registry.size(), 0);
  assert.equal(registry.getActiveSink(root.sink), root.sink);
});

test("LiveSinkRegistry maintains a LIFO stack for nested dialogs and restores previous sinks on close", () => {
  const registry = new LiveSinkRegistry();
  const root = createMockSink();
  const dialogA = createMockSink();
  const dialogB = createMockSink();

  registry.register("dialog-a", dialogA.sink);
  assert.equal(registry.size(), 1);
  assert.equal(registry.has("dialog-a"), true);
  assert.equal(registry.getActiveSink(root.sink), dialogA.sink);

  // Opening a second dialog on top routes to the topmost dialog
  registry.register("dialog-b", dialogB.sink);
  assert.equal(registry.size(), 2);
  assert.equal(registry.getActiveSink(root.sink), dialogB.sink);

  // Closing the top dialog restores routing to dialog A
  registry.unregister("dialog-b");
  assert.equal(registry.size(), 1);
  assert.equal(registry.has("dialog-b"), false);
  assert.equal(registry.getActiveSink(root.sink), dialogA.sink);

  // Closing dialog A restores routing to the root fallback
  registry.unregister("dialog-a");
  assert.equal(registry.size(), 0);
  assert.equal(registry.getActiveSink(root.sink), root.sink);
});

test("LiveSinkRegistry handles re-registration, out-of-order unregister, and unknown ids safely", () => {
  const registry = new LiveSinkRegistry();
  const root = createMockSink();
  const dialogA = createMockSink();
  const dialogB = createMockSink();

  registry.register("dialog-a", dialogA.sink);
  registry.register("dialog-b", dialogB.sink);

  // Re-registering dialog A moves it to the top without creating duplicates
  registry.register("dialog-a", dialogA.sink);
  assert.equal(registry.size(), 2);
  assert.equal(registry.getActiveSink(root.sink), dialogA.sink);

  // Unregistering underlying dialog B leaves dialog A active
  registry.unregister("dialog-b");
  assert.equal(registry.size(), 1);
  assert.equal(registry.getActiveSink(root.sink), dialogA.sink);

  // Unregistering an unknown id is a safe no-op
  registry.unregister("dialog-missing");
  assert.equal(registry.size(), 1);
  assert.equal(registry.getActiveSink(root.sink), dialogA.sink);
});

test("LiveAnnouncerController + LiveSinkRegistry route polite, assertive, repeated, and throttled progress messages across root and dialog sinks", () => {
  const controller = new LiveAnnouncerController();
  const registry = new LiveSinkRegistry();
  const root = createMockSink();
  const exportDialog = createMockSink();

  const dispatch = (event: ReturnType<LiveAnnouncerController["announce"]>) => {
    if (event) {
      registry.getActiveSink(root.sink).commit(event.politeness, event.message);
    }
  };

  // Without an open dialog, announcements go to root
  dispatch(controller.announce("Project saved", "polite"));
  assert.deepEqual(root.commits, [{ politeness: "polite", message: "Project saved" }]);
  assert.deepEqual(exportDialog.commits, []);

  // Open dialog -> polite, repeated, throttled progress, and assertive errors route to dialog
  registry.register("export-dialog", exportDialog.sink);
  dispatch(controller.announce("Copied endpoint", "polite"));
  dispatch(controller.announce("Copied endpoint", "polite"));
  dispatch(controller.announceProgress("export:42", 10, "Exporting 10%"));
  dispatch(controller.announceProgress("export:42", 18, "Exporting 18%")); // throttled
  dispatch(controller.announceProgress("export:42", 50, "Exporting 50%"));
  dispatch(
    controller.announceProgress("export:42", 55, "Export failed", {
      terminal: true,
      politeness: "assertive",
    }),
  );

  assert.deepEqual(exportDialog.commits, [
    { politeness: "polite", message: "Copied endpoint" },
    { politeness: "polite", message: "Copied endpoint" },
    { politeness: "polite", message: "Exporting 10%" },
    { politeness: "polite", message: "Exporting 50%" },
    { politeness: "assertive", message: "Export failed" },
  ]);
  assert.equal(root.commits.length, 1);

  // Close dialog -> announcements return to root
  registry.unregister("export-dialog");
  dispatch(controller.announce("Background sync failed", "assertive"));
  assert.deepEqual(root.commits, [
    { politeness: "polite", message: "Project saved" },
    { politeness: "assertive", message: "Background sync failed" },
  ]);
});

test("LiveAnnouncerController coalesces rapid keyed debounced announcements over default 150ms window", () => {
  const timers = createFakeTimers();
  const controller = new LiveAnnouncerController(timers.adapter);
  const emitted: LiveAnnouncementEvent[] = [];

  assert.equal(DEFAULT_DEBOUNCE_MS, 150);

  controller.announceDebounced("timeline-edit", "Intro moved to 1.10s", (e) => emitted.push(e));
  timers.advance(50);
  controller.announceDebounced("timeline-edit", "Intro moved to 1.20s", (e) => emitted.push(e));
  timers.advance(100);
  controller.announceDebounced("timeline-edit", "Intro moved to 1.30s", (e) => emitted.push(e));

  // Still inside trailing window of the last call
  timers.advance(149);
  assert.equal(emitted.length, 0);

  // Trailing edge fires once with the settled message
  timers.advance(1);
  assert.deepEqual(emitted, [
    { politeness: "polite", message: "Intro moved to 1.30s", sequence: 1 },
  ]);
  assert.equal(timers.pendingCount(), 0);

  // Subsequent identical debounced announcement increments sequence for repeat speech
  controller.announceDebounced("timeline-edit", "Intro moved to 1.30s", (e) => emitted.push(e));
  timers.advance(150);
  assert.deepEqual(emitted, [
    { politeness: "polite", message: "Intro moved to 1.30s", sequence: 1 },
    { politeness: "polite", message: "Intro moved to 1.30s", sequence: 2 },
  ]);
});

test("LiveAnnouncerController debounces independent keys separately and supports cancelDebounced, delayMs=0, and blank input", () => {
  const timers = createFakeTimers();
  const controller = new LiveAnnouncerController(timers.adapter);
  const emitted: LiveAnnouncementEvent[] = [];

  // Blank input is ignored
  controller.announceDebounced("timeline-edit", "   ", (e) => emitted.push(e));
  assert.equal(timers.pendingCount(), 0);

  // delayMs=0 emits synchronously
  controller.announceDebounced("instant", "Immediate status", (e) => emitted.push(e), {
    delayMs: 0,
  });
  assert.deepEqual(emitted, [
    { politeness: "polite", message: "Immediate status", sequence: 1 },
  ]);

  // Independent keys do not cancel each other
  controller.announceDebounced("key-a", "Nudged clip A", (e) => emitted.push(e), {
    delayMs: 100,
  });
  controller.announceDebounced("key-b", "Trimmed clip B", (e) => emitted.push(e), {
    delayMs: 200,
    politeness: "assertive",
  });
  assert.equal(timers.pendingCount(), 2);

  // Cancel only key-a
  controller.cancelDebounced("key-a");
  assert.equal(timers.pendingCount(), 1);

  timers.advance(200);
  assert.deepEqual(emitted, [
    { politeness: "polite", message: "Immediate status", sequence: 1 },
    { politeness: "assertive", message: "Trimmed clip B", sequence: 1 },
  ]);

  // Cancel all pending keys
  controller.announceDebounced("key-c", "Pending C", (e) => emitted.push(e));
  controller.announceDebounced("key-d", "Pending D", (e) => emitted.push(e));
  assert.equal(timers.pendingCount(), 2);
  controller.cancelDebounced();
  assert.equal(timers.pendingCount(), 0);
  timers.advance(500);
  assert.equal(emitted.length, 2);
});

test("formatFilterResultsAnnouncement formats singular, plural, empty, and invalid counts", () => {
  assert.equal(
    formatFilterResultsAnnouncement({
      count: 1,
      singularLabel: "project",
      pluralLabel: "projects",
      emptyMessage: "No matching projects.",
    }),
    "Showing 1 project.",
  );
  assert.equal(
    formatFilterResultsAnnouncement({
      count: 4,
      singularLabel: "project",
      pluralLabel: "projects",
      emptyMessage: "No matching projects.",
    }),
    "Showing 4 projects.",
  );
  assert.equal(
    formatFilterResultsAnnouncement({
      count: 0,
      singularLabel: "project",
      pluralLabel: "projects",
      emptyMessage: "No matching projects.",
    }),
    "No matching projects.",
  );
  assert.equal(
    formatFilterResultsAnnouncement({
      count: 0,
      singularLabel: "diagnostic log",
      pluralLabel: "diagnostic logs",
      emptyMessage: "No diagnostic logs match the current filter.",
    }),
    "No diagnostic logs match the current filter.",
  );
  assert.equal(
    formatFilterResultsAnnouncement({
      count: 0,
      singularLabel: "clip",
    }),
    "No matching clips.",
  );
  // Negative, NaN, and fractional counts are clamped safely
  assert.equal(
    formatFilterResultsAnnouncement({ count: -3, singularLabel: "project" }),
    "No matching projects.",
  );
  assert.equal(
    formatFilterResultsAnnouncement({ count: Number.NaN, singularLabel: "project" }),
    "No matching projects.",
  );
  assert.equal(
    formatFilterResultsAnnouncement({ count: 2.9, singularLabel: "project" }),
    "Showing 2 projects.",
  );
});

test("FilterAnnouncementTracker suppresses initial mount, debounces query edits by 300ms, announces toggles immediately, and resets on close", () => {
  assert.equal(FILTER_DEBOUNCE_MS, 300);
  const tracker = new FilterAnnouncementTracker();

  // Initial mount / open must produce zero announcements
  assert.equal(
    tracker.evaluate({
      active: true,
      query: "",
      filterKey: "all",
      count: 6,
      singularLabel: "diagnostic log",
      pluralLabel: "diagnostic logs",
      emptyMessage: "No diagnostic logs match the current filter.",
    }),
    null,
  );

  // Unrelated list count change (e.g. background log arrival) without filter change is ignored
  assert.equal(
    tracker.evaluate({
      active: true,
      query: "",
      filterKey: "all",
      count: 7,
      singularLabel: "diagnostic log",
      pluralLabel: "diagnostic logs",
      emptyMessage: "No diagnostic logs match the current filter.",
    }),
    null,
  );

  // Discrete severity toggle change announces immediately (delayMs = 0)
  assert.deepEqual(
    tracker.evaluate({
      active: true,
      query: "",
      filterKey: "error",
      count: 2,
      singularLabel: "diagnostic log",
      pluralLabel: "diagnostic logs",
      emptyMessage: "No diagnostic logs match the current filter.",
    }),
    {
      message: "Showing 2 diagnostic logs.",
      delayMs: 0,
    },
  );

  // Text query change uses 300ms trailing debounce
  assert.deepEqual(
    tracker.evaluate({
      active: true,
      query: "timeout",
      filterKey: "error",
      count: 0,
      singularLabel: "diagnostic log",
      pluralLabel: "diagnostic logs",
      emptyMessage: "No diagnostic logs match the current filter.",
    }),
    {
      message: "No diagnostic logs match the current filter.",
      delayMs: 300,
    },
  );

  // Closing the panel resets state so reopening does not announce
  assert.equal(
    tracker.evaluate({
      active: false,
      query: "",
      filterKey: "all",
      count: 7,
      singularLabel: "diagnostic log",
      pluralLabel: "diagnostic logs",
      emptyMessage: "No diagnostic logs match the current filter.",
    }),
    null,
  );
  assert.equal(
    tracker.evaluate({
      active: true,
      query: "",
      filterKey: "all",
      count: 7,
      singularLabel: "diagnostic log",
      pluralLabel: "diagnostic logs",
      emptyMessage: "No diagnostic logs match the current filter.",
    }),
    null,
  );
});

test("FilterAnnouncementTracker with LiveAnnouncerController debounces typing by 300ms and cancels on unmount", () => {
  const timers = createFakeTimers();
  const controller = new LiveAnnouncerController(timers.adapter);
  const tracker = new FilterAnnouncementTracker();
  const emitted: LiveAnnouncementEvent[] = [];

  const runFilterEval = (query: string, count: number) => {
    const decision = tracker.evaluate({
      active: true,
      query,
      count,
      singularLabel: "project",
      pluralLabel: "projects",
      emptyMessage: "No matching projects.",
    });
    if (decision) {
      controller.announceDebounced(
        "project-manager-filter",
        decision.message,
        (event) => emitted.push(event),
        { politeness: "polite", delayMs: decision.delayMs },
      );
    }
  };

  // Mount: suppressed
  runFilterEval("", 5);
  assert.equal(timers.pendingCount(), 0);
  assert.equal(emitted.length, 0);

  // Rapid typing settles on empty state after 300ms
  runFilterEval("z", 2);
  timers.advance(100);
  runFilterEval("zz", 0);
  timers.advance(299);
  assert.equal(emitted.length, 0);

  timers.advance(1);
  assert.deepEqual(emitted, [
    { politeness: "polite", message: "No matching projects.", sequence: 1 },
  ]);

  // Typing then unmounting cancels the pending debounce timer
  runFilterEval("a", 3);
  assert.equal(timers.pendingCount(), 1);
  controller.cancelDebounced("project-manager-filter");
  assert.equal(timers.pendingCount(), 0);
  timers.advance(500);
  assert.equal(emitted.length, 1);
});

test("LiveSinkRegistry.resolveSink supports root scope so closing-dialog announcements survive DialogLiveRegions cleanup", () => {
  const registry = new LiveSinkRegistry();
  const root = createMockSink();
  const brandDrawer = createMockSink();

  registry.register("brand-drawer", brandDrawer.sink);

  // Active scope routes to the open drawer
  registry.resolveSink(root.sink, "active").commit("polite", 'Created brand playbook "New Brand (2)"');
  assert.deepEqual(brandDrawer.commits, [
    { politeness: "polite", message: 'Created brand playbook "New Brand (2)"' },
  ]);
  assert.deepEqual(root.commits, []);

  // Root scope bypasses the open drawer so closing immediately afterward preserves the announcement
  registry.resolveSink(root.sink, "root").commit("polite", 'Saved brand playbook "Solaris"');
  registry.unregister("brand-drawer");
  brandDrawer.sink.clear();

  assert.equal(brandDrawer.clearCount, 1);
  assert.deepEqual(root.commits, [
    { politeness: "polite", message: 'Saved brand playbook "Solaris"' },
  ]);
});

test("resolveSuspenseAnnouncement configures immediate screen announcements, 150-200ms lazy delays, and silent/blank suppression", () => {
  assert.ok(
    SUSPENSE_ANNOUNCE_DELAY_MS >= 150 && SUSPENSE_ANNOUNCE_DELAY_MS <= 200,
    `Expected SUSPENSE_ANNOUNCE_DELAY_MS to be within 150..200ms, got ${SUSPENSE_ANNOUNCE_DELAY_MS}`,
  );

  // Screen variant announces immediately
  assert.deepEqual(
    resolveSuspenseAnnouncement({
      variant: "screen",
      label: "Initializing Solaris Engine...",
    }),
    {
      message: "Initializing Solaris Engine...",
      delayMs: 0,
      politeness: "polite",
    },
  );

  // Lazy panel and sr-only variants default to SUSPENSE_ANNOUNCE_DELAY_MS
  assert.deepEqual(
    resolveSuspenseAnnouncement({
      variant: "panel",
      label: "Loading Source Monitor",
    }),
    {
      message: "Loading Source Monitor",
      delayMs: SUSPENSE_ANNOUNCE_DELAY_MS,
      politeness: "polite",
    },
  );
  assert.deepEqual(
    resolveSuspenseAnnouncement({
      variant: "sr-only",
      label: "Loading Export dialog",
    }),
    {
      message: "Loading Export dialog",
      delayMs: SUSPENSE_ANNOUNCE_DELAY_MS,
      politeness: "polite",
    },
  );

  // Silent decorative chunks and blank labels emit zero announcements
  assert.equal(
    resolveSuspenseAnnouncement({
      silent: true,
      label: "Swarm cursor overlay",
    }),
    null,
  );
  assert.equal(resolveSuspenseAnnouncement({ variant: "sr-only", label: "   " }), null);
  assert.equal(resolveSuspenseAnnouncement({ variant: "panel" }), null);

  // Custom delay override clamps negative values to 0
  assert.deepEqual(
    resolveSuspenseAnnouncement({
      variant: "sr-only",
      label: "Loading AI Settings dialog",
      delayMs: 160,
    }),
    {
      message: "Loading AI Settings dialog",
      delayMs: 160,
      politeness: "polite",
    },
  );
  assert.deepEqual(
    resolveSuspenseAnnouncement({
      variant: "panel",
      label: "Loading Broadcast Scopes",
      delayMs: -25,
    }),
    {
      message: "Loading Broadcast Scopes",
      delayMs: 0,
      politeness: "polite",
    },
  );
});

test("SolarSuspenseFallback timing cancels fast chunks before delay, announces slow chunks politely, and routes through active dialog sinks", () => {
  const timers = createFakeTimers();
  const controller = new LiveAnnouncerController(timers.adapter);
  const registry = new LiveSinkRegistry();
  const root = createMockSink();
  const activeDialog = createMockSink();

  const mountFallback = (
    key: string,
    input: Parameters<typeof resolveSuspenseAnnouncement>[0],
  ) => {
    const plan = resolveSuspenseAnnouncement(input);
    if (plan) {
      controller.announceDebounced(
        key,
        plan.message,
        (event) => {
          registry
            .resolveSink(root.sink, "active")
            .commit(event.politeness, event.message);
        },
        { politeness: plan.politeness, delayMs: plan.delayMs },
      );
    }
    return () => {
      controller.cancelDebounced(key);
    };
  };

  // 1. Startup screen announces immediately (delayMs = 0)
  const unmountStartup = mountFallback("suspense:startup", {
    variant: "screen",
    label: "Initializing Solaris Engine...",
  });
  assert.deepEqual(root.commits, [
    { politeness: "polite", message: "Initializing Solaris Engine..." },
  ]);
  unmountStartup();

  // 2. Fast/cached lazy chunk resolves before SUSPENSE_ANNOUNCE_DELAY_MS -> cancelled with zero speech
  const unmountFastExport = mountFallback("suspense:export-fast", {
    variant: "sr-only",
    label: "Loading Export dialog",
  });
  assert.equal(timers.pendingCount(), 1);
  timers.advance(SUSPENSE_ANNOUNCE_DELAY_MS - 20);
  unmountFastExport();
  assert.equal(timers.pendingCount(), 0);
  timers.advance(500);
  assert.equal(root.commits.length, 1);

  // 3. Slow lazy chunk exceeds SUSPENSE_ANNOUNCE_DELAY_MS -> announces politely once
  const unmountSlowScopes = mountFallback("suspense:scopes-slow", {
    variant: "panel",
    label: "Loading Broadcast Scopes",
  });
  timers.advance(SUSPENSE_ANNOUNCE_DELAY_MS - 1);
  assert.equal(root.commits.length, 1);
  timers.advance(1);
  assert.deepEqual(root.commits, [
    { politeness: "polite", message: "Initializing Solaris Engine..." },
    { politeness: "polite", message: "Loading Broadcast Scopes" },
  ]);
  unmountSlowScopes();

  // 4. Silent decorative chunk (SwarmCursorLayer) schedules no timer and emits no speech
  const unmountCursor = mountFallback("suspense:swarm-cursor", {
    silent: true,
    label: "Swarm cursor overlay",
  });
  assert.equal(timers.pendingCount(), 0);
  timers.advance(500);
  assert.equal(root.commits.length, 2);
  unmountCursor();

  // 5. While a SolarDialog is active in the top layer, delayed loading notices route to DialogLiveRegions
  registry.register("active-modal", activeDialog.sink);
  const unmountInModal = mountFallback("suspense:in-modal", {
    variant: "sr-only",
    label: "Loading Brand Playbook drawer",
  });
  timers.advance(SUSPENSE_ANNOUNCE_DELAY_MS);
  assert.deepEqual(activeDialog.commits, [
    { politeness: "polite", message: "Loading Brand Playbook drawer" },
  ]);
  assert.equal(root.commits.length, 2);
  unmountInModal();
  registry.unregister("active-modal");
});

