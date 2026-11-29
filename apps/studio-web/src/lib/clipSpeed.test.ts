import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { computeClipSourceTiming } from "./clipSpeed.ts";

describe("computeClipSourceTiming", () => {
  it("computes uniform playback timing with default and custom rates", () => {
    const clip = {
      start_sec: 2,
      duration_sec: 4,
      source_in_sec: 1,
      playback_rate: null,
      speed_ramp: null,
    };
    const midDefault = computeClipSourceTiming(clip, 4);
    assert.equal(midDefault.sourceSec, 3);
    assert.equal(midDefault.instantaneousRate, 1);

    const fast = computeClipSourceTiming({ ...clip, playback_rate: 2 }, 3.5);
    assert.equal(fast.sourceSec, 4);
    assert.equal(fast.instantaneousRate, 2);
  });

  it("clamps playback_rate and instantaneousRate to [0.25, 4.0]", () => {
    const slow = computeClipSourceTiming(
      {
        start_sec: 0,
        duration_sec: 2,
        source_in_sec: 0,
        playback_rate: 0.1,
        speed_ramp: "ease_in",
      },
      0,
    );
    assert.equal(slow.instantaneousRate, 0.25);

    const fast = computeClipSourceTiming(
      {
        start_sec: 0,
        duration_sec: 2,
        source_in_sec: 0,
        playback_rate: 8,
        speed_ramp: "ease_out",
      },
      0,
    );
    assert.equal(fast.instantaneousRate, 4.0);
  });

  it("matches export.rs integrals and instantaneous rates for ease_in, ease_out, and pulse", () => {
    const base = { start_sec: 0, duration_sec: 4, source_in_sec: 1, playback_rate: 1.5 };

    // ease_in: u=0 -> 0.65*r, u=1 -> 1.35*r, total source offset = r * dur
    const einStart = computeClipSourceTiming({ ...base, speed_ramp: "ease_in" }, 0);
    assert.equal(einStart.sourceSec, 1);
    assert.ok(Math.abs(einStart.instantaneousRate - 0.975) < 1e-9);

    const einEnd = computeClipSourceTiming({ ...base, speed_ramp: "ease_in" }, 4);
    assert.ok(Math.abs(einEnd.sourceSec - 7) < 1e-9);
    assert.ok(Math.abs(einEnd.instantaneousRate - 2.025) < 1e-9);

    // ease_out: u=0 -> 1.35*r, u=1 -> 0.65*r, total source offset = r * dur
    const eoutStart = computeClipSourceTiming({ ...base, speed_ramp: "ease_out" }, 0);
    assert.equal(eoutStart.sourceSec, 1);
    assert.ok(Math.abs(eoutStart.instantaneousRate - 2.025) < 1e-9);

    const eoutEnd = computeClipSourceTiming({ ...base, speed_ramp: "ease_out" }, 4);
    assert.ok(Math.abs(eoutEnd.sourceSec - 7) < 1e-9);
    assert.ok(Math.abs(eoutEnd.instantaneousRate - 0.975) < 1e-9);

    // pulse: normalized by PULSE_MEAN = 0.75 + 1.2 / Math.PI so integral over [0, 1] === 1.0
    const pulseMean = 0.75 + 1.2 / Math.PI;
    const pulseMid = computeClipSourceTiming({ ...base, speed_ramp: "pulse" }, 2);
    assert.ok(Math.abs(pulseMid.sourceSec - (1 + 1.5 * 4 * 0.5)) < 1e-9);
    assert.ok(
      Math.abs(pulseMid.instantaneousRate - 1.5 * (1.35 / pulseMean)) < 1e-9,
    );
  });

  it("hits exact sourceOffset = baseRate * dur at u = 1 for pulse at 1x and 1.5x and preserves derivative", () => {
    const pulse1xStart = computeClipSourceTiming(
      { start_sec: 0, duration_sec: 4, source_in_sec: 0, playback_rate: 1, speed_ramp: "pulse" },
      0,
    );
    assert.equal(pulse1xStart.sourceSec, 0);

    const pulse1xEnd = computeClipSourceTiming(
      { start_sec: 0, duration_sec: 4, source_in_sec: 0, playback_rate: 1, speed_ramp: "pulse" },
      4,
    );
    assert.ok(Math.abs(pulse1xEnd.sourceSec - 4) < 1e-9);

    const pulse15xClip = {
      start_sec: 2,
      duration_sec: 4,
      source_in_sec: 1.5,
      playback_rate: 1.5,
      speed_ramp: "pulse" as const,
    };
    const pulse15xEnd = computeClipSourceTiming(pulse15xClip, 6);
    assert.ok(Math.abs(pulse15xEnd.sourceSec - (1.5 + 1.5 * 4)) < 1e-9);

    // Numerical derivative d(sourceSec)/d(t) matches instantaneousRate across interior samples
    const h = 1e-5;
    for (const u of [0.1, 0.25, 0.5, 0.75, 0.9]) {
      const t = pulse15xClip.start_sec + u * pulse15xClip.duration_sec;
      const before = computeClipSourceTiming(pulse15xClip, t - h);
      const mid = computeClipSourceTiming(pulse15xClip, t);
      const after = computeClipSourceTiming(pulse15xClip, t + h);
      const deriv = (after.sourceSec - before.sourceSec) / (2 * h);
      assert.ok(
        Math.abs(deriv - mid.instantaneousRate) < 1e-6,
        `derivative mismatch at u=${u}: deriv=${deriv}, rate=${mid.instantaneousRate}`,
      );
    }
  });

  it("guards NaN and Infinity inputs so timing always remains finite", () => {
    const nanDur = computeClipSourceTiming(
      {
        start_sec: 5,
        duration_sec: Number.NaN,
        source_in_sec: 2,
        playback_rate: 1.5,
        speed_ramp: "ease_in",
      },
      6,
    );
    assert.ok(Number.isFinite(nanDur.sourceSec));
    assert.ok(Number.isFinite(nanDur.instantaneousRate));
    assert.ok(nanDur.sourceSec >= 0);

    const nonFiniteAll = computeClipSourceTiming(
      {
        start_sec: Number.NaN,
        duration_sec: Number.POSITIVE_INFINITY,
        source_in_sec: Number.NEGATIVE_INFINITY,
        playback_rate: Number.NaN,
        speed_ramp: "pulse",
      },
      Number.NaN,
    );
    assert.ok(Number.isFinite(nonFiniteAll.sourceSec));
    assert.ok(Number.isFinite(nonFiniteAll.instantaneousRate));
    assert.equal(nonFiniteAll.sourceSec, 0);

    const infPlayhead = computeClipSourceTiming(
      {
        start_sec: 1,
        duration_sec: 3,
        source_in_sec: 0.5,
        playback_rate: 1.2,
        speed_ramp: "uniform",
      },
      Number.POSITIVE_INFINITY,
    );
    assert.ok(Number.isFinite(infPlayhead.sourceSec));
    assert.ok(Number.isFinite(infPlayhead.instantaneousRate));
  });

  it("clamps playhead outside clip span cleanly", () => {
    const clip = {
      start_sec: 5,
      duration_sec: 2,
      source_in_sec: 3,
      playback_rate: 1.5,
      speed_ramp: "uniform" as const,
    };
    assert.equal(computeClipSourceTiming(clip, 1).sourceSec, 3);
    assert.equal(computeClipSourceTiming(clip, 12).sourceSec, 6);
  });
});
