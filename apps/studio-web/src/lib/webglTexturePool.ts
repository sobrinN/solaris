export interface WebGLTexturePoolContext {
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
  activeTexture(texture: number): void;
  createTexture(): WebGLTexture | null;
  bindTexture(target: number, texture: WebGLTexture | null): void;
  texParameteri(target: number, pname: number, param: number): void;
  texImage2D(
    target: number,
    level: number,
    internalformat: number,
    format: number,
    type: number,
    source: TexImageSource,
  ): void;
  texSubImage2D(
    target: number,
    level: number,
    xoffset: number,
    yoffset: number,
    format: number,
    type: number,
    source: TexImageSource,
  ): void;
  deleteTexture(texture: WebGLTexture | null): void;
}

export interface LayerTextureEntry {
  texture: WebGLTexture;
  width: number;
  height: number;
  url: string | null;
  sourceRef: TexImageSource | null;
  uploaded: boolean;
  dirty: boolean;
  lastVideoFrameMarker: number | null;
  lastVideoTime: number | null;
}

export interface LayerTextureUploadRequest {
  key: string;
  kind: "video" | "image";
  source: TexImageSource;
  width: number;
  height: number;
  url: string | null;
  /**
   * Monotonic counter incremented by `requestVideoFrameCallback` when available.
   * When null/undefined, falls back to `videoCurrentTime` delta detection.
   */
  videoFrameMarker?: number | null;
  /**
   * Fallback playback timestamp (seconds) used when `requestVideoFrameCallback`
   * is unavailable.
   */
  videoCurrentTime?: number | null;
}

export type TextureUploadAction = "none" | "texImage2D" | "texSubImage2D" | "error";

export interface BindLayerTextureResult {
  texture: WebGLTexture | null;
  action: TextureUploadAction;
}

const VIDEO_TIME_EPSILON = 1e-4;

export class WebGLTexturePool {
  private readonly gl: WebGLTexturePoolContext;
  private readonly entries = new Map<string, LayerTextureEntry>();

  constructor(gl: WebGLTexturePoolContext) {
    this.gl = gl;
  }

  get size(): number {
    return this.entries.size;
  }

  has(key: string): boolean {
    return this.entries.has(key);
  }

  getEntry(key: string): Readonly<LayerTextureEntry> | undefined {
    return this.entries.get(key);
  }

  markDirty(key: string): void {
    const entry = this.entries.get(key);
    if (entry) {
      entry.dirty = true;
    }
  }

  bindAndUpload(request: LayerTextureUploadRequest): BindLayerTextureResult {
    if (request.width <= 0 || request.height <= 0) {
      return { texture: null, action: "error" };
    }

    const { gl } = this;
    let entry = this.entries.get(request.key);

    if (!entry) {
      const texture = gl.createTexture();
      if (!texture) {
        return { texture: null, action: "error" };
      }
      gl.activeTexture(gl.TEXTURE0);
      gl.bindTexture(gl.TEXTURE_2D, texture);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.LINEAR);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);

      entry = {
        texture,
        width: 0,
        height: 0,
        url: request.url,
        sourceRef: request.source,
        uploaded: false,
        dirty: true,
        lastVideoFrameMarker: null,
        lastVideoTime: null,
      };
      this.entries.set(request.key, entry);
    } else {
      gl.activeTexture(gl.TEXTURE0);
      gl.bindTexture(gl.TEXTURE_2D, entry.texture);
    }

    const urlChanged = entry.url !== request.url;
    const sourceChanged = urlChanged || entry.sourceRef !== request.source;
    const dimsChanged =
      !entry.uploaded ||
      entry.width !== request.width ||
      entry.height !== request.height;

    let needsUpload = false;
    if (!entry.uploaded || entry.dirty || sourceChanged || dimsChanged) {
      needsUpload = true;
    } else if (request.kind === "video") {
      if (request.videoFrameMarker != null) {
        needsUpload = entry.lastVideoFrameMarker !== request.videoFrameMarker;
      } else if (
        request.videoCurrentTime != null &&
        Number.isFinite(request.videoCurrentTime)
      ) {
        needsUpload =
          entry.lastVideoTime === null ||
          Math.abs(request.videoCurrentTime - entry.lastVideoTime) >
            VIDEO_TIME_EPSILON;
      } else {
        needsUpload = true;
      }
    }

    if (!needsUpload) {
      return { texture: entry.texture, action: "none" };
    }

    const shouldAllocate = dimsChanged || urlChanged;
    try {
      if (shouldAllocate) {
        gl.texImage2D(
          gl.TEXTURE_2D,
          0,
          gl.RGBA,
          gl.RGBA,
          gl.UNSIGNED_BYTE,
          request.source,
        );
      } else {
        gl.texSubImage2D(
          gl.TEXTURE_2D,
          0,
          0,
          0,
          gl.RGBA,
          gl.UNSIGNED_BYTE,
          request.source,
        );
      }
    } catch {
      entry.dirty = true;
      return { texture: null, action: "error" };
    }

    entry.width = request.width;
    entry.height = request.height;
    entry.url = request.url;
    entry.sourceRef = request.source;
    entry.uploaded = true;
    entry.dirty = false;
    if (request.kind === "video") {
      entry.lastVideoFrameMarker = request.videoFrameMarker ?? null;
      entry.lastVideoTime =
        request.videoCurrentTime != null &&
        Number.isFinite(request.videoCurrentTime)
          ? request.videoCurrentTime
          : null;
    } else {
      entry.lastVideoFrameMarker = null;
      entry.lastVideoTime = null;
    }

    return {
      texture: entry.texture,
      action: shouldAllocate ? "texImage2D" : "texSubImage2D",
    };
  }

  pruneActiveKeys(activeKeys: ReadonlySet<string> | Iterable<string>): number {
    const keep =
      activeKeys instanceof Set ? activeKeys : new Set<string>(activeKeys);
    let pruned = 0;
    for (const [key, entry] of this.entries) {
      if (!keep.has(key)) {
        this.gl.deleteTexture(entry.texture);
        this.entries.delete(key);
        pruned += 1;
      }
    }
    return pruned;
  }

  resetOnContextLost(): void {
    this.entries.clear();
  }

  dispose(): void {
    for (const entry of this.entries.values()) {
      this.gl.deleteTexture(entry.texture);
    }
    this.entries.clear();
  }
}
