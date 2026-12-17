import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  focusFirstInContainer,
  getFocusableElements,
  isElementFocusable,
  restoreFocus,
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
});
