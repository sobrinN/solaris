import assert from "node:assert/strict";
import test from "node:test";
import {
  DEFAULT_STATUS_TOAST_DURATION_MS,
  shouldDismissToastOnWindowEscape,
  ToastTimerController,
  type ToastTimerHandle,
  type ToastTimerScheduler,
} from "./toastTimer.ts";

interface ScheduledTask {
  id: number;
  runAt: number;
  callback: () => void;
  cleared: boolean;
}

function createFakeClock() {
  let currentTime = 0;
  let nextId = 1;
  const tasks = new Map<number, ScheduledTask>();

  const scheduler: ToastTimerScheduler = {
    now: () => currentTime,
    setTimeout(callback, delayMs) {
      const id = nextId++;
      tasks.set(id, {
        id,
        runAt: currentTime + Math.max(0, delayMs),
        callback,
        cleared: false,
      });
      return id as unknown as ToastTimerHandle;
    },
    clearTimeout(handle) {
      const id = handle as unknown as number;
      const task = tasks.get(id);
      if (task) {
        task.cleared = true;
        tasks.delete(id);
      }
    },
  };

  function advanceBy(ms: number) {
    const target = currentTime + ms;
    while (true) {
      let nextTask: ScheduledTask | null = null;
      for (const task of tasks.values()) {
        if (task.cleared) continue;
        if (task.runAt <= target && (nextTask === null || task.runAt < nextTask.runAt)) {
          nextTask = task;
        }
      }
      if (!nextTask) break;
      currentTime = nextTask.runAt;
      tasks.delete(nextTask.id);
      nextTask.callback();
    }
    currentTime = target;
  }

  return {
    scheduler,
    advanceBy,
    activeCount: () => tasks.size,
  };
}

test("ToastTimerController expires after durationMs when uninterrupted", () => {
  const clock = createFakeClock();
  let expiredCount = 0;
  const timer = new ToastTimerController({
    durationMs: DEFAULT_STATUS_TOAST_DURATION_MS,
    onExpire: () => {
      expiredCount += 1;
    },
    scheduler: clock.scheduler,
  });

  timer.start();
  clock.advanceBy(5999);
  assert.equal(expiredCount, 0);
  assert.equal(timer.getSnapshot().remainingMs, 1);

  clock.advanceBy(1);
  assert.equal(expiredCount, 1);
  assert.equal(timer.getSnapshot().expired, true);
  assert.equal(timer.getSnapshot().remainingMs, 0);
});

test("ToastTimerController pauses on hover and resumes from remaining time", () => {
  const clock = createFakeClock();
  let expiredCount = 0;
  const timer = new ToastTimerController({
    durationMs: 6000,
    onExpire: () => {
      expiredCount += 1;
    },
    scheduler: clock.scheduler,
  });

  timer.start();
  clock.advanceBy(2500);
  timer.pause("hover");

  assert.equal(timer.getSnapshot().running, false);
  assert.equal(timer.getSnapshot().paused, true);
  assert.equal(timer.getSnapshot().remainingMs, 3500);
  assert.equal(clock.activeCount(), 0);

  // Staying hovered well past original duration must not dismiss
  clock.advanceBy(10000);
  assert.equal(expiredCount, 0);
  assert.equal(timer.getSnapshot().remainingMs, 3500);

  // Resuming runs only the remaining 3500ms
  timer.resume("hover");
  assert.equal(timer.getSnapshot().running, true);
  clock.advanceBy(3499);
  assert.equal(expiredCount, 0);
  clock.advanceBy(1);
  assert.equal(expiredCount, 1);
});

test("ToastTimerController requires both hover and focus to clear before resuming", () => {
  const clock = createFakeClock();
  let expiredCount = 0;
  const timer = new ToastTimerController({
    durationMs: 6000,
    onExpire: () => {
      expiredCount += 1;
    },
    scheduler: clock.scheduler,
  });

  timer.start();
  clock.advanceBy(1000);
  timer.pause("hover");
  timer.pause("focus");

  // Mouse leaves, but focus is still inside -> stays paused
  timer.resume("hover");
  assert.equal(timer.getSnapshot().running, false);
  assert.deepEqual(timer.getSnapshot().pauseReasons, ["focus"]);
  clock.advanceBy(20000);
  assert.equal(expiredCount, 0);
  assert.equal(timer.getSnapshot().remainingMs, 5000);

  // Focus leaves -> resumes for remaining 5000ms
  timer.resume("focus");
  assert.equal(timer.getSnapshot().running, true);
  clock.advanceBy(4999);
  assert.equal(expiredCount, 0);
  clock.advanceBy(1);
  assert.equal(expiredCount, 1);
});

test("ToastTimerController cancels auto-dismissal while pinned and resumes when unpinned", () => {
  const clock = createFakeClock();
  let expiredCount = 0;
  const timer = new ToastTimerController({
    durationMs: 6000,
    onExpire: () => {
      expiredCount += 1;
    },
    scheduler: clock.scheduler,
  });

  timer.start();
  clock.advanceBy(2000);
  assert.equal(timer.togglePinned(), true);
  assert.equal(timer.getSnapshot().pinned, true);
  assert.equal(timer.getSnapshot().running, false);
  assert.equal(timer.getSnapshot().remainingMs, 4000);

  clock.advanceBy(30000);
  assert.equal(expiredCount, 0);

  // If focused when unpinned, stays paused until focus clears
  timer.pause("focus");
  assert.equal(timer.togglePinned(), false);
  assert.equal(timer.getSnapshot().running, false);
  clock.advanceBy(10000);
  assert.equal(expiredCount, 0);

  timer.resume("focus");
  clock.advanceBy(4000);
  assert.equal(expiredCount, 1);
});

test("ToastTimerController resets pinned state and remaining time on replacement messages", () => {
  const clock = createFakeClock();
  let expiredCount = 0;
  const timer = new ToastTimerController({
    durationMs: 6000,
    onExpire: () => {
      expiredCount += 1;
    },
    scheduler: clock.scheduler,
  });

  timer.start();
  clock.advanceBy(4500);
  timer.setPinned(true);
  assert.equal(timer.getSnapshot().pinned, true);
  assert.equal(timer.getSnapshot().remainingMs, 1500);

  // Replacement message resets pinned=false and remainingMs=6000 and restarts countdown
  timer.reset();
  assert.equal(timer.getSnapshot().pinned, false);
  assert.equal(timer.getSnapshot().remainingMs, 6000);
  assert.equal(timer.getSnapshot().running, true);

  clock.advanceBy(5999);
  assert.equal(expiredCount, 0);
  clock.advanceBy(1);
  assert.equal(expiredCount, 1);
});

test("ToastTimerController preserves active hover/focus pause across reset and uses full duration on resume", () => {
  const clock = createFakeClock();
  let expiredCount = 0;
  const timer = new ToastTimerController({
    durationMs: 6000,
    onExpire: () => {
      expiredCount += 1;
    },
    scheduler: clock.scheduler,
  });

  timer.start();
  clock.advanceBy(5000);
  timer.pause("hover");
  timer.setPinned(true);

  // Replacement message arrives while hovered: unpins and resets to full 6000ms, stays paused
  timer.reset();
  assert.equal(timer.getSnapshot().pinned, false);
  assert.equal(timer.getSnapshot().paused, true);
  assert.equal(timer.getSnapshot().running, false);
  assert.equal(timer.getSnapshot().remainingMs, 6000);

  clock.advanceBy(10000);
  assert.equal(expiredCount, 0);

  // Mouse leaves: full 6000ms countdown runs
  timer.resume("hover");
  clock.advanceBy(5999);
  assert.equal(expiredCount, 0);
  clock.advanceBy(1);
  assert.equal(expiredCount, 1);
});

test("ToastTimerController never schedules or expires when durationMs is null (error toasts)", () => {
  const clock = createFakeClock();
  let expiredCount = 0;
  const timer = new ToastTimerController({
    durationMs: null,
    onExpire: () => {
      expiredCount += 1;
    },
    scheduler: clock.scheduler,
  });

  timer.start();
  assert.equal(clock.activeCount(), 0);
  assert.equal(timer.getSnapshot().durationMs, null);
  assert.equal(timer.getSnapshot().remainingMs, null);
  assert.equal(timer.getSnapshot().running, false);

  clock.advanceBy(60000);
  assert.equal(expiredCount, 0);

  timer.pause("hover");
  timer.resume("hover");
  clock.advanceBy(60000);
  assert.equal(expiredCount, 0);
  assert.equal(clock.activeCount(), 0);
});

test("ToastTimerController does not fire after dispose", () => {
  const clock = createFakeClock();
  let expiredCount = 0;
  const timer = new ToastTimerController({
    durationMs: 6000,
    onExpire: () => {
      expiredCount += 1;
    },
    scheduler: clock.scheduler,
  });

  timer.start();
  clock.advanceBy(3000);
  timer.dispose();
  assert.equal(clock.activeCount(), 0);

  clock.advanceBy(10000);
  assert.equal(expiredCount, 0);
});

test("shouldDismissToastOnWindowEscape returns true for unmodified Escape outside dialogs", () => {
  const doc = { querySelector: () => null };
  const target = { closest: () => null };

  assert.equal(
    shouldDismissToastOnWindowEscape(
      {
        key: "Escape",
        defaultPrevented: false,
        altKey: false,
        ctrlKey: false,
        metaKey: false,
        shiftKey: false,
        target,
      },
      doc,
    ),
    true,
  );
  assert.equal(shouldDismissToastOnWindowEscape({ key: "Escape", target: null }, doc), true);
  assert.equal(shouldDismissToastOnWindowEscape({ key: "Enter", target }, doc), false);
});

test("shouldDismissToastOnWindowEscape ignores modifier keys and defaultPrevented events", () => {
  const doc = { querySelector: () => null };
  const target = { closest: () => null };

  assert.equal(
    shouldDismissToastOnWindowEscape({ key: "Escape", altKey: true, target }, doc),
    false,
  );
  assert.equal(
    shouldDismissToastOnWindowEscape({ key: "Escape", ctrlKey: true, target }, doc),
    false,
  );
  assert.equal(
    shouldDismissToastOnWindowEscape({ key: "Escape", metaKey: true, target }, doc),
    false,
  );
  assert.equal(
    shouldDismissToastOnWindowEscape({ key: "Escape", shiftKey: true, target }, doc),
    false,
  );
  assert.equal(
    shouldDismissToastOnWindowEscape({ key: "Escape", defaultPrevented: true, target }, doc),
    false,
  );
});

test("shouldDismissToastOnWindowEscape suppresses dismissal when an open modal dialog or dialog target owns the event", () => {
  const openModalDoc = {
    querySelector: (selector: string) => (selector === "dialog[open]" ? {} : null),
  };
  const noDialogDoc = { querySelector: () => null };

  assert.equal(
    shouldDismissToastOnWindowEscape(
      { key: "Escape", target: { closest: () => null } },
      openModalDoc,
    ),
    false,
  );

  const roleDialogTarget = {
    closest: (selector: string) => (selector.includes('[role="dialog"]') ? {} : null),
  };
  assert.equal(
    shouldDismissToastOnWindowEscape({ key: "Escape", target: roleDialogTarget }, noDialogDoc),
    false,
  );

  const ariaModalTarget = {
    closest: (selector: string) => (selector.includes('[aria-modal="true"]') ? {} : null),
  };
  assert.equal(
    shouldDismissToastOnWindowEscape({ key: "Escape", target: ariaModalTarget }, noDialogDoc),
    false,
  );
});
