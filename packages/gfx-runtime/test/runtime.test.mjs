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

  assert.match(doc, /window\.__solarisHarnessConfig = \{"duration":3,"initialTime":0,"enablePostMessageBridge":true,"preserveLastSeekOnReload":true,"fallbackToInitialOnNonFinite":false\};/);
  assert.doesNotMatch(doc, /"duration":NaN/);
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

  // Inherited prototype keys and primitive/null intermediate paths must not leak or throw
  assert.equal(
    interpolateProps(
      "<div>{{toString}}|{{constructor}}|{{meta.toString}}|{{meta.constructor}}|{{empty.nested}}|{{prim.nested}}</div>",
      {
        meta: { author: "@solaris" },
        empty: null,
        prim: 42,
      },
    ),
    "<div>|||||</div>",
  );

  // Null-prototype objects (both top-level and nested) must resolve own keys without throwing
  const nullProtoNested = Object.create(null);
  nullProtoNested.author = "@solaris";
  const nullProtoProps = Object.create(null);
  nullProtoProps.headline = "NullProto";
  nullProtoProps.meta = nullProtoNested;
  assert.equal(
    interpolateProps(
      "<div>{{headline}}|{{meta.author}}|{{toString}}|{{meta.toString}}</div>",
      nullProtoProps,
    ),
    "<div>NullProto|@solaris||</div>",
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
    assert.match(doc, /"duration":3\b/, `expected duration ${invalidDur} to fall back to 3`);
  }

  const tinyDoc = buildSandboxedGfxDocCore({
    htmlSource: "<div>Hi</div>",
    props: {},
    brandTokens,
    durationSec: 0.02,
    gsapSource: "",
  });
  assert.match(tinyDoc, /"duration":0\.1\b/, "expected tiny positive duration to clamp to >= 0.1");
});

test("canonical harness assets under crates/core-ir/data parse cleanly and preserve export vs preview runtime behavior", async () => {
  const fs = await import("node:fs");
  const path = await import("node:path");
  const url = await import("node:url");
  const vm = await import("node:vm");

  const testDir = path.dirname(url.fileURLToPath(import.meta.url));
  const dataDir = path.resolve(testDir, "../../../crates/core-ir/data");

  const csp = fs.readFileSync(path.join(dataDir, "gfx_harness_csp.txt"), "utf8").trim();
  const resetCss = fs.readFileSync(path.join(dataDir, "gfx_harness_reset.css"), "utf8");
  const preBodyJs = fs.readFileSync(path.join(dataDir, "gfx_harness_pre_body.js"), "utf8");
  const seekRuntimeJs = fs.readFileSync(path.join(dataDir, "gfx_harness_seek_runtime.js"), "utf8");

  assert.equal(
    csp,
    "default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; img-src data:; font-src data:;",
  );
  assert.match(resetCss, /box-sizing:\s*border-box/);
  assert.match(resetCss, /color-scheme:\s*dark/);
  assert.equal(
    (resetCss.match(/\{/g) || []).length,
    (resetCss.match(/\}/g) || []).length,
    "reset CSS braces must be balanced",
  );

  // Direct syntax validation without template rendering
  assert.doesNotThrow(() => new vm.Script(preBodyJs, { filename: "gfx_harness_pre_body.js" }));
  assert.doesNotThrow(() => new vm.Script(seekRuntimeJs, { filename: "gfx_harness_seek_runtime.js" }));

  // Export mode: fallbackToInitialOnNonFinite=true, preserveLastSeekOnReload=false, enablePostMessageBridge=false
  const exportSeeks = [];
  const exportWinListeners = new Map();
  const exportDocListeners = new Map();
  const exportPosted = [];
  const exportParent = { postMessage: (msg, origin) => exportPosted.push({ msg, origin }) };
  const exportWin = {
    parent: exportParent,
    __solarisHarnessConfig: {
      duration: 4.0,
      initialTime: 1.25,
      enablePostMessageBridge: false,
      preserveLastSeekOnReload: false,
      fallbackToInitialOnNonFinite: true,
    },
    addEventListener: (type, fn) => exportWinListeners.set(type, fn),
    __solarisOnSeek: (t, dur) => exportSeeks.push({ t, dur }),
  };
  const exportDoc = {
    querySelector: () => null,
    getAnimations: () => [],
    addEventListener: (type, fn) => exportDocListeners.set(type, fn),
  };
  vm.runInNewContext(seekRuntimeJs, { window: exportWin, document: exportDoc, Number, Math });

  assert.equal(exportWin.__solarisDuration, 4.0);
  assert.equal(exportWinListeners.has("message"), false, "export mode must not attach message bridge");
  assert.equal(exportPosted.length, 0, "export mode must not post solaris:gfx-ready");
  assert.deepEqual(exportSeeks, [{ t: 1.25, dur: 4.0 }]);

  exportSeeks.length = 0;
  exportWin.__solarisSeek(2.5);
  // Non-finite or string inputs in export mode fall back to initialTime (1.25)
  exportWin.__solarisSeek(Number.NaN);
  exportWin.__solarisSeek("2.0");
  // Reload events in export mode always seek back to initialTime (1.25), not last seek
  exportWin.__solarisSeek(3.5);
  exportDocListeners.get("DOMContentLoaded")();
  exportWinListeners.get("load")();
  assert.deepEqual(exportSeeks, [
    { t: 2.5, dur: 4.0 },
    { t: 1.25, dur: 4.0 },
    { t: 1.25, dur: 4.0 },
    { t: 3.5, dur: 4.0 },
    { t: 1.25, dur: 4.0 },
    { t: 1.25, dur: 4.0 },
  ]);

  // Preview mode: fallbackToInitialOnNonFinite=false, preserveLastSeekOnReload=true, enablePostMessageBridge=true
  const previewSeeks = [];
  const previewWinListeners = new Map();
  const previewDocListeners = new Map();
  const previewPosted = [];
  const previewParent = {
    postMessage: (msg, origin) => previewPosted.push({ type: msg?.type, origin }),
  };
  const previewWin = {
    parent: previewParent,
    __solarisHarnessConfig: {
      duration: 4.0,
      initialTime: 1.25,
      enablePostMessageBridge: true,
      preserveLastSeekOnReload: true,
      fallbackToInitialOnNonFinite: false,
    },
    addEventListener: (type, fn) => previewWinListeners.set(type, fn),
    __solarisOnSeek: (t, dur) => previewSeeks.push({ t, dur }),
  };
  const previewDoc = {
    querySelector: () => null,
    getAnimations: () => [],
    addEventListener: (type, fn) => previewDocListeners.set(type, fn),
  };
  vm.runInNewContext(seekRuntimeJs, { window: previewWin, document: previewDoc, Number, Math });

  assert.equal(previewWinListeners.has("message"), true, "preview mode must attach message bridge");
  assert.deepEqual(previewPosted, [{ type: "solaris:gfx-ready", origin: "*" }]);
  assert.deepEqual(previewSeeks, [{ t: 1.25, dur: 4.0 }]);

  previewSeeks.length = 0;
  // Preview coerces string via Number(t) and falls back to 0 on non-finite
  previewWin.__solarisSeek("2.5");
  previewWin.__solarisSeek(Number.NaN);
  // Message from non-parent source is ignored
  previewWinListeners.get("message")({ source: {}, data: { type: "solaris:seek", time: 3.0 } });
  // Message from parent seeks and updates lastSeekTime used by reload events
  previewWinListeners.get("message")({ source: previewParent, data: { type: "solaris:seek", time: 3.0 } });
  previewDocListeners.get("DOMContentLoaded")();
  previewWinListeners.get("load")();
  assert.deepEqual(previewSeeks, [
    { t: 2.5, dur: 4.0 },
    { t: 0, dur: 4.0 },
    { t: 3.0, dur: 4.0 },
    { t: 3.0, dur: 4.0 },
    { t: 3.0, dur: 4.0 },
  ]);
});

test("selectBundledFontIds matches shared parity matrix and rejects false-positive traps", async () => {
  const { interpolateProps } = await import("@solaris/gfx-runtime/compile");

  const baseTokens = {
    bg: "#080404",
    surface: "#1A0E0E",
    ink: "#F7F5EF",
    accent: "#F05A00",
    accent_secondary: "#F7B733",
    font_display: "Sora",
    font_body: "Sora",
  };

  const genuineCases = [
    [
      "quoted inline names",
      `<div style="font-family: 'Instrument Serif', 'Inter', 'JetBrains Mono'">Hi</div>`,
      null,
      ["sora", "instrument-serif-normal", "instrument-serif-italic", "inter", "jetbrains-mono"],
    ],
    [
      "unquoted names and extra internal spaces",
      `<div style="font-family:   Instrument   Serif , Inter , JetBrains ">Hi</div>`,
      null,
      ["sora", "instrument-serif-normal", "instrument-serif-italic", "inter", "jetbrains-mono"],
    ],
    [
      "style block with media query, comments, and !important",
      `<style>@media (min-width: 100px) { .t { /* comment */ font-family: "Instrument Serif", serif !important; font-size: 48px; } }</style><div class="t">Hi</div>`,
      null,
      ["sora", "instrument-serif-normal", "instrument-serif-italic"],
    ],
    [
      "var fallback chain single and nested",
      `<div style="font-family: var(--brand-font-display, 'Instrument Serif', serif);"><span style="font-family: var(--a, var(--b, 'JetBrains Mono'), monospace)">Code</span></div>`,
      null,
      ["sora", "instrument-serif-normal", "instrument-serif-italic", "jetbrains-mono"],
    ],
    [
      "font shorthand with weight, size/line-height, clamp, and keyword",
      `<style>.a { font: italic 700 24px/1.2 'Instrument Serif', serif; } .b { font: 600 1.5rem / 1.4 "JetBrains Mono", monospace; } .c { font: bold clamp(16px, 4vw, 32px)/1.1 Inter, sans-serif !important; }</style>`,
      null,
      ["sora", "instrument-serif-normal", "instrument-serif-italic", "inter", "jetbrains-mono"],
    ],
    [
      "font shorthand keyword size",
      `<div style="font: medium/1.5 serif">Hi</div>`,
      null,
      ["sora", "instrument-serif-normal", "instrument-serif-italic"],
    ],
    [
      "js fontFamily property assignments",
      `<script>el.style.fontFamily = "'Inter', sans-serif"; gsap.set(el, { fontFamily: "'Instrument Serif', Georgia, serif" }); el.style["fontFamily"] = \`'JetBrains Mono', monospace\`;</script>`,
      null,
      ["sora", "instrument-serif-normal", "instrument-serif-italic", "inter", "jetbrains-mono"],
    ],
    [
      "interpolated quoted font prop in style attribute",
      interpolateProps(`<div style="font-family: {{font}}, sans-serif">Hi</div>`, {
        font: "'Instrument Serif'",
      }),
      null,
      ["sora", "instrument-serif-normal", "instrument-serif-italic"],
    ],
    [
      "brand tokens display and body",
      `<div>Simple clip</div>`,
      { font_display: "Instrument Serif", font_body: "Inter" },
      ["sora", "instrument-serif-normal", "instrument-serif-italic", "inter"],
    ],
    [
      "brand token jetbrains mono",
      `<div>Simple clip</div>`,
      { font_display: "JetBrains Mono", font_body: "Sora" },
      ["sora", "jetbrains-mono"],
    ],
  ];

  for (const [label, html, tokenOverride, expected] of genuineCases) {
    const tokens = tokenOverride ? { ...baseTokens, ...tokenOverride } : baseTokens;
    assert.deepEqual(selectBundledFontIds(html, tokens), expected, `parity case failed: ${label}`);
  }

  const trapCases = [
    ["sans-serif in font-family", `<div style="font-family: 'Sora', sans-serif;">Hello</div>`],
    ["pointer-events:none", `<div style="position:fixed;inset:0;pointer-events:none;"></div>`],
    [
      "class names and HTML attributes",
      `<div class="ehs-serif inter-card" id="monospace-box" data-font="Instrument Serif">Hello</div>`,
    ],
    [
      "interpolated visible body copy",
      interpolateProps(
        `<div class="clip" style="font-family:var(--brand-font-display,Sora),sans-serif;">{{copy}}</div>`,
        { copy: "Interactive interface with serif and inter and monospace typography" },
      ),
    ],
    [
      "literal font-family text inside body node",
      `<div>font-family: 'Inter', 'Instrument Serif', monospace;</div>`,
    ],
    [
      "non-family font-* properties",
      `<style>.x { font-size: 16px; font-weight: 700; font-style: italic; pointer-events: none; }</style>`,
    ],
    [
      "HTML, CSS, and JS comments plus JS equality check",
      `<!-- <div style="font-family: 'Inter', serif"></div> --><style>/* font-family: 'Instrument Serif', Inter, monospace; */</style><script>// el.style.fontFamily = 'Inter';\nif (el.style.fontFamily === 'Instrument Serif') { const s = "interactive serif"; }</script>`,
    ],
  ];

  for (const [label, html] of trapCases) {
    assert.deepEqual(
      selectBundledFontIds(html, baseTokens),
      ["sora"],
      `false-positive trap failed: ${label}`,
    );
  }
});

test("starter assets font selection parity and before/after byte-size benchmark across all 30 assets", async () => {
  const fs = await import("node:fs");
  const path = await import("node:path");
  const url = await import("node:url");

  const testDir = path.dirname(url.fileURLToPath(import.meta.url));
  const starterAssetsPath = path.resolve(testDir, "../../../crates/core-ir/src/starter_assets.rs");
  const vendorDir = path.resolve(testDir, "../../../crates/media-engine/vendor");

  const rustSrc = fs.readFileSync(starterAssetsPath, "utf8");
  const assetMatches = [
    ...rustSrc.matchAll(
      /id:\s*"([^"]+)",[\s\S]*?html_source:\s*r#"([\s\S]*?)"#,/g,
    ),
  ];
  assert.equal(assetMatches.length, 30, "expected 30 starter assets in starter_assets.rs");

  const base64ByFontId = {
    sora: fs.readFileSync(path.join(vendorDir, "sora-latin-wght-normal.woff2")).toString("base64"),
    "instrument-serif-normal": fs
      .readFileSync(path.join(vendorDir, "instrument-serif-latin-400-normal.woff2"))
      .toString("base64"),
    "instrument-serif-italic": fs
      .readFileSync(path.join(vendorDir, "instrument-serif-latin-400-italic.woff2"))
      .toString("base64"),
    inter: fs.readFileSync(path.join(vendorDir, "inter-latin-wght-normal.woff2")).toString("base64"),
    "jetbrains-mono": fs
      .readFileSync(path.join(vendorDir, "jetbrains-mono-latin-wght-normal.woff2"))
      .toString("base64"),
  };

  assert.equal(
    base64ByFontId["instrument-serif-normal"].length +
      base64ByFontId["instrument-serif-italic"].length,
    57548,
    "expected 57,548 base64 bytes for Instrument Serif normal + italic",
  );
  assert.equal(
    base64ByFontId.inter.length,
    64344,
    "expected 64,344 base64 bytes for Inter",
  );

  const baseTokens = {
    bg: "#080404",
    surface: "#1A0E0E",
    ink: "#F7F5EF",
    accent: "#F05A00",
    accent_secondary: "#F7B733",
    font_display: "Sora",
    font_body: "Sora",
  };

  const legacySelectBundledFontIds = (htmlSource, brandTokens) => {
    const haystack = `${htmlSource}\n${brandTokens.font_display}\n${brandTokens.font_body}`.toLowerCase();
    const ids = ["sora"];
    if (haystack.includes("instrument serif") || haystack.includes("serif")) {
      ids.push("instrument-serif-normal", "instrument-serif-italic");
    }
    if (haystack.includes("inter")) {
      ids.push("inter");
    }
    if (haystack.includes("jetbrains") || haystack.includes("monospace")) {
      ids.push("jetbrains-mono");
    }
    return ids;
  };

  const expectedByAssetId = {
    "lower-third-solar": ["sora", "inter", "jetbrains-mono"],
    "prompt-composer-card": ["sora", "inter", "jetbrains-mono"],
    "editorial-profile-pill": ["sora", "inter", "jetbrains-mono"],
    "film-vignette-frame": ["sora"],
    "magazine-frame-border": [
      "sora",
      "instrument-serif-normal",
      "instrument-serif-italic",
      "jetbrains-mono",
    ],
    "kinetic-hook-title": [
      "sora",
      "instrument-serif-normal",
      "instrument-serif-italic",
      "inter",
    ],
    "quote-spotlight-card": ["sora", "instrument-serif-normal", "instrument-serif-italic"],
    "editorial-headline-split": [
      "sora",
      "instrument-serif-normal",
      "instrument-serif-italic",
      "inter",
      "jetbrains-mono",
    ],
    "code-diff-card": ["sora", "jetbrains-mono"],
    "terminal-command-card": ["sora", "jetbrains-mono"],
  };

  const instrumentSerifBlockLen =
    buildBundledFontsCss(["instrument-serif-normal", "instrument-serif-italic"], base64ByFontId)
      .length + 1;
  const interBlockLen = buildBundledFontsCss(["inter"], base64ByFontId).length + 1;

  for (const [, id, htmlSource] of assetMatches) {
    const actualIds = selectBundledFontIds(htmlSource, baseTokens);
    const expectedIds = expectedByAssetId[id] ?? ["sora"];
    assert.deepEqual(actualIds, expectedIds, `unexpected bundled fonts for starter asset '${id}'`);

    const baselineIds = legacySelectBundledFontIds(htmlSource, baseTokens);
    const baselineDoc = buildSandboxedGfxDocCore({
      htmlSource,
      props: {},
      brandTokens: baseTokens,
      durationSec: 3.0,
      bundledFontsCss: buildBundledFontsCss(baselineIds, base64ByFontId),
      gsapSource: "",
    });
    const newDoc = buildSandboxedGfxDocCore({
      htmlSource,
      props: {},
      brandTokens: baseTokens,
      durationSec: 3.0,
      bundledFontsCss: buildBundledFontsCss(actualIds, base64ByFontId),
      gsapSource: "",
    });
    const byteReduction = Buffer.byteLength(baselineDoc, "utf8") - Buffer.byteLength(newDoc, "utf8");

    if (
      id === "lower-third-solar" ||
      id === "prompt-composer-card" ||
      id === "editorial-profile-pill"
    ) {
      assert.equal(byteReduction, instrumentSerifBlockLen, `expected Instrument Serif drop on ${id}`);
      assert.ok(byteReduction >= 57548);
    } else if (id === "film-vignette-frame" || id === "magazine-frame-border") {
      assert.equal(byteReduction, interBlockLen, `expected Inter drop on ${id}`);
      assert.ok(byteReduction >= 64344);
    } else {
      assert.equal(byteReduction, 0, `expected zero byte delta on unaffected asset ${id}`);
    }
  }
});




