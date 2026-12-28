import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { describe, it } from "node:test";
import { fileURLToPath } from "node:url";
import type { ColorGrade } from "@solaris/engine-client";
import {
  WAVEFORM_PAD_L,
  WAVEFORM_PAD_Y,
  rasterizeSyntheticVectorscope,
  rasterizeSyntheticWaveform,
  rasterizeVectorscopeFrame,
  rasterizeWaveformFrame,
  type SampledPixelFrame,
} from "./scopeRasterizer.ts";

const __dirname = dirname(fileURLToPath(import.meta.url));
const STUDIO_COMPONENTS_DIR = resolve(__dirname, "../components/studio");

const NEUTRAL_GRADE: ColorGrade = {
  lift: { r: 0, g: 0, b: 0 },
  gamma: { r: 0, g: 0, b: 0 },
  gain: { r: 0, g: 0, b: 0 },
  temp: 0,
  tint: 0,
  contrast: 1,
  saturation: 1,
  exposure: 0,
  brightness: 0,
  vignette: 0,
  grain: 0,
  lut_intensity: 0,
  look_preset: null,
};

function makeSolidFrame(
  width: number,
  height: number,
  r: number,
  g: number,
  b: number,
): SampledPixelFrame {
  const data = new Uint8ClampedArray(width * height * 4);
  for (let i = 0; i < data.length; i += 4) {
    data[i] = r;
    data[i + 1] = g;
    data[i + 2] = b;
    data[i + 3] = 255;
  }
  return { width, height, data };
}

describe("scopeRasterizer", () => {
  it("rasterizes live 160x90 waveform samples into expected IRE bands and highlight colors", () => {
    const w = 320;
    const h = 150;
    const plotH = h - WAVEFORM_PAD_Y * 2;

    // Bright highlight frame (luma ~ 1.0 -> clamped to 0.99, amber highlight)
    const brightDst = new Uint8ClampedArray(w * h * 4);
    const brightCount = rasterizeWaveformFrame(
      brightDst,
      w,
      h,
      makeSolidFrame(160, 90, 255, 255, 255),
    );
    assert.equal(brightCount, 160 * 45);
    const brightY = (WAVEFORM_PAD_Y + plotH * (1 - 0.99)) | 0;
    const brightIdx = (brightY * w + WAVEFORM_PAD_L) * 4;
    assert.equal(brightDst[brightIdx], 247);
    assert.equal(brightDst[brightIdx + 1], 183);
    assert.equal(brightDst[brightIdx + 2], 51);
    assert.ok(brightDst[brightIdx + 3] > 200);

    // Mid-gray frame (luma ~ 0.5 -> emerald phosphor)
    const midDst = new Uint8ClampedArray(w * h * 4);
    const midCount = rasterizeWaveformFrame(
      midDst,
      w,
      h,
      makeSolidFrame(160, 90, 128, 128, 128),
    );
    assert.equal(midCount, 160 * 45);
    const midLuma = 128 / 255;
    const midY = (WAVEFORM_PAD_Y + plotH * (1 - midLuma)) | 0;
    const midIdx = (midY * w + WAVEFORM_PAD_L) * 4;
    assert.equal(midDst[midIdx], 52);
    assert.equal(midDst[midIdx + 1], 211);
    assert.equal(midDst[midIdx + 2], 153);
    assert.ok(midDst[midIdx + 3] > 200);
  });

  it("composites live waveform samples over existing graticule pixels without erasing them", () => {
    const w = 320;
    const h = 150;
    const dst = new Uint8ClampedArray(w * h * 4);
    // Seed a graticule pixel in the left label margin (x=10, y=75)
    const labelIdx = (75 * w + 10) * 4;
    dst[labelIdx] = 247;
    dst[labelIdx + 1] = 245;
    dst[labelIdx + 2] = 239;
    dst[labelIdx + 3] = 97;

    rasterizeWaveformFrame(dst, w, h, makeSolidFrame(160, 90, 128, 128, 128));
    assert.equal(dst[labelIdx], 247);
    assert.equal(dst[labelIdx + 1], 245);
    assert.equal(dst[labelIdx + 2], 239);
    assert.equal(dst[labelIdx + 3], 97);
  });

  it("rasterizes live 160x90 vectorscope samples at center for neutral gray and offsets chroma for red", () => {
    const size = 200;
    const cx = size / 2;
    const cy = size / 2;

    const grayDst = new Uint8ClampedArray(size * size * 4);
    const grayCount = rasterizeVectorscopeFrame(
      grayDst,
      size,
      makeSolidFrame(160, 90, 128, 128, 128),
    );
    assert.equal(grayCount, (160 * 90) / 4);
    const centerIdx = (cy * size + cx) * 4;
    assert.equal(grayDst[centerIdx], 247);
    assert.equal(grayDst[centerIdx + 1], 183);
    assert.equal(grayDst[centerIdx + 2], 51);
    assert.ok(grayDst[centerIdx + 3] > 200);

    // Pure red has negative Cb (left of center) and positive Cr (above center)
    const redDst = new Uint8ClampedArray(size * size * 4);
    rasterizeVectorscopeFrame(redDst, size, makeSolidFrame(160, 90, 255, 0, 0));
    assert.equal(redDst[centerIdx + 3], 0);
    const r = size * 0.42;
    const expectedX = (cx + -0.114572 * r * 1.9) | 0;
    const expectedY = (cy - 0.5 * r * 1.9) | 0;
    const redIdx = (expectedY * size + expectedX) * 4;
    assert.ok(redDst[redIdx + 3] > 200);
  });

  it("rasterizes synthetic fallback clouds when no live WebGL frame is available", () => {
    const waveDst = new Uint8ClampedArray(320 * 150 * 4);
    const waveCount = rasterizeSyntheticWaveform(waveDst, 320, 150, NEUTRAL_GRADE, 1.25);
    assert.ok(waveCount > 1000);
    assert.ok(waveDst.some((v, idx) => idx % 4 === 3 && v > 0));

    const vecDst = new Uint8ClampedArray(200 * 200 * 4);
    const vecCount = rasterizeSyntheticVectorscope(vecDst, 200, NEUTRAL_GRADE, 1.25);
    assert.equal(vecCount, 190);
    assert.ok(vecDst.some((v, idx) => idx % 4 === 3 && v > 0));
  });

  it("regression guard: BroadcastScopes uses cached graticules + putImageData without fillRect plotting", () => {
    const scopesSrc = readFileSync(
      resolve(STUDIO_COMPONENTS_DIR, "BroadcastScopes.tsx"),
      "utf8",
    );
    assert.equal(
      scopesSrc.includes("fillRect("),
      false,
      "BroadcastScopes.tsx must not plot pixels with per-sample fillRect calls",
    );
    assert.ok(
      scopesSrc.includes("putImageData("),
      "BroadcastScopes.tsx must composite rasterized ImageData via putImageData",
    );
    assert.ok(
      scopesSrc.includes("waveCacheRef") && scopesSrc.includes("vecCacheRef"),
      "BroadcastScopes.tsx must cache static graticules per canvas size",
    );
  });

  it("regression guard: WebGLProgramStage uses async PBO readback by default, disables preserveDrawingBuffer, and StudioWorkspace gates scope work", () => {
    const stageSrc = readFileSync(
      resolve(STUDIO_COMPONENTS_DIR, "WebGLProgramStage.tsx"),
      "utf8",
    );
    assert.equal(
      /preserveDrawingBuffer\s*:\s*true/.test(stageSrc),
      false,
      "WebGLProgramStage.tsx must not set preserveDrawingBuffer: true",
    );
    assert.ok(
      stageSrc.includes("WebGLScopeReadbackController") &&
        stageSrc.includes("scopeReadback.isSupported()") &&
        stageSrc.includes("scopeReadback.capture(") &&
        stageSrc.includes("scopeReadback.poll()"),
      "WebGLProgramStage.tsx must use WebGLScopeReadbackController async PBO readback by default",
    );
    assert.equal(
      stageSrc.includes("gl.finish("),
      false,
      "WebGLProgramStage.tsx must never call blocking gl.finish()",
    );
    const drawFrameMatch = stageSrc.match(
      /const drawCurrentFrame = useCallback\(\(\) => \{[\s\S]*?\n  \}, \[width, height/,
    );
    assert.ok(drawFrameMatch, "Expected drawCurrentFrame definition in WebGLProgramStage.tsx");
    assert.equal(
      drawFrameMatch[0].includes("getImageData("),
      false,
      "drawCurrentFrame must not run unconditional main-thread getImageData; 2D readback belongs only in sampleCanvasFallback",
    );

    const workspaceSrc = readFileSync(
      resolve(STUDIO_COMPONENTS_DIR, "StudioWorkspace.tsx"),
      "utf8",
    );
    assert.ok(
      workspaceSrc.includes("isScopesDocked(") && workspaceSrc.includes("isScopesOverlay("),
      "StudioWorkspace.tsx must derive docked and overlay scope visibility via shared isScopesDocked/isScopesOverlay predicates",
    );
    assert.equal(
      /onPixelFrame=\{handlePixelFrame\}/.test(workspaceSrc),
      false,
      "StudioWorkspace.tsx must not pass onPixelFrame unconditionally",
    );
    assert.ok(
      /if\s*\(\s*!isPlaying\s*\|\|\s*!scopesVisible\s*\)/.test(workspaceSrc),
      "StudioWorkspace.tsx must gate 90ms getLiveLevels() audio polling on isPlaying && scopesVisible",
    );
    assert.ok(
      workspaceSrc.includes("{scopesDocked && (") && workspaceSrc.includes("{scopesOverlay && ("),
      "StudioWorkspace.tsx must mount BroadcastScopes only when scopesDocked or scopesOverlay is true",
    );
  });
});
