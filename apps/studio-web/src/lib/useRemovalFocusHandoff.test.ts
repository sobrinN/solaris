import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { evaluatePendingFocusHandoff } from "./useRemovalFocusHandoff.ts";
import type { RemovalFocusDocument } from "./focusManagement.ts";

class MockControl {
  isConnected: boolean;
  private attrs: Set<string>;

  constructor(opts: { connected?: boolean; disabled?: boolean } = {}) {
    this.isConnected = opts.connected ?? true;
    this.attrs = new Set(opts.disabled ? ["disabled"] : []);
  }

  hasAttribute(name: string): boolean {
    return this.attrs.has(name);
  }

  setDisabled(disabled: boolean): void {
    if (disabled) {
      this.attrs.add("disabled");
    } else {
      this.attrs.delete("disabled");
    }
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
});
