import test from "node:test";
import assert from "node:assert/strict";
import {
  brandTokensToCss,
  buildBundledFontsCss,
  buildSandboxedGfxDocCore,
  escapeHtml,
  extractPropFields,
  selectBundledFontIds,
} from "../dist/index.js";

test("escapes HTML in interpolated props, resolves nested keys, and sanitizes brand CSS tokens", () => {
  assert.equal(escapeHtml("<script>alert(1)</script>"), "&lt;script&gt;alert(1)&lt;/script&gt;");

  const tokens = {
    bg: "#080404 /* comment */ ; } body { display: none; }",
    surface: "#1A0E0E//*/*comment*/*/",
    ink: "#F7F5EF",
    accent: "#F05A00",
    accent_secondary: "#F7B733",
    font_display: 'Sora"}; </style><script>',
    font_body: "Sora",
  };
  const css = brandTokensToCss(tokens);
  assert.match(css, /--brand-accent: #F05A00/);
  assert.doesNotMatch(css, /<\/style>/);
  assert.doesNotMatch(css, /--brand-bg: #080404;/);
  assert.doesNotMatch(css, /\/\*|\*\//);

  const doc = buildSandboxedGfxDocCore({
    htmlSource: "<div>{{headline}} · {{meta.author}}</div>",
    props: { headline: "<b>Bold</b>", meta: { author: "@solaris" } },
    brandTokens: tokens,
    durationSec: 3.0,
    initialTimeSec: 1.2,
    fontCss: "@font-face { font-family: 'Test'; } </sty</stylele><script>alert(1)</script>",
    gsapSource: "",
  });
  assert.match(doc, /Content-Security-Policy/);
  assert.match(doc, /default-src 'none'/);
  assert.match(doc, /color-scheme:\s*dark/);
  assert.doesNotMatch(doc, /<\/style><script>alert\(1\)/);
  assert.match(doc, /&lt;b&gt;Bold&lt;\/b&gt; · @solaris/);
  assert.match(doc, /window\.__solarisSeek/);
  assert.match(doc, /solaris:seek/);
  assert.match(doc, /solaris:gfx-ready/);
});

test("extractPropFields maps schema types, defaults, and color fallbacks", () => {
  const fields = extractPropFields(
    {
      properties: {
        value: { type: "string" },
        count: { type: "number" },
        visible: { type: "boolean" },
        accent_color: { type: "string", format: "color", default: "not-hex" },
        subtitle: { type: "string", default: "Solaris Default" },
        metadata: { type: "object", default: { rank: 1 } },
      },
    },
    { value: "10 HRS", count: 42, visible: true },
  );
  assert.equal(fields.length, 6);
  assert.equal(fields[1].kind, "number");
  assert.equal(fields[2].kind, "boolean");
  assert.equal(fields[3].kind, "color");
  assert.equal(fields[3].value, "#F05A00");
  assert.equal(fields[4].value, "Solaris Default");
  assert.equal(fields[5].value, '{"rank":1}');
});

test("buildSandboxedGfxDocCore sanitizes NaN timings, re-seeks on DOMContentLoaded/load, and validates ev.source", () => {
  const tokens = {
    bg: "#080404",
    surface: "#1A0E0E",
    ink: "#F7F5EF",
    accent: "#F05A00",
    accent_secondary: "#F7B733",
    font_display: "Space Grotesk",
    font_body: "Inter",
  };
  const doc = buildSandboxedGfxDocCore({
    htmlSource: "<div>{{title}}</div>",
    props: { title: "Solaris" },
    brandTokens: tokens,
    durationSec: Number.NaN,
    initialTimeSec: Number.NaN,
    gsapSource: "",
  });

  assert.match(doc, /const DURATION = 3;/);
  assert.match(doc, /let lastSeekTime = 0;/);
  assert.doesNotMatch(doc, /const DURATION = NaN/);
  assert.match(doc, /DOMContentLoaded/);
  assert.match(doc, /window\.addEventListener\("load"/);
  assert.match(doc, /ev\.source !== window\.parent/);
});

test("brandTokensToCss includes Sora fallback in display and body font stacks", () => {
  const css = brandTokensToCss({
    bg: "#080404",
    surface: "#1A0E0E",
    ink: "#F7F5EF",
    accent: "#F05A00",
    accent_secondary: "#F7B733",
    font_display: "Custom Display",
    font_body: "Custom Body",
  });

  assert.match(css, /--brand-font-display: "Custom Display", "Sora", sans-serif;/);
  assert.match(css, /--brand-font-body: "Custom Body", "Sora", sans-serif;/);
});

test("extractPropFields handles null props, null values falling back to defaults, and boolean string parsing", () => {
  const schema = {
    properties: {
      title: { type: "string", default: "Default Title" },
      flagFalse: { type: "boolean", default: true },
      flagZero: { type: "boolean", default: true },
      flagEmpty: { type: "boolean", default: true },
      flagTrue: { type: "boolean", default: false },
      flagNull: { type: "boolean", default: true },
    },
  };

  const fromNullProps = extractPropFields(schema, null);
  assert.equal(fromNullProps.length, 6);
  assert.equal(fromNullProps.find((f) => f.key === "title")?.value, "Default Title");
  assert.equal(fromNullProps.find((f) => f.key === "flagNull")?.value, true);

  const parsed = extractPropFields(schema, {
    title: null,
    flagFalse: "false",
    flagZero: "0",
    flagEmpty: "",
    flagTrue: "true",
    flagNull: null,
  });
  assert.equal(parsed.find((f) => f.key === "title")?.value, "Default Title");
  assert.equal(parsed.find((f) => f.key === "flagFalse")?.value, false);
  assert.equal(parsed.find((f) => f.key === "flagZero")?.value, false);
  assert.equal(parsed.find((f) => f.key === "flagEmpty")?.value, false);
  assert.equal(parsed.find((f) => f.key === "flagTrue")?.value, true);
  assert.equal(parsed.find((f) => f.key === "flagNull")?.value, true);
});

test("buildSandboxedGfxDocCore exposes __solarisDuration and scales seek time proportionally to data-duration", async () => {
  const vm = await import("node:vm");
  const doc = buildSandboxedGfxDocCore({
    htmlSource: '<div class="clip" data-start="0" data-duration="2.5">Hello</div>',
    props: {},
    brandTokens: {
      bg: "#080404",
      surface: "#1A0E0E",
      ink: "#F7F5EF",
      accent: "#F05A00",
      accent_secondary: "#F7B733",
      font_display: "Sora",
      font_body: "Sora",
    },
    durationSec: 5.0,
    initialTimeSec: 0,
    gsapSource: "",
  });

  assert.match(doc, /window\.__solarisDuration = DURATION/);
  assert.match(doc, /querySelector\("\[data-duration\]"\)/);

  // Extract the final runtime <script>...</script> block and execute it against a minimal DOM/window mock
  const startIdx = doc.lastIndexOf("<script>");
  const endIdx = doc.lastIndexOf("</script>");
  assert.ok(startIdx !== -1 && endIdx > startIdx, "expected runtime script block");
  const runtimeScript = doc.slice(startIdx + "<script>".length, endIdx);

  const seekCalls = [];
  const win = {
    parent: null,
    addEventListener: () => {},
    __solarisOnSeek: (t, dur) => seekCalls.push({ t, dur }),
  };
  win.parent = win;
  const docMock = {
    querySelector: (sel) =>
      sel === "[data-duration]"
        ? { getAttribute: (attr) => (attr === "data-duration" ? "2.5" : null) }
        : null,
    getAnimations: () => [],
    addEventListener: () => {},
  };
  vm.runInNewContext(runtimeScript, { window: win, document: docMock, Number, Math });

  assert.equal(win.__solarisDuration, 5.0);
  seekCalls.length = 0;
  win.__solarisSeek(2.5);
  win.__solarisSeek(5.0);
  assert.deepEqual(seekCalls, [
    { t: 1.25, dur: 2.5 },
    { t: 2.5, dur: 2.5 },
  ]);
});

test("buildSandboxedGfxDocCore auto-tracks gsap.timeline in __solarisAutoTimelines and deduplicates seeks", async () => {
  const vm = await import("node:vm");
  const doc = buildSandboxedGfxDocCore({
    htmlSource:
      '<div class="clip" data-start="0" data-duration="4">' +
      '<script>const tl = gsap.timeline({ paused: true });</script></div>',
    props: {},
    brandTokens: {
      bg: "#080404",
      surface: "#1A0E0E",
      ink: "#F7F5EF",
      accent: "#F05A00",
      accent_secondary: "#F7B733",
      font_display: "Sora",
      font_body: "Sora",
    },
    durationSec: 4.0,
    initialTimeSec: 0,
    gsapSource: "",
  });

  const scripts = [...doc.matchAll(/<script>([\s\S]*?)<\/script>/g)].map((m) => m[1]);
  // Find auto-tracker wrapper and final seek runtime blocks around the clip script
  const autoTrackerScript = scripts.find((s) => s.includes("__solarisAutoTimelines = []"));
  const runtimeScript = scripts[scripts.length - 1];
  assert.ok(autoTrackerScript && runtimeScript);

  const events = [];
  const createdTls = [];
  const win = {
    parent: null,
    gsap: {
      timeline: () => {
        const tl = {
          pause() {
            events.push("pause");
          },
          seek(t) {
            events.push(`seek:${t}`);
          },
        };
        createdTls.push(tl);
        return tl;
      },
      globalTimeline: { pause: () => {} },
    },
    addEventListener: () => {},
  };
  win.parent = win;
  const docMock = {
    querySelector: () => ({ getAttribute: (attr) => (attr === "data-duration" ? "4" : null) }),
    getAnimations: () => [],
    addEventListener: () => {},
  };
  const ctx = {
    window: win,
    document: docMock,
    Number,
    Math,
    Object,
    Array,
    Set,
    String,
  };
  vm.runInNewContext(autoTrackerScript, ctx);
  // Clip creates a paused gsap.timeline without registering window.__timelines, plus registers a duplicate in __timelines.
  const autoOnly = win.gsap.timeline({ paused: true });
  const sharedTl = win.gsap.timeline({ paused: true });
  win.__timelines = { shared: sharedTl };
  assert.equal(win.__solarisAutoTimelines.length, 2);

  vm.runInNewContext(runtimeScript, ctx);
  events.length = 0;
  win.__solarisSeek(2.0);
  assert.equal(createdTls.length, 2);
  // 2 unique timelines scrubbed once each (sharedTl is NOT double-seeked despite appearing in both lists)
  assert.deepEqual(events, ["pause", "seek:2", "pause", "seek:2"]);
  assert.ok(autoOnly);
});

test("buildSandboxedGfxDocCore selectively embeds only referenced offline @font-face declarations", () => {
  const stubFontBase64 = {
    sora: "U09SQQ==",
    "instrument-serif-normal": "SU5TVFJV",
    "instrument-serif-italic": "SU5TVFJJ",
    inter: "SU5URVI=",
    "jetbrains-mono": "SkVUU00=",
  };

  const allReferencedHtml =
    '<div class="clip" data-start="0" data-duration="2" style="font-family:\'JetBrains Mono\',monospace">Fonts</div>';
  const allReferencedTokens = {
    bg: "#080404",
    surface: "#1A0E0E",
    ink: "#F7F5EF",
    accent: "#F05A00",
    accent_secondary: "#F7B733",
    font_display: "Instrument Serif",
    font_body: "Inter",
  };
  const allReferencedDoc = buildSandboxedGfxDocCore({
    htmlSource: allReferencedHtml,
    props: {},
    brandTokens: allReferencedTokens,
    durationSec: 2.0,
    bundledFontsCss: buildBundledFontsCss(
      selectBundledFontIds(allReferencedHtml, allReferencedTokens),
      stubFontBase64,
    ),
    gsapSource: "",
  });

  const expectedFaces = [
    { family: "Sora", style: "normal", weight: "100 800" },
    { family: "Instrument Serif", style: "normal", weight: "400" },
    { family: "Instrument Serif", style: "italic", weight: "400" },
    { family: "Inter", style: "normal", weight: "100 900" },
    { family: "JetBrains Mono", style: "normal", weight: "100 800" },
  ];

  for (const face of expectedFaces) {
    const escapedFamily = face.family.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
    const re = new RegExp(
      `@font-face\\s*\\{[^}]*font-family:\\s*"${escapedFamily}";[^}]*font-style:\\s*${face.style};[^}]*font-weight:\\s*${face.weight};[^}]*font-display:\\s*block;[^}]*src:\\s*url\\("data:font/woff2;base64,[A-Za-z0-9+/=]+"\\)\\s*format\\("woff2"\\);`,
    );
    assert.match(allReferencedDoc, re, `missing @font-face for ${face.family} (${face.style})`);
  }

  const soraOnlyHtml = '<div class="clip" data-start="0" data-duration="2">Simple Sora clip</div>';
  const soraOnlyTokens = {
    bg: "#080404",
    surface: "#1A0E0E",
    ink: "#F7F5EF",
    accent: "#F05A00",
    accent_secondary: "#F7B733",
    font_display: "Sora",
    font_body: "Sora",
  };
  const soraOnlyDoc = buildSandboxedGfxDocCore({
    htmlSource: soraOnlyHtml,
    props: {},
    brandTokens: soraOnlyTokens,
    durationSec: 2.0,
    bundledFontsCss: buildBundledFontsCss(
      selectBundledFontIds(soraOnlyHtml, soraOnlyTokens),
      stubFontBase64,
    ),
    gsapSource: "",
  });
  assert.match(soraOnlyDoc, /font-family:\s*"Sora"/);
  assert.doesNotMatch(soraOnlyDoc, /font-family:\s*"Instrument Serif"/);
  assert.doesNotMatch(soraOnlyDoc, /font-family:\s*"Inter"/);
  assert.doesNotMatch(soraOnlyDoc, /font-family:\s*"JetBrains Mono"/);
});

test("lightweight subpath exports work and match root exports", async () => {
  const [compileMod, schemaMod, tokensMod] = await Promise.all([
    import("@solaris/gfx-runtime/compile"),
    import("@solaris/gfx-runtime/schema"),
    import("@solaris/gfx-runtime/tokens"),
  ]);

  assert.equal(typeof compileMod.escapeHtml, "function");
  assert.equal(typeof compileMod.buildSandboxedGfxDocCore, "function");
  assert.equal(typeof compileMod.selectBundledFontIds, "function");
  assert.equal(typeof compileMod.buildBundledFontsCss, "function");
  assert.equal(typeof schemaMod.extractPropFields, "function");
  assert.equal(typeof tokensMod.brandTokensToCss, "function");

  const brandTokens = {
    bg: "#080404",
    surface: "#1A0E0E",
    ink: "#F7F5EF",
    accent: "#F05A00",
    accent_secondary: "#F7B733",
    font_display: "Instrument Serif",
    font_body: "Inter",
  };
  const ids = compileMod.selectBundledFontIds(
    '<div style="font-family:\'JetBrains Mono\'">Hi</div>',
    brandTokens,
  );
  assert.deepEqual(ids, [
    "sora",
    "instrument-serif-normal",
    "instrument-serif-italic",
    "inter",
    "jetbrains-mono",
  ]);

  const coreDoc = compileMod.buildSandboxedGfxDocCore({
    htmlSource: "<div>{{label}}</div>",
    props: { label: "Subpath" },
    brandTokens,
    durationSec: 2,
    bundledFontsCss: compileMod.buildBundledFontsCss(["sora"], { sora: "QUFB" }),
    gsapSource: "window.gsap = { version: 'test' };",
  });
  assert.match(coreDoc, /default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; img-src data:; font-src data:;/);
  assert.match(coreDoc, /data:font\/woff2;base64,QUFB/);
  assert.match(coreDoc, /window\.gsap = \{ version: 'test' \};/);
  assert.match(coreDoc, /<div>Subpath<\/div>/);
});

test("interpolateProps and safeDuration match Rust export parity for missing/null props and invalid durations", async () => {
  const { interpolateProps, buildSandboxedGfxDocCore } = await import("@solaris/gfx-runtime/compile");

  assert.equal(
    interpolateProps("<div>{{title}}|{{subtitle}}|{{missing}}|{{a: 1}}</div>", {
      title: "Solaris",
      subtitle: null,
    }),
    "<div>Solaris|||{{a: 1}}</div>",
  );

  const brandTokens = {
    bg: "#080404",
    surface: "#1A0E0E",
    ink: "#F7F5EF",
    accent: "#F05A00",
    accent_secondary: "#F7B733",
    font_display: "Sora",
    font_body: "Sora",
  };

  for (const invalidDur of [Number.NaN, -2, 0, Number.POSITIVE_INFINITY]) {
    const doc = buildSandboxedGfxDocCore({
      htmlSource: "<div>Hi</div>",
      props: {},
      brandTokens,
      durationSec: invalidDur,
      gsapSource: "",
    });
    assert.match(doc, /const DURATION = 3;/, `expected duration ${invalidDur} to fall back to 3`);
  }

  const tinyDoc = buildSandboxedGfxDocCore({
    htmlSource: "<div>Hi</div>",
    props: {},
    brandTokens,
    durationSec: 0.02,
    gsapSource: "",
  });
  assert.match(tinyDoc, /const DURATION = 0\.1;/, "expected tiny positive duration to clamp to >= 0.1");
});




