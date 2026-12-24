import type { SampledPixelFrame } from "./scopeRasterizer.ts";

export const DEFAULT_SCOPE_SAMPLE_WIDTH = 160;
export const DEFAULT_SCOPE_SAMPLE_HEIGHT = 90;
export const DEFAULT_PBO_RING_SIZE = 3;
export const DEFAULT_MAX_PENDING_FRAMES = 12;

/**
 * Minimal subset of WebGL2RenderingContext required for async FBO + PBO +
 * fence-sync scope readbacks. Typed as a structural interface so unit tests
 * can exercise all code paths with a lightweight mocked WebGL2 context.
 */
export interface WebGLScopeReadbackContext {
  readonly FRAMEBUFFER: number;
  readonly COLOR_ATTACHMENT0: number;
  readonly FRAMEBUFFER_COMPLETE: number;
  readonly TEXTURE_2D: number;
  readonly TEXTURE0: number;
  readonly TEXTURE_MIN_FILTER: number;
  readonly TEXTURE_MAG_FILTER: number;
  readonly TEXTURE_WRAP_S: number;
  readonly TEXTURE_WRAP_T: number;
  readonly LINEAR: number;
  readonly CLAMP_TO_EDGE: number;
  readonly RGBA: number;
  readonly UNSIGNED_BYTE: number;
  readonly COLOR_BUFFER_BIT: number;
  readonly BLEND: number;
  readonly SRC_ALPHA: number;
  readonly ONE_MINUS_SRC_ALPHA: number;
  readonly PIXEL_PACK_BUFFER: number;
  readonly STREAM_READ: number;
  readonly SYNC_GPU_COMMANDS_COMPLETE: number;
  readonly ALREADY_SIGNALED: number;
  readonly CONDITION_SATISFIED: number;
  readonly TIMEOUT_EXPIRED: number;
  readonly WAIT_FAILED: number;

  createFramebuffer(): WebGLFramebuffer | null;
  bindFramebuffer(target: number, framebuffer: WebGLFramebuffer | null): void;
  framebufferTexture2D(
    target: number,
    attachment: number,
    textarget: number,
    texture: WebGLTexture | null,
    level: number,
  ): void;
  checkFramebufferStatus(target: number): number;
  deleteFramebuffer(framebuffer: WebGLFramebuffer | null): void;

  createTexture(): WebGLTexture | null;
  activeTexture(texture: number): void;
  bindTexture(target: number, texture: WebGLTexture | null): void;
  texParameteri(target: number, pname: number, param: number): void;
  texImage2D(
    target: number,
    level: number,
    internalformat: number,
    width: number,
    height: number,
    border: number,
    format: number,
    type: number,
    pixels: ArrayBufferView | null,
  ): void;
  deleteTexture(texture: WebGLTexture | null): void;

  createBuffer(): WebGLBuffer | null;
  bindBuffer(target: number, buffer: WebGLBuffer | null): void;
  bufferData(target: number, size: number, usage: number): void;
  deleteBuffer(buffer: WebGLBuffer | null): void;

  viewport(x: number, y: number, width: number, height: number): void;
  clearColor(r: number, g: number, b: number, a: number): void;
  clear(mask: number): void;
  enable(cap: number): void;
  blendFunc(sfactor: number, dfactor: number): void;

  readPixels(
    x: number,
    y: number,
    width: number,
    height: number,
    format: number,
    type: number,
    dstOffset: number,
  ): void;

  fenceSync(condition: number, flags: number): WebGLSync | null;
  clientWaitSync(sync: WebGLSync, flags: number, timeout: number): number;
  deleteSync(sync: WebGLSync | null): void;
  flush(): void;

  getBufferSubData(
    target: number,
    srcByteOffset: number,
    dstBuffer: ArrayBufferView,
    dstOffset?: number,
    length?: number,
  ): void;
}

export interface WebGLScopeReadbackOptions {
  width?: number;
  height?: number;
  ringSize?: number;
  maxPendingFrames?: number;
}

export interface ViewportSize {
  width: number;
  height: number;
}

interface PboSlot {
  pbo: WebGLBuffer;
  sync: WebGLSync | null;
  pendingFrames: number;
}

/**
 * Checks whether a WebGL rendering context exposes all WebGL2 FBO, PBO, and
 * fence-sync APIs required for non-blocking pixel readbacks.
 */
export function hasWebGL2PboReadbackSupport(
  gl: unknown,
): gl is WebGLScopeReadbackContext {
  if (!gl || typeof gl !== "object") return false;
  const ctx = gl as Partial<WebGLScopeReadbackContext>;
  return (
    typeof ctx.createFramebuffer === "function" &&
    typeof ctx.bindFramebuffer === "function" &&
    typeof ctx.framebufferTexture2D === "function" &&
    typeof ctx.checkFramebufferStatus === "function" &&
    typeof ctx.deleteFramebuffer === "function" &&
    typeof ctx.createTexture === "function" &&
    typeof ctx.bindTexture === "function" &&
    typeof ctx.texImage2D === "function" &&
    typeof ctx.deleteTexture === "function" &&
    typeof ctx.createBuffer === "function" &&
    typeof ctx.bindBuffer === "function" &&
    typeof ctx.bufferData === "function" &&
    typeof ctx.deleteBuffer === "function" &&
    typeof ctx.readPixels === "function" &&
    typeof ctx.fenceSync === "function" &&
    typeof ctx.clientWaitSync === "function" &&
    typeof ctx.deleteSync === "function" &&
    typeof ctx.flush === "function" &&
    typeof ctx.getBufferSubData === "function" &&
    typeof ctx.PIXEL_PACK_BUFFER === "number" &&
    typeof ctx.STREAM_READ === "number" &&
    typeof ctx.SYNC_GPU_COMMANDS_COMPLETE === "number" &&
    typeof ctx.ALREADY_SIGNALED === "number" &&
    typeof ctx.CONDITION_SATISFIED === "number" &&
    typeof ctx.TIMEOUT_EXPIRED === "number" &&
    typeof ctx.WAIT_FAILED === "number"
  );
}

/**
 * Flips a bottom-up WebGL RGBA pixel buffer into top-down row order so
 * coordinates match 2D canvas `ImageData` and `scopeRasterizer.ts`.
 */
export function flipRowsBottomUpToTopDown(
  src: Uint8Array,
  dst: Uint8ClampedArray,
  width: number,
  height: number,
): void {
  const rowBytes = width * 4;
  for (let y = 0; y < height; y += 1) {
    const srcOffset = (height - 1 - y) * rowBytes;
    const dstOffset = y * rowBytes;
    dst.set(src.subarray(srcOffset, srcOffset + rowBytes), dstOffset);
  }
}

/**
 * Non-blocking WebGL2 scope pixel readback controller using an offscreen
 * 160x90 FBO, a small ring of PIXEL_PACK_BUFFER objects, and zero-timeout
 * fence sync polling. Automatically disables itself on unsupported contexts,
 * `WAIT_FAILED`, fence timeouts, or driver exceptions so callers can fall back
 * cleanly to the 2D canvas sampling path.
 */
export class WebGLScopeReadbackController {
  readonly width: number;
  readonly height: number;
  readonly byteLength: number;
  private readonly ringSize: number;
  private readonly maxPendingFrames: number;
  private readonly gl: WebGLScopeReadbackContext | null;

  private fbo: WebGLFramebuffer | null = null;
  private colorTex: WebGLTexture | null = null;
  private slots: PboSlot[] = [];
  private pendingQueue: number[] = [];
  private nextSlotIdx = 0;
  private readonly stagingBytes: Uint8Array;
  private supported = false;
  private disposed = false;

  constructor(gl: unknown, options: WebGLScopeReadbackOptions = {}) {
    this.width = Math.max(1, Math.floor(options.width ?? DEFAULT_SCOPE_SAMPLE_WIDTH));
    this.height = Math.max(1, Math.floor(options.height ?? DEFAULT_SCOPE_SAMPLE_HEIGHT));
    this.byteLength = this.width * this.height * 4;
    this.ringSize = Math.max(2, Math.min(3, Math.floor(options.ringSize ?? DEFAULT_PBO_RING_SIZE)));
    this.maxPendingFrames = Math.max(
      1,
      Math.floor(options.maxPendingFrames ?? DEFAULT_MAX_PENDING_FRAMES),
    );
    this.stagingBytes = new Uint8Array(this.byteLength);

    if (!hasWebGL2PboReadbackSupport(gl)) {
      this.gl = null;
      this.supported = false;
      return;
    }

    this.gl = gl;
    this.initResources();
  }

  private initResources(): void {
    const gl = this.gl;
    if (!gl) return;

    try {
      const fbo = gl.createFramebuffer();
      const colorTex = gl.createTexture();
      if (!fbo || !colorTex) {
        if (fbo) gl.deleteFramebuffer(fbo);
        if (colorTex) gl.deleteTexture(colorTex);
        this.supported = false;
        return;
      }

      gl.activeTexture(gl.TEXTURE0);
      gl.bindTexture(gl.TEXTURE_2D, colorTex);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.LINEAR);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
      gl.texImage2D(
        gl.TEXTURE_2D,
        0,
        gl.RGBA,
        this.width,
        this.height,
        0,
        gl.RGBA,
        gl.UNSIGNED_BYTE,
        null,
      );

      gl.bindFramebuffer(gl.FRAMEBUFFER, fbo);
      gl.framebufferTexture2D(
        gl.FRAMEBUFFER,
        gl.COLOR_ATTACHMENT0,
        gl.TEXTURE_2D,
        colorTex,
        0,
      );

      const fbStatus = gl.checkFramebufferStatus(gl.FRAMEBUFFER);
      gl.bindFramebuffer(gl.FRAMEBUFFER, null);
      gl.bindTexture(gl.TEXTURE_2D, null);

      if (fbStatus !== gl.FRAMEBUFFER_COMPLETE) {
        gl.deleteFramebuffer(fbo);
        gl.deleteTexture(colorTex);
        this.supported = false;
        return;
      }

      const slots: PboSlot[] = [];
      for (let i = 0; i < this.ringSize; i += 1) {
        const pbo = gl.createBuffer();
        if (!pbo) {
          for (const created of slots) {
            gl.deleteBuffer(created.pbo);
          }
          gl.deleteFramebuffer(fbo);
          gl.deleteTexture(colorTex);
          this.supported = false;
          return;
        }
        gl.bindBuffer(gl.PIXEL_PACK_BUFFER, pbo);
        gl.bufferData(gl.PIXEL_PACK_BUFFER, this.byteLength, gl.STREAM_READ);
        slots.push({ pbo, sync: null, pendingFrames: 0 });
      }
      gl.bindBuffer(gl.PIXEL_PACK_BUFFER, null);

      this.fbo = fbo;
      this.colorTex = colorTex;
      this.slots = slots;
      this.supported = true;
    } catch {
      this.fallbackAndDispose();
    }
  }

  isSupported(): boolean {
    return this.supported && !this.disposed;
  }

  hasPending(): boolean {
    return this.pendingQueue.length > 0;
  }

  /**
   * Renders the active scene directly into the 160x90 offscreen FBO and kicks
   * off a non-blocking PBO `readPixels` + `fenceSync` + `flush`.
   *
   * Returns `true` if a new async readback was queued, or `false` if skipped
   * (ring full) or unavailable (fallback active).
   */
  capture(renderScene: () => void, restoreViewport: ViewportSize): boolean {
    if (!this.isSupported() || !this.gl || !this.fbo) return false;
    if (this.pendingQueue.length >= this.slots.length) {
      return false;
    }

    const gl = this.gl;
    let slotIdx = -1;
    for (let i = 0; i < this.slots.length; i += 1) {
      const candidate = (this.nextSlotIdx + i) % this.slots.length;
      if (this.slots[candidate].sync === null) {
        slotIdx = candidate;
        break;
      }
    }
    if (slotIdx === -1) return false;

    const slot = this.slots[slotIdx];
    try {
      gl.bindFramebuffer(gl.FRAMEBUFFER, this.fbo);
      gl.viewport(0, 0, this.width, this.height);
      gl.clearColor(0.031, 0.016, 0.016, 1.0);
      gl.clear(gl.COLOR_BUFFER_BIT);
      gl.enable(gl.BLEND);
      gl.blendFunc(gl.SRC_ALPHA, gl.ONE_MINUS_SRC_ALPHA);

      renderScene();

      gl.bindBuffer(gl.PIXEL_PACK_BUFFER, slot.pbo);
      gl.readPixels(0, 0, this.width, this.height, gl.RGBA, gl.UNSIGNED_BYTE, 0);
      gl.bindBuffer(gl.PIXEL_PACK_BUFFER, null);
      gl.bindFramebuffer(gl.FRAMEBUFFER, null);
      gl.viewport(
        0,
        0,
        Math.max(1, restoreViewport.width),
        Math.max(1, restoreViewport.height),
      );

      const sync = gl.fenceSync(gl.SYNC_GPU_COMMANDS_COMPLETE, 0);
      if (!sync) {
        this.fallbackAndDispose();
        return false;
      }
      gl.flush();

      slot.sync = sync;
      slot.pendingFrames = 0;
      this.pendingQueue.push(slotIdx);
      this.nextSlotIdx = (slotIdx + 1) % this.slots.length;
      return true;
    } catch {
      try {
        gl.bindBuffer(gl.PIXEL_PACK_BUFFER, null);
        gl.bindFramebuffer(gl.FRAMEBUFFER, null);
        gl.viewport(
          0,
          0,
          Math.max(1, restoreViewport.width),
          Math.max(1, restoreViewport.height),
        );
      } catch {
        // Ignore cleanup errors during fallback
      }
      this.fallbackAndDispose();
      return false;
    }
  }

  /**
   * Non-blocking poll of pending fence syncs using `clientWaitSync(sync, 0, 0)`.
   * Returns the newest completed top-down RGBA frame, or `null` if none ready.
   */
  poll(): SampledPixelFrame | null {
    if (!this.isSupported() || !this.gl || this.pendingQueue.length === 0) {
      return null;
    }

    const gl = this.gl;
    let completedAny = false;

    try {
      while (this.pendingQueue.length > 0) {
        const slotIdx = this.pendingQueue[0];
        const slot = this.slots[slotIdx];
        if (!slot || !slot.sync) {
          this.pendingQueue.shift();
          continue;
        }

        const status = gl.clientWaitSync(slot.sync, 0, 0);
        if (status === gl.ALREADY_SIGNALED || status === gl.CONDITION_SATISFIED) {
          gl.deleteSync(slot.sync);
          slot.sync = null;
          slot.pendingFrames = 0;
          this.pendingQueue.shift();
          // Drain signaled PBO into stagingBytes before reuse so Chromium/ANGLE keeps its readback shadow copy fast
          gl.bindBuffer(gl.PIXEL_PACK_BUFFER, slot.pbo);
          gl.getBufferSubData(gl.PIXEL_PACK_BUFFER, 0, this.stagingBytes);
          gl.bindBuffer(gl.PIXEL_PACK_BUFFER, null);
          completedAny = true;
          continue;
        }

        if (status === gl.WAIT_FAILED) {
          this.fallbackAndDispose();
          return null;
        }

        // TIMEOUT_EXPIRED (or driver-specific non-signaled status)
        slot.pendingFrames += 1;
        if (slot.pendingFrames > this.maxPendingFrames) {
          this.fallbackAndDispose();
          return null;
        }
        break;
      }

      if (!completedAny) {
        return null;
      }

      const topDown = new Uint8ClampedArray(this.byteLength);
      flipRowsBottomUpToTopDown(this.stagingBytes, topDown, this.width, this.height);
      return {
        width: this.width,
        height: this.height,
        data: topDown,
      };
    } catch {
      try {
        gl.bindBuffer(gl.PIXEL_PACK_BUFFER, null);
      } catch {
        // Ignore cleanup errors during fallback
      }
      this.fallbackAndDispose();
      return null;
    }
  }

  /**
   * Clears all tracked WebGL handles without issuing GL delete calls after
   * `webglcontextlost`.
   */
  resetOnContextLost(): void {
    this.fbo = null;
    this.colorTex = null;
    this.slots = [];
    this.pendingQueue = [];
    this.nextSlotIdx = 0;
    this.supported = false;
    this.disposed = true;
  }

  /**
   * Releases all FBO, texture, PBO, and fence sync resources on unmount or
   * runtime fallback.
   */
  dispose(): void {
    if (this.disposed) return;
    this.disposed = true;
    this.supported = false;

    const gl = this.gl;
    if (gl) {
      for (const slot of this.slots) {
        if (slot.sync) {
          try {
            gl.deleteSync(slot.sync);
          } catch {
            // Ignore errors during teardown
          }
          slot.sync = null;
        }
        try {
          gl.deleteBuffer(slot.pbo);
        } catch {
          // Ignore errors during teardown
        }
      }
      if (this.fbo) {
        try {
          gl.deleteFramebuffer(this.fbo);
        } catch {
          // Ignore errors during teardown
        }
      }
      if (this.colorTex) {
        try {
          gl.deleteTexture(this.colorTex);
        } catch {
          // Ignore errors during teardown
        }
      }
    }

    this.fbo = null;
    this.colorTex = null;
    this.slots = [];
    this.pendingQueue = [];
    this.nextSlotIdx = 0;
  }

  private fallbackAndDispose(): void {
    this.dispose();
  }
}
