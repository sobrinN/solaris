import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { describe, it } from "node:test";
import { fileURLToPath } from "node:url";
import {
  COLOR_WHEEL_MAX,
  COLOR_WHEEL_MIN,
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

  it("defines SolarSection as a non-landmark div container with a semantic h3 heading", () => {
    const source = readSrc("components", "ui", "SolarPane.tsx");
    const sectionBlock = source.slice(source.indexOf("export function SolarSection"));
    assert.match(sectionBlock, /export function SolarSection\b/);
    assert.match(sectionBlock, /<div\s+\{\.\.\.rest\}/);
    assert.match(sectionBlock, /<h3\b/);
    assert.doesNotMatch(sectionBlock, /<(section|aside)\b/);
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
});
