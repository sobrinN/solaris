import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  WebGLScopeReadbackController,
  flipRowsBottomUpToTopDown,
  hasWebGL2PboReadbackSupport,
  type WebGLScopeReadbackContext,
} from "./webglScopeReadback.ts";

interface MockSyncHandle {
  id: number;
  pboId: number;
  deleted: boolean;
}

interface MockPboHandle {
  id: number;
  bytes: Uint8Array;
  deleted: boolean;
}

function createMockWebGL2Context(options?: {
  fbStatus?: number;
  syncStatuses?: number[];
  throwOnReadPixels?: boolean;
}) {
  const glConsts = {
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
  };

  let nextId = 1;
  let boundFbo: unknown = null;
  let boundPbo: MockPboHandle | null = null;
  let nextFramebufferPixels: Uint8Array = new Uint8Array(0);
  const statusQueue = [...(options?.syncStatuses ?? [])];

  const calls: {
    readPixels: Array<{ width: number; height: number; dstOffset: number; pboId: number | null }>;
    clientWaitSync: Array<{ flags: number; timeout: number }>;
    flushCount: number;
    deleteSyncCount: number;
    deleteBufferCount: number;
    deleteFramebufferCount: number;
    deleteTextureCount: number;
    viewports: Array<[number, number, number, number]>;
    totalGlCallsAfterReset: number;
  } = {
    readPixels: [],
    clientWaitSync: [],
    flushCount: 0,
    deleteSyncCount: 0,
    deleteBufferCount: 0,
    deleteFramebufferCount: 0,
    deleteTextureCount: 0,
    viewports: [],
    totalGlCallsAfterReset: 0,
  };

  let trackAfterReset = false;
  const noteCall = () => {
    if (trackAfterReset) calls.totalGlCallsAfterReset += 1;
  };

  const gl: WebGLScopeReadbackContext = {
    ...glConsts,
    createFramebuffer: () => {
      noteCall();
      return { id: nextId++ } as unknown as WebGLFramebuffer;
    },
    bindFramebuffer: (_target, fb) => {
      noteCall();
      boundFbo = fb;
    },
    framebufferTexture2D: () => {
      noteCall();
    },
    checkFramebufferStatus: () => {
      noteCall();
      return options?.fbStatus ?? glConsts.FRAMEBUFFER_COMPLETE;
    },
    deleteFramebuffer: () => {
      noteCall();
      calls.deleteFramebufferCount += 1;
    },
    createTexture: () => {
      noteCall();
      return { id: nextId++ } as unknown as WebGLTexture;
    },
    activeTexture: () => {
      noteCall();
    },
    bindTexture: () => {
      noteCall();
    },
    texParameteri: () => {
      noteCall();
    },
    texImage2D: () => {
      noteCall();
    },
    deleteTexture: () => {
      noteCall();
      calls.deleteTextureCount += 1;
    },
    createBuffer: () => {
      noteCall();
      return { id: nextId++, bytes: new Uint8Array(0), deleted: false } as unknown as WebGLBuffer;
    },
    bindBuffer: (target, buffer) => {
      noteCall();
      if (target === glConsts.PIXEL_PACK_BUFFER) {
        boundPbo = buffer as unknown as MockPboHandle | null;
      }
    },
    bufferData: (target, size) => {
      noteCall();
      if (target === glConsts.PIXEL_PACK_BUFFER && boundPbo) {
        boundPbo.bytes = new Uint8Array(size);
      }
    },
    deleteBuffer: (buffer) => {
      noteCall();
      if (buffer) {
        (buffer as unknown as MockPboHandle).deleted = true;
        calls.deleteBufferCount += 1;
      }
    },
    viewport: (x, y, w, h) => {
      noteCall();
      calls.viewports.push([x, y, w, h]);
    },
    clearColor: () => {
      noteCall();
    },
    clear: () => {
      noteCall();
    },
    enable: () => {
      noteCall();
    },
    blendFunc: () => {
      noteCall();
    },
    readPixels: (_x, _y, width, height, _format, _type, dstOffset) => {
      noteCall();
      if (options?.throwOnReadPixels) {
        throw new Error("Simulated driver readPixels failure");
      }
      assert.ok(boundFbo !== null, "readPixels must read from the offscreen FBO");
      assert.ok(boundPbo !== null, "readPixels must target a bound PIXEL_PACK_BUFFER");
      calls.readPixels.push({ width, height, dstOffset, pboId: boundPbo.id });
      if (nextFramebufferPixels.length === boundPbo.bytes.length) {
        boundPbo.bytes.set(nextFramebufferPixels);
      }
    },
    fenceSync: () => {
      noteCall();
      return {
        id: nextId++,
        pboId: boundPbo?.id ?? 0,
        deleted: false,
      } as unknown as WebGLSync;
    },
    clientWaitSync: (_sync, flags, timeout) => {
      noteCall();
      calls.clientWaitSync.push({ flags, timeout });
      return statusQueue.length > 0
        ? statusQueue.shift()!
        : glConsts.CONDITION_SATISFIED;
    },
    deleteSync: (sync) => {
      noteCall();
      if (sync) {
        (sync as unknown as MockSyncHandle).deleted = true;
        calls.deleteSyncCount += 1;
      }
    },
    flush: () => {
      noteCall();
      calls.flushCount += 1;
    },
    getBufferSubData: (_target, srcOffset, dstBuffer) => {
      noteCall();
      assert.ok(boundPbo !== null, "getBufferSubData must read from a bound PBO");
      const dst = new Uint8Array(
        dstBuffer.buffer,
        dstBuffer.byteOffset,
        dstBuffer.byteLength,
      );
      dst.set(boundPbo.bytes.subarray(srcOffset, srcOffset + dst.length));
    },
  };

  return {
    gl,
    consts: glConsts,
    calls,
    setFramebufferPixels(bytes: Uint8Array) {
      nextFramebufferPixels = bytes;
    },
    pushSyncStatus(...statuses: number[]) {
      statusQueue.push(...statuses);
    },
    startTrackingAfterReset() {
      trackAfterReset = true;
      calls.totalGlCallsAfterReset = 0;
    },
  };
}

describe("WebGLScopeReadbackController", () => {
  it("detects missing WebGL2 APIs (WebGL1 fallback) without throwing", () => {
    assert.equal(hasWebGL2PboReadbackSupport(null), false);
    assert.equal(hasWebGL2PboReadbackSupport({}), false);

    // WebGL1-like context missing fenceSync / getBufferSubData
    const webgl1Like = { createFramebuffer: () => ({}) };
    const ctrl = new WebGLScopeReadbackController(webgl1Like);
    assert.equal(ctrl.isSupported(), false);
    assert.equal(ctrl.capture(() => {}, { width: 1280, height: 720 }), false);
    assert.equal(ctrl.poll(), null);
  });

  it("issues PBO readPixels with offset 0, polls clientWaitSync with timeout 0, and flips rows top-down", () => {
    const mock = createMockWebGL2Context({
      syncStatuses: [0x911b, 0x911c], // TIMEOUT_EXPIRED then CONDITION_SATISFIED
    });
    const ctrl = new WebGLScopeReadbackController(mock.gl, {
      width: 4,
      height: 2,
      ringSize: 2,
    });
    assert.equal(ctrl.isSupported(), true);

    // Bottom-up WebGL framebuffer: row 0 = bottom (blue), row 1 = top (red)
    const bottomUp = new Uint8Array(4 * 2 * 4);
    for (let x = 0; x < 4; x++) {
      // Bottom row (y=0 in WebGL) -> blue
      bottomUp[x * 4 + 0] = 0;
      bottomUp[x * 4 + 1] = 0;
      bottomUp[x * 4 + 2] = 255;
      bottomUp[x * 4 + 3] = 255;
      // Top row (y=1 in WebGL) -> red
      const topIdx = (4 + x) * 4;
      bottomUp[topIdx + 0] = 255;
      bottomUp[topIdx + 1] = 0;
      bottomUp[topIdx + 2] = 0;
      bottomUp[topIdx + 3] = 255;
    }
    mock.setFramebufferPixels(bottomUp);

    let sceneRendered = 0;
    const queued = ctrl.capture(
      () => {
        sceneRendered += 1;
      },
      { width: 1280, height: 720 },
    );
    assert.equal(queued, true);
    assert.equal(sceneRendered, 1);
    assert.equal(ctrl.hasPending(), true);
    assert.equal(mock.calls.readPixels.length, 1);
    assert.equal(mock.calls.readPixels[0].dstOffset, 0);
    assert.equal(mock.calls.readPixels[0].width, 4);
    assert.equal(mock.calls.readPixels[0].height, 2);
    assert.equal(mock.calls.flushCount, 1);
    // Viewport set to 4x2 then restored to 1280x720
    assert.deepEqual(mock.calls.viewports[0], [0, 0, 4, 2]);
    assert.deepEqual(mock.calls.viewports[1], [0, 0, 1280, 720]);

    // First poll: TIMEOUT_EXPIRED -> returns null without blocking
    assert.equal(ctrl.poll(), null);
    assert.equal(ctrl.hasPending(), true);
    assert.deepEqual(mock.calls.clientWaitSync[0], { flags: 0, timeout: 0 });

    // Second poll: CONDITION_SATISFIED -> delivers top-down RGBA bytes and deletes sync
    const frame = ctrl.poll();
    assert.ok(frame !== null);
    assert.equal(frame.width, 4);
    assert.equal(frame.height, 2);
    assert.equal(ctrl.hasPending(), false);
    assert.deepEqual(mock.calls.clientWaitSync[1], { flags: 0, timeout: 0 });
    assert.equal(mock.calls.deleteSyncCount, 1);

    // Top row (y=0 in top-down ImageData) must be red; bottom row (y=1) must be blue
    assert.equal(frame.data[0], 255);
    assert.equal(frame.data[1], 0);
    assert.equal(frame.data[2], 0);
    const bottomRowStart = 4 * 4;
    assert.equal(frame.data[bottomRowStart + 0], 0);
    assert.equal(frame.data[bottomRowStart + 1], 0);
    assert.equal(frame.data[bottomRowStart + 2], 255);

    ctrl.dispose();
    assert.equal(mock.calls.deleteBufferCount, 2);
    assert.equal(mock.calls.deleteFramebufferCount, 1);
    assert.equal(mock.calls.deleteTextureCount, 1);
  });

  it("skips capture when PBO ring is full and returns newest completed frame when multiple fences signal", () => {
    const mock = createMockWebGL2Context();
    const ctrl = new WebGLScopeReadbackController(mock.gl, {
      width: 2,
      height: 2,
      ringSize: 2,
    });

    const frameA = new Uint8Array(16).fill(10);
    const frameB = new Uint8Array(16).fill(220);

    mock.setFramebufferPixels(frameA);
    assert.equal(ctrl.capture(() => {}, { width: 100, height: 100 }), true);
    mock.setFramebufferPixels(frameB);
    assert.equal(ctrl.capture(() => {}, { width: 100, height: 100 }), true);
    // Ring of size 2 is full -> third capture skipped
    assert.equal(ctrl.capture(() => {}, { width: 100, height: 100 }), false);

    mock.pushSyncStatus(mock.consts.ALREADY_SIGNALED, mock.consts.CONDITION_SATISFIED);
    const delivered = ctrl.poll();
    assert.ok(delivered !== null);
    assert.equal(delivered.data[0], 220);
    assert.equal(ctrl.hasPending(), false);
    assert.equal(mock.calls.deleteSyncCount, 2);
  });

  it("falls back cleanly and disposes resources on WAIT_FAILED or exceeded fence budget", () => {
    // 1. WAIT_FAILED
    const mockFail = createMockWebGL2Context({ syncStatuses: [0x911d] });
    const ctrlFail = new WebGLScopeReadbackController(mockFail.gl, {
      width: 4,
      height: 2,
      ringSize: 2,
    });
    assert.equal(ctrlFail.capture(() => {}, { width: 100, height: 100 }), true);
    assert.equal(ctrlFail.poll(), null);
    assert.equal(ctrlFail.isSupported(), false);
    assert.equal(ctrlFail.hasPending(), false);
    assert.equal(mockFail.calls.deleteSyncCount, 1);
    assert.equal(mockFail.calls.deleteBufferCount, 2);
    assert.equal(mockFail.calls.deleteFramebufferCount, 1);

    // 2. Fence timeout budget exceeded
    const mockTimeout = createMockWebGL2Context({
      syncStatuses: [0x911b, 0x911b, 0x911b, 0x911b],
    });
    const ctrlTimeout = new WebGLScopeReadbackController(mockTimeout.gl, {
      width: 4,
      height: 2,
      ringSize: 2,
      maxPendingFrames: 2,
    });
    assert.equal(ctrlTimeout.capture(() => {}, { width: 100, height: 100 }), true);
    assert.equal(ctrlTimeout.poll(), null);
    assert.equal(ctrlTimeout.isSupported(), true);
    assert.equal(ctrlTimeout.poll(), null);
    assert.equal(ctrlTimeout.isSupported(), true);
    assert.equal(ctrlTimeout.poll(), null);
    assert.equal(ctrlTimeout.isSupported(), false);
    assert.equal(mockTimeout.calls.deleteBufferCount, 2);
  });

  it("clears handles without issuing GL calls on webglcontextlost and handles incomplete FBO", () => {
    const mock = createMockWebGL2Context();
    const ctrl = new WebGLScopeReadbackController(mock.gl, {
      width: 4,
      height: 2,
      ringSize: 2,
    });
    assert.equal(ctrl.capture(() => {}, { width: 100, height: 100 }), true);
    mock.startTrackingAfterReset();
    ctrl.resetOnContextLost();
    assert.equal(ctrl.isSupported(), false);
    assert.equal(ctrl.hasPending(), false);
    assert.equal(mock.calls.totalGlCallsAfterReset, 0);

    // Incomplete FBO triggers immediate fallback
    const mockIncomplete = createMockWebGL2Context({ fbStatus: 0x8cd6 });
    const ctrlIncomplete = new WebGLScopeReadbackController(mockIncomplete.gl);
    assert.equal(ctrlIncomplete.isSupported(), false);
  });

  it("flipRowsBottomUpToTopDown reverses row order accurately", () => {
    const src = new Uint8Array([
      1, 2, 3, 4, 5, 6, 7, 8, // row 0 (bottom)
      9, 10, 11, 12, 13, 14, 15, 16, // row 1 (top)
    ]);
    const dst = new Uint8ClampedArray(16);
    flipRowsBottomUpToTopDown(src, dst, 2, 2);
    assert.deepEqual(
      Array.from(dst),
      [9, 10, 11, 12, 13, 14, 15, 16, 1, 2, 3, 4, 5, 6, 7, 8],
    );
  });
});
