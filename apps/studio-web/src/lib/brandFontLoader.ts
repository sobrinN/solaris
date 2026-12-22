import type { BrandPlaybook, BrandReferenceAsset } from "@solaris/engine-client";
import { arrayBufferToBase64 } from "./gfxBrowserAssets.ts";

export const MAX_BRAND_FONTS = 4;
export const MAX_BRAND_FONT_BYTES = 6 * 1024 * 1024;
export const DEFAULT_BRAND_FONT_CACHE_MAX_ENTRIES = 16;

export interface BrandFontFormatSpec {
  mime: "font/woff2" | "font/woff" | "font/otf" | "font/ttf";
  format: "woff2" | "woff" | "opentype" | "truetype";
}

export type BrandFontFetchFn = (
  url: string,
  init: RequestInit,
) => Promise<Response>;

export type BrandFontBlobEncoder = (
  blob: Blob,
  signal?: AbortSignal,
) => Promise<string>;

export interface BrandFontLoaderOptions {
  maxCacheEntries?: number;
  fetchFn?: BrandFontFetchFn;
  encodeBlobToBase64?: BrandFontBlobEncoder;
}

export interface LoadBrandFontsParams {
  brandId: string;
  fontAssets: readonly BrandReferenceAsset[];
  getStreamUrl: (brandId: string, assetId: string) => string;
  signal?: AbortSignal;
}

export interface BrandFontLoader {
  loadBrandFontsCss(params: LoadBrandFontsParams): Promise<string>;
  clear(): void;
  size(): number;
}

function createAbortError(): Error {
  if (typeof DOMException !== "undefined") {
    return new DOMException("The operation was aborted.", "AbortError");
  }
  const err = new Error("The operation was aborted.");
  err.name = "AbortError";
  return err;
}

export function selectBrandFontAssets(
  brand: BrandPlaybook | null,
): BrandReferenceAsset[] {
  if (!brand) return [];
  return (brand.reference_media ?? [])
    .filter((asset) => asset.kind === "font")
    .slice(0, MAX_BRAND_FONTS);
}

/**
 * Computes a stable primitive signature from `brand.id` and the first 4
 * `kind === "font"` assets' (`id`, `name`, `path`, `added_at`).
 * Unrelated Brand Playbook updates (`brand_md`, `pacing_rules`, `tokens`,
 * `updated_at`, or non-font `reference_media`) produce the exact same string.
 */
export function computeBrandFontSignature(brand: BrandPlaybook | null): string {
  if (!brand) return "";
  const fontAssets = selectBrandFontAssets(brand);
  if (fontAssets.length === 0) return "";
  return JSON.stringify([
    brand.id,
    fontAssets.map((f) => [f.id, f.name, f.path, f.added_at]),
  ]);
}

export function buildBrandFontCacheKey(
  brandId: string,
  font: Pick<BrandReferenceAsset, "id" | "name" | "path" | "added_at">,
): string {
  return JSON.stringify([brandId, font.id, font.name, font.path, font.added_at]);
}

export function resolveBrandFontFormat(filename: string): BrandFontFormatSpec {
  const ext = filename.split(".").pop()?.toLowerCase() ?? "woff2";
  if (ext === "woff2") {
    return { mime: "font/woff2", format: "woff2" };
  }
  if (ext === "woff") {
    return { mime: "font/woff", format: "woff" };
  }
  if (ext === "otf") {
    return { mime: "font/otf", format: "opentype" };
  }
  return { mime: "font/ttf", format: "truetype" };
}

export function sanitizeBrandFontFamily(filename: string): string {
  return filename
    .replace(/\.[^.]+$/, "")
    .replace(/[^a-zA-Z0-9 _-]/g, "")
    .trim();
}

export function buildBrandFontFaceRule(
  family: string,
  mime: string,
  format: string,
  base64: string,
): string {
  return `@font-face { font-family: "${family}"; src: url("data:${mime};base64,${base64}") format("${format}"); font-display: block; }`;
}

/**
 * Encodes a font Blob to a base64 string asynchronously using `FileReader.readAsDataURL`
 * in browser environments so large font payloads do not stall the main thread.
 * Falls back to native `Buffer` (Node.js test environments) or `arrayBufferToBase64`.
 */
export function blobToBase64Async(
  blob: Blob,
  signal?: AbortSignal,
): Promise<string> {
  if (signal?.aborted) {
    return Promise.reject(createAbortError());
  }

  if (typeof FileReader !== "undefined") {
    return new Promise<string>((resolve, reject) => {
      const reader = new FileReader();
      let settled = false;

      const cleanup = () => {
        signal?.removeEventListener("abort", onAbort);
      };

      const onAbort = () => {
        if (settled) return;
        settled = true;
        cleanup();
        try {
          reader.abort();
        } catch {
          // Ignore abort errors on already-finished readers
        }
        reject(createAbortError());
      };

      signal?.addEventListener("abort", onAbort, { once: true });

      reader.onerror = () => {
        if (settled) return;
        settled = true;
        cleanup();
        reject(reader.error ?? new Error("Failed to encode font blob as base64"));
      };

      reader.onabort = () => {
        if (settled) return;
        settled = true;
        cleanup();
        reject(createAbortError());
      };

      reader.onload = () => {
        if (settled) return;
        settled = true;
        cleanup();
        const result = typeof reader.result === "string" ? reader.result : "";
        const commaIdx = result.indexOf(",");
        if (commaIdx === -1) {
          reject(new Error("Unexpected FileReader data URL output"));
          return;
        }
        resolve(result.slice(commaIdx + 1));
      };

      reader.readAsDataURL(blob);
    });
  }

  return blob.arrayBuffer().then((buf) => {
    if (signal?.aborted) {
      throw createAbortError();
    }
    if (typeof Buffer !== "undefined") {
      return Buffer.from(buf).toString("base64");
    }
    return arrayBufferToBase64(buf);
  });
}

const defaultFetchFont: BrandFontFetchFn = (url, init) => fetch(url, init);

export function createBrandFontLoader(
  options: BrandFontLoaderOptions = {},
): BrandFontLoader {
  const maxCacheEntries = Math.max(
    1,
    options.maxCacheEntries ?? DEFAULT_BRAND_FONT_CACHE_MAX_ENTRIES,
  );
  const fetchFn = options.fetchFn ?? defaultFetchFont;
  const encodeBlobToBase64 = options.encodeBlobToBase64 ?? blobToBase64Async;

  // Bounded LRU cache of in-flight or resolved `@font-face` CSS rules.
  const ruleCache = new Map<string, Promise<string>>();
  // Small cache of joined CSS strings keyed by brand font-list key, validated by
  // exact per-font promise identity so retries/evictions never return stale CSS.
  const joinedCssCache = new Map<
    string,
    { promises: readonly Promise<string>[]; css: string }
  >();

  const getCachedRule = (key: string): Promise<string> | undefined => {
    const existing = ruleCache.get(key);
    if (!existing) return undefined;
    // Refresh LRU recency
    ruleCache.delete(key);
    ruleCache.set(key, existing);
    return existing;
  };

  const setCachedRule = (key: string, promise: Promise<string>): void => {
    if (ruleCache.has(key)) {
      ruleCache.delete(key);
    }
    ruleCache.set(key, promise);
    while (ruleCache.size > maxCacheEntries) {
      const oldestKey = ruleCache.keys().next().value;
      if (oldestKey === undefined) break;
      ruleCache.delete(oldestKey);
    }
  };

  const evictIfSame = (key: string, promise: Promise<string>): void => {
    if (ruleCache.get(key) === promise) {
      ruleCache.delete(key);
    }
  };

  const loadSingleFontRule = (
    brandId: string,
    font: BrandReferenceAsset,
    getStreamUrl: (brandId: string, assetId: string) => string,
    signal?: AbortSignal,
  ): Promise<string> => {
    if (signal?.aborted) {
      return Promise.reject(createAbortError());
    }

    const family = sanitizeBrandFontFamily(font.name);
    if (!family) {
      return Promise.reject(new Error(`Invalid brand font family: ${font.name}`));
    }

    const key = buildBrandFontCacheKey(brandId, font);
    const cached = getCachedRule(key);
    if (cached) {
      return cached;
    }

    const { mime, format } = resolveBrandFontFormat(font.name);
    const url = getStreamUrl(brandId, font.id);

    let pending: Promise<string>;
    const onAbort = () => {
      evictIfSame(key, pending);
    };

    pending = (async () => {
      if (signal?.aborted) {
        throw createAbortError();
      }
      const resp = await fetchFn(url, { credentials: "include", signal });
      if (signal?.aborted) {
        throw createAbortError();
      }
      if (!resp.ok) {
        throw new Error(`Failed to fetch brand font ${font.id}: ${resp.status}`);
      }
      const blob = await resp.blob();
      if (signal?.aborted) {
        throw createAbortError();
      }
      if (blob.size === 0 || blob.size > MAX_BRAND_FONT_BYTES) {
        throw new Error(
          `Brand font ${font.id} size ${blob.size} outside allowed range (1..${MAX_BRAND_FONT_BYTES})`,
        );
      }
      const b64 = await encodeBlobToBase64(blob, signal);
      if (signal?.aborted) {
        throw createAbortError();
      }
      if (!b64) {
        throw new Error(`Empty base64 payload for brand font ${font.id}`);
      }
      return buildBrandFontFaceRule(family, mime, format, b64);
    })()
      .catch((err) => {
        evictIfSame(key, pending);
        throw err;
      })
      .finally(() => {
        signal?.removeEventListener("abort", onAbort);
      });

    signal?.addEventListener("abort", onAbort, { once: true });
    setCachedRule(key, pending);
    return pending;
  };

  const loadBrandFontsCss = async ({
    brandId,
    fontAssets,
    getStreamUrl,
    signal,
  }: LoadBrandFontsParams): Promise<string> => {
    const capped = fontAssets.slice(0, MAX_BRAND_FONTS);
    if (capped.length === 0 || signal?.aborted) {
      return "";
    }

    const rulePromises = capped.map((font) =>
      loadSingleFontRule(brandId, font, getStreamUrl, signal),
    );
    const joinedKey = JSON.stringify([
      brandId,
      capped.map((f) => [f.id, f.name, f.path, f.added_at]),
    ]);
    const cachedJoined = joinedCssCache.get(joinedKey);
    if (
      cachedJoined &&
      cachedJoined.promises.length === rulePromises.length &&
      cachedJoined.promises.every((p, idx) => p === rulePromises[idx])
    ) {
      return cachedJoined.css;
    }

    const results = await Promise.all(
      rulePromises.map(async (promise): Promise<string | null> => {
        try {
          return await promise;
        } catch {
          // Gracefully skip unavailable, invalid, oversized, or aborted font assets
          return null;
        }
      }),
    );

    if (signal?.aborted) {
      return "";
    }

    const css = results.filter((rule): rule is string => rule !== null).join("\n");
    if (results.every((rule) => rule !== null)) {
      if (joinedCssCache.has(joinedKey)) {
        joinedCssCache.delete(joinedKey);
      }
      joinedCssCache.set(joinedKey, { promises: rulePromises, css });
      while (joinedCssCache.size > maxCacheEntries) {
        const oldest = joinedCssCache.keys().next().value;
        if (oldest === undefined) break;
        joinedCssCache.delete(oldest);
      }
    }
    return css;
  };

  return {
    loadBrandFontsCss,
    clear: () => {
      ruleCache.clear();
      joinedCssCache.clear();
    },
    size: () => ruleCache.size,
  };
}

export const brandFontLoader = createBrandFontLoader();
