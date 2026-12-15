import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import {
  brandTokensToCss,
  buildSandboxedGfxDoc,
  escapeHtml,
  extractPropFields,
  lintGfxHtml,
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

  const doc = buildSandboxedGfxDoc({
    htmlSource: "<div>{{headline}} · {{meta.author}}</div>",
    props: { headline: "<b>Bold</b>", meta: { author: "@solaris" } },
    brandTokens: tokens,
    durationSec: 3.0,
    initialTimeSec: 1.2,
    fontCss: "@font-face { font-family: 'Test'; } </sty</stylele><script>alert(1)</script>",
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

test("lintGfxHtml matches Rust linter parity without false positives", () => {
  const clean =
    '<style>@keyframes pop { from { opacity: 0; } to { opacity: 1; } }</style><div data-start="0" data-duration="2" style="color:var(--brand-ink)"><img src="data:image/png;base64,iVBORw0KGgo=" /><script>window.__solarisOnSeek = (t) => t;</script></div>';
  assert.deepEqual(lintGfxHtml(clean), []);

  const issues = lintGfxHtml(
    '<script src="https://cdn.example.com/a.js"></script><img src="https://evil.test/x.png"><script>Date.now (); performance.now(); Math.random(); setTimeout(() => {}, 10); setInterval(() => {}, 10); requestAnimationFrame(() => {}); fetch("https://a.b"); new XMLHttpRequest(); import("https://a.b/m.js");</script>',
  );
  const errors = issues.filter((i) => i.severity === "error");
  assert.equal(errors.length, 11);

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

test("lintGfxHtml blocks CSS imports/URLs, new Date, WebSocket, meta refresh, embedded media, srcset, and SVG external image while allowing safe HTML/data URIs", () => {
  // Plain HTML text & comments mentioning fetch() must NOT trigger false positives
  const safeText =
    '<style>@keyframes slide { from { transform: translateY(8px); } to { transform: translateY(0); } } .badge { background: url("data:image/png;base64,iVBORw0KGgo="); clip-path: url(#mask); }</style>' +
    '<!-- fetch("https://example.com") new Date() -->' +
    '<div data-start="0" data-duration="2" style="color:var(--brand-ink)">How fetch() works<img src="data:image/png;base64,iVBORw0KGgo=" srcset="data:image/png;base64,iVBORw0KGgo= 1x" /><svg><image href="data:image/png;base64,iVBORw0KGgo=" /></svg></div>';
  assert.deepEqual(lintGfxHtml(safeText), []);
  const dollarFetch = lintGfxHtml(
    '<div data-start="0" data-duration="2" style="color:var(--brand-ink)"><script>const $fetch = (x) => x; $fetch(1);</script></div>',
  );
  assert.ok(dollarFetch.some((i) => i.severity === "error" && i.code === "no-fetch"));

  const cssImport = lintGfxHtml(
    '<style>@import url("https://fonts.example.com/font.css");</style><div data-start="0" data-duration="2" style="color:var(--brand-ink)">Hi</div>',
  );
  assert.ok(cssImport.some((i) => i.severity === "error" && i.code === "no-css-import"));

  const cssExternalUrl = lintGfxHtml(
    '<div data-start="0" data-duration="2" style="color:var(--brand-ink);background:url(https://evil.test/bg.png)">Hi</div>',
  );
  assert.ok(cssExternalUrl.some((i) => i.severity === "error" && i.code === "no-external-css-url"));

  const cssFileScheme = lintGfxHtml(
    '<style>.a { background: url("file:///etc/passwd"); }</style><div data-start="0" data-duration="2" style="color:var(--brand-ink)">Hi</div>',
  );
  assert.ok(cssFileScheme.some((i) => i.severity === "error" && i.code === "no-external-css-url"));

  const jsApis = lintGfxHtml(
    '<div data-start="0" data-duration="2" style="color:var(--brand-ink)" onclick="window.location = \'https://evil.test\'"><script>const d = new Date(); const ws = new WebSocket("wss://evil.test"); const es = new EventSource("/sse"); navigator.sendBeacon("/log");</script></div>',
  );
  const jsErrorCodes = new Set(jsApis.filter((i) => i.severity === "error").map((i) => i.code));
  assert.ok(jsErrorCodes.has("no-new-date"));
  assert.ok(jsErrorCodes.has("no-websocket"));
  assert.ok(jsErrorCodes.has("no-event-source"));
  assert.ok(jsErrorCodes.has("no-send-beacon"));
  assert.ok(jsErrorCodes.has("no-window-location"));

  for (const snippet of [
    "location.href = 'https://evil.test';",
    "const q = location.search;",
    "document.location = 'https://evil.test';",
    "const u = document.URL;",
    "const u2 = document.documentURI;",
    "self.location.assign('https://evil.test');",
    "globalThis.location.replace('https://evil.test');",
  ]) {
    const issues = lintGfxHtml(
      `<div data-start="0" data-duration="2" style="color:var(--brand-ink)"><script>${snippet}</script></div>`,
    );
    assert.ok(
      issues.some((i) => i.severity === "error" && i.code === "no-window-location"),
      `expected no-window-location for: ${snippet}`,
    );
  }

  const metaRefresh = lintGfxHtml(
    '<meta http-equiv="refresh" content="0;url=https://evil.test" /><div data-start="0" data-duration="2" style="color:var(--brand-ink)">Hi</div>',
  );
  assert.ok(metaRefresh.some((i) => i.severity === "error" && i.code === "no-meta-refresh"));

  const videoTag = lintGfxHtml(
    '<video src="https://evil.test/v.mp4"></video><div data-start="0" data-duration="2" style="color:var(--brand-ink)">Hi</div>',
  );
  assert.ok(videoTag.some((i) => i.severity === "error" && i.code === "no-embedded-media"));

  const srcsetTag = lintGfxHtml(
    '<img srcset="https://evil.test/1x.png 1x, https://evil.test/2x.png 2x" /><div data-start="0" data-duration="2" style="color:var(--brand-ink)">Hi</div>',
  );
  assert.ok(srcsetTag.some((i) => i.severity === "error" && i.code === "no-external-resource"));

  const svgExternalImage = lintGfxHtml(
    '<svg><image xlink:href="https://evil.test/img.png" /></svg><div data-start="0" data-duration="2" style="color:var(--brand-ink)">Hi</div>',
  );
  assert.ok(
    svgExternalImage.some((i) => i.severity === "error" && i.code === "no-external-resource"),
  );
});

test("lintGfxHtml rejects all location aliases, frames, document.URL, bracketed location, and file: URIs while allowing valid GSAP", () => {
  const navSnippets = [
    "location = 'https://evil.test';",
    "location.href = 'https://evil.test';",
    "document.location = 'https://evil.test';",
    "self.location.replace('https://evil.test');",
    "globalThis.location.assign('https://evil.test');",
    "top.location = 'https://evil.test';",
    "parent.location = 'https://evil.test';",
    "frames[0].postMessage('x', '*');",
    "const u = document.URL;",
    'window["location"] = "https://evil.test";',
    "window['location'] = 'https://evil.test';",
    "globalThis[`location`] = 'https://evil.test';",
  ];
  for (const snippet of navSnippets) {
    const issues = lintGfxHtml(
      `<div class="clip" data-start="0" data-duration="2" style="color:var(--brand-ink)"><script>${snippet}</script></div>`,
    );
    assert.ok(
      issues.some((i) => i.severity === "error" && i.code === "no-window-location"),
      `expected no-window-location for: ${snippet}`,
    );
  }

  const fileUriHtmlCases = [
    '<div class="clip" data-start="0" data-duration="2" style="color:var(--brand-ink)"><a href="file:///etc/passwd">x</a></div>',
    '<div class="clip" data-start="0" data-duration="2" style="color:var(--brand-ink)" data-src="file:///etc/hosts">x</div>',
    '<div class="clip" data-start="0" data-duration="2" style="color:var(--brand-ink)"><script>const u = "file:///etc/passwd";</script></div>',
    '<div class="clip" data-start="0" data-duration="2" style="color:var(--brand-ink)"><script>const p = \'file:\' + \'//etc/passwd\';</script></div>',
  ];
  for (const html of fileUriHtmlCases) {
    const issues = lintGfxHtml(html);
    assert.ok(
      issues.some((i) => i.severity === "error" && i.code === "no-file-uri"),
      `expected no-file-uri for: ${html}`,
    );
  }

  const validGsap =
    '<div class="clip" data-start="0" data-duration="2.5" style="color:var(--brand-ink)"><div class="card">Solaris</div></div><script>const tl = gsap.timeline({ paused: true }); tl.fromTo(".card", { opacity: 0, y: 16 }, { opacity: 1, y: 0, duration: 0.5 }, 0);</script>';
  assert.deepEqual(lintGfxHtml(validGsap), []);
});

test("buildSandboxedGfxDoc sanitizes NaN timings, re-seeks on DOMContentLoaded/load, and validates ev.source", () => {
  const tokens = {
    bg: "#080404",
    surface: "#1A0E0E",
    ink: "#F7F5EF",
    accent: "#F05A00",
    accent_secondary: "#F7B733",
    font_display: "Space Grotesk",
    font_body: "Inter",
  };
  const doc = buildSandboxedGfxDoc({
    htmlSource: "<div>{{title}}</div>",
    props: { title: "Solaris" },
    brandTokens: tokens,
    durationSec: Number.NaN,
    initialTimeSec: Number.NaN,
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

test("lintGfxHtml warns on descendant svg position:absolute trap and allows direct-child selector", () => {
  const trapped =
    '<style>.funnel svg { position: absolute; inset: 0; width: 100%; height: 100%; }</style>' +
    '<div class="clip funnel" data-start="0" data-duration="4" style="color:var(--brand-ink)">' +
    '<svg viewBox="0 0 100 100"></svg><div class="ic"><svg viewBox="0 0 24 24"></svg></div></div>';
  const issues = lintGfxHtml(trapped);
  assert.ok(issues.some((i) => i.severity === "warning" && i.code === "descendant-svg-absolute"));

  const bareSvg =
    '<style>svg { position: absolute; top: 0; }</style>' +
    '<div class="clip" data-start="0" data-duration="4" style="color:var(--brand-ink)">' +
    '<svg viewBox="0 0 100 100"></svg><svg viewBox="0 0 24 24"></svg></div>';
  assert.ok(
    lintGfxHtml(bareSvg).some((i) => i.severity === "warning" && i.code === "descendant-svg-absolute"),
  );

  const mediaImportant =
    '<style>@media (min-width: 1px) { .funnel svg { position: absolute !important; inset: 0; } } .other { color: #fff; }</style>' +
    '<div class="clip funnel" data-start="0" data-duration="4" style="color:var(--brand-ink)">' +
    '<svg viewBox="0 0 100 100"></svg><div class="ic"><svg viewBox="0 0 24 24"></svg></div></div>';
  assert.ok(
    lintGfxHtml(mediaImportant).some(
      (i) => i.severity === "warning" && i.code === "descendant-svg-absolute",
    ),
  );

  const smallIcon =
    '<style>.badge svg { position: absolute; width: 14px; height: 14px; }</style>' +
    '<div class="clip" data-start="0" data-duration="4" style="color:var(--brand-ink)">' +
    '<svg viewBox="0 0 100 100"></svg><div class="badge"><svg viewBox="0 0 24 24"></svg></div></div>';
  assert.deepEqual(lintGfxHtml(smallIcon), []);

  const scoped =
    '<style>.funnel > svg { position: absolute; inset: 0; width: 100%; height: 100%; }</style>' +
    '<div class="clip funnel" data-start="0" data-duration="4" style="color:var(--brand-ink)">' +
    '<svg viewBox="0 0 100 100"></svg><div class="ic"><svg viewBox="0 0 24 24"></svg></div></div>';
  assert.deepEqual(lintGfxHtml(scoped), []);
});

test("lintGfxHtml matches shared lint_parity_cases.json 1:1 with Rust linter and emits actionable Fix: hints", () => {
  const here = path.dirname(fileURLToPath(import.meta.url));
  const casesPath = path.join(here, "lint_parity_cases.json");
  const cases = JSON.parse(fs.readFileSync(casesPath, "utf8"));
  assert.ok(cases.length >= 25);

  for (const tc of cases) {
    const issues = lintGfxHtml(tc.html);
    const actualErrors = [...new Set(issues.filter((i) => i.severity === "error").map((i) => i.code))].sort();
    const actualWarnings = [...new Set(issues.filter((i) => i.severity === "warning").map((i) => i.code))].sort();
    const expectedErrors = [...new Set(tc.expected_error_codes)].sort();
    const expectedWarnings = [...new Set(tc.expected_warning_codes)].sort();

    assert.equal(
      actualErrors.length === 0,
      tc.expected_valid,
      `case '${tc.name}' valid mismatch: ${JSON.stringify(issues)}`,
    );
    assert.deepEqual(
      actualErrors,
      expectedErrors,
      `case '${tc.name}' error codes mismatch: ${JSON.stringify(issues)}`,
    );
    assert.deepEqual(
      actualWarnings,
      expectedWarnings,
      `case '${tc.name}' warning codes mismatch: ${JSON.stringify(issues)}`,
    );

    for (const issue of issues) {
      assert.ok(
        issue.message.includes("Fix: "),
        `case '${tc.name}' issue ${issue.code} missing 'Fix: ' in message: ${issue.message}`,
      );
      assert.ok(
        typeof issue.fixHint === "string" && issue.fixHint.trim().length > 0,
        `case '${tc.name}' issue ${issue.code} missing non-empty fixHint`,
      );
    }
  }
});

test("buildSandboxedGfxDoc exposes __solarisDuration and scales seek time proportionally to data-duration", async () => {
  const vm = await import("node:vm");
  const doc = buildSandboxedGfxDoc({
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

test("buildSandboxedGfxDoc auto-tracks gsap.timeline in __solarisAutoTimelines and deduplicates seeks", async () => {
  const vm = await import("node:vm");
  const doc = buildSandboxedGfxDoc({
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

test("buildSandboxedGfxDoc selectively embeds only referenced offline @font-face declarations", () => {
  const allReferencedDoc = buildSandboxedGfxDoc({
    htmlSource:
      '<div class="clip" data-start="0" data-duration="2" style="font-family:\'JetBrains Mono\',monospace">Fonts</div>',
    props: {},
    brandTokens: {
      bg: "#080404",
      surface: "#1A0E0E",
      ink: "#F7F5EF",
      accent: "#F05A00",
      accent_secondary: "#F7B733",
      font_display: "Instrument Serif",
      font_body: "Inter",
    },
    durationSec: 2.0,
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

  const soraOnlyDoc = buildSandboxedGfxDoc({
    htmlSource: '<div class="clip" data-start="0" data-duration="2">Simple Sora clip</div>',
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
    durationSec: 2.0,
  });
  assert.match(soraOnlyDoc, /font-family:\s*"Sora"/);
  assert.doesNotMatch(soraOnlyDoc, /font-family:\s*"Instrument Serif"/);
  assert.doesNotMatch(soraOnlyDoc, /font-family:\s*"Inter"/);
  assert.doesNotMatch(soraOnlyDoc, /font-family:\s*"JetBrains Mono"/);
});

test("lightweight subpath exports work without vendorAssets and match buildSandboxedGfxDoc", async () => {
  const [compileMod, lintMod, schemaMod, tokensMod] = await Promise.all([
    import("@solaris/gfx-runtime/compile"),
    import("@solaris/gfx-runtime/lint"),
    import("@solaris/gfx-runtime/schema"),
    import("@solaris/gfx-runtime/tokens"),
  ]);

  assert.equal(typeof compileMod.escapeHtml, "function");
  assert.equal(typeof compileMod.buildSandboxedGfxDocCore, "function");
  assert.equal(typeof compileMod.selectBundledFontIds, "function");
  assert.equal(typeof compileMod.buildBundledFontsCss, "function");
  assert.equal(typeof lintMod.lintGfxHtml, "function");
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

function buildSyntheticGfxScene(n) {
  const css = [];
  const html = [];
  const js = ["const tl = gsap.timeline({ paused: true });"];
  for (let i = 0; i < n; i += 1) {
    css.push(`.card-${i} { opacity: 0; transform: translateY(10px); color: var(--brand-ink); }`);
    html.push(
      `<div id="el-${i}" class="item card-${i}" style="color: var(--brand-ink)">Item ${i}</div>`,
    );
    const t0 = (i * 0.1).toFixed(2);
    const t1 = (i * 0.1 + 0.5).toFixed(2);
    js.push(
      `tl.fromTo(".card-${i}", { opacity: 0, y: 20 }, { opacity: 1, y: 0, duration: 0.4 }, ${t0});`,
    );
    js.push(`tl.to(".card-${i}", { opacity: 0, y: -10, duration: 0.3 }, ${t1});`);
  }
  return `<style>\n${css.join("\n")}\n</style>\n<div class="clip" data-start="0" data-duration="15">\n${html.join("\n")}\n</div>\n<script>\n${js.join("\n")}\n</script>`;
}

test("lintGfxHtml scales near-linearly across N=10, 30, 60, 120 synthetic scenes", () => {
  const timings = new Map();
  for (const n of [10, 30, 60, 120]) {
    const scene = buildSyntheticGfxScene(n);
    const warmup = lintGfxHtml(scene);
    assert.equal(warmup.length, n, `expected ${n} css-transform-conflict findings for N=${n}`);
    assert.ok(
      warmup.every((issue) => issue.code === "gsap-css-transform-conflict" && issue.line != null),
    );

    const iters = 10;
    const t0 = performance.now();
    for (let i = 0; i < iters; i += 1) {
      const issues = lintGfxHtml(scene);
      assert.equal(issues.length, n);
    }
    timings.set(n, (performance.now() - t0) / iters);
  }

  const ms60 = timings.get(60);
  const ms120 = timings.get(120);
  assert.ok(
    ms120 < 100,
    `expected N=120 lintGfxHtml < 100ms, got ${ms120.toFixed(2)}ms (${JSON.stringify([...timings])})`,
  );
  const ratio = ms120 / Math.max(ms60, 0.1);
  assert.ok(
    ratio < 3.5,
    `expected near-linear scaling from N=60 (${ms60.toFixed(2)}ms) to N=120 (${ms120.toFixed(2)}ms), got ${ratio.toFixed(2)}x`,
  );
});


