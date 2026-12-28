import type { ParsedCubeLut } from "@solaris/engine-client";

export interface WebGLLutUploadContext {
  readonly TEXTURE_3D: number;
  readonly RGBA: number;
  readonly UNSIGNED_BYTE: number;
  bindTexture(target: number, texture: WebGLTexture | null): void;
  texImage3D(
    target: number,
    level: number,
    internalformat: number,
    width: number,
    height: number,
    depth: number,
    border: number,
    format: number,
    type: number,
    srcData: ArrayBufferView | null,
  ): void;
}

export interface WebGLLutState {
  gl: WebGLLutUploadContext;
  lutTex: WebGLTexture;
  hasLut: boolean;
  lutSize: number;
  domainMin: [number, number, number];
  domainMax: [number, number, number];
  uploadedLut: ParsedCubeLut | null;
}

export type LutUploadAction = "skipped" | "cleared" | "uploaded";

export interface SyncWebGLLutResult {
  action: LutUploadAction;
  reusedPackedBytes: boolean;
  shouldRedraw: boolean;
}

const packedLutRgbaCache = new WeakMap<ParsedCubeLut, Uint8Array>();

export function packCubeLutToRgba(
  lut: ParsedCubeLut,
  cache: WeakMap<ParsedCubeLut, Uint8Array> = packedLutRgbaCache,
): { rgba: Uint8Array; fromCache: boolean } {
  const cached = cache.get(lut);
  if (cached) {
    return { rgba: cached, fromCache: true };
  }

  const s = lut.size;
  const total = s * s * s;
  const rgba = new Uint8Array(total * 4);
  for (let i = 0; i < total; i++) {
    const srcIdx = i * 3;
    const dstIdx = i * 4;
    rgba[dstIdx] = Math.round(Math.max(0, Math.min(1, lut.data[srcIdx])) * 255);
    rgba[dstIdx + 1] = Math.round(Math.max(0, Math.min(1, lut.data[srcIdx + 1])) * 255);
    rgba[dstIdx + 2] = Math.round(Math.max(0, Math.min(1, lut.data[srcIdx + 2])) * 255);
    rgba[dstIdx + 3] = 255;
  }

  cache.set(lut, rgba);
  return { rgba, fromCache: false };
}

export function syncWebGLLutTexture(
  state: WebGLLutState,
  brandLut: ParsedCubeLut | null,
  cache: WeakMap<ParsedCubeLut, Uint8Array> = packedLutRgbaCache,
): SyncWebGLLutResult {
  if (!brandLut || brandLut.size < 2) {
    const changed = state.hasLut || state.lutSize !== 1 || state.uploadedLut !== null;
    state.hasLut = false;
    state.lutSize = 1;
    state.uploadedLut = null;
    return {
      action: "cleared",
      reusedPackedBytes: false,
      shouldRedraw: changed,
    };
  }

  if (state.uploadedLut === brandLut) {
    return {
      action: "skipped",
      reusedPackedBytes: true,
      shouldRedraw: false,
    };
  }

  const { gl, lutTex } = state;
  const s = brandLut.size;
  const { rgba, fromCache } = packCubeLutToRgba(brandLut, cache);

  gl.bindTexture(gl.TEXTURE_3D, lutTex);
  gl.texImage3D(
    gl.TEXTURE_3D,
    0,
    gl.RGBA,
    s,
    s,
    s,
    0,
    gl.RGBA,
    gl.UNSIGNED_BYTE,
    rgba,
  );
  state.hasLut = true;
  state.lutSize = s;
  state.domainMin = brandLut.domain_min;
  state.domainMax = brandLut.domain_max;
  state.uploadedLut = brandLut;

  return {
    action: "uploaded",
    reusedPackedBytes: fromCache,
    shouldRedraw: true,
  };
}
