import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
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
