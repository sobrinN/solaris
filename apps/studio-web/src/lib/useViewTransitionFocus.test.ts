import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  observeAndFocusViewTarget,
  type ViewTransitionDocument,
  type ViewTransitionObserverLike,
} from "./useViewTransitionFocus.ts";

class MockNode {
  isConnected = true;
  focused = false;
  tabIndex: number;
  private attrs: Map<string, string>;

  constructor(opts: { attrs?: Record<string, string>; tabIndex?: number } = {}) {
    this.attrs = new Map(Object.entries(opts.attrs ?? {}));
    this.tabIndex = opts.tabIndex ?? -1;
  }

  hasAttribute(name: string): boolean {
    return this.attrs.has(name);
  }

  getAttribute(name: string): string | null {
    return this.attrs.get(name) ?? null;
  }

  closest(): null {
    return null;
  }

  focus(): void {
    this.focused = true;
  }
}

describe("useViewTransitionFocus - observeAndFocusViewTarget", () => {
  it("focuses the destination <main> immediately when already mounted", () => {
    const body = new MockNode();
    const docEl = new MockNode();
    const preEditorMain = new MockNode({ attrs: { tabindex: "-1" }, tabIndex: -1 });
    let observerCreated = false;

    const doc: ViewTransitionDocument = {
      activeElement: body as unknown as Element,
      body: body as unknown as Element,
      documentElement: docEl as unknown as Element,
      getElementById: (id) =>
        id === "pre-editor-main-content" ? (preEditorMain as unknown as HTMLElement) : null,
    };

    const cleanup = observeAndFocusViewTarget("pre-editor-main-content", {
      doc,
      createObserver: () => {
        observerCreated = true;
        return { observe() {}, disconnect() {} };
      },
    });

    assert.equal(preEditorMain.focused, true);
    assert.equal(observerCreated, false);
    cleanup();
  });

  it("waits for <Suspense> to mount <main id='studio-main-content'> via MutationObserver and then disconnects", () => {
    const body = new MockNode();
    const docEl = new MockNode();
    const studioMain = new MockNode({ attrs: { tabindex: "-1" }, tabIndex: -1 });
    let mounted = false;
    const observerCallbacks: Array<() => void> = [];
    let observed = false;
    let disconnected = false;

    const doc: ViewTransitionDocument = {
      activeElement: body as unknown as Element,
      body: body as unknown as Element,
      documentElement: docEl as unknown as Element,
      getElementById: (id) =>
        mounted && id === "studio-main-content" ? (studioMain as unknown as HTMLElement) : null,
    };

    const cleanup = observeAndFocusViewTarget("studio-main-content", {
      doc,
      createObserver: (cb): ViewTransitionObserverLike => {
        observerCallbacks.push(cb);
        return {
          observe() {
            observed = true;
          },
          disconnect() {
            disconnected = true;
          },
        };
      },
    });

    assert.equal(observed, true);
    assert.equal(studioMain.focused, false);
    assert.equal(disconnected, false);

    // Unrelated DOM mutation before Suspense resolves
    observerCallbacks[0]?.();
    assert.equal(studioMain.focused, false);
    assert.equal(disconnected, false);

    // Suspense resolves and mounts StudioWorkspace <main>
    mounted = true;
    observerCallbacks[0]?.();
    assert.equal(studioMain.focused, true);
    assert.equal(disconnected, true);
    cleanup();
  });

  it("does not steal focus if user already focused another live control before Suspense resolves", () => {
    const body = new MockNode();
    const docEl = new MockNode();
    const modalInput = new MockNode({ tabIndex: 0 });
    const studioMain = new MockNode({ attrs: { tabindex: "-1" }, tabIndex: -1 });
    let mounted = false;
    const observerCallbacks: Array<() => void> = [];
    let disconnected = false;

    const doc: ViewTransitionDocument = {
      activeElement: body as unknown as Element,
      body: body as unknown as Element,
      documentElement: docEl as unknown as Element,
      getElementById: (id) =>
        mounted && id === "studio-main-content" ? (studioMain as unknown as HTMLElement) : null,
    };

    observeAndFocusViewTarget("studio-main-content", {
      doc,
      createObserver: (cb): ViewTransitionObserverLike => {
        observerCallbacks.push(cb);
        return {
          observe() {},
          disconnect() {
            disconnected = true;
          },
        };
      },
    });

    // User focuses an input before Suspense finishes
    doc.activeElement = modalInput as unknown as Element;
    mounted = true;
    observerCallbacks[0]?.();

    assert.equal(studioMain.focused, false);
    assert.equal(disconnected, true);
  });

  it("cancels pending Suspense observation when cleaned up", () => {
    const body = new MockNode();
    const docEl = new MockNode();
    const studioMain = new MockNode({ attrs: { tabindex: "-1" }, tabIndex: -1 });
    let mounted = false;
    const observerCallbacks: Array<() => void> = [];
    let disconnected = false;

    const doc: ViewTransitionDocument = {
      activeElement: body as unknown as Element,
      body: body as unknown as Element,
      documentElement: docEl as unknown as Element,
      getElementById: (id) =>
        mounted && id === "studio-main-content" ? (studioMain as unknown as HTMLElement) : null,
    };

    const cleanup = observeAndFocusViewTarget("studio-main-content", {
      doc,
      createObserver: (cb): ViewTransitionObserverLike => {
        observerCallbacks.push(cb);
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

    mounted = true;
    observerCallbacks[0]?.();
    assert.equal(studioMain.focused, false);
  });
});
