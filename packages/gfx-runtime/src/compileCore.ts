import { brandTokensToCss, type GfxBrandTokens } from "./tokens.js";
import {
  GFX_HARNESS_CSP,
  GFX_HARNESS_PRE_BODY_JS,
  GFX_HARNESS_RESET_CSS,
  GFX_HARNESS_SEEK_RUNTIME_JS,
} from "./generatedHarnessAssets.js";

export function escapeHtml(value: string): string {
  return value
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

function resolvePropValue(props: Record<string, unknown>, key: string): unknown {
  if (Object.prototype.hasOwnProperty.call(props, key)) {
    return props[key];
  }
  if (!key.includes(".")) return undefined;
  let cur: unknown = props;
  for (const part of key.split(".")) {
    if (cur && typeof cur === "object" && Object.prototype.hasOwnProperty.call(cur, part)) {
      cur = (cur as Record<string, unknown>)[part];
    } else {
      return undefined;
    }
  }
  return cur;
}

export function interpolateProps(
  htmlSource: string,
  props: Record<string, unknown>,
): string {
  return htmlSource.replace(/\{\{\s*([a-zA-Z0-9_.-]+)\s*\}\}/g, (_, key: string) => {
    const raw = resolvePropValue(props, key);
    if (raw === undefined || raw === null) return "";
    return escapeHtml(String(raw));
  });
}

export type BundledFontId =
  | "sora"
  | "instrument-serif-normal"
  | "instrument-serif-italic"
  | "inter"
  | "jetbrains-mono";

export interface BundledFontSpec {
  id: BundledFontId;
  family: string;
  style: "normal" | "italic";
  weight: string;
}

export const BUNDLED_FONT_SPECS: Record<BundledFontId, BundledFontSpec> = {
  sora: {
    id: "sora",
    family: "Sora",
    style: "normal",
    weight: "100 800",
  },
  "instrument-serif-normal": {
    id: "instrument-serif-normal",
    family: "Instrument Serif",
    style: "normal",
    weight: "400",
  },
  "instrument-serif-italic": {
    id: "instrument-serif-italic",
    family: "Instrument Serif",
    style: "italic",
    weight: "400",
  },
  inter: {
    id: "inter",
    family: "Inter",
    style: "normal",
    weight: "100 900",
  },
  "jetbrains-mono": {
    id: "jetbrains-mono",
    family: "JetBrains Mono",
    style: "normal",
    weight: "100 800",
  },
};

export function selectBundledFontIds(
  htmlSource: string,
  brandTokens: GfxBrandTokens,
): BundledFontId[] {
  const haystack = `${htmlSource}\n${brandTokens.font_display}\n${brandTokens.font_body}`.toLowerCase();
  const ids: BundledFontId[] = ["sora"];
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
}

export function buildBundledFontsCss(
  fontIds: readonly BundledFontId[],
  base64ByFontId: Partial<Record<BundledFontId, string>>,
): string {
  const blocks: string[] = [];
  for (const id of fontIds) {
    const base64 = base64ByFontId[id];
    if (!base64) continue;
    const spec = BUNDLED_FONT_SPECS[id];
    blocks.push(`@font-face {
  font-family: "${spec.family}";
  font-style: ${spec.style};
  font-weight: ${spec.weight};
  font-display: block;
  src: url("data:font/woff2;base64,${base64}") format("woff2");
}`);
  }
  return blocks.join("\n");
}

function stripClosingStyleTags(css: string): string {
  let safe = css;
  let prev: string;
  do {
    prev = safe;
    safe = safe.replace(/<\s*\/\s*style/gi, "");
  } while (safe !== prev);
  return safe;
}

function escapeClosingScriptTags(raw: string): string {
  return raw.replace(/<\/script/gi, "<\\/script");
}

interface GfxHarnessConfig {
  duration: number;
  initialTime: number;
  enablePostMessageBridge: boolean;
  preserveLastSeekOnReload: boolean;
  fallbackToInitialOnNonFinite: boolean;
}

export interface BuildGfxDocOptions {
  htmlSource: string;
  props: Record<string, unknown>;
  brandTokens: GfxBrandTokens;
  durationSec: number;
  initialTimeSec?: number;
  fontCss?: string;
}

export interface BuildGfxDocCoreOptions extends BuildGfxDocOptions {
  bundledFontsCss?: string;
  gsapSource: string;
}

export function buildSandboxedGfxDocCore({
  htmlSource,
  props,
  brandTokens,
  durationSec,
  initialTimeSec = 0,
  fontCss = "",
  bundledFontsCss = "",
  gsapSource,
}: BuildGfxDocCoreOptions): string {
  const bodyContent = interpolateProps(htmlSource, props);
  const cssTokens = brandTokensToCss(brandTokens);
  const finiteDuration = Number.isFinite(durationSec) && durationSec > 0 ? durationSec : 3;
  const safeDuration = Math.max(0.1, finiteDuration);
  const finiteInitial = Number.isFinite(initialTimeSec) && initialTimeSec >= 0 ? initialTimeSec : 0;
  const safeInitial = Math.max(0, Math.min(safeDuration, finiteInitial));
  const safeBundledFontsCss = stripClosingStyleTags(bundledFontsCss);
  const safeFontCss = stripClosingStyleTags(fontCss);
  const safeGsapSource = escapeClosingScriptTags(gsapSource);
  const safePreBodyScript = escapeClosingScriptTags(GFX_HARNESS_PRE_BODY_JS);
  const safeSeekRuntimeScript = escapeClosingScriptTags(GFX_HARNESS_SEEK_RUNTIME_JS);
  const harnessConfig: GfxHarnessConfig = {
    duration: safeDuration,
    initialTime: safeInitial,
    enablePostMessageBridge: true,
    preserveLastSeekOnReload: true,
    fallbackToInitialOnNonFinite: false,
  };
  const safeHarnessConfigJson = escapeClosingScriptTags(JSON.stringify(harnessConfig));

  return `<!doctype html>
<html>
<head>
<meta charset="utf-8" />
<meta name="color-scheme" content="dark" />
<meta http-equiv="Content-Security-Policy" content="${GFX_HARNESS_CSP}" />
<style>
${safeBundledFontsCss}
${safeFontCss}
${cssTokens}
${GFX_HARNESS_RESET_CSS}
</style>
<script>${safeGsapSource}</script>
<script>
${safePreBodyScript}
</script>
</head>
<body>
${bodyContent}
<script>
window.__solarisHarnessConfig = ${safeHarnessConfigJson};
${safeSeekRuntimeScript}
</script>
</body>
</html>`;
}
