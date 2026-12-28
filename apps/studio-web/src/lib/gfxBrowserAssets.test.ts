import assert from "node:assert/strict";
import { describe, it } from "node:test";
import type { BundledFontId } from "@solaris/gfx-runtime/compile";
import { arrayBufferToBase64, createGfxBrowserCompiler } from "./gfxBrowserAssets.ts";

const TEST_FONT_URLS: Record<BundledFontId, string> = {
  sora: "/assets/sora-latin-wght-normal.woff2",
  "instrument-serif-normal": "/assets/instrument-serif-latin-400-normal.woff2",
  "instrument-serif-italic": "/assets/instrument-serif-latin-400-italic.woff2",
  inter: "/assets/inter-latin-wght-normal.woff2",
  "jetbrains-mono": "/assets/jetbrains-mono-latin-wght-normal.woff2",
};

const BASE_BRAND_TOKENS = {
  bg: "#080404",
  surface: "#1A0E0E",
  ink: "#F7F5EF",
  accent: "#F05A00",
  accent_secondary: "#F7B733",
  font_display: "Sora",
  font_body: "Sora",
};

function makeFakeFontBuffer(label: string): ArrayBuffer {
  const bytes = new TextEncoder().encode(`wOF2:${label}`);
  return bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength);
}

describe("gfxBrowserAssets", () => {
  it("selectively fetches only referenced fonts and caches encoded data URIs and GSAP across renders", async () => {
    const fetchedUrls: string[] = [];
    let gsapLoads = 0;

    const compiler = createGfxBrowserCompiler({
      fontUrls: TEST_FONT_URLS,
      fetchFont: async (url) => {
        fetchedUrls.push(url);
        return makeFakeFontBuffer(url);
      },
      loadGsapSource: async () => {
        gsapLoads += 1;
        return "window.gsap = { version: '3.15.1', timeline: () => ({ pause(){}, seek(){} }) };";
      },
    });

    // 1. Sora-only clip fetches only Sora + GSAP once
    const soraDoc1 = await compiler.compileDoc({
      htmlSource: '<div class="clip" data-duration="2">{{title}}</div>',
      props: { title: "Hello Sora" },
      brandTokens: BASE_BRAND_TOKENS,
      durationSec: 2,
    });
    assert.deepEqual(fetchedUrls, [TEST_FONT_URLS.sora]);
    assert.equal(gsapLoads, 1);

    const expectedSoraB64 = arrayBufferToBase64(makeFakeFontBuffer(TEST_FONT_URLS.sora));
    assert.match(
      soraDoc1,
      new RegExp(
        `@font-face\\s*\\{[^}]*font-family:\\s*"Sora";[^}]*font-display:\\s*block;[^}]*src:\\s*url\\("data:font/woff2;base64,${expectedSoraB64.replace(/[+]/g, "\\+")}"\\)\\s*format\\("woff2"\\);`,
      ),
    );
    assert.doesNotMatch(soraDoc1, /font-family:\s*"Instrument Serif"/);
    assert.doesNotMatch(soraDoc1, /font-family:\s*"Inter"/);
    assert.doesNotMatch(soraDoc1, /font-family:\s*"JetBrains Mono"/);

    // 2. Second Sora-only render hits both font and GSAP caches (zero additional fetches)
    const soraDoc2 = await compiler.compileDoc({
      htmlSource: '<div class="clip" data-duration="3">Second clip</div>',
      props: {},
      brandTokens: BASE_BRAND_TOKENS,
      durationSec: 3,
    });
    assert.deepEqual(fetchedUrls, [TEST_FONT_URLS.sora]);
    assert.equal(gsapLoads, 1);
    assert.match(soraDoc2, /font-family:\s*"Sora"/);

    // 3. Multi-font clip fetches only the newly referenced fonts, reusing cached Sora + GSAP
    const multiDoc = await compiler.compileDoc({
      htmlSource:
        '<div class="clip" style="font-family:\'JetBrains Mono\',monospace">{{copy}}</div>',
      props: { copy: "Metrics" },
      brandTokens: {
        ...BASE_BRAND_TOKENS,
        font_display: "Instrument Serif",
        font_body: "Inter",
      },
      durationSec: 4,
    });
    assert.deepEqual(fetchedUrls, [
      TEST_FONT_URLS.sora,
      TEST_FONT_URLS["instrument-serif-normal"],
      TEST_FONT_URLS["instrument-serif-italic"],
      TEST_FONT_URLS.inter,
      TEST_FONT_URLS["jetbrains-mono"],
    ]);
    assert.equal(gsapLoads, 1);
    assert.match(multiDoc, /font-family:\s*"Sora"/);
    assert.match(multiDoc, /font-family:\s*"Instrument Serif";\s*font-style:\s*normal/);
    assert.match(multiDoc, /font-family:\s*"Instrument Serif";\s*font-style:\s*italic/);
    assert.match(multiDoc, /font-family:\s*"Inter"/);
    assert.match(multiDoc, /font-family:\s*"JetBrains Mono"/);
  });

  it("produces valid sandboxed HTML matching the strict CSP and runtime contract", async () => {
    const compiler = createGfxBrowserCompiler({
      fontUrls: TEST_FONT_URLS,
      fetchFont: async (url) => makeFakeFontBuffer(url),
      loadGsapSource: async () => "/* gsap </script> safe */ window.gsap = {};",
    });

    const doc = await compiler.compileDoc({
      htmlSource: '<div data-duration="2.5">{{headline}}</div>',
      props: { headline: "<script>xss</script>" },
      brandTokens: BASE_BRAND_TOKENS,
      durationSec: 5,
      initialTimeSec: 1.5,
      fontCss: "@font-face { font-family: 'Brand'; } </style><script>bad()</script>",
    });

    assert.match(
      doc,
      /<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; img-src data:; font-src data:;" \/>/,
    );
    assert.match(doc, /<meta name="color-scheme" content="dark" \/>/);
    assert.match(doc, /color-scheme:\s*dark;/);
    assert.match(doc, /window\.__solarisDuration = DURATION;/);
    assert.match(doc, /window\.__solarisSeek = seekAnimations;/);
    assert.match(doc, /solaris:seek/);
    assert.match(doc, /solaris:gfx-ready/);
    assert.match(doc, /&lt;script&gt;xss&lt;\/script&gt;/);
    assert.doesNotMatch(doc, /<\/script> safe/);
    assert.doesNotMatch(doc, /<\/style><script>bad\(\)/);
  });

  it("evicts failed font fetches from cache so subsequent renders recover cleanly", async () => {
    let attempts = 0;
    const compiler = createGfxBrowserCompiler({
      fontUrls: TEST_FONT_URLS,
      fetchFont: async (url) => {
        attempts += 1;
        if (attempts === 1) {
          throw new Error("Transient offline hiccup");
        }
        return makeFakeFontBuffer(url);
      },
      loadGsapSource: async () => "window.gsap = {};",
    });

    // First render degrades gracefully when font fetch fails
    const degradedDoc = await compiler.compileDoc({
      htmlSource: "<div>Fallback</div>",
      props: {},
      brandTokens: BASE_BRAND_TOKENS,
      durationSec: 2,
    });
    assert.equal(attempts, 1);
    assert.doesNotMatch(degradedDoc, /font-family:\s*"Sora"/);

    // Second render retries and succeeds, then caches
    const recoveredDoc = await compiler.compileDoc({
      htmlSource: "<div>Recovered</div>",
      props: {},
      brandTokens: BASE_BRAND_TOKENS,
      durationSec: 2,
    });
    assert.equal(attempts, 2);
    assert.match(recoveredDoc, /font-family:\s*"Sora"/);
  });

  it("ignores visible interpolated prop text containing inter or serif during font selection", async () => {
    const fetchedUrls: string[] = [];
    const compiler = createGfxBrowserCompiler({
      fontUrls: TEST_FONT_URLS,
      fetchFont: async (url) => {
        fetchedUrls.push(url);
        return makeFakeFontBuffer(url);
      },
      loadGsapSource: async () => "window.gsap = {};",
    });

    const doc = await compiler.compileDoc({
      htmlSource:
        '<div class="clip" style="font-family:var(--brand-font-display,Sora),sans-serif;pointer-events:none;">{{headline}}</div>',
      props: { headline: "Interactive Interface Serif Style" },
      brandTokens: BASE_BRAND_TOKENS,
      durationSec: 2.5,
    });

    assert.deepEqual(fetchedUrls, [TEST_FONT_URLS.sora]);
    assert.match(doc, /Interactive Interface Serif Style/);
    assert.doesNotMatch(doc, /font-family:\s*"Instrument Serif"/);
    assert.doesNotMatch(doc, /font-family:\s*"Inter"/);
    assert.doesNotMatch(doc, /font-family:\s*"JetBrains Mono"/);
  });
});
