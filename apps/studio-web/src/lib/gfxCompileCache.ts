import { hashGfxHtml, type BrandTokens, type Clip } from "@solaris/engine-client";
import { escapeHtml, type BuildGfxDocOptions } from "@solaris/gfx-runtime/compile";
import type { StageOverlayClip } from "./overlayLayers.ts";

export const MAX_GFX_COMPILE_CACHE_ENTRIES = 128;

export interface CompiledGfxDoc {
  doc: string;
  cacheKey: string;
  compileKey: string;
}

export interface ActiveGfxCompileDescriptor {
  clip: Clip;
  compileKey: string;
  cacheKey: string;
}

export interface ActiveGfxCompilePlan {
  descriptors: ActiveGfxCompileDescriptor[];
  signature: string;
}

export function computeBrandFontCssDigest(brandFontCss?: string): string {
  return hashGfxHtml(brandFontCss ?? "");
}

/**
 * Builds a per-clip compilation key that captures every input affecting the
 * compiled HTML document while intentionally excluding `start_sec` and
 * `trackId` (seeks are delivered imperatively via `postMessage`).
 */
export function buildGfxClipCompileKey(
  clip: Clip,
  brandTokensKey: string,
  brandFontCssDigest: string,
): string {
  const gfx = clip.payload.kind === "gfx" ? clip.payload.gfx : null;
  return [
    clip.id,
    String(clip.duration_sec),
    clip.label,
    gfx?.inline_html ?? "",
    JSON.stringify(gfx?.props ?? {}),
    brandTokensKey,
    brandFontCssDigest,
  ].join("\u0000");
}

export function buildGfxClipCacheKey(compileKey: string): string {
  return hashGfxHtml(compileKey);
}

export class GfxClipCompileCache {
  private readonly maxEntries: number;
  private readonly cache = new Map<string, CompiledGfxDoc>();

  constructor(maxEntries = MAX_GFX_COMPILE_CACHE_ENTRIES) {
    this.maxEntries = Math.max(1, maxEntries);
  }

  get size(): number {
    return this.cache.size;
  }

  get(compileKey: string): CompiledGfxDoc | undefined {
    const entry = this.cache.get(compileKey);
    if (!entry) return undefined;
    // Refresh LRU recency
    this.cache.delete(compileKey);
    this.cache.set(compileKey, entry);
    return entry;
  }

  set(entry: CompiledGfxDoc): void {
    if (this.cache.has(entry.compileKey)) {
      this.cache.delete(entry.compileKey);
    } else if (this.cache.size >= this.maxEntries) {
      const oldestKey = this.cache.keys().next().value;
      if (oldestKey !== undefined) {
        this.cache.delete(oldestKey);
      }
    }
    this.cache.set(entry.compileKey, entry);
  }

  clear(): void {
    this.cache.clear();
  }
}

export function buildActiveGfxPlan(
  clips: ReadonlyArray<StageOverlayClip>,
  brandTokensKey: string,
  brandFontCssDigest: string,
): ActiveGfxCompilePlan {
  const descriptors: ActiveGfxCompileDescriptor[] = new Array(clips.length);
  const sigParts: string[] = new Array(clips.length);
  for (let i = 0; i < clips.length; i += 1) {
    const { clip } = clips[i];
    const compileKey = buildGfxClipCompileKey(clip, brandTokensKey, brandFontCssDigest);
    const cacheKey = buildGfxClipCacheKey(compileKey);
    descriptors[i] = { clip, compileKey, cacheKey };
    sigParts[i] = `${clip.id}:${cacheKey}`;
  }
  return { descriptors, signature: sigParts.join("|") };
}

export function buildFallbackGfxHtml(label: string): string {
  return `<div style="padding:12px 18px;border-radius:14px;background:rgba(8,4,4,0.85);border:1px solid var(--brand-accent);font-weight:600;">${escapeHtml(label)}</div>`;
}

export function resolveCachedGfxMap(
  descriptors: ReadonlyArray<ActiveGfxCompileDescriptor>,
  cache: GfxClipCompileCache,
  prevMap: ReadonlyMap<string, CompiledGfxDoc>,
): {
  resolvedMap: Map<string, CompiledGfxDoc> | null;
  missing: Array<{ index: number; descriptor: ActiveGfxCompileDescriptor }>;
  entries: Array<readonly [string, CompiledGfxDoc] | undefined>;
} {
  if (descriptors.length === 0) {
    return {
      resolvedMap: prevMap.size === 0 ? (prevMap as Map<string, CompiledGfxDoc>) : new Map(),
      missing: [],
      entries: [],
    };
  }

  const entries: Array<readonly [string, CompiledGfxDoc] | undefined> = new Array(
    descriptors.length,
  );
  const missing: Array<{ index: number; descriptor: ActiveGfxCompileDescriptor }> = [];

  for (let i = 0; i < descriptors.length; i += 1) {
    const descriptor = descriptors[i];
    const cached = cache.get(descriptor.compileKey);
    if (cached) {
      entries[i] = [descriptor.clip.id, cached] as const;
    } else {
      missing.push({ index: i, descriptor });
    }
  }

  if (missing.length > 0) {
    return { resolvedMap: null, missing, entries };
  }

  return {
    resolvedMap: reconcileCompiledGfxMap(
      prevMap,
      entries as Array<readonly [string, CompiledGfxDoc]>,
    ),
    missing: [],
    entries,
  };
}

export function reconcileCompiledGfxMap(
  prevMap: ReadonlyMap<string, CompiledGfxDoc>,
  entries: ReadonlyArray<readonly [string, CompiledGfxDoc]>,
): Map<string, CompiledGfxDoc> {
  if (prevMap.size === entries.length) {
    let allSame = true;
    for (const [id, entry] of entries) {
      if (prevMap.get(id) !== entry) {
        allSame = false;
        break;
      }
    }
    if (allSame) {
      return prevMap as Map<string, CompiledGfxDoc>;
    }
  }
  return new Map(entries);
}

export async function compileActiveGfxIncremental(params: {
  descriptors: ReadonlyArray<ActiveGfxCompileDescriptor>;
  cache: GfxClipCompileCache;
  brandTokens: BrandTokens;
  brandFontCss?: string;
  compileDoc: (options: BuildGfxDocOptions) => Promise<string>;
  prevMap: ReadonlyMap<string, CompiledGfxDoc>;
}): Promise<Map<string, CompiledGfxDoc>> {
  const { descriptors, cache, brandTokens, brandFontCss, compileDoc, prevMap } = params;
  const { resolvedMap, missing, entries } = resolveCachedGfxMap(descriptors, cache, prevMap);
  if (resolvedMap) {
    return resolvedMap;
  }

  await Promise.all(
    missing.map(async ({ index, descriptor }) => {
      const { clip, compileKey, cacheKey } = descriptor;
      const gfx = clip.payload.kind === "gfx" ? clip.payload.gfx : null;
      const html = gfx?.inline_html ?? buildFallbackGfxHtml(clip.label);
      const props = { ...(gfx?.props ?? {}) };
      const doc = await compileDoc({
        htmlSource: html,
        props,
        brandTokens,
        fontCss: brandFontCss,
        durationSec: clip.duration_sec,
        initialTimeSec: 0,
      });
      const entry: CompiledGfxDoc = { doc, cacheKey, compileKey };
      cache.set(entry);
      entries[index] = [clip.id, entry] as const;
    }),
  );

  return reconcileCompiledGfxMap(
    prevMap,
    entries as Array<readonly [string, CompiledGfxDoc]>,
  );
}
