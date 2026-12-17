import assert from "node:assert/strict";
import { describe, it } from "node:test";
import type { BrandTokens, Clip } from "@solaris/engine-client";
import type { BuildGfxDocOptions } from "@solaris/gfx-runtime/compile";
import {
  buildActiveGfxPlan,
  buildGfxClipCompileKey,
  compileActiveGfxIncremental,
  computeBrandFontCssDigest,
  GfxClipCompileCache,
  MAX_GFX_COMPILE_CACHE_ENTRIES,
  type CompiledGfxDoc,
} from "./gfxCompileCache.ts";
import type { StageOverlayClip } from "./overlayLayers.ts";
import {
  buildInFlightSandboxKey,
  createSandboxRegistrationRegistry,
  resolveSandboxedGfxDisplay,
  type SandboxedGfxState,
} from "./sandboxedGfxRegistry.ts";

const BASE_BRAND_TOKENS: BrandTokens = {
  bg: "#080404",
  surface: "#1A0E0E",
  ink: "#F7F5EF",
  accent: "#F05A00",
  accent_secondary: "#F7B733",
  font_display: "Sora",
  font_body: "Sora",
};

function makeGfxOverlay(
  id: string,
  overrides: {
    trackId?: string;
    start_sec?: number;
    duration_sec?: number;
    label?: string;
    inline_html?: string;
    props?: Record<string, unknown>;
  } = {},
): StageOverlayClip {
  const clip: Clip = {
    id,
    label: overrides.label ?? `Overlay ${id}`,
    start_sec: overrides.start_sec ?? 0,
    duration_sec: overrides.duration_sec ?? 4,
    source_in_sec: 0,
    payload: {
      kind: "gfx",
      gfx: {
        asset_id: "custom",
        inline_html: overrides.inline_html ?? `<div data-duration="4">{{headline}}</div>`,
        props: overrides.props ?? { headline: `Title ${id}` },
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
  return {
    trackId: overrides.trackId ?? "g1",
    clip,
  };
}

describe("gfxCompileCache", () => {
  it("excludes start_sec and trackId from per-clip compile keys so moving a clip triggers 0 compiles", async () => {
    const brandTokensKey = JSON.stringify(BASE_BRAND_TOKENS);
    const brandFontCss = "@font-face { font-family: 'CustomBrand'; src: url(data:font/woff2;base64,AAAA); }";
    const fontDigest = computeBrandFontCssDigest(brandFontCss);

    const initial = [
      makeGfxOverlay("c1", { trackId: "g1", start_sec: 1.0 }),
      makeGfxOverlay("c2", { trackId: "t1", start_sec: 2.0 }),
      makeGfxOverlay("c3", { trackId: "t2", start_sec: 3.0 }),
    ];

    const cache = new GfxClipCompileCache();
    let compileCalls = 0;
    const compileDoc = async (opts: BuildGfxDocOptions) => {
      compileCalls += 1;
      return `<html><body>${opts.htmlSource}:${JSON.stringify(opts.props)}:${opts.durationSec}</body></html>`;
    };

    const plan1 = buildActiveGfxPlan(initial, brandTokensKey, fontDigest);
    const map1 = await compileActiveGfxIncremental({
      descriptors: plan1.descriptors,
      cache,
      brandTokens: BASE_BRAND_TOKENS,
      brandFontCss,
      compileDoc,
      prevMap: new Map(),
    });
    assert.equal(compileCalls, 3);
    assert.equal(map1.size, 3);

    // Move c1 in time and change its trackId
    const moved = [
      makeGfxOverlay("c1", { trackId: "t2", start_sec: 9.75 }),
      makeGfxOverlay("c2", { trackId: "t1", start_sec: 2.0 }),
      makeGfxOverlay("c3", { trackId: "t2", start_sec: 3.0 }),
    ];

    // Regression guard: start_sec and trackId must NOT enter the compile key
    assert.equal(
      buildGfxClipCompileKey(initial[0].clip, brandTokensKey, fontDigest),
      buildGfxClipCompileKey(moved[0].clip, brandTokensKey, fontDigest),
    );

    const plan2 = buildActiveGfxPlan(moved, brandTokensKey, fontDigest);
    assert.equal(plan2.signature, plan1.signature);

    const map2 = await compileActiveGfxIncremental({
      descriptors: plan2.descriptors,
      cache,
      brandTokens: BASE_BRAND_TOKENS,
      brandFontCss,
      compileDoc,
      prevMap: map1,
    });
    assert.equal(compileCalls, 3, "Moving an overlay must trigger 0 recompilations");
    assert.equal(map2, map1, "Map reference should stay identical when no clip changed");
  });

  it("compiles only the edited clip among K active overlays and preserves doc references for K - 1 clips", async () => {
    const brandTokensKey = JSON.stringify(BASE_BRAND_TOKENS);
    const fontDigest = computeBrandFontCssDigest("");
    const cache = new GfxClipCompileCache();

    let compileCalls = 0;
    const compileDoc = async (opts: BuildGfxDocOptions) => {
      compileCalls += 1;
      return `<html><body>${opts.htmlSource}:${JSON.stringify(opts.props)}:${compileCalls}</body></html>`;
    };

    const overlays = [
      makeGfxOverlay("c1", { props: { headline: "One" } }),
      makeGfxOverlay("c2", { props: { headline: "Two" } }),
      makeGfxOverlay("c3", { props: { headline: "Three" } }),
      makeGfxOverlay("c4", { props: { headline: "Four" } }),
      makeGfxOverlay("c5", { props: { headline: "Five" } }),
    ];

    const plan1 = buildActiveGfxPlan(overlays, brandTokensKey, fontDigest);
    const map1 = await compileActiveGfxIncremental({
      descriptors: plan1.descriptors,
      cache,
      brandTokens: BASE_BRAND_TOKENS,
      compileDoc,
      prevMap: new Map(),
    });
    assert.equal(compileCalls, 5);

    // Edit props on only c3
    const edited = overlays.map((entry) =>
      entry.clip.id === "c3"
        ? makeGfxOverlay("c3", { props: { headline: "Three (edited)" } })
        : entry,
    );

    const plan2 = buildActiveGfxPlan(edited, brandTokensKey, fontDigest);
    assert.notEqual(plan2.signature, plan1.signature);

    const map2 = await compileActiveGfxIncremental({
      descriptors: plan2.descriptors,
      cache,
      brandTokens: BASE_BRAND_TOKENS,
      compileDoc,
      prevMap: map1,
    });

    assert.equal(compileCalls, 6, "Editing 1 clip must trigger exactly 1 compile");
    for (const unchangedId of ["c1", "c2", "c4", "c5"]) {
      assert.strictEqual(
        map2.get(unchangedId)?.doc,
        map1.get(unchangedId)?.doc,
        `Unchanged clip ${unchangedId} must preserve exact doc string reference`,
      );
      assert.strictEqual(
        map2.get(unchangedId),
        map1.get(unchangedId),
        `Unchanged clip ${unchangedId} must preserve exact entry reference`,
      );
    }
    assert.notEqual(map2.get("c3")?.doc, map1.get("c3")?.doc);
  });

  it("compiles only the newly entering overlay when crossing a playhead boundary", async () => {
    const brandTokensKey = JSON.stringify(BASE_BRAND_TOKENS);
    const fontDigest = computeBrandFontCssDigest("");
    const cache = new GfxClipCompileCache();

    let compileCalls = 0;
    const compileDoc = async (opts: BuildGfxDocOptions) => {
      compileCalls += 1;
      return `<html>${JSON.stringify(opts.props)}</html>`;
    };

    const activeBefore = [
      makeGfxOverlay("c1"),
      makeGfxOverlay("c2"),
      makeGfxOverlay("c3"),
      makeGfxOverlay("c4"),
    ];
    const plan1 = buildActiveGfxPlan(activeBefore, brandTokensKey, fontDigest);
    const map1 = await compileActiveGfxIncremental({
      descriptors: plan1.descriptors,
      cache,
      brandTokens: BASE_BRAND_TOKENS,
      compileDoc,
      prevMap: new Map(),
    });
    assert.equal(compileCalls, 4);

    // Playhead crosses into c5 while c1..c4 remain active
    const activeAfter = [...activeBefore, makeGfxOverlay("c5")];
    const plan2 = buildActiveGfxPlan(activeAfter, brandTokensKey, fontDigest);
    const map2 = await compileActiveGfxIncremental({
      descriptors: plan2.descriptors,
      cache,
      brandTokens: BASE_BRAND_TOKENS,
      compileDoc,
      prevMap: map1,
    });
    assert.equal(compileCalls, 5, "Only the newly active overlay should compile");
    for (const id of ["c1", "c2", "c3", "c4"]) {
      assert.strictEqual(map2.get(id)?.doc, map1.get(id)?.doc);
    }
    assert.ok(map2.get("c5")?.doc);

    // Crossing back out of c5 triggers 0 compiles
    const plan3 = buildActiveGfxPlan(activeBefore, brandTokensKey, fontDigest);
    const map3 = await compileActiveGfxIncremental({
      descriptors: plan3.descriptors,
      cache,
      brandTokens: BASE_BRAND_TOKENS,
      compileDoc,
      prevMap: map2,
    });
    assert.equal(compileCalls, 5, "Removing an overlay must trigger 0 compiles");
    assert.equal(map3.size, 4);
    assert.equal(map3.has("c5"), false);
  });

  it("evicts least-recently-used entries once the compile cache exceeds its 128-entry bound", () => {
    const cache = new GfxClipCompileCache(MAX_GFX_COMPILE_CACHE_ENTRIES);
    for (let i = 0; i < MAX_GFX_COMPILE_CACHE_ENTRIES + 10; i += 1) {
      const entry: CompiledGfxDoc = {
        compileKey: `key-${i}`,
        cacheKey: `hash-${i}`,
        doc: `<html>${i}</html>`,
      };
      cache.set(entry);
    }
    assert.equal(cache.size, MAX_GFX_COMPILE_CACHE_ENTRIES);
    assert.equal(cache.get("key-0"), undefined);
    assert.equal(cache.get("key-9"), undefined);
    assert.ok(cache.get("key-10"));
    assert.ok(cache.get(`key-${MAX_GFX_COMPILE_CACHE_ENTRIES + 9}`));
  });
});

describe("sandboxedGfxRegistry & SandboxedGfxFrame seamless swap", () => {
  it("keeps the previous resolved iframe mounted while a newer doc registers and swaps only on completion", () => {
    // Initial mount with client: waiting for first registration
    const initial: SandboxedGfxState = { doc: "<html>v1</html>", url: null, fallbackSrcDoc: false };
    assert.deepEqual(
      resolveSandboxedGfxDisplay(initial, { hasClient: true, doc: "<html>v1</html>", visible: true }),
      { shouldRender: false, src: undefined, srcDoc: undefined },
    );

    // First registration resolves -> iframe mounts with url1
    const resolvedV1: SandboxedGfxState = {
      doc: "<html>v1</html>",
      url: "http://127.0.0.1:41731/api/v1/gfx/sandbox/sb-1",
      fallbackSrcDoc: false,
    };
    assert.deepEqual(
      resolveSandboxedGfxDisplay(resolvedV1, { hasClient: true, doc: "<html>v1</html>", visible: true }),
      {
        shouldRender: true,
        src: "http://127.0.0.1:41731/api/v1/gfx/sandbox/sb-1",
        srcDoc: undefined,
      },
    );

    // Newer doc v2 arrives and registration is in flight -> MUST keep previous iframe mounted!
    const inFlightDisplay = resolveSandboxedGfxDisplay(resolvedV1, {
      hasClient: true,
      doc: "<html>v2</html>",
      visible: true,
    });
    assert.equal(
      inFlightDisplay.shouldRender,
      true,
      "SandboxedGfxFrame must NOT unmount iframe while replacement sandbox URL registers",
    );
    assert.equal(inFlightDisplay.src, "http://127.0.0.1:41731/api/v1/gfx/sandbox/sb-1");
    assert.equal(inFlightDisplay.srcDoc, undefined);

    // Registration for v2 resolves -> swaps src to url2
    const resolvedV2: SandboxedGfxState = {
      doc: "<html>v2</html>",
      url: "http://127.0.0.1:41731/api/v1/gfx/sandbox/sb-2",
      fallbackSrcDoc: false,
    };
    assert.deepEqual(
      resolveSandboxedGfxDisplay(resolvedV2, { hasClient: true, doc: "<html>v2</html>", visible: true }),
      {
        shouldRender: true,
        src: "http://127.0.0.1:41731/api/v1/gfx/sandbox/sb-2",
        srcDoc: undefined,
      },
    );
  });

  it("preserves srcDoc fallback when client is absent or when registration fails", () => {
    // No client -> renders doc directly via srcDoc
    assert.deepEqual(
      resolveSandboxedGfxDisplay(
        { doc: "<html>v1</html>", url: null, fallbackSrcDoc: true },
        { hasClient: false, doc: "<html>v2</html>", visible: true },
      ),
      { shouldRender: true, src: undefined, srcDoc: "<html>v2</html>" },
    );

    // Client registration error -> falls back to srcDoc for the failed doc
    const errored: SandboxedGfxState = {
      doc: "<html>v2-error</html>",
      url: null,
      fallbackSrcDoc: true,
    };
    assert.deepEqual(
      resolveSandboxedGfxDisplay(errored, {
        hasClient: true,
        doc: "<html>v2-error</html>",
        visible: true,
      }),
      { shouldRender: true, src: undefined, srcDoc: "<html>v2-error</html>" },
    );
  });

  it("keys inFlightSandboxRegistrations by compact cache key instead of raw HTML and deduplicates concurrent calls", async () => {
    const registry = createSandboxRegistrationRegistry();
    const resolvers: Array<(url: string) => void> = [];
    let registerCalls = 0;

    const fakeClient = {
      getBaseUrl: () => "http://127.0.0.1:41731",
      registerGfxSandbox: (_html: string, _cacheKey?: string) => {
        registerCalls += 1;
        return new Promise<string>((resolve) => {
          resolvers.push(resolve);
        });
      },
    };

    const bigHtml = `<html><body>${"X".repeat(200_000)}</body></html>`;
    const p1 = registry.getOrRegister(fakeClient, bigHtml, "clip-1-compact-key");
    const p2 = registry.getOrRegister(fakeClient, bigHtml, "clip-1-compact-key");
    assert.strictEqual(p1, p2, "Concurrent registrations for same compact key must share Promise");
    assert.equal(registerCalls, 1);

    const keys = registry.getInFlightKeys();
    assert.equal(keys.length, 1);
    assert.equal(keys[0], buildInFlightSandboxKey("http://127.0.0.1:41731", bigHtml, "clip-1-compact-key"));
    assert.ok(keys[0].length < 128, `Expected compact in-flight key, got length ${keys[0].length}`);
    assert.ok(!keys[0].includes("<html>"), "In-flight key must never embed raw HTML");

    resolvers[0]("http://127.0.0.1:41731/api/v1/gfx/sandbox/sb-1");
    assert.equal(await p1, "http://127.0.0.1:41731/api/v1/gfx/sandbox/sb-1");
    assert.equal(registry.size(), 0);
  });
});
