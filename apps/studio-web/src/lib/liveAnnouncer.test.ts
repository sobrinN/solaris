import assert from "node:assert/strict";
import test from "node:test";
import { LiveAnnouncerController } from "./liveAnnouncer.ts";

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
