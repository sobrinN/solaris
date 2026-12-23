import assert from "node:assert/strict";
import { performance } from "node:perf_hooks";
import {
  rasterizeVectorscopeFrame,
  rasterizeWaveformFrame,
  type SampledPixelFrame,
} from "./scopeRasterizer.ts";
import {
  ScopeRasterizerWorkerClient,
  type ScopeWorkerLike,
  type ScopeWorkerRenderedResponse,
  type ScopeWorkerRequest,
} from "./scopeRasterizerWorkerCore.ts";
import {
  WebGLScopeReadbackController,
  type WebGLScopeReadbackContext,
} from "./webglScopeReadback.ts";

const SAMPLE_W = 160;
const SAMPLE_H = 90;
const WAVE_W = 320;
const WAVE_H = 150;
const VEC_SIZE = 200;
const TICKS = 150; // 10 seconds at 15Hz (66ms ticks)

function makeSyntheticVideoFrame(seed: number): Uint8Array {
  const bytes = new Uint8Array(SAMPLE_W * SAMPLE_H * 4);
  for (let y = 0; y < SAMPLE_H; y += 1) {
    for (let x = 0; x < SAMPLE_W; x += 1) {
      const idx = (y * SAMPLE_W + x) * 4;
      bytes[idx] = (x * 3 + seed * 7) & 255;
      bytes[idx + 1] = (y * 5 + seed * 11) & 255;
      bytes[idx + 2] = ((x + y) * 2 + seed * 13) & 255;
      bytes[idx + 3] = 255;
    }
  }
  return bytes;
}

function makeGraticule(w: number, h: number): Uint32Array {
  return new Uint32Array(w * h);
}

function createBenchMockGL(srcFrame: Uint8Array): WebGLScopeReadbackContext {
  const noop = () => {};
  let boundPbo: Uint8Array | null = null;
  return {
    FRAMEBUFFER: 0x8d40,
    COLOR_ATTACHMENT0: 0x8ce0,
    FRAMEBUFFER_COMPLETE: 0x8cd5,
    TEXTURE_2D: 0x0de1,
    TEXTURE0: 0x84c0,
    TEXTURE_MIN_FILTER: 0x2801,
    TEXTURE_MAG_FILTER: 0x2800,
    TEXTURE_WRAP_S: 0x2802,
    TEXTURE_WRAP_T: 0x2803,
    LINEAR: 0x2601,
    CLAMP_TO_EDGE: 0x812f,
    RGBA: 0x1908,
    UNSIGNED_BYTE: 0x1401,
    COLOR_BUFFER_BIT: 0x4000,
    BLEND: 0x0be2,
    SRC_ALPHA: 0x0302,
    ONE_MINUS_SRC_ALPHA: 0x0303,
    PIXEL_PACK_BUFFER: 0x88eb,
    STREAM_READ: 0x88e1,
    SYNC_GPU_COMMANDS_COMPLETE: 0x9117,
    ALREADY_SIGNALED: 0x911a,
    CONDITION_SATISFIED: 0x911c,
    TIMEOUT_EXPIRED: 0x911b,
    WAIT_FAILED: 0x911d,
    createFramebuffer: () => ({} as WebGLFramebuffer),
    bindFramebuffer: noop,
    framebufferTexture2D: noop,
    checkFramebufferStatus: () => 0x8cd5,
    deleteFramebuffer: noop,
    createTexture: () => ({} as WebGLTexture),
    activeTexture: noop,
    bindTexture: noop,
    texParameteri: noop,
    texImage2D: noop,
    deleteTexture: noop,
    createBuffer: () => new Uint8Array(SAMPLE_W * SAMPLE_H * 4) as unknown as WebGLBuffer,
    bindBuffer: (_target, buf) => {
      boundPbo = buf as unknown as Uint8Array | null;
    },
    bufferData: noop,
    deleteBuffer: noop,
    viewport: noop,
    clearColor: noop,
    clear: noop,
    enable: noop,
    blendFunc: noop,
    readPixels: () => {
      if (boundPbo) boundPbo.set(srcFrame);
    },
    fenceSync: () => ({} as WebGLSync),
    clientWaitSync: () => 0x911a,
    deleteSync: noop,
    flush: noop,
    getBufferSubData: (_target, _offset, dst) => {
      if (!boundPbo) return;
      new Uint8Array(dst.buffer, dst.byteOffset, dst.byteLength).set(boundPbo);
    },
  };
}

/**
 * Simulates main-thread postMessage dispatch overhead only (worker thread runs
 * rasterization off the main thread in parallel).
 */
class MainThreadOnlyWorkerStub implements ScopeWorkerLike {
  onmessage: ((ev: MessageEvent<ScopeWorkerRenderedResponse>) => void) | null = null;
  onerror: ((ev: ErrorEvent) => void) | null = null;
  private waveBuf = new ArrayBuffer(WAVE_W * WAVE_H * 4);
  private vecBuf = new ArrayBuffer(VEC_SIZE * VEC_SIZE * 4);

  postMessage(message: ScopeWorkerRequest): void {
    if (message.type !== "frame") return;
    const waveOut = message.waveformOutBuffer ?? this.waveBuf;
    const vecOut = message.vectorscopeOutBuffer ?? this.vecBuf;
    this.onmessage?.({
      data: {
        type: "rendered",
        generation: message.generation,
        seq: message.seq,
        waveformWidth: WAVE_W,
        waveformHeight: WAVE_H,
        waveformBuffer: waveOut,
        vectorscopeSize: VEC_SIZE,
        vectorscopeBuffer: vecOut,
        frameBuffer: message.frameBuffer,
      },
    } as MessageEvent<ScopeWorkerRenderedResponse>);
  }

  terminate(): void {}
}

function runBaseline(frames: Uint8Array[]): { totalMs: number; avgTickMs: number } {
  const waveBase32 = makeGraticule(WAVE_W, WAVE_H);
  const vecBase32 = makeGraticule(VEC_SIZE, VEC_SIZE);
  const waveOut = new Uint8ClampedArray(WAVE_W * WAVE_H * 4);
  const waveOut32 = new Uint32Array(waveOut.buffer);
  const vecOut = new Uint8ClampedArray(VEC_SIZE * VEC_SIZE * 4);
  const vecOut32 = new Uint32Array(vecOut.buffer);

  // Warmup
  const warm: SampledPixelFrame = {
    width: SAMPLE_W,
    height: SAMPLE_H,
    data: new Uint8ClampedArray(frames[0]),
  };
  rasterizeWaveformFrame(waveOut, WAVE_W, WAVE_H, warm);
  rasterizeVectorscopeFrame(vecOut, VEC_SIZE, warm);

  const start = performance.now();
  for (let i = 0; i < TICKS; i += 1) {
    const sampled: SampledPixelFrame = {
      width: SAMPLE_W,
      height: SAMPLE_H,
      data: new Uint8ClampedArray(frames[i % frames.length]),
    };
    waveOut32.set(waveBase32);
    rasterizeWaveformFrame(waveOut, WAVE_W, WAVE_H, sampled);
    vecOut32.set(vecBase32);
    rasterizeVectorscopeFrame(vecOut, VEC_SIZE, sampled);
  }
  const totalMs = performance.now() - start;
  return { totalMs, avgTickMs: totalMs / TICKS };
}

function runAsyncMainThread(frames: Uint8Array[]): {
  totalMs: number;
  avgTickMs: number;
  delivered: number;
} {
  const gl = createBenchMockGL(frames[0]);
  const readback = new WebGLScopeReadbackController(gl);
  const waveBase32 = makeGraticule(WAVE_W, WAVE_H);
  const vecBase32 = makeGraticule(VEC_SIZE, VEC_SIZE);
  let delivered = 0;

  const client = new ScopeRasterizerWorkerClient({
    createWorker: () => new MainThreadOnlyWorkerStub(),
    onRendered: () => {
      delivered += 1;
    },
  });
  client.configureGraticules(WAVE_W, WAVE_H, waveBase32, VEC_SIZE, vecBase32);

  // Warmup
  readback.capture(() => {}, { width: 1280, height: 720 });
  const warmFrame = readback.poll();
  if (warmFrame) client.submitFrame(warmFrame);
  delivered = 0;

  const start = performance.now();
  for (let i = 0; i < TICKS; i += 1) {
    readback.capture(() => {}, { width: 1280, height: 720 });
    const frame = readback.poll();
    if (frame) {
      client.submitFrame(frame);
    }
  }
  const totalMs = performance.now() - start;
  readback.dispose();
  client.dispose();
  return { totalMs, avgTickMs: totalMs / TICKS, delivered };
}

function main() {
  const sampleFrames = Array.from({ length: 8 }, (_, idx) =>
    makeSyntheticVideoFrame(idx + 1),
  );
  const baseline = runBaseline(sampleFrames);
  const asyncMain = runAsyncMainThread(sampleFrames);
  const reductionPct =
    ((baseline.avgTickMs - asyncMain.avgTickMs) / Math.max(0.0001, baseline.avgTickMs)) *
    100;

  console.log(
    `=== Broadcast Scopes Main-Thread CPU Benchmark (${TICKS} ticks @ 66ms / 160x90) ===`,
  );
  console.table({
    "Baseline (sync rasterize on main thread)": {
      ticks: TICKS,
      totalMs: Number(baseline.totalMs.toFixed(2)),
      avgTickMs: Number(baseline.avgTickMs.toFixed(3)),
    },
    "Post-fix (async PBO + Worker main-thread work)": {
      ticks: TICKS,
      totalMs: Number(asyncMain.totalMs.toFixed(2)),
      avgTickMs: Number(asyncMain.avgTickMs.toFixed(3)),
      delivered: asyncMain.delivered,
    },
  });
  console.log(`Main-thread CPU time reduction per 66ms tick: ${reductionPct.toFixed(1)}%`);

  assert.equal(asyncMain.delivered, TICKS, "Expected all ticks delivered through worker client");
  assert.ok(
    asyncMain.avgTickMs < baseline.avgTickMs,
    `Expected async main-thread work (${asyncMain.avgTickMs.toFixed(3)}ms) to be faster than baseline (${baseline.avgTickMs.toFixed(3)}ms)`,
  );
}

main();
