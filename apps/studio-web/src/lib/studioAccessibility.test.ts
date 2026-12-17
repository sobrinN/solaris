import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { describe, it } from "node:test";
import { fileURLToPath } from "node:url";
import {
  COLOR_WHEEL_MAX,
  COLOR_WHEEL_MIN,
  clampRgbChannel,
  formatGfxOverlayTitle,
  formatLoudnessMeterText,
  formatProgramStageAriaLabel,
  formatSourceMediaAriaLabel,
  formatVectorscopeAriaLabel,
  formatWaveformAriaLabel,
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
});

function collectSourceFiles(dir: string): string[] {
  const results: string[] = [];
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const fullPath = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      results.push(...collectSourceFiles(fullPath));
    } else if (/\.(tsx?|css)$/.test(entry.name) && !entry.name.endsWith(".test.ts")) {
      results.push(fullPath);
    }
  }
  return results;
}

describe("rem typography tokens and static resize-text guard (WCAG 1.4.4)", () => {
  const srcRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

  it("defines rem typography tokens in globals.css @theme", () => {
    const globalsCssPath = path.join(srcRoot, "styles", "globals.css");
    const css = fs.readFileSync(globalsCssPath, "utf8");
    const themeMatch = css.match(/@theme\s*\{([\s\S]*?)\}/);
    assert.ok(themeMatch, "Expected @theme block in globals.css");
    const themeBlock = themeMatch[1];

    const expectedTokens: Record<string, string> = {
      "--text-4xs": "0.5rem",
      "--text-3xs": "0.5625rem",
      "--text-2xs": "0.625rem",
      "--text-caption": "0.6875rem",
      "--text-timecode": "0.8125rem",
    };

    for (const [token, expectedValue] of Object.entries(expectedTokens)) {
      const pattern = new RegExp(`${token}\\s*:\\s*${expectedValue.replace(".", "\\.")}\\s*;`);
      assert.match(
        themeBlock,
        pattern,
        `Expected ${token}: ${expectedValue}; inside @theme in globals.css`,
      );
    }
  });

  it("forbids pixel-locked text-[Npx] utilities and pixel font-size declarations in studio-web/src", () => {
    const pixelTextClassRe = /\btext-\[\d+(?:\.\d+)?px\]/g;
    const pixelCssFontSizeRe = /\bfont-size\s*:\s*\d+(?:\.\d+)?px\b/gi;
    const pixelInlineFontSizeRe = /\bfontSize\s*:\s*["'`]\d+(?:\.\d+)?px["'`]/g;

    const violations: string[] = [];
    for (const filePath of collectSourceFiles(srcRoot)) {
      const relPath = path.relative(srcRoot, filePath);
      const lines = fs.readFileSync(filePath, "utf8").split(/\r?\n/);
      lines.forEach((line, index) => {
        const lineNo = index + 1;
        for (const match of line.matchAll(pixelTextClassRe)) {
          violations.push(`${relPath}:${lineNo}: pixel text utility "${match[0]}"`);
        }
        for (const match of line.matchAll(pixelCssFontSizeRe)) {
          violations.push(`${relPath}:${lineNo}: pixel CSS font-size "${match[0]}"`);
        }
        for (const match of line.matchAll(pixelInlineFontSizeRe)) {
          violations.push(`${relPath}:${lineNo}: pixel inline fontSize "${match[0]}"`);
        }
      });
    }

    assert.deepEqual(
      violations,
      [],
      `Found pixel-locked font size declarations that block 200% text scaling:\n${violations.join("\n")}`,
    );
  });
});
