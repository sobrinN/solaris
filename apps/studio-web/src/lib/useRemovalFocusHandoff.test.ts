import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { evaluatePendingFocusHandoff } from "./useRemovalFocusHandoff.ts";
import { restoreFocusAfterRemoval, type RemovalFocusDocument } from "./focusManagement.ts";

class MockControl {
  isConnected: boolean;
  focused = false;
  private attrs: Map<string, string>;

  constructor(opts: { connected?: boolean; disabled?: boolean; tabindex?: string } = {}) {
    this.isConnected = opts.connected ?? true;
    this.attrs = new Map();
    if (opts.disabled) this.attrs.set("disabled", "");
    if (opts.tabindex !== undefined) this.attrs.set("tabindex", opts.tabindex);
  }

  hasAttribute(name: string): boolean {
    return this.attrs.has(name);
  }

  getAttribute(name: string): string | null {
    return this.attrs.get(name) ?? null;
  }

  setDisabled(disabled: boolean): void {
    if (disabled) {
      this.attrs.set("disabled", "");
    } else {
      this.attrs.delete("disabled");
    }
  }

  focus(): void {
    this.focused = true;
  }

  contains(other: unknown): boolean {
    return other === this;
  }

  closest(): null {
    return null;
  }
}

function makeDoc(
  activeElement: MockControl | null,
  body = new MockControl(),
  docEl = new MockControl(),
): { doc: RemovalFocusDocument; body: MockControl } {
  return {
    body,
    doc: {
      activeElement: activeElement as unknown as Element | null,
      body: body as unknown as Element,
      documentElement: docEl as unknown as Element,
    },
  };
}

describe("useRemovalFocusHandoff - evaluatePendingFocusHandoff", () => {
  it("transfers immediately for self-disabling controls in Chromium (body) and Firefox/Safari (disabled activeElement)", () => {
    const zoomOutBtn = new MockControl({ connected: true, disabled: true });
    const chromium = makeDoc(null);
    chromium.doc.activeElement = chromium.body as unknown as Element;

    assert.equal(
      evaluatePendingFocusHandoff(
        { removedControl: zoomOutBtn as unknown as HTMLElement, deferUntilRemoved: false },
        chromium.doc,
      ),
      "transfer",
    );

    const firefox = makeDoc(zoomOutBtn);
    assert.equal(
      evaluatePendingFocusHandoff(
        { removedControl: zoomOutBtn as unknown as HTMLElement, deferUntilRemoved: false },
        firefox.doc,
      ),
      "transfer",
    );
  });

  it("defers transfer across renders for async prop updates until trigger unmounts or disables", () => {
    const clearBtn = new MockControl({ connected: true, disabled: false });
    const { doc, body } = makeDoc(clearBtn);

    // Before async response arrives, trigger is still connected and enabled -> wait
    assert.equal(
      evaluatePendingFocusHandoff(
        { removedControl: clearBtn as unknown as HTMLElement, deferUntilRemoved: true },
        doc,
      ),
      "wait",
    );

    // Async response unmounts trigger and browser drops activeElement to body -> transfer
    clearBtn.isConnected = false;
    doc.activeElement = body as unknown as Element;
    assert.equal(
      evaluatePendingFocusHandoff(
        { removedControl: clearBtn as unknown as HTMLElement, deferUntilRemoved: true },
        doc,
      ),
      "transfer",
    );
  });

  it("transfers deferred handoff once trigger becomes disabled", () => {
    const triggerBtn = new MockControl({ connected: true, disabled: false });
    const { doc } = makeDoc(triggerBtn);

    assert.equal(
      evaluatePendingFocusHandoff(
        { removedControl: triggerBtn as unknown as HTMLElement, deferUntilRemoved: true },
        doc,
      ),
      "wait",
    );

    triggerBtn.setDisabled(true);
    assert.equal(
      evaluatePendingFocusHandoff(
        { removedControl: triggerBtn as unknown as HTMLElement, deferUntilRemoved: true },
        doc,
      ),
      "transfer",
    );
  });

  it("cancels deferred handoff without stealing focus if user moved focus elsewhere", () => {
    const clearBtn = new MockControl({ connected: true, disabled: false });
    const otherInput = new MockControl({ connected: true, disabled: false });
    const { doc } = makeDoc(otherInput);

    assert.equal(
      evaluatePendingFocusHandoff(
        { removedControl: clearBtn as unknown as HTMLElement, deferUntilRemoved: true },
        doc,
      ),
      "cancel",
    );
  });

  it("transfers deferred self-disable in Chromium when activeElement drops to body", () => {
    const resetBtn = new MockControl({ connected: true, disabled: false });
    const { doc, body } = makeDoc(resetBtn);

    // Trigger is still enabled before prop/state commit -> wait
    assert.equal(
      evaluatePendingFocusHandoff(
        { removedControl: resetBtn as unknown as HTMLElement, deferUntilRemoved: true },
        doc,
      ),
      "wait",
    );

    // Control disables and Chromium drops focus to document.body -> transfer
    resetBtn.setDisabled(true);
    doc.activeElement = body as unknown as Element;
    assert.equal(
      evaluatePendingFocusHandoff(
        { removedControl: resetBtn as unknown as HTMLElement, deferUntilRemoved: true },
        doc,
      ),
      "transfer",
    );
  });

  it("skips disabled sibling candidates during async self-disable before unmount", () => {
    const resetToAutoBtn = new MockControl({ connected: true, disabled: false });
    const modelCardBtn = new MockControl({ connected: true, disabled: false });
    const refreshBtn = new MockControl({ connected: true, disabled: false });
    const { doc, body } = makeDoc(resetToAutoBtn);

    // While savingModel=true, both Reset to Auto and model cards disable simultaneously
    resetToAutoBtn.setDisabled(true);
    modelCardBtn.setDisabled(true);
    doc.activeElement = body as unknown as Element;

    assert.equal(
      evaluatePendingFocusHandoff(
        { removedControl: resetToAutoBtn as unknown as HTMLElement, deferUntilRemoved: true },
        doc,
      ),
      "transfer",
    );

    const focused = restoreFocusAfterRemoval([
      () => modelCardBtn as unknown as HTMLElement,
      () => refreshBtn as unknown as HTMLElement,
    ]);
    assert.equal(focused, refreshBtn as unknown as HTMLElement);
    assert.equal(modelCardBtn.focused, false);
    assert.equal(refreshBtn.focused, true);

    // Once async update finishes and Reset to Auto unmounts, focus stays on refreshBtn
    resetToAutoBtn.isConnected = false;
    doc.activeElement = refreshBtn as unknown as Element;
    assert.equal(
      evaluatePendingFocusHandoff(
        { removedControl: resetToAutoBtn as unknown as HTMLElement, deferUntilRemoved: true },
        doc,
      ),
      "cancel",
    );
  });

  it("cancels deferred handoff even after trigger unmounts if user already moved focus to another enabled control", () => {
    const resetToAutoBtn = new MockControl({ connected: true, disabled: false });
    const doneBtn = new MockControl({ connected: true, disabled: false });
    const { doc } = makeDoc(doneBtn);

    resetToAutoBtn.isConnected = false;
    assert.equal(
      evaluatePendingFocusHandoff(
        { removedControl: resetToAutoBtn as unknown as HTMLElement, deferUntilRemoved: true },
        doc,
      ),
      "cancel",
    );
  });
});
