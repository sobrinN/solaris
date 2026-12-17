import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  hasFieldContent,
  mergeDescribedBy,
  resolveSolarFieldProps,
} from "./solarField.ts";

describe("hasFieldContent", () => {
  it("treats null, undefined, booleans, empty strings, and empty arrays as absent", () => {
    assert.equal(hasFieldContent(null), false);
    assert.equal(hasFieldContent(undefined), false);
    assert.equal(hasFieldContent(false), false);
    assert.equal(hasFieldContent(true), false);
    assert.equal(hasFieldContent(""), false);
    assert.equal(hasFieldContent([]), false);
    assert.equal(hasFieldContent([null, "", false]), false);
  });

  it("treats non-empty strings, numbers, and elements as present", () => {
    assert.equal(hasFieldContent("Invalid API key"), true);
    assert.equal(hasFieldContent(0), true);
    assert.equal(hasFieldContent({ type: "span" }), true);
    assert.equal(hasFieldContent([null, "Range: -24 to -8 LUFS"]), true);
  });
});

describe("resolveSolarFieldProps", () => {
  it("returns only id when neither hint nor error is present", () => {
    const resolved = resolveSolarFieldProps({
      controlId: "api-key",
      hasHint: false,
      hasError: false,
    });

    assert.equal(resolved.hintId, undefined);
    assert.equal(resolved.errorId, undefined);
    assert.deepEqual(resolved.controlProps, { id: "api-key" });
    assert.equal("aria-invalid" in resolved.controlProps, false);
    assert.equal("aria-describedby" in resolved.controlProps, false);
  });

  it("links hintId in aria-describedby when only hint is present", () => {
    const resolved = resolveSolarFieldProps({
      controlId: "target-lufs",
      hasHint: true,
      hasError: false,
    });

    assert.equal(resolved.hintId, "target-lufs-hint");
    assert.equal(resolved.errorId, undefined);
    assert.deepEqual(resolved.controlProps, {
      id: "target-lufs",
      "aria-describedby": "target-lufs-hint",
    });
    assert.equal("aria-invalid" in resolved.controlProps, false);
  });

  it("sets aria-invalid and links errorId when only error is present", () => {
    const resolved = resolveSolarFieldProps({
      controlId: "solaris-auth-token-input",
      hasHint: false,
      hasError: true,
    });

    assert.equal(resolved.hintId, undefined);
    assert.equal(resolved.errorId, "solaris-auth-token-input-error");
    assert.deepEqual(resolved.controlProps, {
      id: "solaris-auth-token-input",
      "aria-describedby": "solaris-auth-token-input-error",
      "aria-invalid": true,
    });
  });

  it("merges hintId and errorId in aria-describedby when both are present", () => {
    const resolved = resolveSolarFieldProps({
      controlId: "target-lufs",
      hasHint: true,
      hasError: true,
    });

    assert.equal(resolved.hintId, "target-lufs-hint");
    assert.equal(resolved.errorId, "target-lufs-error");
    assert.deepEqual(resolved.controlProps, {
      id: "target-lufs",
      "aria-describedby": "target-lufs-hint target-lufs-error",
      "aria-invalid": true,
    });
  });

  it("preserves and deduplicates existing aria-describedby tokens on child controls", () => {
    const resolved = resolveSolarFieldProps({
      controlId: "api-key",
      hasHint: true,
      hasError: true,
      existingDescribedBy: "external-note api-key-hint",
    });

    assert.equal(
      resolved.controlProps["aria-describedby"],
      "external-note api-key-hint api-key-error",
    );
    assert.equal(resolved.controlProps["aria-invalid"], true);
  });
});

describe("mergeDescribedBy", () => {
  it("handles whitespace and returns undefined when all inputs are empty", () => {
    assert.equal(mergeDescribedBy(undefined, "", "   "), undefined);
    assert.equal(
      mergeDescribedBy("  a   b ", "b c"),
      "a b c",
    );
  });
});
