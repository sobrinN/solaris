import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  clampSliderValue,
  formatAudioSliderAriaValueText,
  formatLutMixPercent,
  formatPlaybackRateText,
  formatTransformSliderAriaValueText,
  formatTransitionDurationText,
  resolveSliderAriaValueText,
  resolveSolarSliderProps,
} from "./solarSliderField.ts";

describe("clampSliderValue", () => {
  it("clamps numeric values within [min, max] and falls back to min for non-finite values", () => {
    assert.equal(clampSliderValue(0.5, 0, 1), 0.5);
    assert.equal(clampSliderValue(-99, -48, 12), -48);
    assert.equal(clampSliderValue(50, -48, 12), 12);
    assert.equal(clampSliderValue(Number.NaN, 0.2, 2.5), 0.2);
    assert.equal(clampSliderValue(Number.POSITIVE_INFINITY, -1, 1), -1);
  });
});

describe("resolveSliderAriaValueText", () => {
  it("returns Mixed when mixed is true and no active draft exists", () => {
    assert.equal(
      resolveSliderAriaValueText({
        value: 0,
        min: -0.5,
        max: 0.5,
        mixed: true,
        formatValueText: (v) => v.toFixed(2),
      }),
      "Mixed",
    );
    assert.equal(
      resolveSliderAriaValueText({
        value: 1,
        min: 0.2,
        max: 2.5,
        mixed: true,
        hasDraft: false,
        ariaValueText: "1.00",
      }),
      "Mixed",
    );
  });

  it("announces the formatted draft value once hasDraft is true even if mixed was true", () => {
    assert.equal(
      resolveSliderAriaValueText({
        value: 1.25,
        min: 0.2,
        max: 2.5,
        mixed: true,
        hasDraft: true,
        formatValueText: (v) => v.toFixed(2),
      }),
      "1.25",
    );
  });

  it("prefers explicit ariaValueText over formatValueText when not mixed", () => {
    assert.equal(
      resolveSliderAriaValueText({
        value: 0,
        min: 0,
        max: 200,
        mixed: false,
        ariaValueText: "Off",
        formatValueText: (v) => `${v} Hz`,
      }),
      "Off",
    );
  });

  it("formats the clamped value via formatValueText when ariaValueText is omitted", () => {
    assert.equal(
      resolveSliderAriaValueText({
        value: 0.85,
        min: 0,
        max: 1,
        formatValueText: formatLutMixPercent,
      }),
      "85%",
    );
  });

  it("returns undefined when neither mixed, ariaValueText, nor formatValueText is set", () => {
    assert.equal(
      resolveSliderAriaValueText({
        value: 0.5,
        min: 0,
        max: 1,
      }),
      undefined,
    );
  });
});

describe("resolveSolarSliderProps", () => {
  it("maps id, clamped value, aria-label, aria-valuetext, and aria-describedby cleanly", () => {
    const mixedProps = resolveSolarSliderProps({
      sliderId: "batch-scale",
      value: 1,
      min: 0.2,
      max: 2.5,
      mixed: true,
      ariaLabel: "Batch Scale",
      formatValueText: (v) => v.toFixed(2),
    });

    assert.deepEqual(mixedProps, {
      id: "batch-scale",
      value: 1,
      "aria-label": "Batch Scale",
      "aria-valuetext": "Mixed",
    });
    assert.equal("aria-describedby" in mixedProps, false);

    const singleProps = resolveSolarSliderProps({
      sliderId: "lut-mix",
      value: 0.85,
      min: 0,
      max: 1,
      formatValueText: formatLutMixPercent,
      ariaDescribedBy: "lut-hint",
    });

    assert.deepEqual(singleProps, {
      id: "lut-mix",
      value: 0.85,
      "aria-valuetext": "85%",
      "aria-describedby": "lut-hint",
    });
    assert.equal("aria-label" in singleProps, false);
  });
});

describe("inspector slider aria-valuetext formatters", () => {
  it("formats HPF Hz as Off for <= 0 or nullish values and with Hz unit for positive values", () => {
    assert.equal(formatAudioSliderAriaValueText("highpass_hz", 0), "Off");
    assert.equal(formatAudioSliderAriaValueText("highpass_hz", null), "Off");
    assert.equal(formatAudioSliderAriaValueText("highpass_hz", undefined), "Off");
    assert.equal(formatAudioSliderAriaValueText("highpass_hz", 80), "80 Hz");
    assert.equal(formatAudioSliderAriaValueText("highpass_hz", 84.6), "85 Hz");
  });

  it("formats audio gain/EQ in dB and audio fades in seconds", () => {
    assert.equal(formatAudioSliderAriaValueText("gain_db", 0), "0.0 dB");
    assert.equal(formatAudioSliderAriaValueText("gain_db", -6.5), "-6.5 dB");
    assert.equal(formatAudioSliderAriaValueText("duck_target_db", -18), "-18.0 dB");
    assert.equal(formatAudioSliderAriaValueText("presence_db", 2.5), "2.5 dB");
    assert.equal(formatAudioSliderAriaValueText("fade_in_sec", 0.5), "0.5 s");
    assert.equal(formatAudioSliderAriaValueText("fade_out_sec", 1.25), "1.3 s");
  });

  it("formats Transform2D, LUT Mix, Transition Duration, and Clip playback rate with units", () => {
    assert.equal(formatTransformSliderAriaValueText("rotation_deg", 45.4), "45°");
    assert.equal(formatTransformSliderAriaValueText("x", -0.25), "-0.25");
    assert.equal(formatTransformSliderAriaValueText("scale", 1.5), "1.50");
    assert.equal(formatTransformSliderAriaValueText("opacity", 0.75), "0.75");
    assert.equal(formatLutMixPercent(0.85), "85%");
    assert.equal(formatLutMixPercent(0), "0%");
    assert.equal(formatLutMixPercent(1), "100%");
    assert.equal(formatTransitionDurationText(1.5), "1.50 s");
    assert.equal(formatPlaybackRateText(1.25), "1.25×");
  });
});
