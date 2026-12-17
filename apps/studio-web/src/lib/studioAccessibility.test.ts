import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  COLOR_WHEEL_MAX,
  COLOR_WHEEL_MIN,
  clampRgbChannel,
  formatColorWheelAnnouncement,
  formatColorWheelValueText,
  formatDiagnosticLogsAriaLabel,
  formatGfxOverlayTitle,
  formatLoudnessMeterText,
  formatProgramStageAriaLabel,
  formatSourceMediaAriaLabel,
  formatVectorscopeAriaLabel,
  formatWaveformAriaLabel,
  getColorWheelAriaValueNow,
  isRgbOffset,
  parseRgbChannelInput,
  stepColorWheelByKey,
} from "./studioAccessibility.ts";

describe("clampRgbChannel and parseRgbChannelInput", () => {
  it("clamps values into [-0.35, 0.35] and normalizes -0", () => {
    assert.equal(clampRgbChannel(0.5), COLOR_WHEEL_MAX);
    assert.equal(clampRgbChannel(-0.9), COLOR_WHEEL_MIN);
    assert.equal(clampRgbChannel(0.1234), 0.123);
    assert.equal(Object.is(clampRgbChannel(-0), 0), true);
    assert.equal(clampRgbChannel(Number.NaN), 0);
  });

  it("ignores NaN and intermediate typing states while clamping valid edits", () => {
    assert.equal(parseRgbChannelInput(""), null);
    assert.equal(parseRgbChannelInput("   "), null);
    assert.equal(parseRgbChannelInput("-"), null);
    assert.equal(parseRgbChannelInput("."), null);
    assert.equal(parseRgbChannelInput("-."), null);
    assert.equal(parseRgbChannelInput("abc"), null);
    assert.equal(parseRgbChannelInput("0.12"), 0.12);
    assert.equal(parseRgbChannelInput("-0.5"), COLOR_WHEEL_MIN);
    assert.equal(parseRgbChannelInput("1.25"), COLOR_WHEEL_MAX);
  });
});

describe("isRgbOffset and stepColorWheelByKey", () => {
  it("detects non-zero RGB offsets including neutral luminance shifts", () => {
    assert.equal(isRgbOffset({ r: 0, g: 0, b: 0 }), false);
    assert.equal(isRgbOffset({ r: 0.05, g: 0.05, b: 0.05 }), true);
    assert.equal(isRgbOffset({ r: 0, g: -0.01, b: 0 }), true);
  });

  it("handles Arrow, PageUp, PageDown, Home, End, 0, and Backspace keys", () => {
    const neutral = { r: 0, g: 0, b: 0 };

    assert.deepEqual(stepColorWheelByKey(neutral, "ArrowRight"), {
      next: { r: 0.03, g: -0.015, b: -0.015 },
      immediateCommit: false,
    });
    assert.deepEqual(stepColorWheelByKey(neutral, "ArrowLeft"), {
      next: { r: -0.03, g: 0.015, b: 0.015 },
      immediateCommit: false,
    });
    assert.deepEqual(stepColorWheelByKey(neutral, "ArrowUp"), {
      next: { r: 0, g: -0.03, b: 0.03 },
      immediateCommit: false,
    });
    assert.deepEqual(stepColorWheelByKey(neutral, "ArrowDown"), {
      next: { r: 0, g: 0.03, b: -0.03 },
      immediateCommit: false,
    });
    assert.deepEqual(stepColorWheelByKey(neutral, "PageUp"), {
      next: { r: 0.06, g: 0.06, b: 0.06 },
      immediateCommit: false,
    });
    assert.deepEqual(stepColorWheelByKey(neutral, "PageDown"), {
      next: { r: -0.06, g: -0.06, b: -0.06 },
      immediateCommit: false,
    });
    assert.deepEqual(stepColorWheelByKey({ r: 0.2, g: -0.1, b: 0.05 }, "Home"), {
      next: { r: 0, g: 0, b: 0 },
      immediateCommit: true,
    });
    assert.deepEqual(stepColorWheelByKey(neutral, "End"), {
      next: { r: 0.35, g: 0.35, b: 0.35 },
      immediateCommit: false,
    });
    assert.deepEqual(stepColorWheelByKey({ r: 0.1, g: 0.1, b: 0.1 }, "0"), {
      next: { r: 0, g: 0, b: 0 },
      immediateCommit: true,
    });
    assert.deepEqual(stepColorWheelByKey({ r: 0.1, g: 0.1, b: 0.1 }, "Backspace"), {
      next: { r: 0, g: 0, b: 0 },
      immediateCommit: true,
    });
    assert.equal(stepColorWheelByKey(neutral, "Tab"), null);
  });

  it("clamps stepped values at boundaries", () => {
    assert.deepEqual(
      stepColorWheelByKey({ r: 0.34, g: 0.34, b: 0.34 }, "PageUp"),
      {
        next: { r: 0.35, g: 0.35, b: 0.35 },
        immediateCommit: false,
      },
    );
    assert.deepEqual(
      stepColorWheelByKey({ r: -0.34, g: -0.34, b: -0.34 }, "PageDown"),
      {
        next: { r: -0.35, g: -0.35, b: -0.35 },
        immediateCommit: false,
      },
    );
  });
});

describe("color wheel ARIA value and announcement formatters", () => {
  it("computes clamped aria-valuenow from maximum absolute channel magnitude", () => {
    assert.equal(getColorWheelAriaValueNow({ r: 0, g: 0, b: 0 }), 0);
    assert.equal(getColorWheelAriaValueNow({ r: 0.06, g: 0.06, b: 0.06 }), 0.06);
    assert.equal(getColorWheelAriaValueNow({ r: -0.06, g: -0.06, b: -0.06 }), 0.06);
    assert.equal(getColorWheelAriaValueNow({ r: 0.03, g: -0.18, b: 0.12 }), 0.18);
    assert.equal(getColorWheelAriaValueNow({ r: 0.9, g: -0.1, b: 0 }), COLOR_WHEEL_MAX);
    assert.equal(getColorWheelAriaValueNow({ r: 0, g: -0.8, b: 0 }), COLOR_WHEEL_MAX);
    assert.equal(getColorWheelAriaValueNow({ r: Number.NaN, g: 0.1, b: -0.2 }), 0.2);
  });

  it("formats neutral, positive, and negative RGB offsets consistently", () => {
    assert.equal(
      formatColorWheelValueText({ r: 0, g: 0, b: 0 }),
      "Neutral (Red 0.00, Green 0.00, Blue 0.00)",
    );
    assert.equal(
      formatColorWheelValueText({ r: 0.12, g: -0.05, b: 0 }),
      "Red +0.12, Green -0.05, Blue 0.00",
    );
    assert.equal(
      formatColorWheelValueText({ r: -0.25, g: 0.06, b: -0.14 }),
      "Red -0.25, Green +0.06, Blue -0.14",
    );
    assert.equal(
      formatColorWheelValueText({ r: 0.9, g: -0.9, b: Number.NaN }),
      "Red +0.35, Green -0.35, Blue 0.00",
    );
  });

  it("formats live announcements for steps, resets, and blank labels", () => {
    assert.equal(
      formatColorWheelAnnouncement("LIFT", { r: 0.03, g: -0.015, b: -0.015 }),
      "LIFT color wheel: Red +0.03, Green -0.01, Blue -0.01",
    );
    assert.equal(
      formatColorWheelAnnouncement("GAMMA", { r: 0, g: 0, b: 0 }, { reset: true }),
      "GAMMA color wheel reset to neutral",
    );
    assert.equal(
      formatColorWheelAnnouncement("GAIN", { r: 0, g: 0, b: 0 }),
      "GAIN color wheel: Neutral (Red 0.00, Green 0.00, Blue 0.00)",
    );
    assert.equal(
      formatColorWheelAnnouncement("   ", { r: 0.06, g: 0.06, b: 0.06 }),
      "Color wheel: Red +0.06, Green +0.06, Blue +0.06",
    );
  });
});

describe("accessible label formatters", () => {
  it("formats waveform, vectorscope, and loudness meter labels", () => {
    assert.match(formatWaveformAriaLabel(true), /live WebGL2/i);
    assert.match(formatWaveformAriaLabel(false), /Rec\.709/i);
    assert.match(formatVectorscopeAriaLabel(true), /live WebGL2/i);
    assert.match(formatVectorscopeAriaLabel(false), /123 degree skin-tone/i);
    assert.equal(formatLoudnessMeterText(64.4, "-14.2 LUFS"), "64% (-14.2 LUFS)");
    assert.equal(formatLoudnessMeterText(120, "-- LUFS"), "100% (-- LUFS)");
    assert.equal(formatLoudnessMeterText(-5, "-- LUFS"), "0% (-- LUFS)");
  });

  it("formats stage, GFX overlay, and source monitor labels with safe fallbacks", () => {
    assert.equal(
      formatProgramStageAriaLabel(1920, 1080),
      "Program monitor video stage (1920x1080)",
    );
    assert.equal(
      formatGfxOverlayTitle("Lower Third"),
      "Graphics overlay: Lower Third",
    );
    assert.equal(formatGfxOverlayTitle("   "), "Graphics overlay");
    assert.equal(formatGfxOverlayTitle(undefined), "Graphics overlay");
    assert.equal(
      formatSourceMediaAriaLabel("video", "hero.mp4"),
      "Source video preview: hero.mp4",
    );
    assert.equal(
      formatSourceMediaAriaLabel("audio", ""),
      "Source audio preview",
    );
  });

  it("formats Diagnostic Logs aria-label with error count and clamps invalid counts", () => {
    assert.equal(formatDiagnosticLogsAriaLabel(0), "Diagnostic Logs");
    assert.equal(formatDiagnosticLogsAriaLabel(1), "Diagnostic Logs, 1 error");
    assert.equal(formatDiagnosticLogsAriaLabel(3), "Diagnostic Logs, 3 errors");
    assert.equal(formatDiagnosticLogsAriaLabel(12), "Diagnostic Logs, 12 errors");

    // Negative, fractional, and non-finite values clamp to zero
    assert.equal(formatDiagnosticLogsAriaLabel(-1), "Diagnostic Logs");
    assert.equal(formatDiagnosticLogsAriaLabel(-42), "Diagnostic Logs");
    assert.equal(formatDiagnosticLogsAriaLabel(0.5), "Diagnostic Logs");
    assert.equal(formatDiagnosticLogsAriaLabel(2.7), "Diagnostic Logs");
    assert.equal(formatDiagnosticLogsAriaLabel(Number.NaN), "Diagnostic Logs");
    assert.equal(formatDiagnosticLogsAriaLabel(Number.POSITIVE_INFINITY), "Diagnostic Logs");
    assert.equal(formatDiagnosticLogsAriaLabel(Number.NEGATIVE_INFINITY), "Diagnostic Logs");

    // Verify "Logs" and the numeric count appear in order with no intervening words (WCAG 2.5.3)
    for (const count of [1, 2, 15]) {
      const label = formatDiagnosticLogsAriaLabel(count);
      assert.match(label, new RegExp(`Logs,\\s*${count}\\b`));
    }
  });
});
