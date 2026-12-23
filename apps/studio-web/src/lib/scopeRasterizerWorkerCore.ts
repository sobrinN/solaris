import {
  rasterizeVectorscopeFrame,
  rasterizeWaveformFrame,
  type SampledPixelFrame,
} from "./scopeRasterizer.ts";

export interface ScopeWorkerInitRequest {
  type: "init";
  waveformWidth: number;
  waveformHeight: number;
  waveformBase: ArrayBuffer;
  vectorscopeSize: number;
  vectorscopeBase: ArrayBuffer;
}

export interface ScopeWorkerFrameRequest {
  type: "frame";
  generation: number;
  seq: number;
  width: number;
  height: number;
  frameBuffer: ArrayBuffer;
  waveformOutBuffer?: ArrayBuffer;
  vectorscopeOutBuffer?: ArrayBuffer;
}

export type ScopeWorkerRequest = ScopeWorkerInitRequest | ScopeWorkerFrameRequest;

export interface ScopeWorkerRenderedResponse {
  type: "rendered";
  generation: number;
  seq: number;
  waveformWidth: number;
  waveformHeight: number;
  waveformBuffer: ArrayBuffer;
  vectorscopeSize: number;
  vectorscopeBuffer: ArrayBuffer;
  frameBuffer: ArrayBuffer;
}

export interface ScopeWorkerEngineResult {
  response: ScopeWorkerRenderedResponse;
  transferables: Transferable[];
}

/**
 * Pure worker-side rasterization engine that holds cached graticule bases and
 * executes `rasterizeWaveformFrame` and `rasterizeVectorscopeFrame` off the
 * main thread with zero-copy transferable output buffer reuse.
 */
export class ScopeRasterizerWorkerEngine {
  private waveformWidth = 0;
  private waveformHeight = 0;
  private waveformBase32: Uint32Array | null = null;
  private vectorscopeSize = 0;
  private vectorscopeBase32: Uint32Array | null = null;

  handleMessage(message: ScopeWorkerRequest): ScopeWorkerEngineResult | null {
    if (message.type === "init") {
      this.waveformWidth = message.waveformWidth;
      this.waveformHeight = message.waveformHeight;
      this.waveformBase32 = new Uint32Array(message.waveformBase);
      this.vectorscopeSize = message.vectorscopeSize;
      this.vectorscopeBase32 = new Uint32Array(message.vectorscopeBase);
      return null;
    }

    if (
      !this.waveformBase32 ||
      !this.vectorscopeBase32 ||
      this.waveformWidth <= 0 ||
      this.waveformHeight <= 0 ||
      this.vectorscopeSize <= 0
    ) {
      return null;
    }

    const waveByteLen = this.waveformWidth * this.waveformHeight * 4;
    const vecByteLen = this.vectorscopeSize * this.vectorscopeSize * 4;

    const waveformBuffer =
      message.waveformOutBuffer && message.waveformOutBuffer.byteLength === waveByteLen
        ? message.waveformOutBuffer
        : new ArrayBuffer(waveByteLen);
    const vectorscopeBuffer =
      message.vectorscopeOutBuffer && message.vectorscopeOutBuffer.byteLength === vecByteLen
        ? message.vectorscopeOutBuffer
        : new ArrayBuffer(vecByteLen);

    const waveOut32 = new Uint32Array(waveformBuffer);
    waveOut32.set(this.waveformBase32);
    const vecOut32 = new Uint32Array(vectorscopeBuffer);
    vecOut32.set(this.vectorscopeBase32);

    const frame: SampledPixelFrame = {
      width: message.width,
      height: message.height,
      data: new Uint8ClampedArray(message.frameBuffer),
    };

    rasterizeWaveformFrame(
      new Uint8ClampedArray(waveformBuffer),
      this.waveformWidth,
      this.waveformHeight,
      frame,
    );
    rasterizeVectorscopeFrame(
      new Uint8ClampedArray(vectorscopeBuffer),
      this.vectorscopeSize,
      frame,
    );

    const response: ScopeWorkerRenderedResponse = {
      type: "rendered",
      generation: message.generation,
      seq: message.seq,
      waveformWidth: this.waveformWidth,
      waveformHeight: this.waveformHeight,
      waveformBuffer,
      vectorscopeSize: this.vectorscopeSize,
      vectorscopeBuffer,
      frameBuffer: message.frameBuffer,
    };

    return {
      response,
      transferables: [waveformBuffer, vectorscopeBuffer, message.frameBuffer],
    };
  }
}

export interface ScopeWorkerLike {
  onmessage: ((ev: MessageEvent<ScopeWorkerRenderedResponse>) => void) | null;
  onerror: ((ev: ErrorEvent) => void) | null;
  onmessageerror?: ((ev: MessageEvent) => void) | null;
  postMessage(message: ScopeWorkerRequest, transfer?: Transferable[]): void;
  terminate(): void;
}

export interface ScopeWorkerRenderedFrame {
  waveformWidth: number;
  waveformHeight: number;
  waveformPixels: Uint8ClampedArray;
  vectorscopeSize: number;
  vectorscopePixels: Uint8ClampedArray;
}

export interface ScopeWorkerClientOptions {
  createWorker: () => ScopeWorkerLike | null;
  onRendered: (frame: ScopeWorkerRenderedFrame) => void;
  onFallback?: () => void;
}

/**
 * Main-thread client managing the BroadcastScopes rasterization Web Worker:
 * - Initializes the worker with cloned graticule base pixel buffers.
 * - Transfers 160x90 RGBA ArrayBuffers with zero-copy transferable semantics.
 * - Drops stale frames when a previous rasterization is still in flight.
 * - Recycles output ArrayBuffers after `putImageData` to eliminate per-frame GC.
 * - Automatically falls back if `Worker` is unavailable or errors at runtime.
 */
export class ScopeRasterizerWorkerClient {
  private readonly createWorker: () => ScopeWorkerLike | null;
  private readonly onRendered: (frame: ScopeWorkerRenderedFrame) => void;
  private readonly onFallback?: () => void;

  private worker: ScopeWorkerLike | null = null;
  private failed = false;
  private disposed = false;
  private initialized = false;
  private inFlight = false;
  private generation = 0;
  private seq = 0;
  private droppedFrames = 0;

  private waveW = 0;
  private waveH = 0;
  private vecSize = 0;
  private recycledWaveBuffer: ArrayBuffer | null = null;
  private recycledVecBuffer: ArrayBuffer | null = null;

  constructor(options: ScopeWorkerClientOptions) {
    this.createWorker = options.createWorker;
    this.onRendered = options.onRendered;
    this.onFallback = options.onFallback;
  }

  isAvailable(): boolean {
    return !this.failed && !this.disposed;
  }

  isInFlight(): boolean {
    return this.inFlight;
  }

  getDroppedFrames(): number {
    return this.droppedFrames;
  }

  private ensureWorker(): ScopeWorkerLike | null {
    if (this.failed || this.disposed) return null;
    if (this.worker) return this.worker;

    try {
      const worker = this.createWorker();
      if (!worker) {
        this.markFailed();
        return null;
      }
      worker.onmessage = (ev) => {
        this.handleWorkerMessage(ev.data);
      };
      worker.onerror = () => {
        this.markFailed();
      };
      if ("onmessageerror" in worker) {
        worker.onmessageerror = () => {
          this.markFailed();
        };
      }
      this.worker = worker;
      return worker;
    } catch {
      this.markFailed();
      return null;
    }
  }

  configureGraticules(
    waveformWidth: number,
    waveformHeight: number,
    waveformBase32: Uint32Array,
    vectorscopeSize: number,
    vectorscopeBase32: Uint32Array,
  ): boolean {
    const worker = this.ensureWorker();
    if (!worker) return false;

    const dimsChanged =
      !this.initialized ||
      this.waveW !== waveformWidth ||
      this.waveH !== waveformHeight ||
      this.vecSize !== vectorscopeSize;
    if (!dimsChanged) return true;

    const waveBaseCopy = waveformBase32.slice().buffer;
    const vecBaseCopy = vectorscopeBase32.slice().buffer;

    try {
      const msg: ScopeWorkerInitRequest = {
        type: "init",
        waveformWidth,
        waveformHeight,
        waveformBase: waveBaseCopy,
        vectorscopeSize,
        vectorscopeBase: vecBaseCopy,
      };
      worker.postMessage(msg, [waveBaseCopy, vecBaseCopy]);
      this.waveW = waveformWidth;
      this.waveH = waveformHeight;
      this.vecSize = vectorscopeSize;
      this.recycledWaveBuffer = null;
      this.recycledVecBuffer = null;
      this.initialized = true;
      return true;
    } catch {
      this.markFailed();
      return false;
    }
  }

  /**
   * Submits a sampled live frame to the worker.
   * Returns `"queued"` if dispatched, `"dropped"` if a previous frame is still
   * in flight (caller should NOT fall back to main thread), or `"fallback"` if
   * the worker is unavailable or errored (caller should rasterize on main thread).
   */
  submitFrame(frame: SampledPixelFrame): "queued" | "dropped" | "fallback" {
    if (!this.isAvailable() || !this.initialized || !this.worker) {
      return "fallback";
    }
    if (this.inFlight) {
      this.droppedFrames += 1;
      return "dropped";
    }

    // Zero-copy transfer when `frame.data` owns its full ArrayBuffer; slice only if sub-view.
    const isFullBuffer =
      frame.data.byteOffset === 0 &&
      frame.data.byteLength === frame.data.buffer.byteLength;
    const frameBuffer = (
      isFullBuffer
        ? frame.data.buffer
        : frame.data.buffer.slice(
            frame.data.byteOffset,
            frame.data.byteOffset + frame.data.byteLength,
          )
    ) as ArrayBuffer;

    const transferables: Transferable[] = [frameBuffer];
    const msg: ScopeWorkerFrameRequest = {
      type: "frame",
      generation: this.generation,
      seq: ++this.seq,
      width: frame.width,
      height: frame.height,
      frameBuffer,
    };

    if (this.recycledWaveBuffer) {
      msg.waveformOutBuffer = this.recycledWaveBuffer;
      transferables.push(this.recycledWaveBuffer);
      this.recycledWaveBuffer = null;
    }
    if (this.recycledVecBuffer) {
      msg.vectorscopeOutBuffer = this.recycledVecBuffer;
      transferables.push(this.recycledVecBuffer);
      this.recycledVecBuffer = null;
    }

    try {
      this.inFlight = true;
      this.worker.postMessage(msg, transferables);
      return "queued";
    } catch {
      this.inFlight = false;
      this.markFailed();
      return "fallback";
    }
  }

  /**
   * Invalidates any in-flight worker result (e.g., when transitioning to a
   * synthetic scope on an empty timeline gap) so it cannot paint over newer state.
   */
  invalidatePending(): void {
    this.generation += 1;
  }

  dispose(): void {
    if (this.disposed) return;
    this.disposed = true;
    this.inFlight = false;
    this.initialized = false;
    this.recycledWaveBuffer = null;
    this.recycledVecBuffer = null;
    if (this.worker) {
      try {
        this.worker.terminate();
      } catch {
        // Ignore termination errors
      }
      this.worker = null;
    }
  }

  private handleWorkerMessage(data: ScopeWorkerRenderedResponse): void {
    if (this.disposed || !data || data.type !== "rendered") return;
    this.inFlight = false;

    const isCurrent =
      data.generation === this.generation &&
      data.waveformWidth === this.waveW &&
      data.waveformHeight === this.waveH &&
      data.vectorscopeSize === this.vecSize;

    if (isCurrent) {
      this.onRendered({
        waveformWidth: data.waveformWidth,
        waveformHeight: data.waveformHeight,
        waveformPixels: new Uint8ClampedArray(data.waveformBuffer),
        vectorscopeSize: data.vectorscopeSize,
        vectorscopePixels: new Uint8ClampedArray(data.vectorscopeBuffer),
      });
    }

    // Recycle output buffers back for the next frame (putImageData copies synchronously)
    if (data.waveformBuffer.byteLength === this.waveW * this.waveH * 4) {
      this.recycledWaveBuffer = data.waveformBuffer;
    }
    if (data.vectorscopeBuffer.byteLength === this.vecSize * this.vecSize * 4) {
      this.recycledVecBuffer = data.vectorscopeBuffer;
    }
  }

  private markFailed(): void {
    if (this.failed) return;
    this.failed = true;
    this.inFlight = false;
    this.initialized = false;
    this.recycledWaveBuffer = null;
    this.recycledVecBuffer = null;
    if (this.worker) {
      try {
        this.worker.terminate();
      } catch {
        // Ignore termination errors
      }
      this.worker = null;
    }
    this.onFallback?.();
  }
}
