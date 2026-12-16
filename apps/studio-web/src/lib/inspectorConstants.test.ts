import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  CAPTION_FONTS,
  CAPTION_PRESETS,
  getCaptionFontOptions,
  resolveCaptionFontFamily,
  resolveCaptionFontForPreset,
  resolveSelectedCaptionFont,
} from "./inspectorConstants.ts";

describe("CAPTION_PRESETS and CAPTION_FONTS", () => {
  it("includes editorial_serif in CAPTION_PRESETS", () => {
    assert.deepEqual(CAPTION_PRESETS, [
      { id: "neon_glow", label: "Neon Glow" },
      { id: "mono_caps", label: "Mono Caps" },
      { id: "karaoke", label: "Karaoke" },
      { id: "minimal", label: "Minimal" },
      { id: "editorial_serif", label: "Editorial Serif" },
    ]);
  });

  it("exposes only offline-bundled fonts in CAPTION_FONTS", () => {
    assert.deepEqual(CAPTION_FONTS, [
      "Sora",
      "Instrument Serif",
      "Inter",
      "JetBrains Mono",
    ]);
  });
});

describe("resolveCaptionFontFamily", () => {
  it("maps bundled fonts to their @fontsource font-family stacks", () => {
    assert.equal(
      resolveCaptionFontFamily("Sora"),
      '"Sora Variable", "Sora", -apple-system, BlinkMacSystemFont, sans-serif',
    );
    assert.equal(
      resolveCaptionFontFamily("Sora Variable"),
      '"Sora Variable", "Sora", -apple-system, BlinkMacSystemFont, sans-serif',
    );
    assert.equal(
      resolveCaptionFontFamily("Inter"),
      '"Inter Variable", "Inter", -apple-system, BlinkMacSystemFont, sans-serif',
    );
    assert.equal(
      resolveCaptionFontFamily("inter variable"),
      '"Inter Variable", "Inter", -apple-system, BlinkMacSystemFont, sans-serif',
    );
    assert.equal(
      resolveCaptionFontFamily("JetBrains Mono"),
      '"JetBrains Mono Variable", "JetBrains Mono", ui-monospace, monospace',
    );
    assert.equal(
      resolveCaptionFontFamily("jetbrains mono variable"),
      '"JetBrains Mono Variable", "JetBrains Mono", ui-monospace, monospace',
    );
    assert.equal(
      resolveCaptionFontFamily("Instrument Serif"),
      '"Instrument Serif", Georgia, "Times New Roman", serif',
    );
  });

  it("defaults editorial_serif with empty or Sora font to Instrument Serif", () => {
    const expected = '"Instrument Serif", Georgia, "Times New Roman", serif';
    assert.equal(resolveCaptionFontFamily(undefined, "editorial_serif"), expected);
    assert.equal(resolveCaptionFontFamily("", "editorial_serif"), expected);
    assert.equal(resolveCaptionFontFamily("Sora", "editorial_serif"), expected);
    assert.equal(resolveCaptionFontFamily("sora", "editorial_serif"), expected);
    assert.equal(resolveCaptionFontFamily("Sora Variable", "editorial_serif"), expected);
  });

  it("preserves explicit custom/bundled fonts under editorial_serif with serif fallback", () => {
    assert.equal(
      resolveCaptionFontFamily("Inter", "editorial_serif"),
      '"Inter Variable", "Inter", -apple-system, BlinkMacSystemFont, sans-serif',
    );
    assert.equal(
      resolveCaptionFontFamily('Playfair "Display"', "editorial_serif"),
      '"Playfair Display", "Instrument Serif", Georgia, "Times New Roman", serif',
    );
  });

  it("falls back to Sora stack for custom fonts on non-editorial presets", () => {
    assert.equal(
      resolveCaptionFontFamily("Montserrat", "neon_glow"),
      '"Montserrat", "Sora Variable", "Sora", -apple-system, BlinkMacSystemFont, sans-serif',
    );
  });
});

describe("resolveCaptionFontForPreset and legacy select options", () => {
  it("switches empty or Sora font to Instrument Serif when editorial_serif is chosen", () => {
    assert.equal(resolveCaptionFontForPreset("", "editorial_serif"), "Instrument Serif");
    assert.equal(resolveCaptionFontForPreset("Sora", "editorial_serif"), "Instrument Serif");
    assert.equal(resolveCaptionFontForPreset("sora", "editorial_serif"), "Instrument Serif");
    assert.equal(resolveCaptionFontForPreset("Inter", "editorial_serif"), undefined);
    assert.equal(resolveCaptionFontForPreset("Sora", "karaoke"), undefined);
  });

  it("retains legacy font strings as a fallback <option> so <select> never loses its value", () => {
    assert.equal(resolveSelectedCaptionFont(undefined), "Sora");
    assert.equal(resolveSelectedCaptionFont("  "), "Sora");
    assert.equal(resolveSelectedCaptionFont("Sora", "editorial_serif"), "Instrument Serif");
    assert.equal(resolveSelectedCaptionFont(undefined, "editorial_serif"), "Instrument Serif");
    assert.equal(resolveSelectedCaptionFont("Inter", "editorial_serif"), "Inter");
    assert.equal(resolveSelectedCaptionFont("Space Grotesk"), "Space Grotesk");
    assert.deepEqual(getCaptionFontOptions("Space Grotesk"), [
      "Space Grotesk",
      "Sora",
      "Instrument Serif",
      "Inter",
      "JetBrains Mono",
    ]);
    assert.deepEqual(getCaptionFontOptions("Instrument Serif"), [
      "Sora",
      "Instrument Serif",
      "Inter",
      "JetBrains Mono",
    ]);
  });
});
