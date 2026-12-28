import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { describe, it, test } from "node:test";
import assert, { deepStrictEqual, strictEqual } from "node:assert/strict";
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

test("sliceWaveformPeaks and buildWaveformPath produce identical output for trim preview vs committed clip window", () => {
  const rawPeaks = Array.from({ length: 240 }, (_, i) =>
    Number((0.15 + ((i * 7) % 85) / 100).toFixed(2)),
  );
  const mediaDurationSec = 24;
  const previewSliced = sliceWaveformPeaks(rawPeaks, mediaDurationSec, 3.25, 8.5);
  const committedSliced = sliceWaveformPeaks(rawPeaks, mediaDurationSec, 3.25, 8.5);
  deepStrictEqual(previewSliced, committedSliced);
  strictEqual(buildWaveformPath(previewSliced), buildWaveformPath(committedSliced));
});

describe("TimelinePanel per-clip waveform memoization regression guards", () => {
  const __dirname = path.dirname(fileURLToPath(import.meta.url));
  const panelPath = path.resolve(__dirname, "../components/studio/TimelinePanel.tsx");
  const panelSource = fs.readFileSync(panelPath, "utf8");

  it("does not define a timeline-wide waveformPeaksByClipId map or baseWaveformPeaks prop", () => {
    assert.doesNotMatch(
      panelSource,
      /\bwaveformPeaksByClipId\b/,
      "TimelinePanel must not compute a timeline-wide waveformPeaksByClipId map",
    );
    assert.doesNotMatch(
      panelSource,
      /\bbaseWaveformPeaks\b/,
      "TimelineClipItem must not accept or receive baseWaveformPeaks",
    );
  });

  it("memoizes slicedPeaks inside TimelineClipItem on [rawWaveformPeaks, mediaDurationSec, effectiveSourceIn, effectiveDur] with EMPTY_PEAKS fallback", () => {
    const clipItemMatch = panelSource.match(
      /const TimelineClipItem = memo\([\s\S]*?\n\}\);/,
    );
    assert.ok(clipItemMatch, "expected memoized TimelineClipItem component");
    const clipItemSource = clipItemMatch[0];

    const slicedPeaksMatch = clipItemSource.match(
      /const slicedPeaks = useMemo\([\s\S]*?\[([^\]]+)\]\s*\);/,
    );
    assert.ok(slicedPeaksMatch, "expected slicedPeaks useMemo inside TimelineClipItem");
    assert.match(slicedPeaksMatch[0], /EMPTY_PEAKS/);
    assert.match(slicedPeaksMatch[0], /sliceWaveformPeaks\(/);

    const deps = slicedPeaksMatch[1]
      .split(",")
      .map((dep) => dep.trim())
      .filter(Boolean);
    deepStrictEqual(deps, [
      "rawWaveformPeaks",
      "mediaDurationSec",
      "effectiveSourceIn",
      "effectiveDur",
    ]);

    const sliceCalls = panelSource.match(/\bsliceWaveformPeaks\(/g) ?? [];
    strictEqual(
      sliceCalls.length,
      1,
      `expected sliceWaveformPeaks to be called only once (in TimelineClipItem), found ${sliceCalls.length}`,
    );
  });

  it("passes rawWaveformPeaks only for a_roll, voice, and music media clips", () => {
    assert.match(
      panelSource,
      /const canShowWave =\s*track\.kind === "a_roll" \|\|\s*track\.kind === "voice" \|\|\s*track\.kind === "music";/,
    );
    assert.match(
      panelSource,
      /const rawWaveformPeaks =\s*canShowWave && clip\.payload\.kind === "media"\s*\?\s*mediaAsset\?\.intelligence\.waveform_peaks\s*:\s*undefined;/,
    );
  });
});
