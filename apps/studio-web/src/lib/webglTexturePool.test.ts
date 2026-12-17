import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  WebGLTexturePool,
  type WebGLTexturePoolContext,
} from "./webglTexturePool.ts";

interface MockTextureHandle {
  readonly id: number;
}

class CountingMockWebGL2Context implements WebGLTexturePoolContext {
  readonly TEXTURE_2D = 0x0de1;
  readonly TEXTURE0 = 0x84c0;
  readonly TEXTURE_MIN_FILTER = 0x2801;
  readonly TEXTURE_MAG_FILTER = 0x2800;
  readonly TEXTURE_WRAP_S = 0x2802;
  readonly TEXTURE_WRAP_T = 0x2803;
  readonly LINEAR = 0x2601;
  readonly CLAMP_TO_EDGE = 0x812f;
  readonly RGBA = 0x1908;
  readonly UNSIGNED_BYTE = 0x1401;

  nextTextureId = 1;
  createTextureCalls = 0;
  bindTextureCalls = 0;
  texParameteriCalls = 0;
  texImage2DCalls = 0;
  texSubImage2DCalls = 0;
  deleteTextureCalls = 0;
  activeTextureCalls = 0;

  boundTexture: WebGLTexture | null = null;
  deletedTextures: WebGLTexture[] = [];
  throwOnNextUpload = false;
  returnNullOnCreate = false;

  activeTexture(_texture: number): void {
    this.activeTextureCalls += 1;
  }

  createTexture(): WebGLTexture | null {
    this.createTextureCalls += 1;
    if (this.returnNullOnCreate) return null;
    const handle: MockTextureHandle = { id: this.nextTextureId++ };
    return handle as unknown as WebGLTexture;
  }

  bindTexture(_target: number, texture: WebGLTexture | null): void {
    this.bindTextureCalls += 1;
    this.boundTexture = texture;
  }

  texParameteri(_target: number, _pname: number, _param: number): void {
    this.texParameteriCalls += 1;
  }

  texImage2D(
    _target: number,
    _level: number,
    _internalformat: number,
    _format: number,
    _type: number,
    _source: TexImageSource,
  ): void {
    this.texImage2DCalls += 1;
    if (this.throwOnNextUpload) {
      this.throwOnNextUpload = false;
      throw new Error("Simulated texImage2D failure");
    }
  }

  texSubImage2D(
    _target: number,
    _level: number,
    _xoffset: number,
    _yoffset: number,
    _format: number,
    _type: number,
    _source: TexImageSource,
  ): void {
    this.texSubImage2DCalls += 1;
    if (this.throwOnNextUpload) {
      this.throwOnNextUpload = false;
      throw new Error("Simulated texSubImage2D failure");
    }
  }

  deleteTexture(texture: WebGLTexture | null): void {
    this.deleteTextureCalls += 1;
    if (texture) this.deletedTextures.push(texture);
  }
}

function makeFakeSource(label: string): TexImageSource {
  return { label } as unknown as TexImageSource;
}

describe("WebGLTexturePool", () => {
  it("uploads static images once and skips all subsequent GPU uploads", () => {
    const gl = new CountingMockWebGL2Context();
    const pool = new WebGLTexturePool(gl);
    const img = makeFakeSource("hero.png");

    const first = pool.bindAndUpload({
      key: "v2:img-1",
      kind: "image",
      source: img,
      width: 1920,
      height: 1080,
      url: "https://localhost/media/hero.png",
    });
    assert.equal(first.action, "texImage2D");
    assert.ok(first.texture);
    assert.equal(gl.createTextureCalls, 1);
    assert.equal(gl.texImage2DCalls, 1);
    assert.equal(gl.texSubImage2DCalls, 0);

    for (let i = 0; i < 120; i += 1) {
      const next = pool.bindAndUpload({
        key: "v2:img-1",
        kind: "image",
        source: img,
        width: 1920,
        height: 1080,
        url: "https://localhost/media/hero.png",
      });
      assert.equal(next.action, "none");
      assert.equal(next.texture, first.texture);
      assert.equal(gl.boundTexture, first.texture);
    }

    assert.equal(gl.createTextureCalls, 1);
    assert.equal(gl.texImage2DCalls, 1);
    assert.equal(gl.texSubImage2DCalls, 0);
  });

  it("performs zero GPU uploads during paused color-grade drags", () => {
    const gl = new CountingMockWebGL2Context();
    const pool = new WebGLTexturePool(gl);
    const video = makeFakeSource("clip-a.mp4");
    const image = makeFakeSource("overlay.png");

    // Initial draw while paused
    assert.equal(
      pool.bindAndUpload({
        key: "v1:clip-a",
        kind: "video",
        source: video,
        width: 1920,
        height: 1080,
        url: "/api/v1/media/clip-a",
        videoFrameMarker: 5,
      }).action,
      "texImage2D",
    );
    assert.equal(
      pool.bindAndUpload({
        key: "v2:overlay",
        kind: "image",
        source: image,
        width: 1080,
        height: 1920,
        url: "/api/v1/media/overlay",
      }).action,
      "texImage2D",
    );

    const texImageBefore = gl.texImage2DCalls;
    const texSubImageBefore = gl.texSubImage2DCalls;

    // 60 paused color-grade slider input events (neither video frame nor image changed)
    for (let i = 0; i < 60; i += 1) {
      const vRes = pool.bindAndUpload({
        key: "v1:clip-a",
        kind: "video",
        source: video,
        width: 1920,
        height: 1080,
        url: "/api/v1/media/clip-a",
        videoFrameMarker: 5,
      });
      const iRes = pool.bindAndUpload({
        key: "v2:overlay",
        kind: "image",
        source: image,
        width: 1080,
        height: 1920,
        url: "/api/v1/media/overlay",
      });
      assert.equal(vRes.action, "none");
      assert.equal(iRes.action, "none");
    }

    assert.equal(gl.texImage2DCalls, texImageBefore);
    assert.equal(gl.texSubImage2DCalls, texSubImageBefore);
  });

  it("avoids reallocations across mixed-resolution layers and reuses texSubImage2D for new video frames", () => {
    const gl = new CountingMockWebGL2Context();
    const pool = new WebGLTexturePool(gl);
    const v1 = makeFakeSource("a-roll-1080p.mp4");
    const v2 = makeFakeSource("b-roll-720p.mp4");

    // First frame allocates one texture per layer
    const r1 = pool.bindAndUpload({
      key: "v1:clip-1",
      kind: "video",
      source: v1,
      width: 1920,
      height: 1080,
      url: "/media/v1.mp4",
      videoFrameMarker: 1,
    });
    const r2 = pool.bindAndUpload({
      key: "v2:clip-2",
      kind: "video",
      source: v2,
      width: 1280,
      height: 720,
      url: "/media/v2.mp4",
      videoFrameMarker: 1,
    });
    assert.equal(r1.action, "texImage2D");
    assert.equal(r2.action, "texImage2D");
    assert.notEqual(r1.texture, r2.texture);
    assert.equal(gl.createTextureCalls, 2);
    assert.equal(gl.texImage2DCalls, 2);

    // Subsequent frames advance markers: must use texSubImage2D with zero reallocations
    for (let frame = 2; frame <= 10; frame += 1) {
      assert.equal(
        pool.bindAndUpload({
          key: "v1:clip-1",
          kind: "video",
          source: v1,
          width: 1920,
          height: 1080,
          url: "/media/v1.mp4",
          videoFrameMarker: frame,
        }).action,
        "texSubImage2D",
      );
      assert.equal(
        pool.bindAndUpload({
          key: "v2:clip-2",
          kind: "video",
          source: v2,
          width: 1280,
          height: 720,
          url: "/media/v2.mp4",
          videoFrameMarker: frame,
        }).action,
        "texSubImage2D",
      );
    }

    assert.equal(gl.texImage2DCalls, 2);
    assert.equal(gl.texSubImage2DCalls, 18);
  });

  it("falls back to videoCurrentTime deltas when requestVideoFrameCallback is unavailable", () => {
    const gl = new CountingMockWebGL2Context();
    const pool = new WebGLTexturePool(gl);
    const video = makeFakeSource("fallback.mp4");

    assert.equal(
      pool.bindAndUpload({
        key: "v1:clip-fb",
        kind: "video",
        source: video,
        width: 1280,
        height: 720,
        url: "/media/fallback.mp4",
        videoFrameMarker: null,
        videoCurrentTime: 1.0,
      }).action,
      "texImage2D",
    );

    // Same timestamp -> skip upload
    assert.equal(
      pool.bindAndUpload({
        key: "v1:clip-fb",
        kind: "video",
        source: video,
        width: 1280,
        height: 720,
        url: "/media/fallback.mp4",
        videoFrameMarker: null,
        videoCurrentTime: 1.0,
      }).action,
      "none",
    );

    // New timestamp -> texSubImage2D
    assert.equal(
      pool.bindAndUpload({
        key: "v1:clip-fb",
        kind: "video",
        source: video,
        width: 1280,
        height: 720,
        url: "/media/fallback.mp4",
        videoFrameMarker: null,
        videoCurrentTime: 1.033,
      }).action,
      "texSubImage2D",
    );

    assert.equal(gl.texImage2DCalls, 1);
    assert.equal(gl.texSubImage2DCalls, 1);
  });

  it("reallocates via texImage2D when a clip swaps URLs or changes resolution (proxy to full)", () => {
    const gl = new CountingMockWebGL2Context();
    const pool = new WebGLTexturePool(gl);
    const video = makeFakeSource("proxy-then-full.mp4");

    assert.equal(
      pool.bindAndUpload({
        key: "v1:clip-1",
        kind: "video",
        source: video,
        width: 640,
        height: 360,
        url: "/media/proxy.mp4",
        videoFrameMarker: 1,
      }).action,
      "texImage2D",
    );

    // Resolution change (proxy -> full media) reallocates with texImage2D
    assert.equal(
      pool.bindAndUpload({
        key: "v1:clip-1",
        kind: "video",
        source: video,
        width: 1920,
        height: 1080,
        url: "/media/full.mp4",
        videoFrameMarker: 1,
      }).action,
      "texImage2D",
    );

    // Same resolution but different URL also reallocates with texImage2D
    assert.equal(
      pool.bindAndUpload({
        key: "v1:clip-1",
        kind: "video",
        source: video,
        width: 1920,
        height: 1080,
        url: "/media/full-v2.mp4",
        videoFrameMarker: 1,
      }).action,
      "texImage2D",
    );

    assert.equal(gl.createTextureCalls, 1);
    assert.equal(gl.texImage2DCalls, 3);
    assert.equal(gl.texSubImage2DCalls, 0);
  });

  it("keeps the layer dirty when upload throws and retries cleanly on the next valid frame", () => {
    const gl = new CountingMockWebGL2Context();
    const pool = new WebGLTexturePool(gl);
    const video = makeFakeSource("flaky.mp4");

    // First upload throws
    gl.throwOnNextUpload = true;
    const failedFirst = pool.bindAndUpload({
      key: "v1:clip-1",
      kind: "video",
      source: video,
      width: 1920,
      height: 1080,
      url: "/media/flaky.mp4",
      videoFrameMarker: 1,
    });
    assert.equal(failedFirst.action, "error");
    assert.equal(failedFirst.texture, null);
    assert.equal(pool.getEntry("v1:clip-1")?.dirty, true);
    assert.equal(pool.getEntry("v1:clip-1")?.uploaded, false);

    // Next attempt with same frame marker retries texImage2D
    const recoveredFirst = pool.bindAndUpload({
      key: "v1:clip-1",
      kind: "video",
      source: video,
      width: 1920,
      height: 1080,
      url: "/media/flaky.mp4",
      videoFrameMarker: 1,
    });
    assert.equal(recoveredFirst.action, "texImage2D");
    assert.equal(pool.getEntry("v1:clip-1")?.dirty, false);

    // Subsequent texSubImage2D throws -> stays dirty and retries texSubImage2D next draw
    gl.throwOnNextUpload = true;
    const failedSub = pool.bindAndUpload({
      key: "v1:clip-1",
      kind: "video",
      source: video,
      width: 1920,
      height: 1080,
      url: "/media/flaky.mp4",
      videoFrameMarker: 2,
    });
    assert.equal(failedSub.action, "error");
    assert.equal(pool.getEntry("v1:clip-1")?.dirty, true);

    const recoveredSub = pool.bindAndUpload({
      key: "v1:clip-1",
      kind: "video",
      source: video,
      width: 1920,
      height: 1080,
      url: "/media/flaky.mp4",
      videoFrameMarker: 2,
    });
    assert.equal(recoveredSub.action, "texSubImage2D");
    assert.equal(pool.getEntry("v1:clip-1")?.dirty, false);
  });

  it("re-uploads via texSubImage2D when markDirty is called (e.g. paused seek)", () => {
    const gl = new CountingMockWebGL2Context();
    const pool = new WebGLTexturePool(gl);
    const video = makeFakeSource("seekable.mp4");

    assert.equal(
      pool.bindAndUpload({
        key: "v1:clip-seek",
        kind: "video",
        source: video,
        width: 1920,
        height: 1080,
        url: "/media/seekable.mp4",
        videoFrameMarker: 3,
      }).action,
      "texImage2D",
    );

    pool.markDirty("v1:clip-seek");

    assert.equal(
      pool.bindAndUpload({
        key: "v1:clip-seek",
        kind: "video",
        source: video,
        width: 1920,
        height: 1080,
        url: "/media/seekable.mp4",
        videoFrameMarker: 3,
      }).action,
      "texSubImage2D",
    );
    assert.equal(gl.texImage2DCalls, 1);
    assert.equal(gl.texSubImage2DCalls, 1);
  });

  it("prunes inactive keys, clears without GL calls on context loss, and disposes cleanly", () => {
    const gl = new CountingMockWebGL2Context();
    const pool = new WebGLTexturePool(gl);

    const t1 = pool.bindAndUpload({
      key: "v1:clip-1",
      kind: "video",
      source: makeFakeSource("v1"),
      width: 1920,
      height: 1080,
      url: "/v1.mp4",
      videoFrameMarker: 1,
    }).texture!;
    const t2 = pool.bindAndUpload({
      key: "v2:clip-2",
      kind: "image",
      source: makeFakeSource("v2"),
      width: 1080,
      height: 1080,
      url: "/v2.png",
    }).texture!;

    assert.equal(pool.size, 2);

    // Evict v2:clip-2
    const pruned = pool.pruneActiveKeys(new Set(["v1:clip-1"]));
    assert.equal(pruned, 1);
    assert.equal(pool.size, 1);
    assert.equal(pool.has("v1:clip-1"), true);
    assert.equal(pool.has("v2:clip-2"), false);
    assert.equal(gl.deleteTextureCalls, 1);
    assert.deepEqual(gl.deletedTextures, [t2]);

    // Dispose remaining entry
    pool.dispose();
    assert.equal(pool.size, 0);
    assert.equal(gl.deleteTextureCalls, 2);
    assert.deepEqual(gl.deletedTextures, [t2, t1]);

    // Context loss must clear metadata WITHOUT invoking any GL methods
    pool.bindAndUpload({
      key: "v1:clip-3",
      kind: "image",
      source: makeFakeSource("v3"),
      width: 800,
      height: 600,
      url: "/v3.png",
    });
    const deleteCallsBeforeLoss = gl.deleteTextureCalls;
    pool.resetOnContextLost();
    assert.equal(pool.size, 0);
    assert.equal(gl.deleteTextureCalls, deleteCallsBeforeLoss);
    // Subsequent dispose after context loss also makes zero GL calls
    pool.dispose();
    assert.equal(gl.deleteTextureCalls, deleteCallsBeforeLoss);
  });

  it("benchmark: cuts texImage2D reallocations by >99% across 600 60Hz ticks + 60 paused grade drags", () => {
    const playbackTicks = 600;
    const pausedGradeDrags = 60;
    const videoSource = makeFakeSource("a-roll-30fps.mp4");
    const imageSource = makeFakeSource("brand-bug.png");

    // --- Baseline: single shared texture calling gl.texImage2D unconditionally per layer per draw ---
    const baselineGl = new CountingMockWebGL2Context();
    const sharedTex = baselineGl.createTexture()!;
    const runBaselineDraw = () => {
      baselineGl.activeTexture(baselineGl.TEXTURE0);
      baselineGl.bindTexture(baselineGl.TEXTURE_2D, sharedTex);
      baselineGl.texImage2D(
        baselineGl.TEXTURE_2D,
        0,
        baselineGl.RGBA,
        baselineGl.RGBA,
        baselineGl.UNSIGNED_BYTE,
        videoSource,
      );
      baselineGl.activeTexture(baselineGl.TEXTURE0);
      baselineGl.bindTexture(baselineGl.TEXTURE_2D, sharedTex);
      baselineGl.texImage2D(
        baselineGl.TEXTURE_2D,
        0,
        baselineGl.RGBA,
        baselineGl.RGBA,
        baselineGl.UNSIGNED_BYTE,
        imageSource,
      );
    };

    for (let tick = 0; tick < playbackTicks; tick += 1) {
      runBaselineDraw();
    }
    for (let drag = 0; drag < pausedGradeDrags; drag += 1) {
      runBaselineDraw();
    }

    // --- Post-fix: per-layer WebGLTexturePool with 30fps video frame markers + static image ---
    const pooledGl = new CountingMockWebGL2Context();
    const pool = new WebGLTexturePool(pooledGl);

    let videoFrameMarker = 0;
    for (let tick = 0; tick < playbackTicks; tick += 1) {
      // 30 fps video delivers a new decoded frame every 2nd 60 Hz display tick
      if (tick % 2 === 0) {
        videoFrameMarker += 1;
      }
      pool.bindAndUpload({
        key: "v1:a-roll",
        kind: "video",
        source: videoSource,
        width: 1920,
        height: 1080,
        url: "/media/a-roll.mp4",
        videoFrameMarker,
      });
      pool.bindAndUpload({
        key: "v2:brand-bug",
        kind: "image",
        source: imageSource,
        width: 512,
        height: 512,
        url: "/media/brand-bug.png",
      });
    }

    const uploadsBeforePausedDrags =
      pooledGl.texImage2DCalls + pooledGl.texSubImage2DCalls;

    for (let drag = 0; drag < pausedGradeDrags; drag += 1) {
      pool.bindAndUpload({
        key: "v1:a-roll",
        kind: "video",
        source: videoSource,
        width: 1920,
        height: 1080,
        url: "/media/a-roll.mp4",
        videoFrameMarker,
      });
      pool.bindAndUpload({
        key: "v2:brand-bug",
        kind: "image",
        source: imageSource,
        width: 512,
        height: 512,
        url: "/media/brand-bug.png",
      });
    }

    // Baseline: (600 + 60) * 2 = 1320 full texImage2D reallocations
    assert.equal(baselineGl.texImage2DCalls, 1320);
    assert.equal(baselineGl.texSubImage2DCalls, 0);

    // Post-fix: 2 initial texImage2D allocations + 299 texSubImage2D updates for 30fps video
    assert.equal(pooledGl.texImage2DCalls, 2);
    assert.equal(pooledGl.texSubImage2DCalls, 299);
    // Zero uploads during all 60 paused color-grade drags
    assert.equal(
      pooledGl.texImage2DCalls + pooledGl.texSubImage2DCalls,
      uploadsBeforePausedDrags,
    );

    const totalBaselineUploads =
      baselineGl.texImage2DCalls + baselineGl.texSubImage2DCalls;
    const totalPooledUploads =
      pooledGl.texImage2DCalls + pooledGl.texSubImage2DCalls;
    assert.ok(totalPooledUploads < totalBaselineUploads * 0.25);

    pool.dispose();
    assert.equal(pooledGl.deleteTextureCalls, 2);
  });
});
