/**
 * Downsamples and slices a media asset's normalized waveform peaks [0..1]
 * for a clip's [sourceInSec, sourceInSec + clipDurationSec] window.
 * Caps output to at most 48 bars using max-peak bucketing.
 */
export function sliceWaveformPeaks(
  peaks: readonly number[],
  mediaDurationSec: number,
  sourceInSec: number,
  clipDurationSec: number,
): number[] {
  if (peaks.length === 0) return [];
  const safeMediaDur =
    mediaDurationSec > 0.05
      ? mediaDurationSec
      : Math.max(sourceInSec + clipDurationSec, 1);
  const startFrac = Math.max(0, Math.min(1, sourceInSec / safeMediaDur));
  const endFrac = Math.max(
    startFrac,
    Math.min(1, (sourceInSec + clipDurationSec) / safeMediaDur),
  );
  const startIdx = Math.floor(startFrac * peaks.length);
  const endIdx = Math.max(startIdx + 1, Math.ceil(endFrac * peaks.length));
  const slice = peaks.slice(startIdx, Math.min(peaks.length, endIdx));
  if (slice.length <= 48) return slice;
  const out: number[] = [];
  for (let i = 0; i < 48; i++) {
    const lo = Math.floor((i * slice.length) / 48);
    const hi = Math.max(lo + 1, Math.floor(((i + 1) * slice.length) / 48));
    let maxVal = 0;
    for (let j = lo; j < hi; j++) {
      if (slice[j] > maxVal) maxVal = slice[j];
    }
    out.push(maxVal);
  }
  return out;
}

function fmtCoord(value: number): string {
  return Number(value.toFixed(2)).toString();
}

/**
 * Builds a single SVG path `d` string in a `0 0 100 100` viewBox representing
 * all waveform bars anchored to the bottom edge (`y = 100`).
 * Each bar has a minimum height of 15% and maximum of 100%, matching the
 * original per-peak span layout.
 */
export function buildWaveformPath(peaks: readonly number[]): string {
  const count = peaks.length;
  if (count === 0) return "";
  const slotWidth = 100 / count;
  const gap = count > 1 ? Math.min(0.6, slotWidth * 0.2) : 0;
  const barWidth = Math.max(0.2, slotWidth - gap);
  const segments: string[] = [];

  for (let i = 0; i < count; i++) {
    const raw = peaks[i];
    const safePeak = Number.isFinite(raw) ? raw : 0;
    const heightPct = Math.max(15, Math.min(100, Math.round(safePeak * 100)));
    const x0 = i * slotWidth;
    const x1 = x0 + barWidth;
    const yTop = 100 - heightPct;
    segments.push(`M${fmtCoord(x0)} 100V${yTop}H${fmtCoord(x1)}V100Z`);
  }

  return segments.join("");
}
