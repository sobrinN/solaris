import assert from "node:assert/strict";
import test from "node:test";
import { resolveNextTabIndex, resolveTabAriaControls } from "./solarTabs.ts";

test("resolveNextTabIndex advances and wraps with ArrowRight and ArrowLeft", () => {
  assert.equal(resolveNextTabIndex(0, 3, "ArrowRight"), 1);
  assert.equal(resolveNextTabIndex(2, 3, "ArrowRight"), 0);
  assert.equal(resolveNextTabIndex(0, 3, "ArrowLeft"), 2);
  assert.equal(resolveNextTabIndex(2, 3, "ArrowLeft"), 1);
});

test("resolveNextTabIndex jumps to first and last tab with Home and End", () => {
  assert.equal(resolveNextTabIndex(2, 3, "Home"), 0);
  assert.equal(resolveNextTabIndex(0, 3, "End"), 2);
});

test("resolveNextTabIndex ignores unrelated keys and empty tab lists", () => {
  assert.equal(resolveNextTabIndex(1, 3, "Tab"), null);
  assert.equal(resolveNextTabIndex(1, 3, "Enter"), null);
  assert.equal(resolveNextTabIndex(0, 0, "ArrowRight"), null);
});

test("resolveTabAriaControls emits panel ID only when selected or mounted", () => {
  assert.equal(resolveTabAriaControls(true, false, "tabs-panel-prompt"), "tabs-panel-prompt");
  assert.equal(resolveTabAriaControls(true, true, "tabs-panel-prompt"), "tabs-panel-prompt");
  assert.equal(resolveTabAriaControls(false, true, "tabs-panel-color"), "tabs-panel-color");
  assert.equal(resolveTabAriaControls(false, false, "tabs-panel-media"), undefined);
});
