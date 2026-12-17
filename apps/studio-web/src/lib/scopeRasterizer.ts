import type { ColorGrade } from "@solaris/engine-client";

export interface SampledPixelFrame {
  width: number;
  height: number;
  data: Uint8ClampedArray;
}

export const WAVEFORM_PAD_L = 26;
export const WAVEFORM_PAD_R = 6;
export const WAVEFORM_PAD_Y = 8;

const INV_255 = 1 / 255;
const SKIN_ANGLE_RAD = (123 * Math.PI) / 180;

/**
 * Composites a single RGBA pixel onto `dst` using straight-alpha Porter-Duff
 * `source-over` blending, with fast paths for empty pixels and same-color
 * phosphor accumulation.
 */
function blendPixel(
  dst: Uint8ClampedArray,
  idx: number,
  sr: number,
  sg: number,
  sb: number,
  sa: number,
): void {
  const da = dst[idx + 3];
  if (da === 0) {
    dst[idx] = sr;
    dst[idx + 1] = sg;
    dst[idx + 2] = sb;
    dst[idx + 3] = sa;
    return;
  }

  const invSa = 255 - sa;
  if (dst[idx] === sr && dst[idx + 1] === sg && dst[idx + 2] === sb) {
    dst[idx + 3] = sa + ((da * invSa + 127) >> 8);
    return;
  }

  const daScaled = da * invSa * INV_255;
  const outA = sa + daScaled;
  if (outA <= 0) return;
  const invOutA = 1 / outA;
  dst[idx] = (sr * sa + dst[idx] * daScaled) * invOutA;
  dst[idx + 1] = (sg * sa + dst[idx + 1] * daScaled) * invOutA;
  dst[idx + 2] = (sb * sa + dst[idx + 2] * daScaled) * invOutA;
  dst[idx + 3] = outA;
}

/**
 * Stamps a 2x2 phosphor dot at integer `(x, y)` into an RGBA `ImageData` buffer,
 * matching the visual weight of the original 1.8x1.8 / 2x2 `fillRect` traces
 * without issuing per-pixel canvas draw calls.
 */
function blendDot2x2(
  dst: Uint8ClampedArray,
  width: number,
  height: number,
  x: number,
  y: number,
  sr: number,
  sg: number,
  sb: number,
  sa: number,
): void {
  if (x < -1 || y < -1 || x >= width || y >= height) return;
  const x0 = x >= 0;
  const x1 = x + 1 < width;
  const y0 = y >= 0;
  const y1 = y + 1 < height;

  if (y0) {
    const row0 = y * width;
    if (x0) blendPixel(dst, (row0 + x) * 4, sr, sg, sb, sa);
    if (x1) blendPixel(dst, (row0 + x + 1) * 4, sr, sg, sb, sa);
  }
  if (y1) {
    const row1 = (y + 1) * width;
    if (x0) blendPixel(dst, (row1 + x) * 4, sr, sg, sb, sa);
    if (x1) blendPixel(dst, (row1 + x + 1) * 4, sr, sg, sb, sa);
  }
}

/**
 * Rasterizes a live sampled RGBA frame into a waveform `ImageData` buffer.
 * Returns the number of plotted samples.
 */
export function rasterizeWaveformFrame(
  dst: Uint8ClampedArray,
  width: number,
  height: number,
  frame: SampledPixelFrame,
): number {
  const { width: pw, height: ph, data } = frame;
  if (pw <= 0 || ph <= 0 || data.length === 0 || width <= 0 || height <= 0) {
    return 0;
  }

  const plotW = width - WAVEFORM_PAD_L - WAVEFORM_PAD_R;
  const plotH = height - WAVEFORM_PAD_Y * 2;
  if (plotW <= 0 || plotH <= 0) return 0;

  const xScale = plotW / pw;
  const maxIdx = data.length - 3;
  let plotted = 0;

  // Highlight: rgba(247, 183, 51, 0.55) -> alpha 140
  // Standard:  rgba(52, 211, 153, 0.42) -> alpha 107
  for (let sx = 0; sx < pw; sx++) {
    const outX = (WAVEFORM_PAD_L + sx * xScale) | 0;
    for (let sy = 0; sy < ph; sy += 2) {
      const idx = (sy * pw + sx) * 4;
      if (idx > maxIdx) break;
      const luma =
        (0.2126 * data[idx] + 0.7152 * data[idx + 1] + 0.0722 * data[idx + 2]) *
        INV_255;
      const clamped = luma < 0.01 ? 0.01 : luma > 0.99 ? 0.99 : luma;
      const outY = (WAVEFORM_PAD_Y + plotH * (1 - clamped)) | 0;
      if (clamped > 0.88) {
        blendDot2x2(dst, width, height, outX, outY, 247, 183, 51, 140);
      } else {
        blendDot2x2(dst, width, height, outX, outY, 52, 211, 153, 107);
      }
      plotted++;
    }
  }
  return plotted;
}

/**
 * Rasterizes the synthetic multi-harmonic phosphor distribution cloud when
 * paused without live WebGL frames.
 */
export function rasterizeSyntheticWaveform(
  dst: Uint8ClampedArray,
  width: number,
  height: number,
  grade: ColorGrade,
  timeSec: number,
): number {
  const plotW = width - WAVEFORM_PAD_L - WAVEFORM_PAD_R;
  const plotH = height - WAVEFORM_PAD_Y * 2;
  if (plotW <= 0 || plotH <= 0) return 0;

  const liftOffset = (grade.lift.r + grade.lift.g + grade.lift.b) / 3;
  const gainOffset = (grade.gain.r + grade.gain.g + grade.gain.b) / 3;
  const baseLuma =
    0.44 + grade.exposure * 0.18 + liftOffset * 0.25 + gainOffset * 0.35;
  let plotted = 0;

  for (let x = 0; x < plotW; x += 2) {
    const t = x / plotW;
    const envelope = 0.5 + 0.45 * Math.sin(t * Math.PI);
    const outX = WAVEFORM_PAD_L + x;
    for (let s = 0; s < 10; s++) {
      const harmonic =
        Math.sin(t * 7.2 + timeSec * 0.9 + s * 0.85) * 0.16 +
        Math.cos(t * 19.5 - timeSec * 0.6 + s * 1.4) * 0.09 +
        Math.sin(t * 37.0 + s * 2.1) * 0.04;
      const scatter = ((s % 3) - 1) * 0.05 * envelope;
      const luma = baseLuma + (harmonic + scatter) * grade.contrast;
      const clamped = luma < 0.03 ? 0.03 : luma > 0.97 ? 0.97 : luma;
      const outY = (WAVEFORM_PAD_Y + plotH * (1 - clamped)) | 0;
      if (clamped > 0.85) {
        blendDot2x2(dst, width, height, outX, outY, 247, 183, 51, 92);
      } else if (s % 2 === 0) {
        blendDot2x2(dst, width, height, outX, outY, 52, 211, 153, 87);
      } else {
        blendDot2x2(dst, width, height, outX, outY, 56, 189, 248, 41);
      }
      plotted++;
    }
  }
  return plotted;
}

/**
 * Rasterizes a live sampled RGBA frame into a Rec.709 Cb/Cr vectorscope
 * `ImageData` buffer. Returns the number of plotted samples.
 */
export function rasterizeVectorscopeFrame(
  dst: Uint8ClampedArray,
  size: number,
  frame: SampledPixelFrame,
): number {
  const { data } = frame;
  if (size <= 0 || data.length === 0) return 0;

  const cx = size / 2;
  const cy = size / 2;
  const r = size * 0.42;
  const scale = (r * 1.9) * INV_255;
  const len = data.length - 3;
  let plotted = 0;

  // rgba(247, 183, 51, 0.45) -> alpha 115
  for (let i = 0; i <= len; i += 16) {
    const R = data[i];
    const G = data[i + 1];
    const B = data[i + 2];
    const cbScaled = (-0.114572 * R - 0.385428 * G + 0.5 * B) * scale;
    const crScaled = (0.5 * R - 0.454153 * G - 0.045847 * B) * scale;
    const px = (cx + cbScaled) | 0;
    const py = (cy - crScaled) | 0;
    blendDot2x2(dst, size, size, px, py, 247, 183, 51, 115);
    plotted++;
  }
  return plotted;
}

/**
 * Rasterizes the synthetic vectorscope cloud around the 123° skin-tone I-line
 * when paused without live WebGL frames.
 */
export function rasterizeSyntheticVectorscope(
  dst: Uint8ClampedArray,
  size: number,
  grade: ColorGrade,
  timeSec: number,
): number {
  if (size <= 0) return 0;
  const cx = size / 2;
  const cy = size / 2;
  const r = size * 0.42;
  const sat = Math.max(0.2, Math.min(2.0, grade.saturation));
  let plotted = 0;

  // rgba(240, 90, 0, 0.48) -> alpha 122
  for (let i = 0; i < 190; i++) {
    const a = SKIN_ANGLE_RAD + Math.sin(i * 1.7 + timeSec) * 0.42 + grade.tint * 0.4;
    const dist = ((i % 27) / 27) * r * 0.62 * sat;
    const px = (cx + Math.cos(a) * dist + grade.temp * 16) | 0;
    const py = (cy - Math.sin(a) * dist - grade.gain.r * 20) | 0;
    blendDot2x2(dst, size, size, px, py, 240, 90, 0, 122);
    plotted++;
  }
  return plotted;
}
