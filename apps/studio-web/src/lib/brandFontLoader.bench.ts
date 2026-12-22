import assert from "node:assert/strict";
import { performance } from "node:perf_hooks";
import type { BrandPlaybook, BrandReferenceAsset } from "@solaris/engine-client";
import { arrayBufferToBase64 } from "./gfxBrowserAssets.ts";
import {
  computeBrandFontSignature,
  createBrandFontLoader,
  selectBrandFontAssets,
} from "./brandFontLoader.ts";

const NETWORK_LATENCY_MS = 50;

// 4 simulated brand fonts spanning 1 MiB to 6 MiB (14 MiB total)
const FONT_SPECS = [
  { id: "f1", name: "BrandDisplay.woff2", bytes: 1 * 1024 * 1024 },
  { id: "f2", name: "BrandBody.woff", bytes: 2 * 1024 * 1024 },
  { id: "f3", name: "BrandSerif.otf", bytes: 5 * 1024 * 1024 },
  { id: "f4", name: "BrandMono.ttf", bytes: 6 * 1024 * 1024 },
] as const;

const FONT_PAYLOADS = new Map<string, Uint8Array<ArrayBuffer>>(
  FONT_SPECS.map((spec, idx) => {
    const buf = new Uint8Array(spec.bytes);
    for (let i = 0; i < buf.length; i += 4096) {
      buf[i] = (idx * 37 + (i & 0xff)) & 0xff;
    }
    return [spec.id, buf];
  }),
);

function makeBrand(
  id: string,
  overrides: Partial<BrandPlaybook> = {},
): BrandPlaybook {
  const reference_media: BrandReferenceAsset[] = FONT_SPECS.map((spec) => ({
    id: spec.id,
    name: spec.name,
    kind: "font",
    path: `brands/${id}/${spec.name}`,
    notes: "",
    added_at: "2026-01-01T00:00:00Z",
    intelligence: {} as BrandReferenceAsset["intelligence"],
  }));

  return {
    id,
    name: `Brand ${id}`,
    brand_md: "# Brand Playbook",
    tokens: {
      bg: "#080404",
      surface: "#1A0E0E",
      ink: "#F7F5EF",
      accent: "#F05A00",
      accent_secondary: "#F7B733",
      font_display: "BrandDisplay",
      font_body: "BrandBody",
    },
    pacing_rules: "Crisp 2s cuts",
    reference_media,
    updated_at: "2026-01-01T00:00:00Z",
    ...overrides,
  };
}

function makeSimulatedFetch(counter: { fetches: number }) {
  return async (url: string, init?: RequestInit): Promise<Response> => {
    counter.fetches += 1;
    const id = url.split("/").at(-2) ?? "f1";
    await new Promise<void>((resolve, reject) => {
      const timer = setTimeout(resolve, NETWORK_LATENCY_MS);
      init?.signal?.addEventListener(
        "abort",
        () => {
          clearTimeout(timer);
          reject(new DOMException("Aborted", "AbortError"));
        },
        { once: true },
      );
    });
    const payload = FONT_PAYLOADS.get(id) ?? new Uint8Array(0);
    return new Response(payload, { status: 200 });
  };
}

/**
 * Baseline implementation matching StudioWorkspace.tsx prior to optimization:
 * - Depends on `[client, activeBrand]` object identity
 * - Sequential `for ... await` fetch loop without AbortController or cache
 * - Synchronous main-thread `arrayBufferToBase64` chunked `String.fromCharCode` + `btoa`
 */
async function runBaselineLoad(
  brand: BrandPlaybook,
  fetchFn: (url: string, init?: RequestInit) => Promise<Response>,
): Promise<{ css: string; totalMs: number; syncEncodeMs: number }> {
  const start = performance.now();
  let syncEncodeMs = 0;
  const rules: string[] = [];
  const fontAssets = (brand.reference_media ?? []).filter((r) => r.kind === "font");

  for (const f of fontAssets.slice(0, 4)) {
    const resp = await fetchFn(`/api/v1/brands/${brand.id}/media/${f.id}/stream`, {
      credentials: "include",
    });
    if (!resp.ok) continue;
    const buf = await resp.arrayBuffer();
    if (buf.byteLength === 0 || buf.byteLength > 6 * 1024 * 1024) continue;
    const ext = f.name.split(".").pop()?.toLowerCase() ?? "woff2";
    const mime =
      ext === "woff2"
        ? "font/woff2"
        : ext === "woff"
          ? "font/woff"
          : ext === "otf"
            ? "font/otf"
            : "font/ttf";
    const fmt =
      ext === "woff2"
        ? "woff2"
        : ext === "woff"
          ? "woff"
          : ext === "otf"
            ? "opentype"
            : "truetype";
    const family = f.name
      .replace(/\.[^.]+$/, "")
      .replace(/[^a-zA-Z0-9 _-]/g, "")
      .trim();
    if (!family) continue;
    const encStart = performance.now();
    const b64 = arrayBufferToBase64(buf);
    syncEncodeMs += performance.now() - encStart;
    rules.push(
      `@font-face { font-family: "${family}"; src: url("data:${mime};base64,${b64}") format("${fmt}"); font-display: block; }`,
    );
  }

  return {
    css: rules.join("\n"),
    totalMs: performance.now() - start,
    syncEncodeMs,
  };
}

async function main() {
  const brandA = makeBrand("brand-a");
  const brandAUnrelatedEdit = makeBrand("brand-a", {
    brand_md: "# Updated brand copy",
    pacing_rules: "Faster pacing",
    tokens: { ...brandA.tokens, accent: "#C31818" },
    updated_at: "2026-02-01T00:00:00Z",
  });

  // --- Baseline run ---
  const baselineCounter = { fetches: 0 };
  const baselineFetch = makeSimulatedFetch(baselineCounter);

  const baselineCold = await runBaselineLoad(brandA, baselineFetch);
  const baselineColdFetches = baselineCounter.fetches;

  // Unrelated activeBrand replacement triggers full refetch in baseline
  const baselineEdit = await runBaselineLoad(brandAUnrelatedEdit, baselineFetch);
  const baselineEditFetches = baselineCounter.fetches - baselineColdFetches;

  // Re-selecting Brand A triggers full refetch in baseline
  const baselineReselect = await runBaselineLoad(brandA, baselineFetch);
  const baselineReselectFetches =
    baselineCounter.fetches - baselineColdFetches - baselineEditFetches;

  // --- Optimized run ---
  const optCounter = { fetches: 0 };
  const optFetch = makeSimulatedFetch(optCounter);
  const loader = createBrandFontLoader({ fetchFn: optFetch });

  let prevSig = "";
  let cachedCss = "";
  const applyWorkspaceFontEffect = async (
    brand: BrandPlaybook,
  ): Promise<{ totalMs: number; stateUpdates: number }> => {
    const start = performance.now();
    const sig = computeBrandFontSignature(brand);
    if (sig === prevSig) {
      return { totalMs: performance.now() - start, stateUpdates: 0 };
    }
    prevSig = sig;
    const controller = new AbortController();
    const css = await loader.loadBrandFontsCss({
      brandId: brand.id,
      fontAssets: selectBrandFontAssets(brand),
      getStreamUrl: (bid, aid) => `/api/v1/brands/${bid}/media/${aid}/stream`,
      signal: controller.signal,
    });
    const changed = css !== cachedCss;
    cachedCss = css;
    return { totalMs: performance.now() - start, stateUpdates: changed ? 1 : 0 };
  };

  // Measure main-thread blocking during optimized cold load via event-loop lag probe
  let maxEventLoopLagMs = 0;
  let lastTick = performance.now();
  const lagTimer = setInterval(() => {
    const now = performance.now();
    const lag = Math.max(0, now - lastTick - 10);
    maxEventLoopLagMs = Math.max(maxEventLoopLagMs, lag);
    lastTick = now;
  }, 10);

  const optCold = await applyWorkspaceFontEffect(brandA);
  clearInterval(lagTimer);
  const optColdFetches = optCounter.fetches;

  // Unrelated activeBrand replacement: signature unchanged -> 0 fetches, 0 state updates
  const optEdit = await applyWorkspaceFontEffect(brandAUnrelatedEdit);
  const optEditFetches = optCounter.fetches - optColdFetches;

  // Switch away (reset prevSig) and switch back to Brand A -> cache hit, 0 fetches
  prevSig = "";
  const optReselect = await applyWorkspaceFontEffect(brandA);
  const optReselectFetches = optCounter.fetches - optColdFetches - optEditFetches;

  // Verify byte-for-byte CSS parity between baseline and optimized
  assert.equal(cachedCss, baselineCold.css, "Optimized CSS must match baseline CSS byte-for-byte");

  console.log("=== Brand Font Loader Benchmark (4 fonts: 1+2+5+6 = 14 MiB, 50ms latency each) ===");
  console.table({
    "Cold load - Baseline (sequential + sync b64)": {
      fetches: baselineColdFetches,
      totalMs: Number(baselineCold.totalMs.toFixed(2)),
      syncBlockingMs: Number(baselineCold.syncEncodeMs.toFixed(2)),
    },
    "Cold load - Optimized (parallel + async b64)": {
      fetches: optColdFetches,
      totalMs: Number(optCold.totalMs.toFixed(2)),
      maxEventLoopLagMs: Number(maxEventLoopLagMs.toFixed(2)),
    },
    "Unrelated brand save - Baseline": {
      fetches: baselineEditFetches,
      totalMs: Number(baselineEdit.totalMs.toFixed(2)),
    },
    "Unrelated brand save - Optimized": {
      fetches: optEditFetches,
      totalMs: Number(optEdit.totalMs.toFixed(2)),
      stateUpdates: optEdit.stateUpdates,
    },
    "Brand re-selection - Baseline": {
      fetches: baselineReselectFetches,
      totalMs: Number(baselineReselect.totalMs.toFixed(2)),
    },
    "Brand re-selection - Optimized": {
      fetches: optReselectFetches,
      totalMs: Number(optReselect.totalMs.toFixed(2)),
    },
  });

  const speedup = baselineCold.totalMs / Math.max(0.01, optCold.totalMs);
  console.log(`Cold load speedup: ${speedup.toFixed(2)}x (${baselineCold.totalMs.toFixed(1)}ms -> ${optCold.totalMs.toFixed(1)}ms)`);

  assert.equal(optEditFetches, 0, "Expected 0 fetches on unrelated BrandPlaybook edit");
  assert.equal(optEdit.stateUpdates, 0, "Expected 0 brandFontCss state updates on unrelated edit");
  assert.equal(optReselectFetches, 0, "Expected 0 fetches on repeated brand selection");
  assert.ok(
    optCold.totalMs < baselineCold.totalMs * 0.5,
    `Expected concurrent load (${optCold.totalMs.toFixed(1)}ms) to be >2x faster than sequential (${baselineCold.totalMs.toFixed(1)}ms)`,
  );
  assert.ok(
    maxEventLoopLagMs < baselineCold.syncEncodeMs,
    `Expected reduced main-thread blocking (${maxEventLoopLagMs.toFixed(1)}ms < ${baselineCold.syncEncodeMs.toFixed(1)}ms)`,
  );
}

await main();
