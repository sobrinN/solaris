import assert from "node:assert/strict";
import { performance } from "node:perf_hooks";
import {
  hashGfxHtml,
  SolarisEngineClient,
  type BrandTokens,
  type Clip,
} from "@solaris/engine-client";
import type { BundledFontId } from "@solaris/gfx-runtime/compile";
import { createGfxBrowserCompiler } from "./gfxBrowserAssets.ts";
import {
  buildActiveGfxPlan,
  compileActiveGfxIncremental,
  computeBrandFontCssDigest,
  GfxClipCompileCache,
  type CompiledGfxDoc,
} from "./gfxCompileCache.ts";
import type { StageOverlayClip } from "./overlayLayers.ts";

const BRAND_TOKENS: BrandTokens = {
  bg: "#080404",
  surface: "#1A0E0E",
  ink: "#F7F5EF",
  accent: "#F05A00",
  accent_secondary: "#F7B733",
  font_display: "Sora",
  font_body: "Sora",
};

const FONT_URLS: Record<BundledFontId, string> = {
  sora: "/assets/sora.woff2",
  "instrument-serif-normal": "/assets/instrument-serif-normal.woff2",
  "instrument-serif-italic": "/assets/instrument-serif-italic.woff2",
  inter: "/assets/inter.woff2",
  "jetbrains-mono": "/assets/jetbrains-mono.woff2",
};

// 4 MiB custom brandFontCss fixture matching StudioWorkspace custom font embedding
const FOUR_MIB_FONT_CSS = `@font-face { font-family: "CustomBrand"; font-display: block; src: url("data:font/woff2;base64,${"A".repeat(4 * 1024 * 1024)}") format("woff2"); }`;
const FAKE_GSAP_SOURCE = `/* gsap 73KB stub */ window.gsap = { timeline: () => ({ pause(){}, seek(){} }) }; /* ${"g".repeat(73_000)} */`;

function makeOverlay(
  id: string,
  startSec: number,
  headline: string,
  trackId = "g1",
): StageOverlayClip {
  const clip: Clip = {
    id,
    label: `Overlay ${id}`,
    start_sec: startSec,
    duration_sec: 4,
    source_in_sec: 0,
    payload: {
      kind: "gfx",
      gfx: {
        asset_id: "lower-third",
        inline_html: `<div class="card" data-duration="4"><h1>{{headline}}</h1><p>{{sub}}</p></div>`,
        props: { headline, sub: `Sub ${id}` },
      },
    },
    transform: { x: 0, y: 0, scale: 1, rotation_deg: 0, opacity: 1 },
    audio: {
      gain_db: 0,
      ducking_enabled: false,
      duck_target_db: -12,
      fade_in_sec: 0,
      fade_out_sec: 0,
    },
  };
  return { trackId, clip };
}

interface ScenarioMetrics {
  compileCalls: number;
  registerCalls: number;
  compileMs: number;
  hashMs: number;
  compileAndHashMs: number;
  totalMs: number;
}

async function runSuite(mode: "baseline" | "optimized"): Promise<{
  moves: ScenarioMetrics;
  edits: ScenarioMetrics;
  crossings: ScenarioMetrics;
}> {
  const origFetch = globalThis.fetch;
  let sandboxCounter = 0;
  globalThis.fetch = (async (input: string | URL | Request, init?: RequestInit) => {
    const url = String(input);
    if (url.endsWith("/api/v1/gfx/sandbox") && init?.method === "POST") {
      sandboxCounter += 1;
      return new Response(
        JSON.stringify({ id: `sb-${sandboxCounter}`, token: "t", expires_in_sec: 300 }),
        { status: 200, headers: { "Content-Type": "application/json" } },
      );
    }
    return new Response("{}", { status: 404 });
  }) as typeof fetch;

  const baseCompiler = createGfxBrowserCompiler({
    fontUrls: FONT_URLS,
    fetchFont: async (url) => {
      const bytes = new TextEncoder().encode(`wOF2:${url}:${"f".repeat(32_000)}`);
      return bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength);
    },
    loadGsapSource: async () => FAKE_GSAP_SOURCE,
  });

  // Warm bundled font + GSAP asset caches so benchmark measures per-interaction compile/hash cost
  await baseCompiler.compileDoc({
    htmlSource: "<div>warmup</div>",
    props: {},
    brandTokens: BRAND_TOKENS,
    fontCss: "",
    durationSec: 1,
    initialTimeSec: 0,
  });

  const client = new SolarisEngineClient({ baseUrl: "http://127.0.0.1:41731" });
  const cache = new GfxClipCompileCache();
  const brandTokensKey = JSON.stringify(BRAND_TOKENS);
  const brandFontCssDigest = computeBrandFontCssDigest(FOUR_MIB_FONT_CSS);

  let currentMetrics: ScenarioMetrics = {
    compileCalls: 0,
    registerCalls: 0,
    compileMs: 0,
    hashMs: 0,
    compileAndHashMs: 0,
    totalMs: 0,
  };

  let prevBaselineSignature = "";
  let prevBaselineDocs = new Map<string, string>();
  let prevOptSignature = "";
  let prevOptDocs = new Map<string, CompiledGfxDoc>();

  const applyStageUpdate = async (activeClips: StageOverlayClip[]) => {
    if (mode === "baseline") {
      // Baseline: coupled gfxKeySignature including trackId & start_sec, full recompile + full HTML hash
      const sig = activeClips
        .map(({ trackId, clip: c }) => {
          const gfx = c.payload.kind === "gfx" ? c.payload.gfx : null;
          return `${trackId}:${c.id}:${c.start_sec}:${c.duration_sec}:${c.label}:${gfx?.inline_html ?? ""}:${JSON.stringify(gfx?.props ?? {})}`;
        })
        .join("|");
      if (sig === prevBaselineSignature) return;
      prevBaselineSignature = sig;

      const entries = await Promise.all(
        activeClips.map(async ({ clip }) => {
          const gfx = clip.payload.kind === "gfx" ? clip.payload.gfx : null;
          currentMetrics.compileCalls += 1;
          const cStart = performance.now();
          const doc = await baseCompiler.compileDoc({
            htmlSource: gfx?.inline_html ?? "",
            props: { ...(gfx?.props ?? {}) },
            brandTokens: BRAND_TOKENS,
            fontCss: FOUR_MIB_FONT_CSS,
            durationSec: clip.duration_sec,
            initialTimeSec: 0,
          });
          currentMetrics.compileMs += performance.now() - cStart;
          return [clip.id, doc] as const;
        }),
      );
      const nextDocs = new Map(entries);
      // Baseline SandboxedGfxFrame re-runs registration for every clip whose doc changed,
      // and SolarisEngineClient.registerGfxSandbox(doc) hashes the full HTML string
      for (const [clipId, doc] of nextDocs.entries()) {
        if (prevBaselineDocs.get(clipId) !== doc) {
          currentMetrics.registerCalls += 1;
          // Measure hashGfxHtml cost that registerGfxSandbox(doc) performs when cacheKey is absent
          const hStart = performance.now();
          const fullHash = hashGfxHtml(doc);
          currentMetrics.hashMs += performance.now() - hStart;
          // Pass the already-computed hash so registerGfxSandbox doesn't double-hash in totalMs
          await client.registerGfxSandbox(doc, fullHash);
        }
      }
      prevBaselineDocs = nextDocs;
      return;
    }

    // Optimized: per-clip compile key (no start_sec/trackId) + bounded compile cache + compact cacheKey
    const plan = buildActiveGfxPlan(activeClips, brandTokensKey, brandFontCssDigest);
    if (plan.signature === prevOptSignature) return;
    prevOptSignature = plan.signature;

    const nextDocs = await compileActiveGfxIncremental({
      descriptors: plan.descriptors,
      cache,
      brandTokens: BRAND_TOKENS,
      brandFontCss: FOUR_MIB_FONT_CSS,
      compileDoc: async (opts) => {
        currentMetrics.compileCalls += 1;
        const cStart = performance.now();
        const doc = await baseCompiler.compileDoc(opts);
        currentMetrics.compileMs += performance.now() - cStart;
        return doc;
      },
      prevMap: prevOptDocs,
    });

    for (const [clipId, compiled] of nextDocs.entries()) {
      if (prevOptDocs.get(clipId)?.doc !== compiled.doc) {
        currentMetrics.registerCalls += 1;
        await client.registerGfxSandbox(compiled.doc, compiled.cacheKey);
      }
    }
    prevOptDocs = nextDocs;
  };

  try {
    // Initial 5 active overlays
    const baseOverlays = [
      makeOverlay("c1", 0, "Headline 1"),
      makeOverlay("c2", 0.5, "Headline 2"),
      makeOverlay("c3", 1.0, "Headline 3"),
      makeOverlay("c4", 1.5, "Headline 4"),
      makeOverlay("c5", 2.0, "Headline 5"),
    ];
    await applyStageUpdate(baseOverlays);

    // 1. 20 clip moves (only start_sec changes on c1)
    currentMetrics = { compileCalls: 0, registerCalls: 0, compileMs: 0, hashMs: 0, compileAndHashMs: 0, totalMs: 0 };
    const movesStart = performance.now();
    for (let i = 1; i <= 20; i += 1) {
      const moved = baseOverlays.map((entry, idx) =>
        idx === 0 ? makeOverlay("c1", i * 0.25, "Headline 1") : entry,
      );
      await applyStageUpdate(moved);
    }
    currentMetrics.totalMs = performance.now() - movesStart;
    currentMetrics.compileAndHashMs = currentMetrics.compileMs + currentMetrics.hashMs;
    const moves = { ...currentMetrics };

    // 2. 20 single-clip prop edits (only c3 props change)
    currentMetrics = { compileCalls: 0, registerCalls: 0, compileMs: 0, hashMs: 0, compileAndHashMs: 0, totalMs: 0 };
    const editsStart = performance.now();
    for (let i = 1; i <= 20; i += 1) {
      const edited = baseOverlays.map((entry) =>
        entry.clip.id === "c3" ? makeOverlay("c3", 1.0, `Edited Headline ${i}`) : entry,
      );
      await applyStageUpdate(edited);
    }
    currentMetrics.totalMs = performance.now() - editsStart;
    currentMetrics.compileAndHashMs = currentMetrics.compileMs + currentMetrics.hashMs;
    const edits = { ...currentMetrics };

    // 3. 20 playhead boundary crossings (adding a new 5th overlay while 4 remain active)
    currentMetrics = { compileCalls: 0, registerCalls: 0, compileMs: 0, hashMs: 0, compileAndHashMs: 0, totalMs: 0 };
    const crossingsStart = performance.now();
    const fourStable = baseOverlays.slice(0, 4);
    for (let i = 1; i <= 20; i += 1) {
      await applyStageUpdate([...fourStable, makeOverlay(`entering-${i}`, 2.0, `Entering ${i}`)]);
    }
    currentMetrics.totalMs = performance.now() - crossingsStart;
    currentMetrics.compileAndHashMs = currentMetrics.compileMs + currentMetrics.hashMs;
    const crossings = { ...currentMetrics };

    return { moves, edits, crossings };
  } finally {
    client.dispose();
    globalThis.fetch = origFetch;
  }
}

async function main() {
  const baseline = await runSuite("baseline");
  const optimized = await runSuite("optimized");

  const editCompileHashReductionPct =
    ((baseline.edits.compileAndHashMs - optimized.edits.compileAndHashMs) /
      Math.max(0.001, baseline.edits.compileAndHashMs)) *
    100;
  const crossingCompileHashReductionPct =
    ((baseline.crossings.compileAndHashMs - optimized.crossings.compileAndHashMs) /
      Math.max(0.001, baseline.crossings.compileAndHashMs)) *
    100;
  const moveTotalReductionPct =
    ((baseline.moves.totalMs - optimized.moves.totalMs) /
      Math.max(0.001, baseline.moves.totalMs)) *
    100;

  console.log("=== GFX Per-Clip Compile Cache Benchmark (5 overlays, 4 MiB brandFontCss) ===");
  console.table({
    "Moves (20x) - Baseline": {
      compileCalls: baseline.moves.compileCalls,
      registerCalls: baseline.moves.registerCalls,
      compileMs: Number(baseline.moves.compileMs.toFixed(2)),
      hashMs: Number(baseline.moves.hashMs.toFixed(2)),
      compileAndHashMs: Number(baseline.moves.compileAndHashMs.toFixed(2)),
      totalMs: Number(baseline.moves.totalMs.toFixed(2)),
    },
    "Moves (20x) - Optimized": {
      compileCalls: optimized.moves.compileCalls,
      registerCalls: optimized.moves.registerCalls,
      compileMs: Number(optimized.moves.compileMs.toFixed(2)),
      hashMs: Number(optimized.moves.hashMs.toFixed(2)),
      compileAndHashMs: Number(optimized.moves.compileAndHashMs.toFixed(2)),
      totalMs: Number(optimized.moves.totalMs.toFixed(2)),
    },
    "Single-clip edits (20x) - Baseline": {
      compileCalls: baseline.edits.compileCalls,
      registerCalls: baseline.edits.registerCalls,
      compileMs: Number(baseline.edits.compileMs.toFixed(2)),
      hashMs: Number(baseline.edits.hashMs.toFixed(2)),
      compileAndHashMs: Number(baseline.edits.compileAndHashMs.toFixed(2)),
      totalMs: Number(baseline.edits.totalMs.toFixed(2)),
    },
    "Single-clip edits (20x) - Optimized": {
      compileCalls: optimized.edits.compileCalls,
      registerCalls: optimized.edits.registerCalls,
      compileMs: Number(optimized.edits.compileMs.toFixed(2)),
      hashMs: Number(optimized.edits.hashMs.toFixed(2)),
      compileAndHashMs: Number(optimized.edits.compileAndHashMs.toFixed(2)),
      totalMs: Number(optimized.edits.totalMs.toFixed(2)),
    },
    "Boundary crossings (20x) - Baseline": {
      compileCalls: baseline.crossings.compileCalls,
      registerCalls: baseline.crossings.registerCalls,
      compileMs: Number(baseline.crossings.compileMs.toFixed(2)),
      hashMs: Number(baseline.crossings.hashMs.toFixed(2)),
      compileAndHashMs: Number(baseline.crossings.compileAndHashMs.toFixed(2)),
      totalMs: Number(baseline.crossings.totalMs.toFixed(2)),
    },
    "Boundary crossings (20x) - Optimized": {
      compileCalls: optimized.crossings.compileCalls,
      registerCalls: optimized.crossings.registerCalls,
      compileMs: Number(optimized.crossings.compileMs.toFixed(2)),
      hashMs: Number(optimized.crossings.hashMs.toFixed(2)),
      compileAndHashMs: Number(optimized.crossings.compileAndHashMs.toFixed(2)),
      totalMs: Number(optimized.crossings.totalMs.toFixed(2)),
    },
  });
  console.log(`Clip moves total time reduction: ${moveTotalReductionPct.toFixed(1)}%`);
  console.log(
    `Single-clip edit compile+hash time reduction: ${editCompileHashReductionPct.toFixed(1)}% (target >= 80%)`,
  );
  console.log(
    `Boundary crossing compile+hash time reduction: ${crossingCompileHashReductionPct.toFixed(1)}% (target >= 80%)`,
  );

  assert.equal(optimized.moves.compileCalls, 0, "Expected 0 compiles on clip moves");
  assert.equal(optimized.moves.registerCalls, 0, "Expected 0 sandbox registrations on clip moves");
  assert.equal(optimized.edits.compileCalls, 20, "Expected 1 compile per single-clip edit");
  assert.equal(
    optimized.crossings.compileCalls,
    20,
    "Expected 1 compile per newly entering overlay on boundary crossing",
  );
  assert.ok(
    editCompileHashReductionPct >= 80,
    `Expected >= 80% compile+hash time reduction on single-clip edits, got ${editCompileHashReductionPct.toFixed(1)}%`,
  );
  assert.ok(
    crossingCompileHashReductionPct >= 80,
    `Expected >= 80% compile+hash time reduction on boundary crossings, got ${crossingCompileHashReductionPct.toFixed(1)}%`,
  );
}

await main();
