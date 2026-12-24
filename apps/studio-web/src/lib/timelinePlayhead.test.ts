import { describe, it } from "node:test";
import assert from "node:assert/strict";
import {
  PLAYHEAD_ARIA_THROTTLE_MS,
  computePlayheadOffsetPx,
  formatPlayheadTransform,
  shouldSyncPlayheadAria,
} from "./timelinePlayhead.ts";

describe("computePlayheadOffsetPx", () => {
  it("maps time within [0, timelineSpan] to pixel offsets within [0, laneWidthPx]", () => {
    assert.equal(computePlayheadOffsetPx(0, 20, 1000), 0);
    assert.equal(computePlayheadOffsetPx(5, 20, 1000), 250);
    assert.equal(computePlayheadOffsetPx(20, 20, 1000), 1000);
    // Zoomed 4x lane width (4000px)
    assert.equal(computePlayheadOffsetPx(5, 20, 4000), 1000);
  });

  it("clamps out-of-range times and guards non-finite or non-positive inputs", () => {
    assert.equal(computePlayheadOffsetPx(-3, 20, 1000), 0);
    assert.equal(computePlayheadOffsetPx(25, 20, 1000), 1000);
    assert.equal(computePlayheadOffsetPx(Number.NaN, 20, 1000), 0);
    assert.equal(computePlayheadOffsetPx(5, 0, 1000), 0);
    assert.equal(computePlayheadOffsetPx(5, -10, 1000), 0);
    assert.equal(computePlayheadOffsetPx(5, 20, 0), 0);
    assert.equal(computePlayheadOffsetPx(5, 20, Number.NaN), 0);
  });

  it("rounds sub-pixel offsets cleanly to 2 decimal places", () => {
    assert.equal(computePlayheadOffsetPx(1, 3, 100), 33.33);
    assert.equal(computePlayheadOffsetPx(2, 3, 100), 66.67);
  });
});

describe("formatPlayheadTransform", () => {
  it("formats translate3d strings and guards non-positive/non-finite offsets", () => {
    assert.equal(formatPlayheadTransform(0), "translate3d(0px, 0, 0)");
    assert.equal(formatPlayheadTransform(125.5), "translate3d(125.5px, 0, 0)");
    assert.equal(formatPlayheadTransform(-10), "translate3d(0px, 0, 0)");
    assert.equal(formatPlayheadTransform(Number.NaN), "translate3d(0px, 0, 0)");
  });
});

describe("shouldSyncPlayheadAria", () => {
  it("suppresses all ARIA writes during unfocused active playback", () => {
    for (let ms = 0; ms <= 5000; ms += 16) {
      assert.equal(
        shouldSyncPlayheadAria({
          isPlaying: true,
          isSliderFocused: false,
          forceImmediate: false,
          nowMs: ms,
          lastWriteMs: -Infinity,
        }),
        false,
      );
    }
  });

  it("throttles ARIA writes to at most 4Hz while focused during active playback", () => {
    let lastWriteMs = -Infinity;
    let writes = 0;
    // Simulate 60Hz ticks for 1000ms (60 frames)
    for (let frame = 0; frame < 60; frame++) {
      const nowMs = frame * (1000 / 60);
      if (
        shouldSyncPlayheadAria({
          isPlaying: true,
          isSliderFocused: true,
          forceImmediate: false,
          nowMs,
          lastWriteMs,
        })
      ) {
        writes += 1;
        lastWriteMs = nowMs;
      }
    }
    assert.equal(PLAYHEAD_ARIA_THROTTLE_MS, 250);
    assert.equal(writes, 4, "60Hz ticks over 1s while focused should write at most 4 times (4Hz)");
  });

  it("writes immediately when paused or when forceImmediate is true", () => {
    assert.equal(
      shouldSyncPlayheadAria({
        isPlaying: false,
        isSliderFocused: false,
        forceImmediate: false,
        nowMs: 10,
        lastWriteMs: 5,
      }),
      true,
    );
    assert.equal(
      shouldSyncPlayheadAria({
        isPlaying: true,
        isSliderFocused: false,
        forceImmediate: true,
        nowMs: 10,
        lastWriteMs: 9,
      }),
      true,
    );
  });
});
