import { test } from "node:test";
import { deepStrictEqual, strictEqual } from "node:assert/strict";
import { buildWaveformPath, sliceWaveformPeaks } from "./timelineWaveform.ts";

test("sliceWaveformPeaks returns empty array for empty peaks", () => {
  deepStrictEqual(sliceWaveformPeaks([], 10, 0, 5), []);
});

test("sliceWaveformPeaks slices the clip window and caps output at 48 max-peak buckets", () => {
  const peaks = Array.from({ length: 240 }, (_, i) => Number(((i % 10) / 10).toFixed(2)));
  const sliced = sliceWaveformPeaks(peaks, 24, 2, 12);
  strictEqual(sliced.length, 48);
  for (const p of sliced) {
    strictEqual(p >= 0 && p <= 1, true);
  }
});

test("sliceWaveformPeaks returns exact slice when 48 or fewer samples exist", () => {
  const peaks = [0.1, 0.4, 0.8, 0.2];
  deepStrictEqual(sliceWaveformPeaks(peaks, 4, 1, 2), [0.4, 0.8]);
});

test("buildWaveformPath returns empty string for empty peaks", () => {
  strictEqual(buildWaveformPath([]), "");
});

test("buildWaveformPath generates one closed bar subpath per peak with 15%..100% clamping", () => {
  const path = buildWaveformPath([0, 0.5, 1.4]);
  const segments = path.match(/M[^Z]+Z/g) ?? [];
  strictEqual(segments.length, 3);
  // First bar: 0 -> clamped to 15% height -> yTop = 85
  strictEqual(segments[0].includes("V85H"), true);
  // Second bar: 0.5 -> 50% height -> yTop = 50
  strictEqual(segments[1].includes("V50H"), true);
  // Third bar: 1.4 -> clamped to 100% height -> yTop = 0
  strictEqual(segments[2].includes("V0H"), true);
});

test("buildWaveformPath handles 48-bar sliced peaks in a single SVG path", () => {
  const peaks = Array.from({ length: 48 }, (_, i) => (i + 1) / 48);
  const path = buildWaveformPath(peaks);
  const segments = path.match(/M[^Z]+Z/g) ?? [];
  strictEqual(segments.length, 48);
});
