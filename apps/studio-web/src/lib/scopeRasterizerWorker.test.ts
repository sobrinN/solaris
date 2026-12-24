import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  rasterizeVectorscopeFrame,
  rasterizeWaveformFrame,
  type SampledPixelFrame,
} from "./scopeRasterizer.ts";
import {
  ScopeRasterizerWorkerClient,
  ScopeRasterizerWorkerEngine,
  type ScopeWorkerLike,
  type ScopeWorkerRenderedFrame,
  type ScopeWorkerRenderedResponse,
  type ScopeWorkerRequest,
} from "./scopeRasterizerWorkerCore.ts";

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

function makeSeededGraticule(width: number, height: number): Uint32Array {
  const bytes = new Uint8ClampedArray(width * height * 4);
  // Seed representative graticule pixels
  for (let y = 0; y < height; y += 25) {
    for (let x = 0; x < width; x += 10) {
      const idx = (y * width + x) * 4;
      bytes[idx] = 247;
      bytes[idx + 1] = 245;
      bytes[idx + 2] = 239;
      bytes[idx + 3] = 64;
    }
  }
  return new Uint32Array(bytes.buffer);
}

class MockScopeWorker implements ScopeWorkerLike {
  onmessage: ((ev: MessageEvent<ScopeWorkerRenderedResponse>) => void) | null = null;
  onerror: ((ev: ErrorEvent) => void) | null = null;
  onmessageerror: ((ev: MessageEvent) => void) | null = null;

  private readonly engine = new ScopeRasterizerWorkerEngine();
  readonly postedMessages: Array<{
    message: ScopeWorkerRequest;
    transferCount: number;
  }> = [];
  readonly pendingResponses: ScopeWorkerRenderedResponse[] = [];
  terminated = false;
  deferDelivery = false;

  postMessage(message: ScopeWorkerRequest, transfer?: Transferable[]): void {
    this.postedMessages.push({
      message,
      transferCount: transfer?.length ?? 0,
    });
    const result = this.engine.handleMessage(message);
    if (!result) return;
    if (this.deferDelivery) {
      this.pendingResponses.push(result.response);
    } else {
      this.onmessage?.({ data: result.response } as MessageEvent<ScopeWorkerRenderedResponse>);
    }
  }

  flushNext(): void {
    const next = this.pendingResponses.shift();
    if (next) {
      this.onmessage?.({ data: next } as MessageEvent<ScopeWorkerRenderedResponse>);
    }
  }

  triggerError(): void {
    this.onerror?.(new Error("Simulated worker crash") as unknown as ErrorEvent);
  }

  terminate(): void {
    this.terminated = true;
  }
}

describe("ScopeRasterizerWorkerEngine & ScopeRasterizerWorkerClient", () => {
  it("matches rasterizeWaveformFrame and rasterizeVectorscopeFrame byte-for-byte for highlight, mid-gray, and primary colors", () => {
    const waveW = 320;
    const waveH = 150;
    const vecSize = 200;
    const waveBase32 = makeSeededGraticule(waveW, waveH);
    const vecBase32 = makeSeededGraticule(vecSize, vecSize);

    const mockWorker = new MockScopeWorker();
    const renderedFrames: ScopeWorkerRenderedFrame[] = [];
    const client = new ScopeRasterizerWorkerClient({
      createWorker: () => mockWorker,
      onRendered: (frame) => renderedFrames.push(frame),
    });

    assert.equal(
      client.configureGraticules(waveW, waveH, waveBase32, vecSize, vecBase32),
      true,
    );

    const testInputs: Array<[string, [number, number, number]]> = [
      ["solid highlight", [255, 255, 255]],
      ["mid-gray", [128, 128, 128]],
      ["pure red", [255, 0, 0]],
      ["pure green", [0, 255, 0]],
      ["pure blue", [0, 0, 255]],
    ];

    for (const [label, [r, g, b]] of testInputs) {
      renderedFrames.length = 0;

      // Reference main-thread rasterization
      const refFrame = makeSolidFrame(160, 90, r, g, b);
      const refWaveBuf = new Uint8ClampedArray(waveW * waveH * 4);
      new Uint32Array(refWaveBuf.buffer).set(waveBase32);
      rasterizeWaveformFrame(refWaveBuf, waveW, waveH, refFrame);

      const refVecBuf = new Uint8ClampedArray(vecSize * vecSize * 4);
      new Uint32Array(refVecBuf.buffer).set(vecBase32);
      rasterizeVectorscopeFrame(refVecBuf, vecSize, refFrame);

      // Worker rasterization
      const workerFrame = makeSolidFrame(160, 90, r, g, b);
      assert.equal(client.submitFrame(workerFrame), "queued");
      assert.equal(renderedFrames.length, 1, `Expected worker output for ${label}`);

      assert.deepEqual(
        renderedFrames[0].waveformPixels,
        refWaveBuf,
        `Waveform pixels must match byte-for-byte for ${label}`,
      );
      assert.deepEqual(
        renderedFrames[0].vectorscopePixels,
        refVecBuf,
        `Vectorscope pixels must match byte-for-byte for ${label}`,
      );
    }

    client.dispose();
    assert.equal(mockWorker.terminated, true);
  });

  it("drops stale frames while in-flight, recycles output ArrayBuffers, and respects generation invalidation", () => {
    const waveW = 320;
    const waveH = 150;
    const vecSize = 200;
    const waveBase32 = makeSeededGraticule(waveW, waveH);
    const vecBase32 = makeSeededGraticule(vecSize, vecSize);

    const mockWorker = new MockScopeWorker();
    mockWorker.deferDelivery = true;

    const renderedWaveBuffers: ArrayBuffer[] = [];
    const renderedVecBuffers: ArrayBuffer[] = [];

    const client = new ScopeRasterizerWorkerClient({
      createWorker: () => mockWorker,
      onRendered: (frame) => {
        renderedWaveBuffers.push(frame.waveformPixels.buffer as ArrayBuffer);
        renderedVecBuffers.push(frame.vectorscopePixels.buffer as ArrayBuffer);
      },
    });

    client.configureGraticules(waveW, waveH, waveBase32, vecSize, vecBase32);

    // Frame 1 queued
    assert.equal(client.submitFrame(makeSolidFrame(160, 90, 200, 100, 50)), "queued");
    assert.equal(client.isInFlight(), true);

    // Frame 2 arrives while Frame 1 is still in flight -> dropped
    assert.equal(client.submitFrame(makeSolidFrame(160, 90, 50, 100, 200)), "dropped");
    assert.equal(client.getDroppedFrames(), 1);

    // Deliver Frame 1 -> buffers recycled
    mockWorker.flushNext();
    assert.equal(client.isInFlight(), false);
    assert.equal(renderedWaveBuffers.length, 1);

    // Frame 3 reuses the exact recycled waveform and vectorscope ArrayBuffers
    assert.equal(client.submitFrame(makeSolidFrame(160, 90, 10, 200, 10)), "queued");
    const frame3Post = mockWorker.postedMessages[mockWorker.postedMessages.length - 1];
    assert.equal(frame3Post.message.type, "frame");
    assert.equal(frame3Post.transferCount, 3); // frameBuffer + recycled wave + recycled vec
    mockWorker.flushNext();
    assert.equal(renderedWaveBuffers.length, 2);
    assert.strictEqual(renderedWaveBuffers[1], renderedWaveBuffers[0]);
    assert.strictEqual(renderedVecBuffers[1], renderedVecBuffers[0]);

    // Frame 4 queued, then invalidated (e.g. drawPixelFrame(null)) before completion -> not painted
    assert.equal(client.submitFrame(makeSolidFrame(160, 90, 255, 255, 0)), "queued");
    client.invalidatePending();
    mockWorker.flushNext();
    assert.equal(renderedWaveBuffers.length, 2);

    client.dispose();
  });

  it("falls back cleanly when Worker is unavailable or errors at runtime", () => {
    const fallbackClient = new ScopeRasterizerWorkerClient({
      createWorker: () => null,
      onRendered: () => {},
    });
    assert.equal(
      fallbackClient.configureGraticules(
        320,
        150,
        makeSeededGraticule(320, 150),
        200,
        makeSeededGraticule(200, 200),
      ),
      false,
    );
    assert.equal(fallbackClient.isAvailable(), false);
    assert.equal(
      fallbackClient.submitFrame(makeSolidFrame(160, 90, 128, 128, 128)),
      "fallback",
    );

    // Runtime worker error triggers fallback & terminates worker
    const mockWorker = new MockScopeWorker();
    let fallbackNotified = 0;
    const errorClient = new ScopeRasterizerWorkerClient({
      createWorker: () => mockWorker,
      onRendered: () => {},
      onFallback: () => {
        fallbackNotified += 1;
      },
    });
    assert.equal(
      errorClient.configureGraticules(
        320,
        150,
        makeSeededGraticule(320, 150),
        200,
        makeSeededGraticule(200, 200),
      ),
      true,
    );
    mockWorker.triggerError();
    assert.equal(errorClient.isAvailable(), false);
    assert.equal(mockWorker.terminated, true);
    assert.equal(fallbackNotified, 1);
    assert.equal(
      errorClient.submitFrame(makeSolidFrame(160, 90, 128, 128, 128)),
      "fallback",
    );
  });
});
