import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  CAPTION_FONTS,
  CAPTION_PRESETS,
  formatHighpassHz,
  getCaptionFontOptions,
  normalizeHighpassHz,
  normalizePresenceDb,
  resolveCaptionFontFamily,
  resolveCaptionFontForPreset,
  resolveColorEffectValue,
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

describe("Audio and Color Grade slider value helpers", () => {
  it("maps highpass_hz <= 0 to null and formats disabled values as Off", () => {
    assert.equal(normalizeHighpassHz(0), null);
    assert.equal(normalizeHighpassHz(-10), null);
    assert.equal(normalizeHighpassHz(5), 5);
    assert.equal(normalizeHighpassHz(80), 80);

    assert.equal(formatHighpassHz(null), "Off");
    assert.equal(formatHighpassHz(undefined), "Off");
    assert.equal(formatHighpassHz(0), "Off");
    assert.equal(formatHighpassHz(-5), "Off");
    assert.equal(formatHighpassHz(80), "80");
    assert.equal(formatHighpassHz(84.6), "85");
  });

  it("maps presence_db with |value| < 0.05 to null and preserves values at or beyond threshold", () => {
    assert.equal(normalizePresenceDb(0), null);
    assert.equal(normalizePresenceDb(0.049), null);
    assert.equal(normalizePresenceDb(-0.049), null);
    assert.equal(normalizePresenceDb(0.05), 0.05);
    assert.equal(normalizePresenceDb(-0.05), -0.05);
    assert.equal(normalizePresenceDb(2.5), 2.5);
    assert.equal(normalizePresenceDb(-3.0), -3.0);
  });

  it("resolves vignette and grain with effectiveGrade fallback when grade value is <= 0.001", () => {
    assert.equal(
      resolveColorEffectValue(
        { vignette: 0, grain: 0 },
        { vignette: 0.35, grain: 0.2 },
        "vignette",
      ),
      0.35,
    );
    assert.equal(
      resolveColorEffectValue(
        { vignette: 0.001, grain: undefined },
        { vignette: 0.4, grain: 0.15 },
        "vignette",
      ),
      0.4,
    );
    assert.equal(
      resolveColorEffectValue(
        { vignette: 0.001, grain: undefined },
        { vignette: 0.4, grain: 0.15 },
        "grain",
      ),
      0.15,
    );
    assert.equal(
      resolveColorEffectValue(
        { vignette: 0.25, grain: 0.002 },
        { vignette: 0.4, grain: 0.15 },
        "vignette",
      ),
      0.25,
    );
    assert.equal(
      resolveColorEffectValue(
        { vignette: 0.25, grain: 0.002 },
        { vignette: 0.4, grain: 0.15 },
        "grain",
      ),
      0.002,
    );
    assert.equal(
      resolveColorEffectValue({}, {}, "vignette"),
      0,
    );
  });
});
