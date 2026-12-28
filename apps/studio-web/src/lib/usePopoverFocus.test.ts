import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  createPopoverOutsideDismissController,
  observeAndFocusPopoverPanel,
  type PopoverFocusObserverLike,
} from "./usePopoverFocus.ts";

describe("usePopoverFocus - observeAndFocusPopoverPanel", () => {
  it("focuses the popover panel immediately when already mounted", () => {
    const panel = {} as HTMLElement;
    const initial = {} as HTMLElement;
    const container = {} as HTMLElement;
    const calls: Array<{ panel: HTMLElement; initial: HTMLElement | null }> = [];
    let observerCreated = false;
    let onFocusedCalled = 0;

    const cleanup = observeAndFocusPopoverPanel({
      container,
      getPanel: () => panel,
      getInitialFocus: () => initial,
      onFocused: () => {
        onFocusedCalled += 1;
      },
      focusPanel: (p, init) => {
        calls.push({ panel: p, initial: init });
      },
      createObserver: () => {
        observerCreated = true;
        return { observe() {}, disconnect() {} };
      },
    });

    assert.equal(calls.length, 1);
    assert.equal(calls[0].panel, panel);
    assert.equal(calls[0].initial, initial);
    assert.equal(onFocusedCalled, 1);
    assert.equal(observerCreated, false);
    cleanup();
  });

  it("observes container until lazy Suspense panel attaches, then focuses and disconnects", () => {
    const container = {} as HTMLElement;
    let mountedPanel: HTMLElement | null = null;
    const calls: Array<{ panel: HTMLElement; initial: HTMLElement | null }> = [];
    let mutationCallback: (() => void) | null = null;
    let observedTarget: Node | null = null;
    let disconnected = false;
    let onFocusedCalled = 0;

    const cleanup = observeAndFocusPopoverPanel({
      container,
      getPanel: () => mountedPanel,
      onFocused: () => {
        onFocusedCalled += 1;
      },
      focusPanel: (p, init) => {
        calls.push({ panel: p, initial: init });
      },
      createObserver: (cb): PopoverFocusObserverLike => {
        mutationCallback = cb;
        return {
          observe(target) {
            observedTarget = target;
          },
          disconnect() {
            disconnected = true;
          },
        };
      },
    });

    assert.equal(calls.length, 0);
    assert.equal(observedTarget, container as unknown as Node);
    assert.equal(disconnected, false);

    // Unrelated DOM mutation before Suspense resolves
    mutationCallback!();
    assert.equal(calls.length, 0);
    assert.equal(disconnected, false);

    // Suspense resolves and panel ref attaches
    const resolvedPanel = {} as HTMLElement;
    mountedPanel = resolvedPanel;
    mutationCallback!();

    assert.equal(calls.length, 1);
    assert.equal(calls[0].panel, resolvedPanel);
    assert.equal(calls[0].initial, null);
    assert.equal(onFocusedCalled, 1);
    assert.equal(disconnected, true);

    // Subsequent mutations are ignored
    mutationCallback!();
    assert.equal(calls.length, 1);
    cleanup();
  });

  it("cancels pending observation when closed before Suspense resolves", () => {
    const container = {} as HTMLElement;
    let mountedPanel: HTMLElement | null = null;
    let focusCalls = 0;
    let mutationCallback: (() => void) | null = null;
    let disconnected = false;

    const cleanup = observeAndFocusPopoverPanel({
      container,
      getPanel: () => mountedPanel,
      focusPanel: () => {
        focusCalls += 1;
      },
      createObserver: (cb): PopoverFocusObserverLike => {
        mutationCallback = cb;
        return {
          observe() {},
          disconnect() {
            disconnected = true;
          },
        };
      },
    });

    cleanup();
    assert.equal(disconnected, true);

    // Late mutation after close must not steal focus
    mountedPanel = {} as HTMLElement;
    mutationCallback!();
    assert.equal(focusCalls, 0);
  });
});

describe("usePopoverFocus - createPopoverOutsideDismissController", () => {
  it("keeps popover open on outside pointerdown and closes only on outside pointerup", () => {
    const insideTarget = { id: "inside" } as unknown as EventTarget;
    const outsideTarget = { id: "outside" } as unknown as EventTarget;
    let dismissCount = 0;

    const controller = createPopoverOutsideDismissController({
      isInside: (target) => target === insideTarget,
      onDismiss: () => {
        dismissCount += 1;
      },
    });

    controller.handlePointerDown({ target: outsideTarget, pointerId: 1 });
    assert.equal(dismissCount, 0, "pointerdown outside must not close immediately");
    assert.equal(controller.isOutsidePointerActive(), true);

    controller.handlePointerUp({ target: outsideTarget, pointerId: 1 });
    assert.equal(dismissCount, 1, "pointerup outside should close");
    assert.equal(controller.isOutsidePointerActive(), false);
  });

  it("aborts dismissal when pointer slides back inside before pointerup", () => {
    const insideTarget = { id: "inside" } as unknown as EventTarget;
    const outsideTarget = { id: "outside" } as unknown as EventTarget;
    let dismissCount = 0;

    const controller = createPopoverOutsideDismissController({
      isInside: (target) => target === insideTarget,
      onDismiss: () => {
        dismissCount += 1;
      },
    });

    controller.handlePointerDown({ target: outsideTarget, pointerId: 1 });
    assert.equal(controller.isOutsidePointerActive(), true);

    controller.handlePointerUp({ target: insideTarget, pointerId: 1 });
    assert.equal(dismissCount, 0, "releasing inside must abort outside dismissal");
    assert.equal(controller.isOutsidePointerActive(), false);
  });

  it("aborts dismissal on pointercancel and ignores inside-to-outside drags", () => {
    const insideTarget = { id: "inside" } as unknown as EventTarget;
    const outsideTarget = { id: "outside" } as unknown as EventTarget;
    let dismissCount = 0;

    const controller = createPopoverOutsideDismissController({
      isInside: (target) => target === insideTarget,
      onDismiss: () => {
        dismissCount += 1;
      },
    });

    // pointercancel clears pending outside press without dismissing
    controller.handlePointerDown({ target: outsideTarget, pointerId: 2 });
    controller.handlePointerCancel({ pointerId: 2 });
    assert.equal(controller.isOutsidePointerActive(), false);
    controller.handlePointerUp({ target: outsideTarget, pointerId: 2 });
    assert.equal(dismissCount, 0);

    // Dragging from inside the popover to outside (e.g. text selection) does not dismiss
    controller.handlePointerDown({ target: insideTarget, pointerId: 3 });
    assert.equal(controller.isOutsidePointerActive(), false);
    controller.handlePointerUp({ target: outsideTarget, pointerId: 3 });
    assert.equal(dismissCount, 0);
  });

  it("ignores mismatched pointerIds so secondary touches cannot cancel or commit primary press", () => {
    const insideTarget = { id: "inside" } as unknown as EventTarget;
    const outsideTarget = { id: "outside" } as unknown as EventTarget;
    let dismissCount = 0;

    const controller = createPopoverOutsideDismissController({
      isInside: (target) => target === insideTarget,
      onDismiss: () => {
        dismissCount += 1;
      },
    });

    controller.handlePointerDown({ target: outsideTarget, pointerId: 10 });
    controller.handlePointerUp({ target: outsideTarget, pointerId: 11 });
    assert.equal(dismissCount, 0);
    assert.equal(controller.isOutsidePointerActive(), true);

    controller.handlePointerCancel({ pointerId: 11 });
    assert.equal(controller.isOutsidePointerActive(), true);

    controller.handlePointerUp({ target: outsideTarget, pointerId: 10 });
    assert.equal(dismissCount, 1);
    assert.equal(controller.isOutsidePointerActive(), false);
  });
});
