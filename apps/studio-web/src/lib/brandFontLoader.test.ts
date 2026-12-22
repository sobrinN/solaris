import assert from "node:assert/strict";
import { describe, it } from "node:test";
import type { BrandPlaybook, BrandReferenceAsset } from "@solaris/engine-client";
import { buildSandboxedGfxDocCore } from "@solaris/gfx-runtime/compile";
import {
  blobToBase64Async,
  buildBrandFontFaceRule,
  computeBrandFontSignature,
  createBrandFontLoader,
  MAX_BRAND_FONT_BYTES,
  resolveBrandFontFormat,
  sanitizeBrandFontFamily,
  selectBrandFontAssets,
} from "./brandFontLoader.ts";

function makeFontAsset(
  id: string,
  name: string,
  overrides: Partial<BrandReferenceAsset> = {},
): BrandReferenceAsset {
  return {
    id,
    name,
    kind: "font",
    path: `brands/b1/${name}`,
    notes: "",
    added_at: "2026-01-01T00:00:00Z",
    intelligence: {} as BrandReferenceAsset["intelligence"],
    ...overrides,
  };
}

function makeBrand(
  id: string,
  referenceMedia: BrandReferenceAsset[],
  overrides: Partial<BrandPlaybook> = {},
): BrandPlaybook {
  return {
    id,
    name: `Brand ${id}`,
    brand_md: "# Brand guidelines",
    tokens: {
      bg: "#080404",
      surface: "#1A0E0E",
      ink: "#F7F5EF",
      accent: "#F05A00",
      accent_secondary: "#F7B733",
      font_display: "Sora",
      font_body: "Sora",
    },
    pacing_rules: "Fast cuts",
    reference_media: referenceMedia,
    updated_at: "2026-01-01T00:00:00Z",
    ...overrides,
  };
}

function makeFontResponse(bytes: Uint8Array, status = 200): Response {
  const copy = new Uint8Array(bytes.byteLength);
  copy.set(bytes);
  return new Response(copy, { status });
}

describe("brandFontLoader", () => {
  it("computes a stable signature that ignores unrelated BrandPlaybook updates and non-font assets", () => {
    const f1 = makeFontAsset("f1", "DisplayBold.woff2");
    const f2 = makeFontAsset("f2", "BodyRegular.ttf");
    const logo = makeFontAsset("logo1", "logo.png", { kind: "logo" });

    const brand = makeBrand("brand-a", [logo, f1, f2]);
    const baseSig = computeBrandFontSignature(brand);
    assert.notEqual(baseSig, "");

    // Unrelated BrandPlaybook mutations must produce the exact same signature
    const editedCopy = makeBrand("brand-a", [logo, f1, f2], {
      brand_md: "# Updated copy and messaging",
      pacing_rules: "Slow cinematic pacing",
      tokens: { ...brand.tokens, accent: "#C31818", font_display: "Inter" },
      updated_at: "2026-06-01T12:00:00Z",
    });
    assert.equal(computeBrandFontSignature(editedCopy), baseSig);

    // Adding/editing non-font reference media must not change the signature
    const extraNonFont = makeBrand("brand-a", [
      logo,
      f1,
      makeFontAsset("lut1", "warm.cube", { kind: "lut_cube" }),
      f2,
      makeFontAsset("doc1", "guide.pdf", { kind: "document" }),
    ]);
    assert.equal(computeBrandFontSignature(extraNonFont), baseSig);

    // Changing brand ID, font id, name, path, or added_at MUST change the signature
    assert.notEqual(computeBrandFontSignature(makeBrand("brand-b", [f1, f2])), baseSig);
    assert.notEqual(
      computeBrandFontSignature(makeBrand("brand-a", [{ ...f1, id: "f1-new" }, f2])),
      baseSig,
    );
    assert.notEqual(
      computeBrandFontSignature(makeBrand("brand-a", [{ ...f1, name: "DisplayLight.woff2" }, f2])),
      baseSig,
    );
    assert.notEqual(
      computeBrandFontSignature(makeBrand("brand-a", [{ ...f1, path: "brands/b1/v2.woff2" }, f2])),
      baseSig,
    );
    assert.notEqual(
      computeBrandFontSignature(
        makeBrand("brand-a", [{ ...f1, added_at: "2026-02-01T00:00:00Z" }, f2]),
      ),
      baseSig,
    );

    // Empty / null brands return empty signature
    assert.equal(computeBrandFontSignature(null), "");
    assert.equal(computeBrandFontSignature(makeBrand("brand-a", [logo])), "");

    // 5th+ font asset is ignored due to the 4-font cap
    const fourFonts = [1, 2, 3, 4].map((i) => makeFontAsset(`f${i}`, `Font${i}.woff2`));
    const fiveFonts = [...fourFonts, makeFontAsset("f5", "Font5.woff2")];
    assert.equal(
      computeBrandFontSignature(makeBrand("brand-a", fourFonts)),
      computeBrandFontSignature(makeBrand("brand-a", fiveFonts)),
    );
    assert.equal(selectBrandFontAssets(makeBrand("brand-a", fiveFonts)).length, 4);
  });

  it("fetches up to 4 brand fonts concurrently via Promise.all and passes credentials + AbortSignal", async () => {
    const fonts = [1, 2, 3, 4, 5].map((i) => makeFontAsset(`f${i}`, `Custom${i}.woff2`));
    let inFlight = 0;
    let maxInFlight = 0;
    const seenCredentials: Array<RequestCredentials | undefined> = [];
    const seenSignals: Array<AbortSignal | null | undefined> = [];

    // Barrier that only releases once all 4 fetches are simultaneously in-flight.
    // If fetches ever regress to sequential execution, this test will fail/timeout.
    let releaseBarrier!: () => void;
    const allFourStarted = new Promise<void>((resolve) => {
      releaseBarrier = resolve;
    });

    const loader = createBrandFontLoader({
      fetchFn: async (url, init) => {
        seenCredentials.push(init.credentials);
        seenSignals.push(init.signal);
        inFlight += 1;
        maxInFlight = Math.max(maxInFlight, inFlight);
        if (inFlight === 4) {
          releaseBarrier();
        }
        await Promise.race([
          allFourStarted,
          new Promise<never>((_, reject) =>
            setTimeout(() => reject(new Error("Expected 4 concurrent font fetches")), 250),
          ),
        ]);
        inFlight -= 1;
        return makeFontResponse(new TextEncoder().encode(`wOF2:${url}`));
      },
    });

    const controller = new AbortController();
    const css = await loader.loadBrandFontsCss({
      brandId: "brand-a",
      fontAssets: fonts,
      getStreamUrl: (bid, aid) => `/api/v1/brands/${bid}/media/${aid}/stream`,
      signal: controller.signal,
    });

    assert.equal(maxInFlight, 4, "Expected all 4 brand fonts to be fetched concurrently");
    assert.equal(seenCredentials.length, 4, "Expected 4-font limit to be enforced");
    assert.ok(
      seenCredentials.every((c) => c === "include"),
      "Expected credentials: 'include' on every font fetch",
    );
    assert.ok(
      seenSignals.every((s) => s === controller.signal),
      "Expected AbortController signal to be forwarded to every font fetch",
    );
    assert.match(css, /font-family: "Custom1"/);
    assert.match(css, /font-family: "Custom4"/);
    assert.doesNotMatch(css, /font-family: "Custom5"/);
  });

  it("reuses cached @font-face rules on brand re-selection and enforces bounded LRU eviction", async () => {
    const fetchCalls: string[] = [];
    const loader = createBrandFontLoader({
      maxCacheEntries: 3,
      fetchFn: async (url) => {
        fetchCalls.push(url);
        return makeFontResponse(new TextEncoder().encode(`font:${url}`));
      },
    });

    const brandAFonts = [
      makeFontAsset("f1", "Alpha.woff2"),
      makeFontAsset("f2", "Beta.woff"),
    ];
    const brandBFonts = [makeFontAsset("f3", "Gamma.otf")];
    const brandCFonts = [makeFontAsset("f4", "Delta.ttf")];
    const getUrl = (bid: string, aid: string) => `/api/${bid}/${aid}`;

    // 1. Load Brand A (2 fetches, cache size = 2)
    const cssA1 = await loader.loadBrandFontsCss({
      brandId: "brand-a",
      fontAssets: brandAFonts,
      getStreamUrl: getUrl,
    });
    assert.equal(fetchCalls.length, 2);
    assert.equal(loader.size(), 2);

    // 2. Switch to Brand B (1 fetch, cache size = 3)
    await loader.loadBrandFontsCss({
      brandId: "brand-b",
      fontAssets: brandBFonts,
      getStreamUrl: getUrl,
    });
    assert.equal(fetchCalls.length, 3);
    assert.equal(loader.size(), 3);

    // 3. Switch back to Brand A -> 100% cache hit (zero additional fetches), refreshes LRU order
    const cssA2 = await loader.loadBrandFontsCss({
      brandId: "brand-a",
      fontAssets: brandAFonts,
      getStreamUrl: getUrl,
    });
    assert.equal(cssA2, cssA1);
    assert.equal(fetchCalls.length, 3);

    // 4. Load Brand C -> exceeds maxCacheEntries (3), evicts LRU entry (Brand B's Gamma)
    await loader.loadBrandFontsCss({
      brandId: "brand-c",
      fontAssets: brandCFonts,
      getStreamUrl: getUrl,
    });
    assert.equal(fetchCalls.length, 4);
    assert.equal(loader.size(), 3);

    // 5. Brand A is still cached (zero fetches), whereas Brand B was evicted (1 fetch)
    await loader.loadBrandFontsCss({
      brandId: "brand-a",
      fontAssets: brandAFonts,
      getStreamUrl: getUrl,
    });
    assert.equal(fetchCalls.length, 4);

    await loader.loadBrandFontsCss({
      brandId: "brand-b",
      fontAssets: brandBFonts,
      getStreamUrl: getUrl,
    });
    assert.equal(fetchCalls.length, 5);
    assert.equal(loader.size(), 3);
  });

  it("aborts in-flight requests on cleanup, evicts aborted entries, and recovers cleanly on retry", async () => {
    let attempts = 0;
    let abortedCount = 0;

    const loader = createBrandFontLoader({
      fetchFn: async (_url, init) => {
        attempts += 1;
        if (attempts === 1) {
          return await new Promise<Response>((_resolve, reject) => {
            init.signal?.addEventListener(
              "abort",
              () => {
                abortedCount += 1;
                reject(new DOMException("Aborted", "AbortError"));
              },
              { once: true },
            );
          });
        }
        return makeFontResponse(new TextEncoder().encode("recovered-font-bytes"));
      },
    });

    const font = makeFontAsset("f1", "Headline.woff2");
    const controller = new AbortController();

    const firstLoad = loader.loadBrandFontsCss({
      brandId: "brand-a",
      fontAssets: [font],
      getStreamUrl: (bid, aid) => `/api/${bid}/${aid}`,
      signal: controller.signal,
    });

    // Abort mid-flight (simulating brand switch or unmount cleanup)
    controller.abort();
    const abortedCss = await firstLoad;
    assert.equal(abortedCss, "");
    assert.equal(abortedCount, 1);
    assert.equal(loader.size(), 0, "Aborted entry must be evicted from cache");

    // Subsequent mount / retry must refetch and succeed
    const recoveredCss = await loader.loadBrandFontsCss({
      brandId: "brand-a",
      fontAssets: [font],
      getStreamUrl: (bid, aid) => `/api/${bid}/${aid}`,
    });
    assert.equal(attempts, 2);
    assert.match(recoveredCss, /font-family: "Headline"/);
    assert.equal(loader.size(), 1);
  });

  it("evicts transient HTTP/network failures and gracefully skips single-font failures", async () => {
    let f1Attempts = 0;
    const loader = createBrandFontLoader({
      fetchFn: async (url) => {
        if (url.endsWith("/f1")) {
          f1Attempts += 1;
          if (f1Attempts === 1) {
            return new Response("Service Unavailable", { status: 503 });
          }
          return makeFontResponse(new TextEncoder().encode("f1-recovered"));
        }
        return makeFontResponse(new TextEncoder().encode("f2-ok"));
      },
    });

    const f1 = makeFontAsset("f1", "Primary.woff2");
    const f2 = makeFontAsset("f2", "Secondary.woff2");

    // First attempt: f1 fails with 503, f2 succeeds and is returned + cached
    const partialCss = await loader.loadBrandFontsCss({
      brandId: "brand-a",
      fontAssets: [f1, f2],
      getStreamUrl: (bid, aid) => `/api/${bid}/${aid}`,
    });
    assert.doesNotMatch(partialCss, /font-family: "Primary"/);
    assert.match(partialCss, /font-family: "Secondary"/);
    assert.equal(loader.size(), 1);

    // Second attempt: f1 retries and succeeds while f2 is served from cache
    const fullCss = await loader.loadBrandFontsCss({
      brandId: "brand-a",
      fontAssets: [f1, f2],
      getStreamUrl: (bid, aid) => `/api/${bid}/${aid}`,
    });
    assert.equal(f1Attempts, 2);
    assert.match(fullCss, /font-family: "Primary"/);
    assert.match(fullCss, /font-family: "Secondary"/);
    assert.equal(loader.size(), 2);
  });

  it("skips empty, oversized (> 6 MiB), and unsanitizable font assets without breaking valid fonts", async () => {
    const fetchedIds: string[] = [];
    const loader = createBrandFontLoader({
      fetchFn: async (url) => {
        fetchedIds.push(url);
        if (url.endsWith("/empty")) {
          return makeFontResponse(new Uint8Array(0));
        }
        if (url.endsWith("/huge")) {
          return makeFontResponse(new Uint8Array(MAX_BRAND_FONT_BYTES + 1));
        }
        return makeFontResponse(new TextEncoder().encode("valid-font"));
      },
    });

    const css = await loader.loadBrandFontsCss({
      brandId: "brand-a",
      fontAssets: [
        makeFontAsset("bad-name", "!!!.woff2"),
        makeFontAsset("empty", "Empty.woff2"),
        makeFontAsset("huge", "Huge.woff2"),
        makeFontAsset("ok", "Valid.woff2"),
      ],
      getStreamUrl: (_bid, aid) => `/api/${aid}`,
    });

    // Invalid family name is skipped before fetch
    assert.ok(!fetchedIds.includes("/api/bad-name"));
    assert.doesNotMatch(css, /font-family: "Empty"/);
    assert.doesNotMatch(css, /font-family: "Huge"/);
    assert.match(css, /font-family: "Valid"/);
  });

  it("uses FileReader.readAsDataURL asynchronously when available and aborts cleanly", async () => {
    const origFileReader = globalThis.FileReader;
    let readAsDataUrlCalls = 0;
    let readerAborted = false;

    class MockFileReader {
      result: string | ArrayBuffer | null = null;
      error: DOMException | null = null;
      onload: (() => void) | null = null;
      onerror: (() => void) | null = null;
      onabort: (() => void) | null = null;
      private timer: ReturnType<typeof setTimeout> | null = null;

      readAsDataURL(blob: Blob) {
        readAsDataUrlCalls += 1;
        void blob.arrayBuffer().then((buf) => {
          const b64 = Buffer.from(buf).toString("base64");
          this.timer = setTimeout(() => {
            this.result = `data:application/octet-stream;base64,${b64}`;
            this.onload?.();
          }, 5);
        });
      }

      abort() {
        readerAborted = true;
        if (this.timer) clearTimeout(this.timer);
        this.onabort?.();
      }
    }

    try {
      (globalThis as Record<string, unknown>).FileReader = MockFileReader;
      const blob = new Blob([new TextEncoder().encode("hello-font")]);
      const encoded = await blobToBase64Async(blob);
      assert.equal(readAsDataUrlCalls, 1);
      assert.equal(encoded, Buffer.from("hello-font").toString("base64"));

      // Verify AbortSignal triggers reader.abort()
      const controller = new AbortController();
      const pending = blobToBase64Async(blob, controller.signal);
      controller.abort();
      await assert.rejects(pending, { name: "AbortError" });
      assert.equal(readerAborted, true);
    } finally {
      (globalThis as Record<string, unknown>).FileReader = origFileReader;
    }
  });

  it("maintains strict @font-face parity with compileCore.ts CSP and gfx_render.rs", async () => {
    // Verify extension-to-MIME/format mapping
    assert.deepEqual(resolveBrandFontFormat("Brand.woff2"), {
      mime: "font/woff2",
      format: "woff2",
    });
    assert.deepEqual(resolveBrandFontFormat("Brand.WOFF"), {
      mime: "font/woff",
      format: "woff",
    });
    assert.deepEqual(resolveBrandFontFormat("Brand.otf"), {
      mime: "font/otf",
      format: "opentype",
    });
    assert.deepEqual(resolveBrandFontFormat("Brand.ttf"), {
      mime: "font/ttf",
      format: "truetype",
    });

    // Verify family sanitization strips extension and unsafe CSS characters
    assert.equal(
      sanitizeBrandFontFamily(`My Brand_01-Bold";</style><script>.woff2`),
      "My Brand_01-Boldstylescript",
    );

    const payloadBytes = new TextEncoder().encode("wOF2-parity-payload");
    const expectedB64 = Buffer.from(payloadBytes).toString("base64");
    const loader = createBrandFontLoader({
      fetchFn: async () => makeFontResponse(payloadBytes),
    });

    const fontCss = await loader.loadBrandFontsCss({
      brandId: "brand-parity",
      fontAssets: [
        makeFontAsset("f1", "Acme Display.woff2"),
        makeFontAsset("f2", "Acme_Body-Regular.woff"),
        makeFontAsset("f3", "Acme Serif.otf"),
        makeFontAsset("f4", "Acme Mono.ttf"),
      ],
      getStreamUrl: (bid, aid) => `/api/${bid}/${aid}`,
    });

    const expectedCss = [
      buildBrandFontFaceRule("Acme Display", "font/woff2", "woff2", expectedB64),
      buildBrandFontFaceRule("Acme_Body-Regular", "font/woff", "woff", expectedB64),
      buildBrandFontFaceRule("Acme Serif", "font/otf", "opentype", expectedB64),
      buildBrandFontFaceRule("Acme Mono", "font/ttf", "truetype", expectedB64),
    ].join("\n");
    assert.equal(fontCss, expectedCss);

    // Compile into sandboxed GFX document and verify CSP + embedded data: URI contract
    const doc = buildSandboxedGfxDocCore({
      htmlSource: `<div style="font-family: 'Acme Display'">Hello</div>`,
      props: {},
      brandTokens: {
        bg: "#080404",
        surface: "#1A0E0E",
        ink: "#F7F5EF",
        accent: "#F05A00",
        accent_secondary: "#F7B733",
        font_display: "Acme Display",
        font_body: "Acme_Body-Regular",
      },
      durationSec: 3,
      fontCss,
      gsapSource: "window.gsap = {};",
    });

    assert.match(doc, /font-src data:;/);
    assert.ok(doc.includes(expectedCss));
  });
});
