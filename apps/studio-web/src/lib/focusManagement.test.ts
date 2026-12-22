import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  computePostDeleteClipOrder,
  focusFirstInContainer,
  getFocusableElements,
  isControlRemovedOrDisabled,
  isElementFocusable,
  restoreFocus,
  restoreFocusAfterRemoval,
  shouldTransferFocusAfterRemoval,
  type RemovalFocusDocument,
} from "./focusManagement.ts";

interface MockElementOptions {
  connected?: boolean;
  attrs?: Record<string, string>;
  tabIndex?: number;
  children?: MockElement[];
  inertAncestor?: boolean;
}

class MockElement {
  isConnected: boolean;
  tabIndex: number;
  focused = false;
  private attrs: Map<string, string>;
  private children: MockElement[];
  private inertAncestor: boolean;

  constructor(opts: MockElementOptions = {}) {
    this.isConnected = opts.connected ?? true;
    this.tabIndex = opts.tabIndex ?? 0;
    this.attrs = new Map(Object.entries(opts.attrs ?? {}));
    this.children = opts.children ?? [];
    this.inertAncestor = opts.inertAncestor ?? false;
  }

  hasAttribute(name: string): boolean {
    return this.attrs.has(name);
  }

  getAttribute(name: string): string | null {
    return this.attrs.get(name) ?? null;
  }

  closest(selector: string): MockElement | null {
    if (this.inertAncestor && selector.includes("[inert]")) {
      return this;
    }
    return null;
  }

  contains(other: MockElement | null): boolean {
    if (!other) return false;
    if (other === this) return true;
    return this.children.some((child) => child.contains(other));
  }

  querySelectorAll(): MockElement[] {
    return this.children;
  }

  focus(): void {
    this.focused = true;
  }
}

describe("focusManagement", () => {
  it("filters out disconnected, disabled, hidden, inert, and negative tabindex elements", () => {
    const valid = new MockElement();
    const disabled = new MockElement({ attrs: { disabled: "" } });
    const hidden = new MockElement({ attrs: { hidden: "" } });
    const inert = new MockElement({ inertAncestor: true });
    const negTab = new MockElement({ attrs: { tabindex: "-1" } });
    const disconnected = new MockElement({ connected: false });

    const container = new MockElement({
      children: [disabled, hidden, inert, negTab, disconnected, valid],
    });

    assert.equal(isElementFocusable(valid as unknown as HTMLElement), true);
    assert.equal(isElementFocusable(disabled as unknown as HTMLElement), false);
    assert.equal(isElementFocusable(hidden as unknown as HTMLElement), false);
    assert.equal(isElementFocusable(inert as unknown as HTMLElement), false);
    assert.equal(isElementFocusable(negTab as unknown as HTMLElement), false);
    assert.equal(isElementFocusable(disconnected as unknown as HTMLElement), false);

    const list = getFocusableElements(container as unknown as HTMLElement);
    assert.equal(list.length, 1);
    assert.equal(list[0], valid as unknown as HTMLElement);
  });

  it("prefers initialFocusEl when inside container and focusable, otherwise first focusable, otherwise container", () => {
    const first = new MockElement();
    const preferred = new MockElement();
    const container = new MockElement({
      attrs: { tabindex: "-1" },
      tabIndex: -1,
      children: [first, preferred],
    });

    const chosen = focusFirstInContainer(
      container as unknown as HTMLElement,
      preferred as unknown as HTMLElement,
    );
    assert.equal(chosen, preferred as unknown as HTMLElement);
    assert.equal(preferred.focused, true);
    assert.equal(first.focused, false);

    const fallbackFirst = focusFirstInContainer(container as unknown as HTMLElement);
    assert.equal(fallbackFirst, first as unknown as HTMLElement);
    assert.equal(first.focused, true);

    const emptyContainer = new MockElement({
      attrs: { tabindex: "-1" },
      tabIndex: -1,
      children: [],
    });
    const fallbackContainer = focusFirstInContainer(
      emptyContainer as unknown as HTMLElement,
    );
    assert.equal(fallbackContainer, emptyContainer as unknown as HTMLElement);
    assert.equal(emptyContainer.focused, true);
  });

  it("restores focus only when the saved element is connected and enabled", () => {
    const trigger = new MockElement();
    assert.equal(restoreFocus(trigger as unknown as HTMLElement), true);
    assert.equal(trigger.focused, true);

    const detached = new MockElement({ connected: false });
    assert.equal(restoreFocus(detached as unknown as HTMLElement), false);
    assert.equal(detached.focused, false);

    const disabled = new MockElement({ attrs: { disabled: "" } });
    assert.equal(restoreFocus(disabled as unknown as HTMLElement), false);
    assert.equal(disabled.focused, false);

    assert.equal(restoreFocus(null), false);
  });

  it("falls back to first focusable in panel or adjacent control when prior button unmounts", () => {
    const removedDeleteBtn = new MockElement({ connected: false });
    const remainingProjectBtn = new MockElement();
    const panel = new MockElement({
      attrs: { tabindex: "-1" },
      tabIndex: -1,
      children: [remainingProjectBtn],
    });

    const restored = restoreFocus(removedDeleteBtn as unknown as HTMLElement);
    assert.equal(restored, false);
    const fallback = focusFirstInContainer(panel as unknown as HTMLElement);
    assert.equal(fallback, remainingProjectBtn as unknown as HTMLElement);
    assert.equal(remainingProjectBtn.focused, true);

    const unmountedTrigger = new MockElement({ connected: false });
    const adjacentHeaderBtn = new MockElement();
    assert.equal(restoreFocus(unmountedTrigger as unknown as HTMLElement), false);
    assert.equal(restoreFocus(adjacentHeaderBtn as unknown as HTMLElement), true);
    assert.equal(adjacentHeaderBtn.focused, true);
  });

  it("restoreFocusAfterRemoval follows candidate order, skips disconnected/disabled/inert nodes, and supports tabindex=-1 fallbacks", () => {
    const disconnected = new MockElement({ connected: false });
    const disabled = new MockElement({ attrs: { disabled: "" } });
    const inert = new MockElement({ inertAncestor: true });
    const containerFallback = new MockElement({
      attrs: { tabindex: "-1" },
      tabIndex: -1,
    });
    const nextSibling = new MockElement();

    const chosenSibling = restoreFocusAfterRemoval([
      null,
      undefined,
      disconnected as unknown as HTMLElement,
      () => disabled as unknown as HTMLElement,
      () => inert as unknown as HTMLElement,
      () => nextSibling as unknown as HTMLElement,
      () => containerFallback as unknown as HTMLElement,
    ]);
    assert.equal(chosenSibling, nextSibling as unknown as HTMLElement);
    assert.equal(nextSibling.focused, true);
    assert.equal(containerFallback.focused, false);

    const hiddenFallback = new MockElement({
      attrs: { tabindex: "-1", hidden: "" },
      tabIndex: -1,
    });
    const chosenFallback = restoreFocusAfterRemoval([
      () => disconnected as unknown as HTMLElement,
      () => hiddenFallback as unknown as HTMLElement,
      () => containerFallback as unknown as HTMLElement,
    ]);
    assert.equal(chosenFallback, containerFallback as unknown as HTMLElement);
    assert.equal(containerFallback.focused, true);
    assert.equal(hiddenFallback.focused, false);

    const body = new MockElement({ attrs: { tabindex: "-1" }, tabIndex: -1 });
    (body as unknown as { ownerDocument: { body: unknown; documentElement: unknown } }).ownerDocument = {
      body,
      documentElement: new MockElement(),
    };
    const rejectedBody = restoreFocusAfterRemoval([body as unknown as HTMLElement]);
    assert.equal(rejectedBody, null);
    assert.equal(body.focused, false);
  });

  it("shouldTransferFocusAfterRemoval guards async deletions against stealing focus", () => {
    const body = new MockElement();
    const docEl = new MockElement();
    const removedBtn = new MockElement({ connected: false });
    const removedContainer = new MockElement({ children: [removedBtn] });
    const otherInput = new MockElement();

    const makeDoc = (activeElement: MockElement | null): RemovalFocusDocument => ({
      activeElement: activeElement as unknown as Element | null,
      body: body as unknown as Element,
      documentElement: docEl as unknown as Element,
    });

    assert.equal(shouldTransferFocusAfterRemoval(null, makeDoc(null)), true);
    assert.equal(shouldTransferFocusAfterRemoval(null, makeDoc(body)), true);
    assert.equal(shouldTransferFocusAfterRemoval(null, makeDoc(docEl)), true);
    assert.equal(shouldTransferFocusAfterRemoval(null, makeDoc(removedBtn)), true);
    assert.equal(
      shouldTransferFocusAfterRemoval(
        removedContainer as unknown as HTMLElement,
        makeDoc(new MockElement({ connected: true })),
      ),
      false,
    );

    const childInsideRemoved = new MockElement({ connected: true });
    const containerWithChild = new MockElement({ children: [childInsideRemoved] });
    assert.equal(
      shouldTransferFocusAfterRemoval(
        containerWithChild as unknown as HTMLElement,
        makeDoc(childInsideRemoved),
      ),
      true,
    );

    assert.equal(
      shouldTransferFocusAfterRemoval(
        removedContainer as unknown as HTMLElement,
        makeDoc(otherInput),
      ),
      false,
    );

    const disabledActiveBtn = new MockElement({ connected: true, attrs: { disabled: "" } });
    assert.equal(shouldTransferFocusAfterRemoval(null, makeDoc(disabledActiveBtn)), true);
    assert.equal(
      shouldTransferFocusAfterRemoval(
        disabledActiveBtn as unknown as HTMLElement,
        makeDoc(disabledActiveBtn),
      ),
      true,
    );
  });

  it("isControlRemovedOrDisabled identifies disconnected, disabled, hidden, and inert controls", () => {
    const enabled = new MockElement();
    const disabled = new MockElement({ attrs: { disabled: "" } });
    const disconnected = new MockElement({ connected: false });
    const hidden = new MockElement({ attrs: { hidden: "" } });
    const inert = new MockElement({ inertAncestor: true });

    assert.equal(isControlRemovedOrDisabled(null), true);
    assert.equal(isControlRemovedOrDisabled(enabled as unknown as HTMLElement), false);
    assert.equal(isControlRemovedOrDisabled(disabled as unknown as HTMLElement), true);
    assert.equal(isControlRemovedOrDisabled(disconnected as unknown as HTMLElement), true);
    assert.equal(isControlRemovedOrDisabled(hidden as unknown as HTMLElement), true);
    assert.equal(isControlRemovedOrDisabled(inert as unknown as HTMLElement), true);
  });

  it("computePostDeleteClipOrder prefers next same-track clip, then previous, then other tracks", () => {
    const tracks = [
      {
        id: "v1",
        clips: [
          { id: "c3", start_sec: 10 },
          { id: "c1", start_sec: 0 },
          { id: "c2", start_sec: 5 },
        ],
      },
      {
        id: "a1",
        clips: [
          { id: "a2", start_sec: 6 },
          { id: "a1", start_sec: 1 },
        ],
      },
    ];

    assert.deepEqual(computePostDeleteClipOrder(tracks, new Set(["c2"]), "c2"), [
      "c3",
      "c1",
      "a1",
      "a2",
    ]);

    assert.deepEqual(computePostDeleteClipOrder(tracks, new Set(["c3"]), "c3"), [
      "c2",
      "c1",
      "a1",
      "a2",
    ]);

    assert.deepEqual(
      computePostDeleteClipOrder(tracks, new Set(["c1", "c2", "c3"]), "c2"),
      ["a1", "a2"],
    );

    assert.deepEqual(
      computePostDeleteClipOrder(tracks, new Set(["c1", "c2", "c3", "a1", "a2"]), "c1"),
      [],
    );
  });

  it("restoreFocusAfterRemoval follows post-delete project row neighbor fallback order (next -> prev -> rename -> panel)", () => {
    const nextRow = new MockElement();
    const prevRow = new MockElement();
    const renameTrigger = new MockElement();
    const panel = new MockElement({ attrs: { tabindex: "-1" }, tabIndex: -1 });

    // Deleting a middle row prefers the next row select button.
    const fromMiddle = restoreFocusAfterRemoval([
      () => nextRow as unknown as HTMLElement,
      () => prevRow as unknown as HTMLElement,
      () => renameTrigger as unknown as HTMLElement,
      () => panel as unknown as HTMLElement,
    ]);
    assert.equal(fromMiddle, nextRow as unknown as HTMLElement);
    assert.equal(nextRow.focused, true);
    assert.equal(prevRow.focused, false);

    // Deleting the last row (no next row) falls back to the previous row select button.
    const fromLast = restoreFocusAfterRemoval([
      null,
      () => prevRow as unknown as HTMLElement,
      () => renameTrigger as unknown as HTMLElement,
      () => panel as unknown as HTMLElement,
    ]);
    assert.equal(fromLast, prevRow as unknown as HTMLElement);
    assert.equal(prevRow.focused, true);
    assert.equal(renameTrigger.focused, false);

    // When neither neighbor row is connected, falls back to renameTrigger.
    const detachedRow = new MockElement({ connected: false });
    const fromSingle = restoreFocusAfterRemoval([
      () => detachedRow as unknown as HTMLElement,
      null,
      () => renameTrigger as unknown as HTMLElement,
      () => panel as unknown as HTMLElement,
    ]);
    assert.equal(fromSingle, renameTrigger as unknown as HTMLElement);
    assert.equal(renameTrigger.focused, true);
    assert.equal(panel.focused, false);

    // When renameTrigger is also unavailable/disabled, falls back to the panel container.
    const disabledRename = new MockElement({ attrs: { disabled: "" } });
    const fromEmpty = restoreFocusAfterRemoval([
      null,
      null,
      () => disabledRename as unknown as HTMLElement,
      () => panel as unknown as HTMLElement,
    ]);
    assert.equal(fromEmpty, panel as unknown as HTMLElement);
    assert.equal(panel.focused, true);
  });

  it("shouldTransferFocusAfterRemoval allows focus handoff when an async control disables or unmounts, but blocks stealing focus if the user tabbed elsewhere", () => {
    const body = new MockElement();
    const docEl = new MockElement();
    const renameInput = new MockElement({ connected: true });
    const newProjectBtn = new MockElement({ connected: true });

    const makeDoc = (activeElement: MockElement | null): RemovalFocusDocument => ({
      activeElement: activeElement as unknown as Element | null,
      body: body as unknown as Element,
      documentElement: docEl as unknown as Element,
    });

    // Control remained focused through a fast/no-op transition -> allow transfer.
    assert.equal(
      shouldTransferFocusAfterRemoval(
        renameInput as unknown as HTMLElement,
        makeDoc(renameInput),
      ),
      true,
    );

    // Control became disabled/unmounted during async request and browser reset focus to body -> allow transfer.
    renameInput.isConnected = false;
    assert.equal(
      shouldTransferFocusAfterRemoval(
        renameInput as unknown as HTMLElement,
        makeDoc(body),
      ),
      true,
    );

    // User tabbed away to another connected control while async request was in flight -> do NOT steal focus.
    assert.equal(
      shouldTransferFocusAfterRemoval(
        renameInput as unknown as HTMLElement,
        makeDoc(newProjectBtn),
      ),
      false,
    );
  });
});
