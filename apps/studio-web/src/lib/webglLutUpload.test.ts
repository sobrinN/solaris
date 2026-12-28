import assert from "node:assert/strict";
import { performance } from "node:perf_hooks";
import { describe, it } from "node:test";
import { SolarisEngineClient, type ParsedCubeLut } from "@solaris/engine-client";
import {
  packCubeLutToRgba,
  syncWebGLLutTexture,
  type WebGLLutState,
  type WebGLLutUploadContext,
} from "./webglLutUpload.ts";

class CountingMockWebGL2LutContext implements WebGLLutUploadContext {
  readonly TEXTURE_3D = 0x806f;
  readonly RGBA = 0x1908;
  readonly UNSIGNED_BYTE = 0x1401;

  bindTextureCalls = 0;
  texImage3DCalls = 0;
  lastUploadedBytes: Uint8Array | null = null;
  lastUploadedSize = 0;

  bindTexture(_target: number, _texture: WebGLTexture | null): void {
    this.bindTextureCalls += 1;
  }

  texImage3D(
    _target: number,
    _level: number,
    _internalformat: number,
    width: number,
    _height: number,
    _depth: number,
    _border: number,
    _format: number,
    _type: number,
    srcData: ArrayBufferView | null,
  ): void {
    this.texImage3DCalls += 1;
    this.lastUploadedSize = width;
    this.lastUploadedBytes = srcData instanceof Uint8Array ? srcData : null;
  }
}

function makeCubeLut(size: number, title = "Test LUT"): ParsedCubeLut {
  const total = size * size * size;
  const data = new Array<number>(total * 3);
  const denom = Math.max(1, size - 1);
  let idx = 0;
  for (let b = 0; b < size; b++) {
    for (let g = 0; g < size; g++) {
      for (let r = 0; r < size; r++) {
        data[idx++] = r / denom;
        data[idx++] = g / denom;
        data[idx++] = b / denom;
      }
    }
  }
  return {
    title,
    size,
    domain_min: [0, 0, 0],
    domain_max: [1, 1, 1],
    data,
  };
}

function makeGlState(gl: CountingMockWebGL2LutContext, texId = 1): WebGLLutState {
  return {
    gl,
    lutTex: { id: texId } as unknown as WebGLTexture,
    hasLut: false,
    lutSize: 1,
    domainMin: [0, 0, 0],
    domainMax: [1, 1, 1],
    uploadedLut: null,
  };
}

describe("webglLutUpload", () => {
  it("skips conversion and gl.texImage3D when the same ParsedCubeLut is already uploaded", () => {
    const gl = new CountingMockWebGL2LutContext();
    const state = makeGlState(gl);
    const cache = new WeakMap<ParsedCubeLut, Uint8Array>();
    const lut = makeCubeLut(4, "Brand Look");

    const first = syncWebGLLutTexture(state, lut, cache);
    assert.equal(first.action, "uploaded");
    assert.equal(first.reusedPackedBytes, false);
    assert.equal(first.shouldRedraw, true);
    assert.equal(gl.texImage3DCalls, 1);
    assert.equal(state.hasLut, true);
    assert.equal(state.lutSize, 4);
    assert.strictEqual(state.uploadedLut, lut);
    const firstBytes = gl.lastUploadedBytes;
    assert.ok(firstBytes);
    assert.equal(firstBytes.byteLength, 4 * 4 * 4 * 4);
    assert.equal(firstBytes[3], 255);

    // Repeating with identical reference skips both conversion and WebGL upload
    for (let i = 0; i < 10; i++) {
      const next = syncWebGLLutTexture(state, lut, cache);
      assert.equal(next.action, "skipped");
      assert.equal(next.shouldRedraw, false);
    }
    assert.equal(gl.texImage3DCalls, 1);
    assert.equal(gl.bindTextureCalls, 1);
  });

  it("re-uploads after WebGL context restore (glRestoreSeq increment) while reusing cached WeakMap RGBA bytes", () => {
    const cache = new WeakMap<ParsedCubeLut, Uint8Array>();
    const lut = makeCubeLut(4, "Restore LUT");

    // Initial WebGL2 context (glRestoreSeq = 0)
    const gl0 = new CountingMockWebGL2LutContext();
    const state0 = makeGlState(gl0, 1);
    const first = syncWebGLLutTexture(state0, lut, cache);
    assert.equal(first.action, "uploaded");
    assert.equal(first.reusedPackedBytes, false);
    assert.equal(gl0.texImage3DCalls, 1);
    const packedBytes = gl0.lastUploadedBytes;
    assert.ok(packedBytes);

    // Simulated glRestoreSeq increment creates a fresh CachedGL with uploadedLut: null
    const gl1 = new CountingMockWebGL2LutContext();
    const state1 = makeGlState(gl1, 2);
    const restored = syncWebGLLutTexture(state1, lut, cache);
    assert.equal(restored.action, "uploaded");
    assert.equal(restored.reusedPackedBytes, true);
    assert.equal(restored.shouldRedraw, true);
    assert.equal(gl1.texImage3DCalls, 1);
    assert.strictEqual(gl1.lastUploadedBytes, packedBytes);
    assert.strictEqual(state1.uploadedLut, lut);
    assert.equal(state1.hasLut, true);
  });

  it("clears hasLut and uploadedLut on null or size < 2 and reuses packed bytes on null-to-LUT toggle", () => {
    const gl = new CountingMockWebGL2LutContext();
    const state = makeGlState(gl);
    const cache = new WeakMap<ParsedCubeLut, Uint8Array>();
    const lut = makeCubeLut(4, "Toggle LUT");

    const up1 = syncWebGLLutTexture(state, lut, cache);
    assert.equal(up1.action, "uploaded");
    assert.equal(up1.reusedPackedBytes, false);
    const packedBytes = gl.lastUploadedBytes;

    // Clear with null
    const clearedNull = syncWebGLLutTexture(state, null, cache);
    assert.equal(clearedNull.action, "cleared");
    assert.equal(clearedNull.shouldRedraw, true);
    assert.equal(state.hasLut, false);
    assert.equal(state.lutSize, 1);
    assert.equal(state.uploadedLut, null);
    assert.equal(gl.texImage3DCalls, 1);

    // Toggle back to same LUT reuses packed bytes without reconverting
    const up2 = syncWebGLLutTexture(state, lut, cache);
    assert.equal(up2.action, "uploaded");
    assert.equal(up2.reusedPackedBytes, true);
    assert.equal(gl.texImage3DCalls, 2);
    assert.strictEqual(gl.lastUploadedBytes, packedBytes);

    // Invalid size < 2 clears LUT state cleanly
    const invalidLut: ParsedCubeLut = {
      title: "Invalid",
      size: 1,
      domain_min: [0, 0, 0],
      domain_max: [1, 1, 1],
      data: [0, 0, 0],
    };
    const clearedInvalid = syncWebGLLutTexture(state, invalidLut, cache);
    assert.equal(clearedInvalid.action, "cleared");
    assert.equal(state.hasLut, false);
    assert.equal(state.lutSize, 1);
    assert.equal(state.uploadedLut, null);
    assert.equal(gl.texImage3DCalls, 2);
  });

  it("packCubeLutToRgba clamps out-of-range floats and caches the Uint8Array per LUT identity", () => {
    const cache = new WeakMap<ParsedCubeLut, Uint8Array>();
    const lut: ParsedCubeLut = {
      title: "Clamped",
      size: 2,
      domain_min: [0, 0, 0],
      domain_max: [1, 1, 1],
      data: [
        -0.5, 0.5, 1.5,
        0, 1, 0,
        0, 0, 1,
        1, 1, 1,
        0, 0, 0,
        0.2, 0.4, 0.6,
        0.8, 0.9, 1.0,
        0.5, 0.5, 0.5,
      ],
    };
    const first = packCubeLutToRgba(lut, cache);
    assert.equal(first.fromCache, false);
    assert.equal(first.rgba[0], 0);
    assert.equal(first.rgba[1], 128);
    assert.equal(first.rgba[2], 255);
    assert.equal(first.rgba[3], 255);

    const second = packCubeLutToRgba(lut, cache);
    assert.equal(second.fromCache, true);
    assert.strictEqual(second.rgba, first.rgba);
  });

  it("benchmark: reduces 20 FX clip lut_path transitions on a 33x33x33 LUT from 20 fetches & 20 uploads to 1 fetch & 1 upload", async () => {
    const lutPayload = makeCubeLut(33, "Solaris 33x33x33");
    const lutJson = JSON.stringify(lutPayload);
    const clipLutPaths = Array.from({ length: 20 }, (_, i) => `looks/clip-${i + 1}.cube`);

    // --- Baseline simulation (uncached fetch + unguarded voxel conversion & texImage3D on every lut_path change) ---
    let baselineFetches = 0;
    const baselineGl = new CountingMockWebGL2LutContext();
    const baselineState = makeGlState(baselineGl);
    let baselineConvertMs = 0;

    for (const _lutPath of clipLutPaths) {
      baselineFetches += 1;
      const freshLut = JSON.parse(lutJson) as ParsedCubeLut;
      const t0 = performance.now();
      const s = freshLut.size;
      const total = s * s * s;
      const rgba = new Uint8Array(total * 4);
      for (let i = 0; i < total; i++) {
        const srcIdx = i * 3;
        const dstIdx = i * 4;
        rgba[dstIdx] = Math.round(Math.max(0, Math.min(1, freshLut.data[srcIdx])) * 255);
        rgba[dstIdx + 1] = Math.round(Math.max(0, Math.min(1, freshLut.data[srcIdx + 1])) * 255);
        rgba[dstIdx + 2] = Math.round(Math.max(0, Math.min(1, freshLut.data[srcIdx + 2])) * 255);
        rgba[dstIdx + 3] = 255;
      }
      baselineConvertMs += performance.now() - t0;
      baselineGl.bindTexture(baselineGl.TEXTURE_3D, baselineState.lutTex);
      baselineGl.texImage3D(
        baselineGl.TEXTURE_3D,
        0,
        baselineGl.RGBA,
        s,
        s,
        s,
        0,
        baselineGl.RGBA,
        baselineGl.UNSIGNED_BYTE,
        rgba,
      );
    }

    assert.equal(baselineFetches, 20);
    assert.equal(baselineGl.texImage3DCalls, 20);
    assert.ok(baselineConvertMs >= 0);

    // --- Post-fix simulation (SolarisEngineClient cache + StudioWorkspace hasActiveLut + syncWebGLLutTexture guard) ---
    const origFetch = globalThis.fetch;
    let postFixFetches = 0;
    globalThis.fetch = (async (input: string | URL | Request) => {
      const url = String(input);
      if (url.endsWith("/api/v1/brands/brand-bench/lut")) {
        postFixFetches += 1;
        return new Response(lutJson, {
          status: 200,
          headers: { "Content-Type": "application/json" },
        });
      }
      return new Response("{}", { status: 404 });
    }) as typeof fetch;

    const client = new SolarisEngineClient({ baseUrl: "http://127.0.0.1:41731" });
    const postFixGl = new CountingMockWebGL2LutContext();
    const postFixState = makeGlState(postFixGl);
    const cache = new WeakMap<ParsedCubeLut, Uint8Array>();

    let transition1ConvertMs = 0;
    let transitions2To20ConvertMs = 0;
    let transitions2To20Conversions = 0;

    try {
      let prevHasActiveLut: boolean | null = null;
      let currentBrandLut: ParsedCubeLut | null = null;

      for (let i = 0; i < clipLutPaths.length; i++) {
        const hasActiveLut = Boolean(clipLutPaths[i]);
        // Narrowed StudioWorkspace effect only runs when hasActiveLut / brand metadata changes
        if (hasActiveLut !== prevHasActiveLut) {
          prevHasActiveLut = hasActiveLut;
          currentBrandLut = await client.getBrandLut("brand-bench");
        } else {
          // Even if getBrandLut were called directly, client cache returns identical reference
          const cachedLut = await client.getBrandLut("brand-bench");
          assert.strictEqual(cachedLut, currentBrandLut);
        }

        const t0 = performance.now();
        const result = syncWebGLLutTexture(postFixState, currentBrandLut, cache);
        const dt = performance.now() - t0;

        if (i === 0) {
          assert.equal(result.action, "uploaded");
          assert.equal(result.reusedPackedBytes, false);
          transition1ConvertMs = dt;
        } else {
          assert.equal(result.action, "skipped");
          if (!result.reusedPackedBytes) {
            transitions2To20Conversions += 1;
            transitions2To20ConvertMs += dt;
          }
        }
      }

      assert.equal(postFixFetches, 1);
      assert.equal(postFixGl.texImage3DCalls, 1);
      assert.equal(transitions2To20Conversions, 0);
      assert.equal(transitions2To20ConvertMs, 0);
      assert.ok(transition1ConvertMs >= 0);
    } finally {
      client.dispose();
      globalThis.fetch = origFetch;
    }
  });
});
