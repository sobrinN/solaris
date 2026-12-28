import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { describe, it } from "node:test";
import { fileURLToPath } from "node:url";
import {
  formatInlineConfirmAnnouncement,
  handleInlineConfirmKeyDown,
  resolveInlineConfirmState,
} from "./inlineConfirm.ts";
import {
  COLOR_WHEEL_MAX,
  COLOR_WHEEL_MIN,
  SINGLE_KEY_SPLIT_VISIBLE_LABEL,
  clampRgbChannel,
  formatAssetNotesAriaLabel,
  formatBrandFontRoleAriaLabel,
  formatColorWheelAnnouncement,
  formatColorWheelValueText,
  formatCopyActionAriaLabel,
  formatDiagnosticLogsAriaLabel,
  formatGfxOverlayTitle,
  formatLoudnessMeterText,
  formatMediaCaptionsAriaLabel,
  formatMediaInspectAriaLabel,
  formatMediaTimelineAriaLabel,
  formatMediaTranscribeAriaLabel,
  formatProgramStageAriaLabel,
  formatSectionResetAriaLabel,
  formatSingleKeySplitAriaLabel,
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

  it("aligns single-key split toggle visible label and accessible name (WCAG 2.5.3)", () => {
    assert.equal(SINGLE_KEY_SPLIT_VISIBLE_LABEL, "S Key");
    const ariaLabel = formatSingleKeySplitAriaLabel();
    assert.equal(ariaLabel, "S Key, single-key split shortcut");
    assert.ok(
      ariaLabel.startsWith(SINGLE_KEY_SPLIT_VISIBLE_LABEL),
      `Expected accessible name "${ariaLabel}" to start verbatim with "${SINGLE_KEY_SPLIT_VISIBLE_LABEL}"`,
    );

    const srcRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
    const timelineSrc = fs.readFileSync(
      path.join(srcRoot, "components", "studio", "TimelinePanel.tsx"),
      "utf8",
    );
    assert.match(
      timelineSrc,
      /<SolarToggleButton[\s\S]*?onClick=\{onToggleSingleKeyShortcuts\}[\s\S]*?aria-label=\{formatSingleKeySplitAriaLabel\(\)\}[\s\S]*?<Keyboard\b[^>]*aria-hidden="true"[^>]*\/>[\s\S]*?<span[^>]*>\{SINGLE_KEY_SPLIT_VISIBLE_LABEL\}<\/span>[\s\S]*?<\/SolarToggleButton>/,
    );
    assert.doesNotMatch(timelineSrc, /⌘⇧S/);
  });

  it("formats contextual action and input labels with safe fallbacks and WCAG 2.5.3 visible prefixes", () => {
    // MCP Copy / Copied buttons
    assert.equal(
      formatCopyActionAriaLabel(false, "Streamable HTTP Endpoint"),
      "Copy Streamable HTTP Endpoint",
    );
    assert.equal(
      formatCopyActionAriaLabel(true, "Streamable HTTP Endpoint"),
      "Copied Streamable HTTP Endpoint",
    );
    assert.equal(formatCopyActionAriaLabel(false, "   "), "Copy");
    assert.equal(formatCopyActionAriaLabel(true, undefined), "Copied");

    // Brand Playbook Asset Notes & font role buttons
    assert.equal(
      formatAssetNotesAriaLabel("hero-cut.mp4"),
      "Asset Notes for hero-cut.mp4",
    );
    assert.equal(formatAssetNotesAriaLabel("  "), "Asset Notes");
    assert.equal(formatAssetNotesAriaLabel(null), "Asset Notes");
    assert.equal(formatBrandFontRoleAriaLabel("Display", "Sora"), "Display font: Sora");
    assert.equal(formatBrandFontRoleAriaLabel("Body", "Inter"), "Body font: Inter");
    assert.equal(formatBrandFontRoleAriaLabel("Display", ""), "Display font");
    assert.equal(formatBrandFontRoleAriaLabel("Body", undefined), "Body font");

    // MediaBinPanel per-asset action buttons
    assert.equal(formatMediaInspectAriaLabel("hero.mp4"), "Inspect hero.mp4");
    assert.equal(formatMediaInspectAriaLabel("   "), "Inspect");
    assert.equal(formatMediaTimelineAriaLabel("hero.mp4"), "Timeline: add hero.mp4");
    assert.equal(formatMediaTimelineAriaLabel(undefined), "Timeline");
    assert.equal(formatMediaTranscribeAriaLabel(0, "hero.mp4"), "Transcribe hero.mp4");
    assert.equal(formatMediaTranscribeAriaLabel(42, "hero.mp4"), "42w transcript for hero.mp4");
    assert.equal(formatMediaTranscribeAriaLabel(42, ""), "42w transcript");
    assert.equal(formatMediaTranscribeAriaLabel(0, "  "), "Transcribe");
    assert.equal(formatMediaTranscribeAriaLabel(-3, "hero.mp4"), "Transcribe hero.mp4");
    assert.equal(formatMediaTranscribeAriaLabel(1.5, "hero.mp4"), "Transcribe hero.mp4");
    assert.equal(formatMediaTranscribeAriaLabel(Number.NaN, "hero.mp4"), "Transcribe hero.mp4");
    assert.equal(formatMediaCaptionsAriaLabel("hero.mp4"), "Captions for hero.mp4");
    assert.equal(formatMediaCaptionsAriaLabel(null), "Captions");

    // InspectorPanel section Reset buttons
    assert.equal(
      formatSectionResetAriaLabel("Transform", "Intro Shot"),
      "Reset Transform for Intro Shot",
    );
    assert.equal(formatSectionResetAriaLabel("Transform", "  "), "Reset Transform");
    assert.equal(formatSectionResetAriaLabel("Speed & Ramp"), "Reset Speed & Ramp");
    assert.equal(formatSectionResetAriaLabel("Master Wheels"), "Reset Master Wheels");
    assert.equal(formatSectionResetAriaLabel("   ", "Clip A"), "Reset Clip A");
    assert.equal(formatSectionResetAriaLabel("   "), "Reset");

    // WCAG 2.5.3 Label in Name: every formatted label starts with its exact visible label prefix
    const prefixChecks: Array<[string, string]> = [
      ["Copy", formatCopyActionAriaLabel(false, "Install Skills (Antigravity)")],
      ["Copied", formatCopyActionAriaLabel(true, "Install Skills (Codex / Claude)")],
      ["Asset Notes", formatAssetNotesAriaLabel("brand-ref.png")],
      ["Display", formatBrandFontRoleAriaLabel("Display", "Sora")],
      ["Body", formatBrandFontRoleAriaLabel("Body", "Inter")],
      ["Inspect", formatMediaInspectAriaLabel("clip.mp4")],
      ["Timeline", formatMediaTimelineAriaLabel("clip.mp4")],
      ["Transcribe", formatMediaTranscribeAriaLabel(0, "clip.mp4")],
      ["18w", formatMediaTranscribeAriaLabel(18, "clip.mp4")],
      ["Captions", formatMediaCaptionsAriaLabel("clip.mp4")],
      ["Reset", formatSectionResetAriaLabel("Transform", "Hero")],
      ["Reset", formatSectionResetAriaLabel("Speed & Ramp")],
      ["Reset", formatSectionResetAriaLabel("Master Wheels")],
    ];
    for (const [visibleLabel, ariaLabel] of prefixChecks) {
      assert.equal(
        ariaLabel.startsWith(visibleLabel),
        true,
        `Expected "${ariaLabel}" to start with visible label "${visibleLabel}" (WCAG 2.5.3)`,
      );
    }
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

describe("responsive wrapping studio toolbars (WCAG 1.4.10 Reflow)", () => {
  const srcRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

  it("defines StudioToolbar and StudioToolbarGroup with flex-wrap and shrink-safe min-w-0", () => {
    const toolbarSrc = fs.readFileSync(
      path.join(srcRoot, "components", "ui", "StudioToolbar.tsx"),
      "utf8",
    );
    assert.match(toolbarSrc, /export function StudioToolbar\b/);
    assert.match(toolbarSrc, /export function StudioToolbarGroup\b/);
    assert.match(toolbarSrc, /\bflex-wrap\b/);
    assert.match(toolbarSrc, /\bmin-w-0\b/);
    assert.match(toolbarSrc, /\bmax-w-full\b/);
  });

  it("uses StudioToolbar in StudioHeader and TimelinePanel without fixed-height non-wrapping rows", () => {
    const headerSrc = fs.readFileSync(
      path.join(srcRoot, "components", "studio", "StudioHeader.tsx"),
      "utf8",
    );
    assert.match(headerSrc, /<StudioToolbar\b[\s\S]*?as="header"/);
    assert.match(headerSrc, /\bmin-h-11\b/);
    assert.doesNotMatch(headerSrc, /<header\b[^>]*\bh-11\b/);

    const timelineSrc = fs.readFileSync(
      path.join(srcRoot, "components", "studio", "TimelinePanel.tsx"),
      "utf8",
    );
    assert.match(timelineSrc, /<StudioToolbar\b[^>]*\bmin-h-9\b/);
    assert.doesNotMatch(timelineSrc, /h-9\b[^>]*overflow-x-auto/);
  });

  it("keeps min-w-0 max-w-full constraints on ProjectManagerPopover, TargetTrackSelect, and SolarSelect", () => {
    for (const relPath of [
      ["components", "studio", "ProjectManagerPopover.tsx"],
      ["components", "studio", "TargetTrackSelect.tsx"],
      ["components", "ui", "SolarSelect.tsx"],
    ]) {
      const content = fs.readFileSync(path.join(srcRoot, ...relPath), "utf8");
      assert.match(
        content,
        /\bmin-w-0\b[\s\S]*?\bmax-w-full\b/,
        `Expected min-w-0 and max-w-full in ${relPath.join("/")}`,
      );
    }
  });
});

describe("SolarPane, SolarSection, and clip Mute toggle contracts (WCAG 1.3.1, 2.4.6, 4.1.2)", () => {
  const srcRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
  const readSrc = (...segments: string[]) =>
    fs.readFileSync(path.join(srcRoot, ...segments), "utf8");

  it("defines SolarPane as a named section/aside landmark with useId and ref forwarding", () => {
    const source = readSrc("components", "ui", "SolarPane.tsx");
    assert.match(source, /export function SolarPane\b/);
    assert.match(source, /useId\(/);
    assert.match(source, /"aria-labelledby":\s*resolvedLabelledBy/);
    assert.match(source, /"aria-label":\s*ariaLabel/);
    assert.match(source, /<aside\s+\{\.\.\.landmarkProps\}/);
    assert.match(source, /<section\s+\{\.\.\.landmarkProps\}/);
    assert.match(source, /\bref,/);
  });

  it("defines SolarSection as a non-landmark div container with explicit h2 and h3 headings", () => {
    const source = readSrc("components", "ui", "SolarPane.tsx");
    const sectionPropsBlock = source.slice(
      source.indexOf("export interface SolarSectionProps"),
      source.indexOf("export function SolarSection"),
    );
    assert.match(sectionPropsBlock, /headingLevel\?:\s*"h2"\s*\|\s*"h3"/);
    assert.match(sectionPropsBlock, /headingId\?:\s*string/);
    assert.match(sectionPropsBlock, /subtitle\?:\s*ReactNode/);

    const sectionBlock = source.slice(source.indexOf("export function SolarSection"));
    assert.match(sectionBlock, /export function SolarSection\b/);
    assert.match(sectionBlock, /headingLevel\s*=\s*"h3"/);
    assert.match(sectionBlock, /<div\s+\{\.\.\.rest\}/);
    assert.match(sectionBlock, /<h2\s+id=\{headingId\}/);
    assert.match(sectionBlock, /<h3\s+id=\{headingId\}/);
    assert.doesNotMatch(sectionBlock, /<(section|aside)\b/);
  });

  it("adopts SolarSection headings across AiSettingsModal, BrandPlaybookDrawer, ProjectManagerPopover, and PreEditorChat", () => {
    const aiSettings = readSrc("components", "AiSettingsModal.tsx");
    assert.match(aiSettings, /<h2\s+id="ai-settings-title"/);
    for (const heading of [
      "OpenRouter API Key \\(BYOK\\)",
      "OpenRouter Model Advisor",
      "External MCP Agent Mode \\(Codex · Antigravity · Claude Code\\)",
    ]) {
      assert.match(
        aiSettings,
        new RegExp(`<SolarSection[\\s\\S]*?headingLevel="h3"[\\s\\S]*?${heading}`),
        `Expected SolarSection h3 for ${heading} in AiSettingsModal`,
      );
      assert.doesNotMatch(
        aiSettings,
        new RegExp(`<span[^>]*>\\s*${heading}\\s*<\\/span>`),
        `Expected no span heading regression for ${heading} in AiSettingsModal`,
      );
    }

    const brandDrawer = readSrc("components", "BrandPlaybookDrawer.tsx");
    assert.match(brandDrawer, /<h2[\s\S]*?id="brand-drawer-title"/);
    for (const heading of [
      "Reference Media & Brand Kit",
      "Injected CSS Design Tokens",
    ]) {
      assert.match(
        brandDrawer,
        new RegExp(`<SolarSection[\\s\\S]*?headingLevel="h3"[\\s\\S]*?title="${heading}"`),
        `Expected SolarSection h3 for ${heading} in BrandPlaybookDrawer`,
      );
      assert.doesNotMatch(
        brandDrawer,
        new RegExp(`<span[^>]*>\\s*${heading.replace("&", "(?:&|&amp;)")}\\s*<\\/span>`),
        `Expected no span heading regression for ${heading} in BrandPlaybookDrawer`,
      );
    }

    const projectPopover = readSrc("components", "studio", "ProjectManagerPopoverPanel.tsx");
    for (const heading of ["Current Project", "All Projects"]) {
      assert.match(
        projectPopover,
        new RegExp(`<SolarSection[\\s\\S]*?headingLevel="h2"[\\s\\S]*?title="${heading}"`),
        `Expected SolarSection h2 for ${heading} in ProjectManagerPopover`,
      );
      assert.doesNotMatch(
        projectPopover,
        new RegExp(`<span[^>]*>\\s*${heading}\\s*<\\/span>`),
        `Expected no span heading regression for ${heading} in ProjectManagerPopover`,
      );
    }

    const preEditor = readSrc("components", "chat", "PreEditorChat.tsx");
    assert.match(preEditor, /aria-labelledby=\{RECENT_PROJECTS_HEADING_ID\}/);
    assert.match(
      preEditor,
      /<SolarSection[\s\S]*?headingLevel="h2"[\s\S]*?headingId=\{RECENT_PROJECTS_HEADING_ID\}[\s\S]*?title="Saved Projects"/,
    );
    assert.doesNotMatch(
      preEditor,
      /<div[^>]*id=\{RECENT_PROJECTS_HEADING_ID\}[^>]*>\s*Saved Projects\s*<\/div>/,
    );
  });

  it("adopts SolarPane and sr-only responsive Director h2 heading in SwarmActivityPanel", () => {
    const source = readSrc("components", "studio", "SwarmActivityPanel.tsx");
    assert.match(source, /<SolarPane\b[\s\S]*?as="section"/);
    assert.match(
      source,
      /<h2\b[\s\S]*?id=\{headingId\}[\s\S]*?sr-only @\[21\.5rem\]:not-sr-only @\[21\.5rem\]:inline/,
    );
    assert.doesNotMatch(source, /hidden\s+(?:truncate\s+)?@\[(?:345px|21\.5rem)\]:inline/);
  });

  it("adopts SolarPane on center monitor, BroadcastScopes, BatchInspector, and h3 on MediaBinPanel", () => {
    const workspace = readSrc("components", "studio", "StudioWorkspace.tsx");
    assert.match(
      workspace,
      /<SolarPane\b[\s\S]*?data-cursor-anchor="program\.stage"/,
    );
    assert.match(workspace, /<h2 id=\{headingId\} className="sr-only">\s*Source Monitor/);
    assert.match(workspace, /<h2 id=\{headingId\}>Preview<\/h2>/);

    const scopes = readSrc("components", "studio", "BroadcastScopes.tsx");
    assert.match(scopes, /<SolarPane\b[\s\S]*?data-cursor-anchor="scopes\.panel"/);
    assert.match(scopes, /<h2 id=\{headingId\}>Scopes<\/h2>/);
    for (const heading of ["Waveform · Luma", "Vectorscope", "Loudness"]) {
      assert.match(scopes, new RegExp(`<SolarSection[\\s\\S]*?title="${heading}"`));
    }

    const batch = readSrc("components", "studio", "BatchInspector.tsx");
    assert.match(batch, /<SolarPane\b[\s\S]*?as="aside"[\s\S]*?aria-label="Batch clip inspector"/);
    assert.match(batch, /<h2[^>]*>\s*Batch Edit\s*<\/h2>/);
    for (const heading of ["Timing", "Transform2D", "Audio"]) {
      assert.match(batch, new RegExp(`<SolarSection[\\s\\S]*?title="${heading}"`));
    }
    assert.match(batch, /<SolarSection[\s\S]*?title=\{`Captions \(\$\{captionClips\.length\}\)`\}/);

    const mediaBin = readSrc("components", "studio", "MediaBinPanel.tsx");
    assert.match(mediaBin, /<h3[^>]*>\s*Project Media \(\{mediaPool\.length\}\)\s*<\/h3>/);
  });

  it("adopts SolarPane with ref/tabIndex, SolarSection cards, and SolarToggleButton mute in InspectorPanel", () => {
    const inspector = readSrc("components", "studio", "InspectorPanel.tsx");
    assert.match(
      inspector,
      /<SolarPane\b[\s\S]*?as="aside"[\s\S]*?ref=\{inspectorAsideRef\}[\s\S]*?tabIndex=\{-1\}[\s\S]*?title="Inspector"/,
    );
    for (const heading of [
      "Timing",
      "Audio Mix",
      "Transition In",
      "Speed & Ramp",
      "Master Wheels",
      "Look Presets",
      "Caption Style",
      "Swarm Roles",
    ]) {
      assert.match(inspector, new RegExp(`<SolarSection[\\s\\S]*?title="${heading}"`));
    }
    assert.match(
      inspector,
      /<SolarToggleButton[\s\S]*?active=\{effectiveAudio\.gain_db <= -80\}[\s\S]*?solaris-target-24[\s\S]*?<span>Mute<\/span>[\s\S]*?<\/SolarToggleButton>/,
    );
    assert.doesNotMatch(inspector, /<span>Muted<\/span>/);
  });
});

function parseHexRgb(hex: string): [number, number, number] {
  const clean = hex.trim().replace(/^#/, "");
  assert.match(clean, /^[0-9a-fA-F]{6}$/, `Expected 6-digit hex color, got "${hex}"`);
  return [
    Number.parseInt(clean.slice(0, 2), 16),
    Number.parseInt(clean.slice(2, 4), 16),
    Number.parseInt(clean.slice(4, 6), 16),
  ];
}

function relativeLuminance([r, g, b]: [number, number, number]): number {
  const linearize = (channel: number) => {
    const s = channel / 255;
    return s <= 0.04045 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
  };
  return 0.2126 * linearize(r) + 0.7152 * linearize(g) + 0.0722 * linearize(b);
}

function contrastRatio(
  fg: [number, number, number],
  bg: [number, number, number],
): number {
  const l1 = relativeLuminance(fg);
  const l2 = relativeLuminance(bg);
  const lighter = Math.max(l1, l2);
  const darker = Math.min(l1, l2);
  return (lighter + 0.05) / (darker + 0.05);
}

function extractJsxOpeningTags(
  source: string,
  tagNames: readonly string[],
): Array<{ tag: string; startIdx: number; raw: string }> {
  const results: Array<{ tag: string; startIdx: number; raw: string }> = [];
  const startRe = new RegExp(`<(${tagNames.join("|")})(?=[\\s/>])`, "g");
  let match: RegExpExecArray | null;
  while ((match = startRe.exec(source)) !== null) {
    const tag = match[1];
    const startIdx = match.index;
    let index = match.index + match[0].length;
    let braceDepth = 0;
    let quote: string | null = null;
    while (index < source.length) {
      const ch = source[index];
      if (quote) {
        if (ch === "\\") {
          index += 2;
          continue;
        }
        if (ch === quote) {
          quote = null;
        }
        index += 1;
        continue;
      }
      if (ch === '"' || ch === "'" || ch === "`") {
        quote = ch;
        index += 1;
        continue;
      }
      if (ch === "{") {
        braceDepth += 1;
        index += 1;
        continue;
      }
      if (ch === "}") {
        if (braceDepth > 0) braceDepth -= 1;
        index += 1;
        continue;
      }
      if (ch === ">" && braceDepth === 0) {
        results.push({ tag, startIdx, raw: source.slice(startIdx, index + 1) });
        break;
      }
      index += 1;
    }
  }
  return results;
}

describe("control border contrast tokens and static non-text contrast guard (WCAG 1.4.11)", () => {
  const srcRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

  it("ensures --color-border-control meets >= 3.0:1 contrast on void, carbono, and grafite", () => {
    const globalsCssPath = path.join(srcRoot, "styles", "globals.css");
    const css = fs.readFileSync(globalsCssPath, "utf8");
    const themeMatch = css.match(/@theme\s*\{([\s\S]*?)\}/);
    assert.ok(themeMatch, "Expected @theme block in globals.css");
    const themeBlock = themeMatch[1];

    const readHexToken = (token: string): string => {
      const tokenMatch = themeBlock.match(new RegExp(`${token}\\s*:\\s*(#[0-9a-fA-F]{6})\\s*;`));
      assert.ok(tokenMatch, `Expected hex token ${token} inside @theme in globals.css`);
      return tokenMatch[1];
    };

    const borderControl = readHexToken("--color-border-control");
    const darkSurfaces: Array<[string, string]> = [
      ["--color-void", readHexToken("--color-void")],
      ["--color-carbono", readHexToken("--color-carbono")],
      ["--color-grafite", readHexToken("--color-grafite")],
    ];

    for (const [surfaceToken, surfaceHex] of darkSurfaces) {
      const ratio = contrastRatio(parseHexRgb(borderControl), parseHexRgb(surfaceHex));
      assert.ok(
        ratio >= 3.0,
        `Expected --color-border-control (${borderControl}) to achieve >= 3.0:1 on ${surfaceToken} (${surfaceHex}), got ${ratio.toFixed(2)}:1`,
      );
    }
  });

  it("forbids low-alpha border-areia utilities (< 45%) on interactive button controls in components/", () => {
    const componentsRoot = path.join(srcRoot, "components");
    const interactiveButtonTags = [
      "button",
      "CompactIconButton",
      "CompactTabButton",
      "SolarButton",
      "SolarToggleButton",
    ] as const;
    const lowAlphaBorderAreiaRe =
      /(?<![a-z0-9-:])border(?:-[trblxy])?-areia\/(?:\[(0?\.\d+|\d+(?:\.\d+)?)%?\]|(\d+(?:\.\d+)?))/g;

    const violations: string[] = [];
    for (const filePath of collectSourceFiles(componentsRoot)) {
      if (!filePath.endsWith(".tsx")) continue;
      const relPath = path.relative(srcRoot, filePath);
      const source = fs.readFileSync(filePath, "utf8");
      for (const { tag, startIdx, raw } of extractJsxOpeningTags(source, interactiveButtonTags)) {
        for (const match of raw.matchAll(lowAlphaBorderAreiaRe)) {
          const bracketVal = match[1];
          const numericVal = match[2];
          const opacityPct = bracketVal
            ? match[0].includes("%")
              ? Number.parseFloat(bracketVal)
              : Number.parseFloat(bracketVal) * 100
            : Number.parseFloat(numericVal);
          if (opacityPct < 45) {
            const matchOffset = startIdx + (match.index ?? 0);
            const lineNo = source.slice(0, matchOffset).split(/\r?\n/).length;
            violations.push(
              `${relPath}:${lineNo}: <${tag}> uses low-alpha "${match[0]}" (${opacityPct}% < 45%)`,
            );
          }
        }
      }
    }

    assert.deepEqual(
      violations,
      [],
      `Found interactive button controls using low-alpha border-areia utilities that violate WCAG 2.2 SC 1.4.11 (>= 3:1):\n${violations.join("\n")}`,
    );
  });

  it("forbids low-alpha bg-areia or border-areia utilities (< 45%) on interactive role=separator elements and their child handles", () => {
    const componentsRoot = path.join(srcRoot, "components");
    const lowAlphaAreiaControlRe =
      /(?<![a-z0-9-:])(?:bg|border(?:-[trblxy])?)-areia\/(?:\[(0?\.\d+|\d+(?:\.\d+)?)%?\]|(\d+(?:\.\d+)?))/g;

    const extractInteractiveSeparatorBlocks = (
      source: string,
    ): Array<{ tag: string; startIdx: number; raw: string }> => {
      const blocks: Array<{ tag: string; startIdx: number; raw: string }> = [];
      const openTagRe = /<([A-Za-z][A-Za-z0-9_.-]*)(?=[\s/>])/g;
      let match: RegExpExecArray | null;
      while ((match = openTagRe.exec(source)) !== null) {
        const tag = match[1];
        const startIdx = match.index;
        let index = match.index + match[0].length;
        let braceDepth = 0;
        let quote: string | null = null;
        let openTagEnd = -1;

        while (index < source.length) {
          const ch = source[index];
          if (quote) {
            if (ch === "\\") {
              index += 2;
              continue;
            }
            if (ch === quote) quote = null;
            index += 1;
            continue;
          }
          if (ch === '"' || ch === "'" || ch === "`") {
            quote = ch;
            index += 1;
            continue;
          }
          if (ch === "{") {
            braceDepth += 1;
            index += 1;
            continue;
          }
          if (ch === "}") {
            if (braceDepth > 0) braceDepth -= 1;
            index += 1;
            continue;
          }
          if (ch === ">" && braceDepth === 0) {
            openTagEnd = index + 1;
            break;
          }
          index += 1;
        }

        if (openTagEnd === -1) continue;
        const openingTag = source.slice(startIdx, openTagEnd);
        const isInteractiveSeparator =
          /\brole\s*=\s*(?:"separator"|'separator'|\{\s*["']separator["']\s*\})/.test(openingTag) &&
          /\btabIndex\s*=/.test(openingTag);
        if (!isInteractiveSeparator) continue;

        if (openingTag.endsWith("/>")) {
          blocks.push({ tag, startIdx, raw: openingTag });
          continue;
        }

        // Walk forward to matching closing </tag> so child handle elements are included
        let depth = 1;
        let cursor = openTagEnd;
        let blockEnd = source.length;
        const nestedTagRe = new RegExp(`<(/?)(${tag.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")})(?=[\\s/>])`, "g");
        nestedTagRe.lastIndex = cursor;
        let nested: RegExpExecArray | null;
        while ((nested = nestedTagRe.exec(source)) !== null) {
          if (nested[1] === "/") {
            depth -= 1;
            const closeEnd = source.indexOf(">", nested.index + nested[0].length);
            if (depth === 0) {
              blockEnd = closeEnd === -1 ? source.length : closeEnd + 1;
              break;
            }
          } else {
            // Check whether this nested opening tag is self-closing
            let scan = nested.index + nested[0].length;
            let nBrace = 0;
            let nQuote: string | null = null;
            let selfClosing = false;
            while (scan < source.length) {
              const c = source[scan];
              if (nQuote) {
                if (c === "\\") {
                  scan += 2;
                  continue;
                }
                if (c === nQuote) nQuote = null;
                scan += 1;
                continue;
              }
              if (c === '"' || c === "'" || c === "`") {
                nQuote = c;
                scan += 1;
                continue;
              }
              if (c === "{") {
                nBrace += 1;
                scan += 1;
                continue;
              }
              if (c === "}") {
                if (nBrace > 0) nBrace -= 1;
                scan += 1;
                continue;
              }
              if (c === ">" && nBrace === 0) {
                selfClosing = source[scan - 1] === "/";
                break;
              }
              scan += 1;
            }
            if (!selfClosing) {
              depth += 1;
            }
            nestedTagRe.lastIndex = scan + 1;
          }
        }

        blocks.push({ tag, startIdx, raw: source.slice(startIdx, blockEnd) });
      }
      return blocks;
    };

    const findViolations = (source: string, relPath: string): { scanned: number; violations: string[] } => {
      const blocks = extractInteractiveSeparatorBlocks(source);
      const found: string[] = [];
      for (const { tag, startIdx, raw } of blocks) {
        for (const match of raw.matchAll(lowAlphaAreiaControlRe)) {
          const bracketVal = match[1];
          const numericVal = match[2];
          const opacityPct = bracketVal
            ? match[0].includes("%")
              ? Number.parseFloat(bracketVal)
              : Number.parseFloat(bracketVal) * 100
            : Number.parseFloat(numericVal);
          if (opacityPct < 45) {
            const matchOffset = startIdx + (match.index ?? 0);
            const lineNo = source.slice(0, matchOffset).split(/\r?\n/).length;
            found.push(
              `${relPath}:${lineNo}: interactive <${tag} role="separator"> uses low-alpha "${match[0]}" (${opacityPct}% < 45%)`,
            );
          }
        }
      }
      return { scanned: blocks.length, violations: found };
    };

    // Guard self-check: catches low-alpha resting utilities (including arbitrary brackets),
    // skips hover/focus modifiers, and ignores decorative dividers without role="separator".
    assert.equal(
      findViolations(
        '<div role="separator" tabIndex={0}><span className="bg-areia/15" /></div>',
        "synthetic.tsx",
      ).violations.length,
      1,
    );
    assert.equal(
      findViolations(
        '<div role="separator" tabIndex={0}><span className="bg-areia/[0.15] border-areia/[15%]" /></div>',
        "synthetic.tsx",
      ).violations.length,
      2,
    );
    assert.equal(
      findViolations(
        '<div role="separator" tabIndex={0} className="hover:bg-areia/15 focus-visible:border-areia/20"><span className="bg-border-control group-hover:bg-areia/15" /></div>',
        "synthetic.tsx",
      ).violations.length,
      0,
    );
    assert.equal(
      findViolations('<div className="hidden h-3.5 w-px bg-areia/15 sm:block" />', "StudioHeader.tsx")
        .violations.length,
      0,
    );

    let totalSeparatorsScanned = 0;
    const violations: string[] = [];
    for (const filePath of collectSourceFiles(componentsRoot)) {
      if (!filePath.endsWith(".tsx")) continue;
      const relPath = path.relative(srcRoot, filePath);
      const source = fs.readFileSync(filePath, "utf8");
      const result = findViolations(source, relPath);
      totalSeparatorsScanned += result.scanned;
      violations.push(...result.violations);
    }

    assert.ok(
      totalSeparatorsScanned >= 1,
      "Expected at least one interactive role=\"separator\" element in components/",
    );
    assert.deepEqual(
      violations,
      [],
      `Found interactive role="separator" controls using low-alpha bg-areia/border-areia utilities that violate WCAG 2.2 SC 1.4.11 (>= 3:1):\n${violations.join("\n")}`,
    );
  });
});

function compositeRgbaOverRgb(
  fg: [number, number, number, number],
  bg: [number, number, number],
): [number, number, number] {
  const [r, g, b, a] = fg;
  return [
    Math.round(r * a + bg[0] * (1 - a)),
    Math.round(g * a + bg[1] * (1 - a)),
    Math.round(b * a + bg[2] * (1 - a)),
  ];
}

describe("semantic border tokens and WCAG 2.2 SC 1.4.11 non-text contrast", () => {
  const srcRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
  const globalsCssPath = path.join(srcRoot, "styles", "globals.css");
  const css = fs.readFileSync(globalsCssPath, "utf8");
  const themeMatch = css.match(/@theme\s*\{([\s\S]*?)\}/);
  assert.ok(themeMatch, "Expected @theme block in globals.css");
  const themeBlock = themeMatch[1];

  const getThemeHex = (tokenName: string): string => {
    const match = themeBlock.match(new RegExp(`${tokenName}\\s*:\\s*(#[0-9a-fA-F]{6})\\s*;`));
    assert.ok(match, `Expected ${tokenName} hex token inside @theme in globals.css`);
    return match[1];
  };

  it("defines all 10 opaque semantic border tokens with >= 3.5:1 contrast across all dark Studio surfaces", () => {
    const voidRgb = parseHexRgb(getThemeHex("--color-void"));
    const carbonoRgb = parseHexRgb(getThemeHex("--color-carbono"));
    const panelTopRgb = compositeRgbaOverRgb([26, 14, 14, 0.78], voidRgb);
    const panelBottomRgb = compositeRgbaOverRgb([14, 8, 8, 0.92], voidRgb);

    const surfaces: Array<[string, [number, number, number]]> = [
      ["--color-void", voidRgb],
      [".solaris-panel top stop", panelTopRgb],
      [".solaris-panel bottom stop", panelBottomRgb],
      ["--color-carbono", carbonoRgb],
    ];

    const borderTokens = [
      "--color-border-track-t2",
      "--color-border-track-t1",
      "--color-border-track-g1",
      "--color-border-track-v2",
      "--color-border-track-v1",
      "--color-border-track-fx",
      "--color-border-track-a1",
      "--color-border-track-a2",
      "--color-border-accent-orange",
      "--color-border-accent-gold",
    ] as const;

    for (const token of borderTokens) {
      const tokenRgb = parseHexRgb(getThemeHex(token));
      for (const [surfaceName, surfaceRgb] of surfaces) {
        const ratio = contrastRatio(tokenRgb, surfaceRgb);
        assert.ok(
          ratio >= 3.5,
          `Expected ${token} on ${surfaceName} to be >= 3.5:1, got ${ratio.toFixed(2)}:1`,
        );
      }
    }
  });

  it("ensures hover border tokens have strictly higher relative luminance than resting border tokens", () => {
    const pairs: Array<[string, string]> = [
      ["--color-border-track-t2", "--color-track-t2"],
      ["--color-border-track-t1", "--color-track-t1"],
      ["--color-border-track-g1", "--color-track-g1"],
      ["--color-border-track-v2", "--color-track-v2"],
      ["--color-border-track-v1", "--color-track-v1"],
      ["--color-border-track-fx", "--color-track-fx"],
      ["--color-border-track-a1", "--color-track-a1"],
      ["--color-border-track-a2", "--color-track-a2"],
      ["--color-border-accent-orange", "--color-laranja-criacao"],
      ["--color-border-accent-gold", "--color-amarelo-ideias"],
    ];

    for (const [restingToken, hoverToken] of pairs) {
      const restingLum = relativeLuminance(parseHexRgb(getThemeHex(restingToken)));
      const hoverLum = relativeLuminance(parseHexRgb(getThemeHex(hoverToken)));
      assert.ok(
        hoverLum > restingLum,
        `Expected ${hoverToken} luminance (${hoverLum.toFixed(4)}) > ${restingToken} luminance (${restingLum.toFixed(4)})`,
      );
    }
  });

  it("ensures TimelinePanel track lock button swaps Lock/LockOpen icons and applies gold contrast border (WCAG 1.4.1 / 1.4.11)", () => {
    const timelinePath = path.join(srcRoot, "components", "studio", "TimelinePanel.tsx");
    const source = fs.readFileSync(timelinePath, "utf8");

    assert.match(
      source,
      /import\s*\{[\s\S]*\bLock\b[\s\S]*\bLockOpen\b[\s\S]*\}\s*from\s*"lucide-react"/,
      "Expected TimelinePanel.tsx to import both Lock and LockOpen from lucide-react",
    );

    const toggleButtonBlocks = Array.from(
      source.matchAll(/<SolarToggleButton\b(?:(?!<SolarToggleButton\b)[\s\S])*?<\/SolarToggleButton>/g),
      (match) => match[0],
    );
    const lockButtonMarkup = toggleButtonBlocks.find((block) =>
      block.includes("aria-label={`Lock ${track.code}`}"),
    );
    assert.ok(
      lockButtonMarkup,
      "Expected track header Lock control in TimelinePanel.tsx to render with SolarToggleButton",
    );
    assert.match(lockButtonMarkup, /\bmode="pressed"/, "Expected Lock button to set mode=\"pressed\"");
    assert.match(lockButtonMarkup, /\bactive=\{track\.locked\}/, "Expected Lock button to bind active={track.locked}");
    assert.match(lockButtonMarkup, /\baccentTone="gold"/, "Expected Lock button to use accentTone=\"gold\"");
    assert.match(lockButtonMarkup, /\bsolaris-target-24\b/, "Expected Lock button to retain solaris-target-24");
    assert.match(
      lockButtonMarkup,
      /track\.locked\s*\?\s*<Lock\b[\s\S]*?:\s*<LockOpen\b/,
      "Expected Lock button to render <Lock /> when locked and <LockOpen /> when unlocked",
    );
  });

  it("verifies --color-vermelho-foco-fg and --color-border-danger contrast across dark Studio surfaces and stacked destructive hover tints", () => {
    const voidRgb = parseHexRgb(getThemeHex("--color-void"));
    const carbonoRgb = parseHexRgb(getThemeHex("--color-carbono"));
    const laranjaRgb = parseHexRgb(getThemeHex("--color-laranja-criacao"));
    const vermelhoRgb = parseHexRgb(getThemeHex("--color-vermelho-foco"));
    const vermelhoFgRgb = parseHexRgb(getThemeHex("--color-vermelho-foco-fg"));
    const borderDangerRgb = parseHexRgb(getThemeHex("--color-border-danger"));
    const borderControlRgb = parseHexRgb(getThemeHex("--color-border-control"));
    const borderAccentGoldRgb = parseHexRgb(getThemeHex("--color-border-accent-gold"));

    const panelTopRgb = compositeRgbaOverRgb([26, 14, 14, 0.78], voidRgb);
    const panelBottomRgb = compositeRgbaOverRgb([14, 8, 8, 0.92], voidRgb);
    // --color-accent: color-mix(in srgb, #f05a00 16%, #1a0e0e)
    const accentRgb = compositeRgbaOverRgb([laranjaRgb[0], laranjaRgb[1], laranjaRgb[2], 0.16], carbonoRgb);
    const void60OverCarbono = compositeRgbaOverRgb([voidRgb[0], voidRgb[1], voidRgb[2], 0.6], carbonoRgb);
    const void75OverCarbono = compositeRgbaOverRgb([voidRgb[0], voidRgb[1], voidRgb[2], 0.75], carbonoRgb);

    const red15OverAccent = compositeRgbaOverRgb([vermelhoRgb[0], vermelhoRgb[1], vermelhoRgb[2], 0.15], accentRgb);
    const red20OverCarbono = compositeRgbaOverRgb([vermelhoRgb[0], vermelhoRgb[1], vermelhoRgb[2], 0.2], carbonoRgb);
    const red20OverVoid60 = compositeRgbaOverRgb([vermelhoRgb[0], vermelhoRgb[1], vermelhoRgb[2], 0.2], void60OverCarbono);
    const red15OverVoid75 = compositeRgbaOverRgb([vermelhoRgb[0], vermelhoRgb[1], vermelhoRgb[2], 0.15], void75OverCarbono);

    const fgSurfaces: Array<[string, [number, number, number]]> = [
      ["--color-void", voidRgb],
      ["--color-carbono", carbonoRgb],
      [".solaris-panel top stop", panelTopRgb],
      [".solaris-panel bottom stop", panelBottomRgb],
      ["bg-vermelho-foco/15 over --color-accent", red15OverAccent],
      ["bg-vermelho-foco/20 over --color-carbono", red20OverCarbono],
      ["bg-vermelho-foco/20 over bg-void/60 on --color-carbono", red20OverVoid60],
      ["bg-vermelho-foco/15 over bg-void/75 on --color-carbono", red15OverVoid75],
    ];

    for (const [surfaceName, surfaceRgb] of fgSurfaces) {
      const ratio = contrastRatio(vermelhoFgRgb, surfaceRgb);
      assert.ok(
        ratio >= 4.5,
        `Expected --color-vermelho-foco-fg on ${surfaceName} to be >= 4.5:1 (WCAG 1.4.3 & 1.4.11), got ${ratio.toFixed(2)}:1`,
      );
    }

    const borderSurfaces: Array<[string, [number, number, number]]> = [
      ["--color-void", voidRgb],
      ["--color-carbono", carbonoRgb],
      [".solaris-panel top stop", panelTopRgb],
      [".solaris-panel bottom stop", panelBottomRgb],
      ["bg-void/75 over --color-carbono", void75OverCarbono],
    ];

    for (const [surfaceName, surfaceRgb] of borderSurfaces) {
      const ratio = contrastRatio(borderDangerRgb, surfaceRgb);
      assert.ok(
        ratio >= 5.0,
        `Expected --color-border-danger on ${surfaceName} to be >= 5.0:1, got ${ratio.toFixed(2)}:1`,
      );
    }

    // Border luminance hierarchy: --color-border-control < --color-border-danger < --color-vermelho-foco-fg
    const controlLum = relativeLuminance(borderControlRgb);
    const dangerBorderLum = relativeLuminance(borderDangerRgb);
    const dangerFgLum = relativeLuminance(vermelhoFgRgb);
    assert.ok(
      controlLum < dangerBorderLum && dangerBorderLum < dangerFgLum,
      `Expected luminance hierarchy border-control (${controlLum.toFixed(4)}) < border-danger (${dangerBorderLum.toFixed(4)}) < vermelho-foco-fg (${dangerFgLum.toFixed(4)})`,
    );

    // Verify full-opacity focus ring and active gold border contrast on --color-void
    const focusRingRatio = contrastRatio(laranjaRgb, voidRgb);
    assert.ok(
      focusRingRatio >= 5.9,
      `Expected full-opacity --color-laranja-criacao on --color-void to be >= 5.9:1, got ${focusRingRatio.toFixed(2)}:1`,
    );
    const activeGoldRatio = contrastRatio(borderAccentGoldRgb, voidRgb);
    assert.ok(
      activeGoldRatio >= 3.8,
      `Expected --color-border-accent-gold on --color-void to be >= 3.8:1, got ${activeGoldRatio.toFixed(2)}:1`,
    );
  });

  it("ensures StudioWorkspace Scopes toggle adopts accentTone='gold' and timeline resize separator uses full-opacity focus/hover tokens", () => {
    const workspacePath = path.join(srcRoot, "components", "studio", "StudioWorkspace.tsx");
    const source = fs.readFileSync(workspacePath, "utf8");

    const toggleBlocks = Array.from(
      source.matchAll(/<SolarToggleButton\b(?:(?!<SolarToggleButton\b)[\s\S])*?<\/SolarToggleButton>/g),
      (match) => match[0],
    );
    const scopesToggle = toggleBlocks.find((block) => block.includes("Hide Broadcast Scopes"));
    assert.ok(scopesToggle, "Expected Scopes SolarToggleButton in StudioWorkspace.tsx");
    assert.match(scopesToggle, /\baccentTone="gold"/, "Expected Scopes SolarToggleButton to pass accentTone=\"gold\"");
    assert.doesNotMatch(
      scopesToggle,
      /\bborder-amarelo-ideias\/45\b/,
      "Expected Scopes SolarToggleButton to remove low-contrast border-amarelo-ideias/45",
    );

    const separatorMatch = source.match(/role="separator"[\s\S]*?<span\b[^>]*\/>/);
    assert.ok(separatorMatch, "Expected timeline resize separator handle in StudioWorkspace.tsx");
    assert.match(
      separatorMatch[0],
      /\bgroup-hover:bg-laranja-criacao(?![/\w-])/,
      "Expected timeline resize separator to use full-opacity group-hover:bg-laranja-criacao",
    );
    assert.match(
      separatorMatch[0],
      /\bgroup-focus-visible:ring-laranja-criacao(?![/\w-])/,
      "Expected timeline resize separator to use full-opacity group-focus-visible:ring-laranja-criacao",
    );
  });

  it("blocks translucent laranja focus rings, translucent destructive hover borders, and low-contrast hover:text-vermelho-foco pairs", () => {
    const componentsRoot = path.join(srcRoot, "components");
    const translucentFocusRingRe =
      /(?:^|[\s"'`])(?:group-)?focus(?:-visible|-within)?:ring-laranja-criacao\/(?:\d+|\[[^\]]+\])/g;
    const translucentDangerHoverBorderRe =
      /(?:^|[\s"'`])(?:group-)?hover:border-vermelho-foco\/(?:\d+|\[[^\]]+\])/g;
    const lowContrastDangerHoverTextRe =
      /(?:^|[\s"'`])(?:group-)?hover:text-vermelho-foco(?![-\w/])/;
    const translucentRedBgRe =
      /(?:^|[\s"'`])(?:group-)?(?:hover:)?bg-vermelho-foco\/(?:\d+|\[[^\]]+\])/;

    const findStateContrastViolations = (source: string, relPath: string): string[] => {
      const found: string[] = [];

      for (const match of source.matchAll(translucentFocusRingRe)) {
        const lineNo = source.slice(0, match.index ?? 0).split(/\r?\n/).length;
        found.push(`${relPath}:${lineNo}: translucent focus ring "${match[0].trim()}"`);
      }

      for (const match of source.matchAll(translucentDangerHoverBorderRe)) {
        const lineNo = source.slice(0, match.index ?? 0).split(/\r?\n/).length;
        found.push(`${relPath}:${lineNo}: translucent destructive hover border "${match[0].trim()}"`);
      }

      // Check className attributes (single-line or template literals) for hover:text-vermelho-foco
      // paired with a translucent bg-vermelho-foco/<alpha> background.
      const classAttrRe = /className\s*=\s*(?:"([^"]*)"|\{`([\s\S]*?)`\})/g;
      for (const match of source.matchAll(classAttrRe)) {
        const classValue = match[1] ?? match[2] ?? "";
        if (lowContrastDangerHoverTextRe.test(classValue) && translucentRedBgRe.test(classValue)) {
          const lineNo = source.slice(0, match.index ?? 0).split(/\r?\n/).length;
          found.push(
            `${relPath}:${lineNo}: low-contrast hover:text-vermelho-foco paired with translucent bg-vermelho-foco/<alpha>`,
          );
        }
      }

      return found;
    };

    // Synthetic regression self-checks
    assert.equal(
      findStateContrastViolations(
        '<span className="group-focus-visible:ring-2 group-focus-visible:ring-laranja-criacao/60" />',
        "synthetic.tsx",
      ).length,
      1,
    );
    assert.equal(
      findStateContrastViolations(
        '<button className="focus-visible:ring-laranja-criacao/[0.6]" />',
        "synthetic.tsx",
      ).length,
      1,
    );
    assert.equal(
      findStateContrastViolations(
        '<span className="group-focus-visible:ring-2 group-focus-visible:ring-laranja-criacao" />',
        "synthetic.tsx",
      ).length,
      0,
    );
    assert.equal(
      findStateContrastViolations(
        '<button className="border-border-control hover:border-vermelho-foco/60 hover:bg-vermelho-foco/15" />',
        "synthetic.tsx",
      ).length,
      1,
    );
    assert.equal(
      findStateContrastViolations(
        '<button className="border-border-control hover:border-border-danger hover:bg-vermelho-foco/15" />',
        "synthetic.tsx",
      ).length,
      0,
    );
    assert.equal(
      findStateContrastViolations(
        '<button className="hover:bg-vermelho-foco/15 hover:text-vermelho-foco" />',
        "synthetic.tsx",
      ).length,
      1,
    );
    assert.equal(
      findStateContrastViolations(
        '<button className="hover:bg-vermelho-foco/15 hover:text-vermelho-foco-fg" />',
        "synthetic.tsx",
      ).length,
      0,
    );

    const violations: string[] = [];
    for (const filePath of collectSourceFiles(componentsRoot)) {
      if (!filePath.endsWith(".tsx")) continue;
      const relPath = path.relative(srcRoot, filePath);
      const source = fs.readFileSync(filePath, "utf8");
      violations.push(...findStateContrastViolations(source, relPath));
    }

    assert.deepEqual(
      violations,
      [],
      `Found low-contrast focus ring or destructive hover state classes violating WCAG 2.2 SC 1.4.11:\n${violations.join("\n")}`,
    );
  });
});

describe("SolarSkipLink bypass blocks contract (WCAG 2.4.1)", () => {
  const srcRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
  const readSrc = (...segments: string[]) =>
    fs.readFileSync(path.join(srcRoot, ...segments), "utf8");
  it("defines SolarSkipLink with sr-only, focus:not-sr-only, high-contrast focus styles, and default label", () => {
    const source = readSrc("components", "ui", "SolarSkipLink.tsx");
    assert.match(source, /export function SolarSkipLink\b/);
    assert.match(source, /ComponentPropsWithRef<"a">/);
    assert.match(source, /\bsr-only\b/);
    assert.match(source, /\bfocus:not-sr-only\b/);
    assert.match(source, /\bfocus:fixed\b/);
    assert.match(source, /\bfocus:z-50\b/);
    assert.match(source, /children\s*=\s*"Skip to main content"/);
    assert.match(source, /href=\{`#\$\{normalizedTargetId\}`\}/);
  });

  it("renders SolarSkipLink before <header> in PreEditorChat targeting focusable #pre-editor-main-content", () => {
    const source = readSrc("components", "chat", "PreEditorChat.tsx");
    const skipLinkIdx = source.indexOf('<SolarSkipLink targetId="pre-editor-main-content" />');
    const headerIdx = source.indexOf("<header");
    const mainMatch = source.match(
      /<main\b[\s\S]*?id="pre-editor-main-content"[\s\S]*?tabIndex=\{-1\}/,
    );

    assert.ok(skipLinkIdx !== -1, "Expected PreEditorChat to render <SolarSkipLink targetId=\"pre-editor-main-content\" />");
    assert.ok(headerIdx !== -1, "Expected PreEditorChat to render <header>");
    assert.ok(
      skipLinkIdx < headerIdx,
      "Expected SolarSkipLink to appear before <header> in PreEditorChat",
    );
    assert.ok(
      mainMatch,
      "Expected PreEditorChat to define <main id=\"pre-editor-main-content\" tabIndex={-1}>",
    );
  });

  it("renders SolarSkipLink before <StudioHeader in StudioWorkspace targeting focusable #studio-main-content", () => {
    const source = readSrc("components", "studio", "StudioWorkspace.tsx");
    const skipLinkIdx = source.indexOf('<SolarSkipLink targetId="studio-main-content" />');
    const headerIdx = source.indexOf("<StudioHeader");
    const mainMatch = source.match(
      /<main\b[\s\S]*?id="studio-main-content"[\s\S]*?tabIndex=\{-1\}/,
    );

    assert.ok(skipLinkIdx !== -1, "Expected StudioWorkspace to render <SolarSkipLink targetId=\"studio-main-content\" />");
    assert.ok(headerIdx !== -1, "Expected StudioWorkspace to render <StudioHeader>");
    assert.ok(
      skipLinkIdx < headerIdx,
      "Expected SolarSkipLink to appear before <StudioHeader> in StudioWorkspace",
    );
    assert.ok(
      mainMatch,
      "Expected StudioWorkspace to define <main id=\"studio-main-content\" tabIndex={-1}>",
    );
    assert.doesNotMatch(
      source,
      /href="#studio-main-content"/,
      "Expected StudioWorkspace to reuse SolarSkipLink instead of an inline anchor",
    );
  });
});

describe("SolarStatusDot finite entrance animation guard (WCAG 2.2 SC 2.2.2 / G11 / F112)", () => {
  const srcRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
  const readSrc = (...segments: string[]) =>
    fs.readFileSync(path.join(srcRoot, ...segments), "utf8");
  it("defines shared SolarStatusDot primitive as decorative with semantic tones and finite entrance class", () => {
    const source = readSrc("components", "ui", "SolarStatusDot.tsx");
    assert.match(source, /export function SolarStatusDot\b/);
    assert.match(source, /aria-hidden="true"/);
    assert.match(source, /\bready\b[\s\S]*?\bactive\b[\s\S]*?\bwarning\b[\s\S]*?\berror\b/);
    assert.match(source, /\bcolorClass\b/);
    assert.match(source, /\bsolar-status-dot-enter\b/);
  });

  it("replaces infinite pulse-dot with a finite < 5s entrance animation and preserves prefers-reduced-motion", () => {
    const css = readSrc("styles", "globals.css");
    assert.doesNotMatch(css, /@keyframes\s+pulse-dot\b/);
    assert.doesNotMatch(css, /\.solar-pulse-dot\b/);

    const enterRuleMatch = css.match(/\.solar-status-dot-enter\s*\{([\s\S]*?)\}/);
    assert.ok(enterRuleMatch, "Expected .solar-status-dot-enter rule in globals.css");
    const enterRuleBody = enterRuleMatch[1];
    assert.doesNotMatch(
      enterRuleBody,
      /\binfinite\b/i,
      "Status dot entrance animation must not use infinite iterations",
    );

    const animMatch = enterRuleBody.match(
      /animation\s*:\s*[\w-]+\s+(\d+(?:\.\d+)?)(m?s)\s+[^;]*?\b(\d+)\s*;/,
    );
    assert.ok(
      animMatch,
      `Expected finite animation shorthand with duration and iteration count in .solar-status-dot-enter, got:\n${enterRuleBody}`,
    );
    const rawDuration = Number(animMatch[1]);
    const unit = animMatch[2];
    const iterations = Number(animMatch[3]);
    const durationSec = unit === "ms" ? rawDuration / 1000 : rawDuration;
    const totalDurationSec = durationSec * iterations;
    assert.ok(
      totalDurationSec > 0 && totalDurationSec < 5,
      `Expected .solar-status-dot-enter total duration strictly < 5s (WCAG G11), got ${totalDurationSec}s`,
    );

    const reducedMotionMatch = css.match(
      /@media\s*\(\s*prefers-reduced-motion\s*:\s*reduce\s*\)\s*\{([\s\S]*?)\n\}/,
    );
    assert.ok(reducedMotionMatch, "Expected @media (prefers-reduced-motion: reduce) block in globals.css");
    assert.match(
      reducedMotionMatch[1],
      /\.solar-status-dot-enter\s*\{[\s\S]*?animation\s*:\s*none\s*;/,
      "Expected .solar-status-dot-enter { animation: none; } inside prefers-reduced-motion: reduce",
    );
  });

  it("forbids infinite pulse-dot animations anywhere in apps/studio-web/src", () => {
    const forbiddenPatterns: Array<{ label: string; re: RegExp }> = [
      { label: "solar-pulse-dot class", re: /\bsolar-pulse-dot\b/g },
      { label: "pulse-dot keyframe", re: /\bpulse-dot\b/g },
      { label: "infinite Tailwind animate-pulse", re: /\banimate-pulse\b/g },
      { label: "infinite status-dot CSS animation", re: /animation\s*:[^;]*status-dot[^;]*\binfinite\b/gi },
    ];

    const violations: string[] = [];
    for (const filePath of collectSourceFiles(srcRoot)) {
      const relPath = path.relative(srcRoot, filePath);
      const lines = fs.readFileSync(filePath, "utf8").split(/\r?\n/);
      lines.forEach((line, index) => {
        const lineNo = index + 1;
        for (const { label, re } of forbiddenPatterns) {
          for (const match of line.matchAll(re)) {
            violations.push(`${relPath}:${lineNo}: ${label} ("${match[0]}")`);
          }
        }
      });
    }

    assert.deepEqual(
      violations,
      [],
      `Found infinite status-dot animation references that violate WCAG 2.2 SC 2.2.2 / F112:\n${violations.join("\n")}`,
    );
  });

  it("pairs every animate-spin usage in apps/studio-web/src with motion-reduce:animate-none (WCAG 2.2 SC 2.2.2 / 2.3.3 / C39)", () => {
    const stripCommentsPreservingLines = (source: string): string => {
      let out = "";
      let i = 0;
      let quote: '"' | "'" | "`" | null = null;
      while (i < source.length) {
        const ch = source[i];
        const next = source[i + 1];
        if (quote) {
          out += ch;
          if (ch === "\\" && i + 1 < source.length) {
            out += next;
            i += 2;
            continue;
          }
          if (ch === quote) {
            quote = null;
          }
          i += 1;
          continue;
        }
        if (ch === '"' || ch === "'" || ch === "`") {
          quote = ch;
          out += ch;
          i += 1;
          continue;
        }
        if (ch === "/" && next === "/") {
          while (i < source.length && source[i] !== "\n") {
            out += " ";
            i += 1;
          }
          continue;
        }
        if (ch === "/" && next === "*") {
          out += "  ";
          i += 2;
          while (i < source.length && !(source[i] === "*" && source[i + 1] === "/")) {
            out += source[i] === "\n" ? "\n" : " ";
            i += 1;
          }
          if (i < source.length) {
            out += "  ";
            i += 2;
          }
          continue;
        }
        out += ch;
        i += 1;
      }
      return out;
    };

    const collectClassNameRanges = (source: string): Array<{ start: number; end: number; text: string }> => {
      const ranges: Array<{ start: number; end: number; text: string }> = [];
      const attrRe = /\bclassName\s*=\s*/g;
      for (const match of source.matchAll(attrRe)) {
        const valueStart = (match.index ?? 0) + match[0].length;
        const opener = source[valueStart];
        if (opener === '"' || opener === "'") {
          let i = valueStart + 1;
          while (i < source.length) {
            if (source[i] === "\\") {
              i += 2;
              continue;
            }
            if (source[i] === opener) {
              i += 1;
              break;
            }
            i += 1;
          }
          ranges.push({ start: valueStart, end: i, text: source.slice(valueStart, i) });
        } else if (opener === "{") {
          const stack: Array<{ type: "code"; depth: number } | { type: "template" }> = [
            { type: "code", depth: 1 },
          ];
          let i = valueStart + 1;
          let quote: '"' | "'" | null = null;
          while (i < source.length && stack.length > 0) {
            const ch = source[i];
            if (quote) {
              if (ch === "\\") {
                i += 2;
                continue;
              }
              if (ch === quote) {
                quote = null;
              }
              i += 1;
              continue;
            }
            const top = stack[stack.length - 1];
            if (top.type === "template") {
              if (ch === "\\") {
                i += 2;
                continue;
              }
              if (ch === "$" && source[i + 1] === "{") {
                stack.push({ type: "code", depth: 1 });
                i += 2;
                continue;
              }
              if (ch === "`") {
                stack.pop();
              }
              i += 1;
              continue;
            }
            if (ch === '"' || ch === "'") {
              quote = ch;
            } else if (ch === "`") {
              stack.push({ type: "template" });
            } else if (ch === "{") {
              top.depth += 1;
            } else if (ch === "}") {
              top.depth -= 1;
              if (top.depth === 0) {
                stack.pop();
              }
            }
            i += 1;
          }
          ranges.push({ start: valueStart, end: i, text: source.slice(valueStart, i) });
        }
      }
      return ranges;
    };

    const violations: string[] = [];
    for (const filePath of collectSourceFiles(srcRoot)) {
      const relPath = path.relative(srcRoot, filePath);
      const raw = fs.readFileSync(filePath, "utf8");
      const stripped = stripCommentsPreservingLines(raw);
      const classNameRanges = collectClassNameRanges(stripped);

      for (const match of stripped.matchAll(/\banimate-spin\b/g)) {
        const idx = match.index ?? 0;
        const enclosingClassName = classNameRanges.find((r) => idx >= r.start && idx < r.end);
        let contextText: string;
        if (enclosingClassName) {
          contextText = enclosingClassName.text;
        } else {
          const lineStart = stripped.lastIndexOf("\n", idx) + 1;
          const lineEndIdx = stripped.indexOf("\n", idx);
          contextText = stripped.slice(lineStart, lineEndIdx === -1 ? stripped.length : lineEndIdx);
        }

        if (!/\bmotion-reduce:animate-none\b/.test(contextText)) {
          const lineNo = stripped.slice(0, idx).split("\n").length;
          violations.push(`${relPath}:${lineNo}: animate-spin missing motion-reduce:animate-none`);
        }
      }
    }

    assert.deepEqual(
      violations,
      [],
      `Found animate-spin usages without motion-reduce:animate-none (WCAG 2.2 SC 2.2.2 / 2.3.3 / C39):\n${violations.join("\n")}`,
    );

    const sourceMonitorSrc = readSrc("components", "studio", "SourceMonitor.tsx");
    assert.match(
      sourceMonitorSrc,
      /<LoaderCircle\b[^>]*\baria-hidden="true"[^>]*\banimate-spin\b[^>]*\bmotion-reduce:animate-none\b|<LoaderCircle\b[^>]*\banimate-spin\b[^>]*\bmotion-reduce:animate-none\b[^>]*\baria-hidden="true"/s,
      "Expected SourceMonitor LoaderCircle to include both aria-hidden=\"true\" and motion-reduce:animate-none",
    );
  });

  it("uses SolarStatusDot across PreEditorChat, StudioHeader, and SwarmActivityPanel", () => {
    const preEditorSrc = readSrc("components", "chat", "PreEditorChat.tsx");
    const headerSrc = readSrc("components", "studio", "StudioHeader.tsx");
    const swarmSrc = readSrc("components", "studio", "SwarmActivityPanel.tsx");

    assert.match(preEditorSrc, /<SolarStatusDot\b/);
    assert.match(swarmSrc, /<SolarStatusDot\b/);
    const headerMatches = headerSrc.match(/<SolarStatusDot\b/g) ?? [];
    assert.ok(
      headerMatches.length >= 2,
      `Expected StudioHeader to render SolarStatusDot for both WebSocket and presence dots, found ${headerMatches.length}`,
    );
  });
});

describe("contextual aria-label static naming guard (WCAG 2.4.6, 2.5.3, 4.1.2)", () => {
  const srcRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

  it("forbids bare repeated Copy, Reset, Inspect, Timeline, Captions, Display, and Body buttons without aria-label or aria-labelledby", () => {
    const componentsRoot = path.join(srcRoot, "components");
    const interactiveButtonTags = [
      "button",
      "CompactIconButton",
      "CompactTabButton",
      "SolarButton",
      "SolarToggleButton",
    ] as const;
    const trackedLabels = [
      "Copy",
      "Reset",
      "Inspect",
      "Timeline",
      "Captions",
      "Display",
      "Body",
    ] as const;
    const trackedLabelSet = new Set<string>(trackedLabels);
    const trackedLiteralRe = new RegExp(`["'\`](${trackedLabels.join("|")})["'\`]`);
    const ariaNameAttrRe = /\baria-(?:label|labelledby)\s*=/;

    const violations: string[] = [];
    for (const filePath of collectSourceFiles(componentsRoot)) {
      if (!filePath.endsWith(".tsx")) continue;
      const relPath = path.relative(srcRoot, filePath);
      const source = fs.readFileSync(filePath, "utf8");
      for (const { tag, startIdx, raw } of extractJsxOpeningTags(source, interactiveButtonTags)) {
        if (raw.endsWith("/>")) continue;
        const bodyStart = startIdx + raw.length;
        const closeIdx = source.indexOf(`</${tag}>`, bodyStart);
        if (closeIdx === -1) continue;

        const inner = source.slice(bodyStart, closeIdx);
        const visibleText = inner
          .replace(/<[^>]+>/g, " ")
          .replace(/\s+/g, " ")
          .trim();

        let matchedLabel: string | null = null;
        if (trackedLabelSet.has(visibleText)) {
          matchedLabel = visibleText;
        } else {
          const literalMatch = visibleText.match(trackedLiteralRe);
          if (literalMatch) {
            matchedLabel = literalMatch[1];
          }
        }

        if (matchedLabel && !ariaNameAttrRe.test(raw)) {
          const lineNo = source.slice(0, startIdx).split(/\r?\n/).length;
          violations.push(
            `${relPath}:${lineNo}: <${tag}> renders bare "${matchedLabel}" without aria-label or aria-labelledby`,
          );
        }
      }
    }

    assert.deepEqual(
      violations,
      [],
      `Found repeated action buttons without contextual aria-label or aria-labelledby:\n${violations.join("\n")}`,
    );
  });

  const interactiveButtonTags = [
    "button",
    "CompactIconButton",
    "CompactTabButton",
    "SolarButton",
    "SolarToggleButton",
  ] as const;
  const ariaNameAttrRe = /\baria-(?:label|labelledby)\s*=/;
  const responsiveHiddenSpanRe = /<span\b([^>]*)>[\s\S]*?<\/span>/g;
  const hasResponsiveHiddenClass = (attrs: string): boolean => {
    const classAttrMatch = attrs.match(/\bclassName\s*=\s*(?:"([^"]*)"|'([^']*)'|\{`([^`]*)`\})/);
    if (!classAttrMatch) return false;
    const classValue = classAttrMatch[1] ?? classAttrMatch[2] ?? classAttrMatch[3] ?? "";
    return /\bhidden\b/.test(classValue) && /\b(?:sm|md|lg|xl|2xl):inline\b/.test(classValue);
  };

  const findResponsiveHiddenLabelViolations = (source: string, relPath: string): string[] => {
    const violations: string[] = [];
    for (const { tag, startIdx, raw } of extractJsxOpeningTags(source, interactiveButtonTags)) {
      if (raw.endsWith("/>")) continue;
      const bodyStart = startIdx + raw.length;
      const closeIdx = source.indexOf(`</${tag}>`, bodyStart);
      if (closeIdx === -1) continue;

      const inner = source.slice(bodyStart, closeIdx);
      let hasResponsiveHiddenSpan = false;
      const withoutHiddenSpans = inner.replace(responsiveHiddenSpanRe, (fullMatch, attrs: string) => {
        if (hasResponsiveHiddenClass(attrs)) {
          hasResponsiveHiddenSpan = true;
          return " ";
        }
        return fullMatch;
      });

      if (!hasResponsiveHiddenSpan) continue;

      // Exclude buttons that keep primary visible text outside responsive hidden spans
      // (e.g., ProjectManagerPopover.tsx where only secondary metadata hides).
      const remainingVisibleText = withoutHiddenSpans
        .replace(/\{\/\*[\s\S]*?\*\/\}/g, " ")
        .replace(/<[^>]+>/g, " ")
        .replace(/\s+/g, " ")
        .trim();
      if (remainingVisibleText.length > 0) continue;

      if (!ariaNameAttrRe.test(raw)) {
        const lineNo = source.slice(0, startIdx).split(/\r?\n/).length;
        violations.push(
          `${relPath}:${lineNo}: <${tag}> hides its only label span below a responsive breakpoint without aria-label or aria-labelledby`,
        );
      }
    }
    return violations;
  };

  it("forbids responsive icon buttons that hide their only label span without aria-label or aria-labelledby", () => {
    const componentsRoot = path.join(srcRoot, "components");
    const violations: string[] = [];
    for (const filePath of collectSourceFiles(componentsRoot)) {
      if (!filePath.endsWith(".tsx")) continue;
      const relPath = path.relative(srcRoot, filePath);
      const source = fs.readFileSync(filePath, "utf8");
      violations.push(...findResponsiveHiddenLabelViolations(source, relPath));
    }

    assert.deepEqual(
      violations,
      [],
      `Found responsive hidden-label buttons without aria-label or aria-labelledby (WCAG 2.2 SC 4.1.2 / 2.5.3):\n${violations.join("\n")}`,
    );
  });

  it("catches missing aria-label on responsive hidden-label buttons while allowing buttons with always-visible primary text", () => {
    const missingSnapAria = `
      <SolarToggleButton active={snapEnabled} title="Snapping enabled">
        <Magnet className="h-3 w-3 shrink-0" aria-hidden="true" />
        <span className="hidden sm:inline">Snap</span>
      </SolarToggleButton>
    `;
    assert.equal(
      findResponsiveHiddenLabelViolations(missingSnapAria, "TimelinePanel.tsx").length,
      1,
    );

    const missingAiSettingsAria = `
      <button type="button" title="Configure OpenRouter API Key">
        <KeyRound className="h-3.5 w-3.5" aria-hidden="true" />
        <span className="hidden sm:inline">{aiStatusLabel}</span>
      </button>
    `;
    assert.equal(
      findResponsiveHiddenLabelViolations(missingAiSettingsAria, "PreEditorChat.tsx").length,
      1,
    );

    const withAriaLabel = `
      <SolarToggleButton active={snapEnabled} aria-label="Snap" title="Snapping enabled">
        <Magnet className="h-3 w-3 shrink-0" aria-hidden="true" />
        <span className="hidden sm:inline">Snap</span>
      </SolarToggleButton>
    `;
    assert.deepEqual(findResponsiveHiddenLabelViolations(withAriaLabel, "TimelinePanel.tsx"), []);

    const withPrimaryVisibleText = `
      <SolarToggleButton active={open} title="Switch projects">
        <FolderKanban className="h-3 w-3 shrink-0" />
        <span className="truncate font-medium">{currentProject.name}</span>
        <span className="hidden shrink-0 sm:inline">{currentAspectLabel}</span>
        <span className="hidden shrink-0 md:inline">r{currentProject.revision}</span>
      </SolarToggleButton>
    `;
    assert.deepEqual(
      findResponsiveHiddenLabelViolations(withPrimaryVisibleText, "ProjectManagerPopover.tsx"),
      [],
    );
  });

  it("ensures TimelinePanel Snap toggle and PreEditorChat AI settings button expose stable aria-label and decorative icons", () => {
    const timelineSrc = fs.readFileSync(
      path.join(srcRoot, "components", "studio", "TimelinePanel.tsx"),
      "utf8",
    );
    const snapMatch = timelineSrc.match(
      /<SolarToggleButton\b[^>]*ref=\{snapButtonRef\}[\s\S]*?<\/SolarToggleButton>/,
    );
    assert.ok(snapMatch, "Expected Snap SolarToggleButton in TimelinePanel.tsx");
    assert.match(snapMatch[0], /\baria-label="Snap"/);
    assert.match(snapMatch[0], /\bactive=\{snapEnabled\}/);
    assert.match(snapMatch[0], /<Magnet\b[^>]*\baria-hidden="true"/);

    const preEditorSrc = fs.readFileSync(
      path.join(srcRoot, "components", "chat", "PreEditorChat.tsx"),
      "utf8",
    );
    assert.match(
      preEditorSrc,
      /const aiStatusLabel = agentStatus\?\.openrouter_configured \? "AI Connected" : "AI & Keys";/,
    );
    const aiSettingsMatch = preEditorSrc.match(
      /<button\b[^>]*ref=\{aiSettingsButtonRef\}[\s\S]*?<\/button>/,
    );
    assert.ok(aiSettingsMatch, "Expected AI settings button in PreEditorChat.tsx");
    assert.match(aiSettingsMatch[0], /\baria-label=\{`\$\{aiStatusLabel\}[^`]*`\}/);
    assert.match(aiSettingsMatch[0], /<KeyRound\b[^>]*\baria-hidden="true"/);
    assert.match(aiSettingsMatch[0], /<span className="hidden sm:inline">\{aiStatusLabel\}<\/span>/);
  });
});

describe("SolarToggleButton disclosure controlsId and DiagnosticLogList static rows (WCAG 4.1.2)", () => {
  const srcRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
  const readSrc = (...segments: string[]) =>
    fs.readFileSync(path.join(srcRoot, ...segments), "utf8");

  it("enforces required controlsId and active on mode='expanded' via discriminated SolarToggleButtonProps", () => {
    const toggleGroupSrc = readSrc("components", "ui", "SolarToggleGroup.tsx");
    assert.match(
      toggleGroupSrc,
      /export type SolarToggleButtonProps\s*=/,
      "Expected SolarToggleButtonProps to be a discriminated union type",
    );
    assert.match(
      toggleGroupSrc,
      /mode:\s*"expanded";[\s\S]*?active:\s*boolean;[\s\S]*?controlsId:\s*string;/,
      "Expected mode='expanded' union branch to require active: boolean and controlsId: string",
    );
    assert.match(
      toggleGroupSrc,
      /mode\?:\s*"pressed";[\s\S]*?controlsId\?:\s*never;/,
      "Expected default/pressed mode branch to disallow controlsId",
    );
    assert.match(
      toggleGroupSrc,
      /mode:\s*"current";[\s\S]*?controlsId\?:\s*never;/,
      "Expected current mode branch to disallow controlsId",
    );
  });

  it("requires every SolarToggleButton with mode='expanded' across components/ to specify controlsId", () => {
    const componentsRoot = path.join(srcRoot, "components");
    const violations: string[] = [];
    for (const filePath of collectSourceFiles(componentsRoot)) {
      if (!filePath.endsWith(".tsx")) continue;
      const relPath = path.relative(srcRoot, filePath);
      const source = fs.readFileSync(filePath, "utf8");
      for (const { startIdx, raw } of extractJsxOpeningTags(source, ["SolarToggleButton"])) {
        if (/\bmode\s*=\s*(?:"expanded"|'expanded'|\{\s*["']expanded["']\s*\})/.test(raw)) {
          if (!/\bcontrolsId\s*=/.test(raw)) {
            const lineNo = source.slice(0, startIdx).split(/\r?\n/).length;
            violations.push(`${relPath}:${lineNo}: <SolarToggleButton mode="expanded"> omits controlsId`);
          }
        }
      }
    }

    assert.deepEqual(
      violations,
      [],
      `Found expanded SolarToggleButton controls missing controlsId:\n${violations.join("\n")}`,
    );
  });

  it("wires matching controlsId and form id for the Blank project disclosure in ProjectManagerPopoverPanel", () => {
    const panelSrc = readSrc("components", "studio", "ProjectManagerPopoverPanel.tsx");
    assert.match(
      panelSrc,
      /const\s+blankFormId\s*=\s*`\$\{panelId\}-blank-form`/,
      "Expected ProjectManagerPopoverPanel to derive blankFormId from panelId",
    );
    assert.match(
      panelSrc,
      /<SolarToggleButton[\s\S]*?mode="expanded"[\s\S]*?active=\{creatingBlank\}[\s\S]*?controlsId=\{blankFormId\}/,
      "Expected Blank SolarToggleButton in ProjectManagerPopoverPanel to pass controlsId={blankFormId}",
    );
    assert.match(
      panelSrc,
      /\{creatingBlank\s*&&\s*\(\s*<form[\s\S]*?\bid=\{blankFormId\}/,
      "Expected conditionally rendered blank project <form> to expose matching id={blankFormId}",
    );
  });

  it("wires unique controlsId/pre id for expandable rows and renders static div rows without details in DiagnosticLogList", () => {
    const logListSrc = readSrc("components", "studio", "DiagnosticLogList.tsx");
    assert.match(
      logListSrc,
      /\buseId\s*\(/,
      "Expected DiagnosticLogList to generate a unique ID prefix with useId()",
    );
    assert.match(
      logListSrc,
      /const\s+detailsId\s*=\s*`\$\{detailsIdPrefix\}-details-\$\{entry\.id\}`/,
      "Expected DiagnosticLogList to derive detailsId from useId() and entry.id",
    );
    assert.match(
      logListSrc,
      /\{hasDetails\s*\?\s*\(\s*<>[\s\S]*?<SolarToggleButton[\s\S]*?mode="expanded"[\s\S]*?active=\{isExpanded\}[\s\S]*?controlsId=\{detailsId\}/,
      "Expected expandable rows in DiagnosticLogList to render SolarToggleButton with active={isExpanded} and controlsId={detailsId}",
    );
    assert.match(
      logListSrc,
      /<pre[\s\S]*?\bid=\{detailsId\}/,
      "Expected expanded <pre> details block in DiagnosticLogList to expose matching id={detailsId}",
    );
    assert.match(
      logListSrc,
      /:\s*\(\s*<div\s+className="flex w-full items-start gap-2 text-left">\s*\{rowContent\}\s*<\/div>\s*\)/,
      "Expected non-expandable rows in DiagnosticLogList to render a static <div> container",
    );
    assert.doesNotMatch(
      logListSrc,
      /\bdisabled\s*=\s*\{!hasDetails\}/,
      "Expected DiagnosticLogList to never render a disabled SolarToggleButton for static rows",
    );
  });
});

describe("decorative thumbnail alt text guard (WCAG 1.1.1, H67, F39)", () => {
  const srcRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
  const readSrc = (...segments: string[]) =>
    fs.readFileSync(path.join(srcRoot, ...segments), "utf8");

  it("uses null alt text and no title attribute on BrandPlaybookDrawer reference media thumbnails", () => {
    const source = readSrc("components", "BrandPlaybookDrawer.tsx");
    const imgTags = extractJsxOpeningTags(source, ["img"]);
    assert.ok(
      imgTags.length >= 1,
      "Expected BrandPlaybookDrawer.tsx to render at least one thumbnail <img>",
    );

    for (const { raw } of imgTags) {
      assert.match(
        raw,
        /\balt=""/,
        `Expected BrandPlaybookDrawer thumbnail <img> to use explicit alt="", got: ${raw}`,
      );
      assert.doesNotMatch(
        raw,
        /\btitle\s*=/,
        `Expected BrandPlaybookDrawer thumbnail <img> to omit title attribute per WCAG H67, got: ${raw}`,
      );
    }

    assert.doesNotMatch(
      source,
      /\balt=\{item\.name\}/,
      "Expected BrandPlaybookDrawer.tsx not to duplicate adjacent item.name in img alt",
    );
  });
});

describe("SolarSuspenseFallback and Suspense status message guard (WCAG 2.2 SC 4.1.3 / ARIA22 / F103)", () => {
  const srcRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
  const readSrc = (...segments: string[]) =>
    fs.readFileSync(path.join(srcRoot, ...segments), "utf8");

  it("defines shared SolarSuspenseFallback in SolarLiveRegion.tsx with screen/panel/sr-only/silent support and debounced announcer wiring", () => {
    const source = readSrc("components", "ui", "SolarLiveRegion.tsx");
    const blockStart = source.indexOf("export function SolarSuspenseFallback");
    assert.ok(blockStart !== -1, "Expected SolarSuspenseFallback export in SolarLiveRegion.tsx");
    const block = source.slice(blockStart);

    assert.match(source, /export type SolarSuspenseFallbackVariant\b/);
    assert.match(source, /variant\?:\s*SolarSuspenseFallbackVariant/);
    assert.match(source, /silent\?:\s*boolean/);
    assert.match(block, /useLiveAnnouncer\(\)/);
    assert.match(block, /announceDebounced\(/);
    assert.match(block, /cancelDebounced\(/);
    assert.match(block, /resolveSuspenseAnnouncement\(/);
    assert.match(block, /<SolarLiveRegion[\s\S]*?variant="status"[\s\S]*?aria-live="off"/);
    assert.match(source, /"pointer-events-none[\s\S]*?h-dvh/);
    assert.match(source, /panel:\s*"solaris-panel pointer-events-none/);
  });

  it("forbids bare <Suspense fallback={null}>, fallback={undefined}, or missing fallback anywhere in apps/studio-web/src", () => {
    const findSuspenseViolations = (
      source: string,
      relPath: string,
    ): { scanned: number; violations: string[] } => {
      const tags = extractJsxOpeningTags(source, ["Suspense"]);
      const found: string[] = [];
      for (const { startIdx, raw } of tags) {
        const lineNo = source.slice(0, startIdx).split(/\r?\n/).length;
        if (!/\bfallback\s*=/.test(raw)) {
          found.push(`${relPath}:${lineNo}: <Suspense> is missing a fallback prop`);
        } else if (/\bfallback\s*=\s*\{\s*(?:null|undefined|false|"")\s*\}/.test(raw)) {
          found.push(
            `${relPath}:${lineNo}: <Suspense> uses bare empty fallback (${raw.replace(/\s+/g, " ")}) — use <SolarSuspenseFallback /> instead`,
          );
        }
      }
      return { scanned: tags.length, violations: found };
    };

    // Guard self-check on synthetic samples
    assert.equal(
      findSuspenseViolations("<Suspense fallback={null}><Foo /></Suspense>", "synthetic.tsx")
        .violations.length,
      1,
    );
    assert.equal(
      findSuspenseViolations("<Suspense fallback={ undefined }><Foo /></Suspense>", "synthetic.tsx")
        .violations.length,
      1,
    );
    assert.equal(
      findSuspenseViolations("<Suspense><Foo /></Suspense>", "synthetic.tsx").violations.length,
      1,
    );
    assert.equal(
      findSuspenseViolations(
        '<Suspense fallback={<SolarSuspenseFallback variant="sr-only" label="Loading dialog" />}><Foo /></Suspense>',
        "synthetic.tsx",
      ).violations.length,
      0,
    );
    assert.equal(
      findSuspenseViolations(
        '<Suspense fallback={<SolarSuspenseFallback silent={true} label="Decorative" />}><Foo /></Suspense>',
        "synthetic.tsx",
      ).violations.length,
      0,
    );

    let totalScanned = 0;
    const violations: string[] = [];
    for (const filePath of collectSourceFiles(srcRoot)) {
      if (!filePath.endsWith(".tsx")) continue;
      const relPath = path.relative(srcRoot, filePath);
      const source = fs.readFileSync(filePath, "utf8");
      const result = findSuspenseViolations(source, relPath);
      totalScanned += result.scanned;
      violations.push(...result.violations);
    }

    assert.ok(
      totalScanned >= 10,
      `Expected at least 10 production <Suspense> boundaries in apps/studio-web/src, found ${totalScanned}`,
    );
    assert.deepEqual(
      violations,
      [],
      `Found production <Suspense> boundaries without SolarSuspenseFallback (WCAG 2.2 SC 4.1.3 / F103):\n${violations.join("\n")}`,
    );
  });

  it("uses SolarSuspenseFallback for startup screens and all nine lazy boundaries", () => {
    const appSrc = readSrc("App.tsx");
    assert.match(
      appSrc,
      /<SolarSuspenseFallback[\s\S]*?variant="screen"[\s\S]*?label="Initializing Solaris Engine\.\.\."/,
    );
    assert.match(
      appSrc,
      /<SolarSuspenseFallback[\s\S]*?variant="screen"[\s\S]*?label="Loading Solaris Studio\.\.\."/,
    );
    assert.match(
      appSrc,
      /<SolarSuspenseFallback[\s\S]*?variant="sr-only"[\s\S]*?label="Loading Brand Playbook drawer"/,
    );
    assert.match(
      appSrc,
      /<SolarSuspenseFallback[\s\S]*?variant="sr-only"[\s\S]*?label="Loading AI Settings dialog"/,
    );

    const workspaceSrc = readSrc("components", "studio", "StudioWorkspace.tsx");
    assert.match(
      workspaceSrc,
      /<SolarSuspenseFallback[\s\S]*?silent=\{true\}[\s\S]*?\/>[\s\S]*?<SwarmCursorLayer\b/,
    );
    assert.match(
      workspaceSrc,
      /<SolarSuspenseFallback[\s\S]*?variant="sr-only"[\s\S]*?label="Loading Export dialog"/,
    );
    assert.match(
      workspaceSrc,
      /<SolarSuspenseFallback[\s\S]*?variant="sr-only"[\s\S]*?label="Loading Diagnostic Logs drawer"/,
    );
    assert.match(
      workspaceSrc,
      /<SolarSuspenseFallback[\s\S]*?variant="panel"[\s\S]*?label="Loading Source Monitor"/,
    );
    assert.match(
      workspaceSrc,
      /<SolarSuspenseFallback[\s\S]*?variant="panel"[\s\S]*?label="Loading Broadcast Scopes"/,
    );

    const inspectorSrc = readSrc("components", "studio", "InspectorPanel.tsx");
    assert.match(
      inspectorSrc,
      /<SolarSuspenseFallback[\s\S]*?variant="panel"[\s\S]*?label="Loading Batch Inspector"/,
    );

    const popoverSrc = readSrc("components", "studio", "ProjectManagerPopover.tsx");
    assert.match(
      popoverSrc,
      /<SolarSuspenseFallback[\s\S]*?variant="sr-only"[\s\S]*?label="Loading Project Manager"/,
    );
  });
});

describe("SolarInlineConfirm destructive error prevention (WCAG 2.2 SC 3.3.4 / G168 & G199)", () => {
  const srcRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
  const readSrc = (...segments: string[]) =>
    fs.readFileSync(path.join(srcRoot, ...segments), "utf8");

  it("resolves idle, armed, and busy states deterministically", () => {
    assert.equal(resolveInlineConfirmState(false, false), "idle");
    assert.equal(resolveInlineConfirmState(false, true), "idle");
    assert.equal(resolveInlineConfirmState(true, false), "armed");
    assert.equal(resolveInlineConfirmState(true, true), "busy");
  });

  it("intercepts Escape with preventDefault and stopPropagation only when armed and not busy", () => {
    let cancelCount = 0;
    let prevented = false;
    let stopped = false;
    const makeEvent = (key: string) => ({
      key,
      preventDefault: () => {
        prevented = true;
      },
      stopPropagation: () => {
        stopped = true;
      },
    });

    // Armed and idle -> Escape cancels and stops propagation so parent SolarDialog stays open
    assert.equal(
      handleInlineConfirmKeyDown(makeEvent("Escape"), {
        armed: true,
        busy: false,
        onCancel: () => {
          cancelCount += 1;
        },
      }),
      true,
    );
    assert.equal(prevented, true);
    assert.equal(stopped, true);
    assert.equal(cancelCount, 1);

    // Non-Escape key -> ignored
    prevented = false;
    stopped = false;
    assert.equal(
      handleInlineConfirmKeyDown(makeEvent("Enter"), {
        armed: true,
        busy: false,
        onCancel: () => {
          cancelCount += 1;
        },
      }),
      false,
    );
    assert.equal(prevented, false);
    assert.equal(stopped, false);
    assert.equal(cancelCount, 1);

    // Busy -> Escape ignored while destructive request is in flight
    assert.equal(
      handleInlineConfirmKeyDown(makeEvent("Escape"), {
        armed: true,
        busy: true,
        onCancel: () => {
          cancelCount += 1;
        },
      }),
      false,
    );
    assert.equal(cancelCount, 1);

    // Idle -> Escape ignored
    assert.equal(
      handleInlineConfirmKeyDown(makeEvent("Escape"), {
        armed: false,
        busy: false,
        onCancel: () => {
          cancelCount += 1;
        },
      }),
      false,
    );
    assert.equal(cancelCount, 1);
  });

  it("formats polite armed confirmation announcements with optional target names", () => {
    assert.equal(
      formatInlineConfirmAnnouncement("Delete", "hero-logo.png"),
      'Confirm delete "hero-logo.png"? Choose Delete to continue or Cancel to dismiss.',
    );
    assert.equal(
      formatInlineConfirmAnnouncement("Clear Key"),
      "Confirm clear key? Choose Clear Key to continue or Cancel to dismiss.",
    );
  });

  it("implements SolarInlineConfirm with focus handoff to Cancel, live announcements, 24px targets, and Escape interception", () => {
    const source = readSrc("components", "ui", "SolarInlineConfirm.tsx");
    assert.match(source, /export function SolarInlineConfirm\b/);
    assert.match(source, /useRemovalFocusHandoff/);
    assert.match(source, /useLiveAnnouncer/);
    assert.match(source, /handleInlineConfirmKeyDown/);
    assert.match(source, /role="group"/);
    assert.match(source, /solaris-target-24/);
    assert.match(source, /scheduleFocusHandoff\(\[\(\)\s*=>\s*cancelButtonRef\.current\]/);
    assert.match(source, /scheduleFocusHandoff\(\[\(\)\s*=>\s*internalTriggerRef\.current\]/);
  });

  it("adopts SolarInlineConfirm in BrandPlaybookDrawer with single-row arming, reset on close/brand switch, and focus handoff", () => {
    const source = readSrc("components", "BrandPlaybookDrawer.tsx");
    assert.match(source, /import\s*\{\s*SolarInlineConfirm\s*\}\s*from\s*"\.\/ui\/SolarInlineConfirm"/);
    assert.match(source, /<SolarInlineConfirm\b[\s\S]*?armed=\{armedDeleteAssetId === item\.id\}/);
    assert.match(source, /confirmLabel="Delete"/);
    assert.match(source, /cancelLabel="Cancel"/);
    assert.match(source, /setArmedDeleteAssetId\(null\)/);
    assert.match(source, /onConfirm=\{\(\) => handleDeleteRef\(item\.id\)\}/);
    assert.match(source, /deleteButtonRefs\.current\.get\(nextId\)/);
    assert.match(source, /attachButtonRef\.current/);
    // Ensure no direct single-click delete button remains
    assert.doesNotMatch(source, /onClick=\{\(\) => void handleDeleteRef\(item\.id\)\}/);
  });

  it("adopts SolarInlineConfirm in AiSettingsModal while preserving Tauri Keychain clear and focus handoff", () => {
    const source = readSrc("components", "AiSettingsModal.tsx");
    assert.match(source, /import\s*\{\s*SolarInlineConfirm\s*\}\s*from\s*"\.\/ui\/SolarInlineConfirm"/);
    assert.match(source, /<SolarInlineConfirm\b[\s\S]*?armed=\{confirmClearKey\}/);
    assert.match(source, /confirmLabel="Clear Key"/);
    assert.match(source, /cancelLabel="Cancel"/);
    assert.match(source, /onConfirm=\{handleClearKey\}/);
    assert.match(source, /client\.clearAgentCredentials\(\)/);
    assert.match(source, /deleteDesktopOpenRouterKey\(\)/);
    assert.match(source, /apiKeyInputRef\.current/);
    assert.match(source, /doneButtonRef\.current/);
    assert.match(source, /setConfirmClearKey\(false\)/);
    // Ensure no direct single-click clear button remains
    assert.doesNotMatch(source, /onClick=\{\(\) => void handleClearKey\(\)\}/);
  });
});

describe("fluid container-query controls and inline unit suffixes (WCAG 1.4.4, 1.4.12)", () => {
  const srcRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
  const readSrc = (...segments: string[]) =>
    fs.readFileSync(path.join(srcRoot, ...segments), "utf8");

  it("renders SolarNumericInput trailing suffix inside an inline flex shell without absolute overlay", () => {
    const source = readSrc("components", "ui", "SolarNumericInput.tsx");
    assert.match(source, /\bsolaris-focus-within\b/);
    assert.match(source, /\bflex\b[\s\S]*?\bmin-w-0\b[\s\S]*?\bitems-center\b/);
    assert.match(source, /\bshrink-0\b[\s\S]*?\{suffix\}/);
    assert.doesNotMatch(
      source,
      /\babsolute\b[\s\S]*?\{suffix\}/,
      "SolarNumericInput must not overlay the trailing suffix with absolute positioning",
    );
    assert.doesNotMatch(
      source,
      /\bpr-4\b/,
      "SolarNumericInput should not rely on fixed pr-4 padding for an overlaid suffix",
    );
  });

  it("wraps MediaBinPanel header and Route to bars with FluidBar and places media metadata below filename", () => {
    const source = readSrc("components", "studio", "MediaBinPanel.tsx");
    assert.match(source, /import\s*\{\s*FluidBar\s*\}\s*from\s*"\.\.\/ui\/FluidBar"/);
    const fluidBarMatches = source.match(/<FluidBar\b/g) ?? [];
    assert.ok(
      fluidBarMatches.length >= 2,
      `Expected MediaBinPanel to use FluidBar for both Project Media header and Route to bar, found ${fluidBarMatches.length}`,
    );
    const importButtonTag = extractJsxOpeningTags(source, ["button"]).find((tag) =>
      tag.raw.includes("ref={importButtonRef}"),
    );
    assert.ok(importButtonTag, "Expected Import Media button with ref={importButtonRef}");
    assert.match(
      importButtonTag.raw,
      /\bmin-h-7\b/,
      "Expected Import Media button to use min-h-7 instead of fixed h-7",
    );
    assert.doesNotMatch(
      importButtonTag.raw,
      /(?<![-\w])h-7\b/,
      "Import Media button must not use fixed h-7",
    );

    const removeIdx = source.indexOf("removeButtonRefs.current.set(media.id");
    const dimsIdx = source.indexOf("{dims && <span>{dims}</span>}");
    assert.ok(removeIdx > 0 && dimsIdx > removeIdx, "Expected media card metadata to render after the top filename/Remove row");
  });

  it("uses Tailwind @container responsive grids in InspectorPanel Clip tab Timing and Transform sections", () => {
    const source = readSrc("components", "studio", "InspectorPanel.tsx");
    assert.match(source, /\bgrid-cols-1\b[^"]*@\[18rem\]:grid-cols-3/);
    assert.match(source, /\bgrid-cols-2\b[^"]*@\[17rem\]:grid-cols-4/);
    assert.match(source, /\bgrid-cols-1\b[^"]*@\[16rem\]:grid-cols-2/);
    assert.doesNotMatch(
      source,
      /className="grid grid-cols-3 gap-1\.5"/,
      "Timing inputs must not use an unconditional grid-cols-3",
    );
    assert.doesNotMatch(
      source,
      /className="grid grid-cols-4 gap-1 pt-0\.5"/,
      "Timing nudge buttons must not use an unconditional grid-cols-4",
    );
    assert.doesNotMatch(
      source,
      /className="grid grid-cols-2 gap-1\.5 text-2xs"/,
      "Transform sliders must not use an unconditional grid-cols-2",
    );
  });

  it("enables flex-wrap on SolarSection default header row", () => {
    const source = readSrc("components", "ui", "SolarPane.tsx");
    const sectionBlock = source.slice(source.indexOf("export function SolarSection"));
    assert.match(
      sectionBlock,
      /const defaultHeaderClass\s*=\s*"[^"]*\bflex-wrap\b/,
      "Expected SolarSection defaultHeaderClass to include flex-wrap",
    );
  });

  it("uses scroll-safe min-h-full and my-auto centering on SwarmActivityPanel Director Prompt empty state", () => {
    const source = readSrc("components", "studio", "SwarmActivityPanel.tsx");
    const emptyPromptIdx = source.indexOf("Describe the video to direct the Solaris swarm");
    assert.ok(emptyPromptIdx > 0, "Expected Director Prompt empty state copy in SwarmActivityPanel");
    const emptyBlock = source.slice(Math.max(0, emptyPromptIdx - 650), emptyPromptIdx + 200);
    assert.match(emptyBlock, /\bmin-h-full\b/);
    assert.match(emptyBlock, /\bmy-auto\b/);
    assert.doesNotMatch(
      emptyBlock,
      /\bh-full\b[^"]*\bjustify-center\b/,
      "Director Prompt empty state must not use h-full justify-center inside the scroll container",
    );
  });
});
