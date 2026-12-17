import assert from "node:assert/strict";
import test from "node:test";
import {
  LiveAnnouncerController,
  LiveSinkRegistry,
  type LiveAnnouncementSink,
  type LivePoliteness,
} from "./liveAnnouncer.ts";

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
