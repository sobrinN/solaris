import assert from "node:assert/strict";
import { describe, it } from "node:test";
import type { ColorGrade } from "@solaris/engine-client";
import parityFixtures from "../../../../crates/core-ir/data/grade_parity_fixtures.json" with { type: "json" };
import {
  applyColorLook,
  COLOR_LOOK_PRESETS,
  composeEffectiveGrade,
  matchingColorLookId,
  normalizeLookPresetId,
  resolveEffectiveColorGrade,
  sliderTrackGradient,
} from "./colorLooks.ts";

function assertClose(label: string, actual: number, expected: number): void {
  assert.ok(
    Math.abs(actual - expected) < 1e-9,
    `${label}: expected ${expected}, got ${actual}`,
  );
}

function assertGradeClose(
  caseName: string,
  actual: ColorGrade,
  expected: ColorGrade,
): void {
  assertClose(`${caseName}.lift.r`, actual.lift.r, expected.lift.r);
  assertClose(`${caseName}.lift.g`, actual.lift.g, expected.lift.g);
  assertClose(`${caseName}.lift.b`, actual.lift.b, expected.lift.b);
  assertClose(`${caseName}.gamma.r`, actual.gamma.r, expected.gamma.r);
  assertClose(`${caseName}.gamma.g`, actual.gamma.g, expected.gamma.g);
  assertClose(`${caseName}.gamma.b`, actual.gamma.b, expected.gamma.b);
  assertClose(`${caseName}.gain.r`, actual.gain.r, expected.gain.r);
  assertClose(`${caseName}.gain.g`, actual.gain.g, expected.gain.g);
  assertClose(`${caseName}.gain.b`, actual.gain.b, expected.gain.b);
  assertClose(`${caseName}.temp`, actual.temp, expected.temp);
  assertClose(`${caseName}.tint`, actual.tint, expected.tint);
  assertClose(`${caseName}.contrast`, actual.contrast, expected.contrast);
  assertClose(`${caseName}.saturation`, actual.saturation, expected.saturation);
  assertClose(`${caseName}.exposure`, actual.exposure, expected.exposure);
  assertClose(
    `${caseName}.brightness`,
    actual.brightness ?? 0,
    expected.brightness ?? 0,
  );
  assert.equal(
    actual.lut_path ?? null,
    expected.lut_path ?? null,
    `${caseName}.lut_path`,
  );
  assertClose(
    `${caseName}.lut_intensity`,
    actual.lut_intensity,
    expected.lut_intensity,
  );
  assertClose(
    `${caseName}.vignette`,
    actual.vignette ?? 0,
    expected.vignette ?? 0,
  );
  assertClose(`${caseName}.grain`, actual.grain ?? 0, expected.grain ?? 0);
  assert.equal(
    actual.look_preset ?? null,
    expected.look_preset ?? null,
    `${caseName}.look_preset`,
  );
}

const BASE_GRADE: ColorGrade = {
  lift: { r: 0.1, g: 0, b: -0.05 },
  gamma: { r: 0, g: 0.02, b: 0 },
  gain: { r: 0, g: 0, b: 0 },
  temp: 0.25,
  tint: -0.1,
  contrast: 1.15,
  saturation: 1.2,
  exposure: 0.1,
  lut_path: "brands/demo/luts/film.cube",
  lut_intensity: 0.65,
};

describe("colorLooks", () => {
  it("exposes natural plus the 5 canonical hyphenated presets matching export.rs", () => {
    assert.deepEqual(
      COLOR_LOOK_PRESETS.map((p) => p.id),
      [
        "natural",
        "solar-warm",
        "teal-orange",
        "noir-contrast",
        "clean-editorial",
        "vintage-film",
      ],
    );
  });

  it("normalizes canonical and legacy look preset IDs", () => {
    assert.equal(normalizeLookPresetId("solar-warm"), "solar-warm");
    assert.equal(normalizeLookPresetId("  TEAL-ORANGE "), "teal-orange");
    assert.equal(normalizeLookPresetId("solar_warm"), "solar-warm");
    assert.equal(normalizeLookPresetId("obsidian_film"), "noir-contrast");
    assert.equal(normalizeLookPresetId("crisp_broadcast"), "clean-editorial");
    assert.equal(normalizeLookPresetId("golden_hour"), "solar-warm");
    assert.equal(normalizeLookPresetId("high_contrast"), "noir-contrast");
    assert.equal(normalizeLookPresetId("natural"), null);
    assert.equal(normalizeLookPresetId(null), null);
    assert.equal(normalizeLookPresetId("unknown-look"), null);
    assert.equal(normalizeLookPresetId("toString"), null);
    assert.equal(normalizeLookPresetId("constructor"), null);
    assert.equal(normalizeLookPresetId("__proto__"), null);
    assert.equal(normalizeLookPresetId("hasOwnProperty"), null);
  });

  it("applies preset without double-applying deltas while preserving lut_path and lut_intensity", () => {
    const solar = COLOR_LOOK_PRESETS.find((preset) => preset.id === "solar-warm");
    assert.ok(solar);
    const next = applyColorLook(BASE_GRADE, solar);
    assert.equal(next.lut_path, "brands/demo/luts/film.cube");
    assert.equal(next.lut_intensity, 0.65);
    assert.equal(next.look_preset, "solar-warm");
    assert.equal(next.temp, 0);
    assert.equal(next.contrast, 1);
    assert.equal(next.saturation, 1);
    assert.equal(next.brightness, 0);
    assert.equal(next.vignette, 0.15);
    assert.equal(next.grain, 0);
    assert.equal(matchingColorLookId(next), "solar-warm");
    // Tweaking brightness with look_preset still active retains the look tag until cleared
    assert.equal(matchingColorLookId({ ...next, brightness: 0.15 }), "solar-warm");
    assert.equal(
      matchingColorLookId({ ...next, look_preset: null, brightness: 0.15 }),
      null,
    );

    const natural = COLOR_LOOK_PRESETS.find((preset) => preset.id === "natural");
    assert.ok(natural);
    const reset = applyColorLook(next, natural);
    assert.equal(reset.look_preset, null);
    assert.equal(reset.vignette, 0);
    assert.equal(reset.grain, 0);
    assert.equal(reset.lut_path, "brands/demo/luts/film.cube");
    assert.equal(matchingColorLookId(reset), "natural");
  });

  it("resolves effective color grade identically to Rust export.rs", () => {
    const baseWithLook: ColorGrade = {
      lift: { r: 0.02, g: 0, b: 0 },
      gamma: { r: 0, g: 0, b: 0 },
      gain: { r: 0, g: 0, b: 0 },
      temp: 0.1,
      tint: 0.05,
      contrast: 1.1,
      saturation: 1.0,
      exposure: 0.1,
      lut_path: null,
      lut_intensity: 0.8,
      vignette: 0,
      grain: 0,
      look_preset: "noir-contrast",
    };
    const eff = resolveEffectiveColorGrade(baseWithLook);
    assert.ok(Math.abs(eff.lift.r - 0.0) < 1e-9);
    assert.ok(Math.abs(eff.gain.r - 0.04) < 1e-9);
    assert.ok(Math.abs(eff.contrast - 1.452) < 1e-9);
    assert.ok(Math.abs(eff.saturation - 0.12) < 1e-9);
    assert.ok(Math.abs(eff.exposure - 0.02) < 1e-9);
    assert.equal(eff.vignette, 0.45);
    assert.equal(eff.grain, 0.25);

    const overrideVig = resolveEffectiveColorGrade({
      ...baseWithLook,
      vignette: 0.72,
      grain: 0.12,
    });
    assert.equal(overrideVig.vignette, 0.72);
    assert.equal(overrideVig.grain, 0.12);

    assert.equal(resolveEffectiveColorGrade(BASE_GRADE), BASE_GRADE);
  });

  it("composes FX adjustment-layer grades onto base grade including vignette, grain, and look_preset", () => {
    assert.equal(composeEffectiveGrade(BASE_GRADE, null), BASE_GRADE);

    const fx: ColorGrade = {
      lift: { r: 0.05, g: -0.02, b: 0.01 },
      gamma: { r: -0.01, g: 0.03, b: 0.02 },
      gain: { r: 0.04, g: 0.01, b: -0.03 },
      temp: 0.1,
      tint: 0.05,
      contrast: 1.2,
      saturation: 0.8,
      exposure: 0.25,
      brightness: 0.1,
      lut_path: null,
      lut_intensity: 0.5,
      vignette: 0.35,
      grain: 0.2,
      look_preset: null,
    };

    const stacked = composeEffectiveGrade(
      { ...BASE_GRADE, vignette: 0.2, grain: 0.1, look_preset: "solar-warm" },
      fx,
    );
    // solar-warm base deltas are resolved first: lift.r = 0.1 + 0.01 = 0.11, + fx 0.05 = 0.16
    assert.ok(Math.abs(stacked.lift.r - 0.16) < 1e-9);
    // gamma.g = 0.02 + 0.01 = 0.03, + fx 0.03 = 0.06
    assert.ok(Math.abs(stacked.gamma.g - 0.06) < 1e-9);
    // gain.b = 0 + (-0.04) = -0.04, + fx (-0.03) = -0.07
    assert.ok(Math.abs(stacked.gain.b - -0.07) < 1e-9);
    // temp = 0.25 + 0.35 + 0.1 = 0.70
    assert.ok(Math.abs(stacked.temp - 0.7) < 1e-9);
    assert.ok(Math.abs(stacked.tint - -0.05) < 1e-9);
    // contrast = (1.15 * 1.06) * 1.2 = 1.4628
    assert.ok(Math.abs(stacked.contrast - 1.15 * 1.06 * 1.2) < 1e-9);
    // saturation = (1.2 * 1.1) * 0.8 = 1.056
    assert.ok(Math.abs(stacked.saturation - 1.2 * 1.1 * 0.8) < 1e-9);
    assert.ok(Math.abs(stacked.exposure - 0.35) < 1e-9);
    assert.ok(Math.abs((stacked.brightness ?? 0) - 0.1) < 1e-9);
    assert.ok(Math.abs((stacked.vignette ?? 0) - 0.55) < 1e-9);
    assert.ok(Math.abs((stacked.grain ?? 0) - 0.3) < 1e-9);
    assert.equal(stacked.look_preset, null);
    assert.equal(stacked.lut_path, "brands/demo/luts/film.cube");
    assert.equal(stacked.lut_intensity, 0.65);
    assert.deepEqual(resolveEffectiveColorGrade(stacked), stacked);

    // When both base and fx carry a look_preset, both presets are resolved and composed idempotently
    const neutral: ColorGrade = {
      lift: { r: 0, g: 0, b: 0 },
      gamma: { r: 0, g: 0, b: 0 },
      gain: { r: 0, g: 0, b: 0 },
      temp: 0,
      tint: 0,
      contrast: 1,
      saturation: 1,
      exposure: 0,
      lut_path: null,
      lut_intensity: 0.5,
    };
    const bothLooks = composeEffectiveGrade(
      { ...neutral, look_preset: "clean-editorial" },
      {
        ...fx,
        look_preset: "vintage-film",
        vignette: 0.8,
        grain: 0.9,
      },
    );
    assert.equal(bothLooks.look_preset, null);
    assert.ok(Math.abs(bothLooks.exposure - 0.3) < 1e-9); // 0.05 (clean-editorial) + 0.25 (fx)
    assert.ok(Math.abs(bothLooks.temp - 0.3) < 1e-9); // 0.1 (fx) + 0.2 (vintage-film)
    assert.ok(Math.abs((bothLooks.vignette ?? 0) - 0.85) < 1e-9); // min(1, 0.05 + 0.8)
    assert.equal(bothLooks.grain, 0.9); // min(1, 0 + 0.9)
    assert.deepEqual(resolveEffectiveColorGrade(bothLooks), bothLooks);

    // Case A: base look_preset with vignette=0 + fx without look_preset and vignette=0.20 -> 0.15 + 0.20 = 0.35
    const caseA = composeEffectiveGrade(
      { ...neutral, vignette: 0, grain: 0, look_preset: "solar-warm" },
      { ...neutral, vignette: 0.2, grain: 0, look_preset: null },
    );
    assert.equal(caseA.look_preset, null);
    assert.ok(Math.abs((caseA.vignette ?? 0) - 0.35) < 1e-9);
    assert.deepEqual(resolveEffectiveColorGrade(caseA), caseA);

    // Case B: base clean-editorial (vignette 0.05) + fx vintage-film (vignette 0.30, grain 0.35) with 0 overrides -> 0.35, 0.35
    const caseB = composeEffectiveGrade(
      { ...neutral, vignette: 0, grain: 0, look_preset: "clean-editorial" },
      { ...neutral, vignette: 0, grain: 0, look_preset: "vintage-film" },
    );
    assert.equal(caseB.look_preset, null);
    assert.ok(Math.abs((caseB.vignette ?? 0) - 0.35) < 1e-9);
    assert.ok(Math.abs((caseB.grain ?? 0) - 0.35) < 1e-9);
    assert.deepEqual(resolveEffectiveColorGrade(caseB), caseB);

    const withFxLut = composeEffectiveGrade(BASE_GRADE, {
      ...fx,
      lut_path: "brands/demo/luts/custom.cube",
      lut_intensity: 0.42,
    });
    assert.equal(withFxLut.lut_path, "brands/demo/luts/custom.cube");
    assert.equal(withFxLut.lut_intensity, 0.42);
  });

  it("returns null when grade does not match any preset", () => {
    assert.equal(matchingColorLookId(BASE_GRADE), null);
  });

  it("renders centered bipolar gradient from neutral 0 to positive/negative values", () => {
    const pos = sliderTrackGradient(0.5, -1, 1, 0, "#F05A00");
    assert.ok(pos.includes("50.00%"));
    assert.ok(pos.includes("75.00%"));

    const neg = sliderTrackGradient(-0.5, -1, 1, 0, "#F05A00");
    assert.ok(neg.includes("25.00%"));
    assert.ok(neg.includes("50.00%"));
  });

  it("clamps out-of-range values and handles off-center neutral", () => {
    const contrast = sliderTrackGradient(2.5, 0.5, 1.6, 1, "#F05A00");
    assert.ok(contrast.includes("100.00%"));
    assert.ok(contrast.includes("45.45%"));
  });

  it("centers contrast neutral 1.00 at 50.00% on symmetric [0.4, 1.6] range", () => {
    const neutral = sliderTrackGradient(1, 0.4, 1.6, 1, "#F05A00");
    assert.ok(neutral.includes("50.00%"));

    const clampedMax = sliderTrackGradient(2.5, 0.4, 1.6, 1, "#F05A00");
    assert.ok(clampedMax.includes("50.00%"));
    assert.ok(clampedMax.includes("100.00%"));
  });

  it("matches shared Rust/TS golden parity fixtures for resolution and FX stacking", () => {
    assert.ok(parityFixtures.resolve_cases.length > 0);
    assert.ok(parityFixtures.compose_cases.length > 0);

    for (const fixture of parityFixtures.resolve_cases) {
      const actual = resolveEffectiveColorGrade(fixture.input);
      assertGradeClose(fixture.name, actual, fixture.expected);
    }

    for (const fixture of parityFixtures.compose_cases) {
      const actual = composeEffectiveGrade(fixture.base, fixture.fx);
      assertGradeClose(fixture.name, actual, fixture.expected);
      assert.deepEqual(resolveEffectiveColorGrade(actual), actual);
    }
  });
});
