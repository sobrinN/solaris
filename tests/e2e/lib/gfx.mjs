import * as gfxRuntime from "../../../packages/gfx-runtime/dist/index.js";

export const {
  brandTokensToCss,
  buildSandboxedGfxDoc,
  escapeHtml,
  extractPropFields,
  interpolateProps,
  lintGfxHtml,
} = gfxRuntime;

export const DEFAULT_BRAND_TOKENS = {
  bg: "#080404",
  surface: "#1A0E0E",
  ink: "#F7F5EF",
  accent: "#F05A00",
  accent_secondary: "#F7B733",
  font_display: "Sora",
  font_body: "Sora",
};

/**
 * Compiles a sandboxed HTML document via `@solaris/gfx-runtime`'s `buildSandboxedGfxDoc` with sensible defaults.
 */
export function compileTestGfxDoc({
  htmlSource,
  props = {},
  brandTokens = DEFAULT_BRAND_TOKENS,
  durationSec = 3,
  initialTimeSec = 0,
  fontCss = "",
}) {
  return buildSandboxedGfxDoc({
    htmlSource,
    props,
    brandTokens,
    durationSec,
    initialTimeSec,
    fontCss,
  });
}

/**
 * Returns only `severity === "error"` issues from `lintGfxHtml`.
 */
export function lintErrors(html) {
  return lintGfxHtml(html).filter((issue) => issue.severity === "error");
}

/**
 * Returns only `severity === "warning"` issues from `lintGfxHtml`.
 */
export function lintWarnings(html) {
  return lintGfxHtml(html).filter((issue) => issue.severity === "warning");
}

/**
 * Builds a valid `SavedCodeAsset` payload suitable for `POST /api/v1/assets` or MCP `assets.save`.
 */
export function buildGfxAssetPayload(overrides = {}) {
  const id = overrides.id ?? `e2e-asset-${Date.now()}`;
  return {
    id,
    name: overrides.name ?? "E2E Callout Badge",
    category: overrides.category ?? "callouts",
    tags: overrides.tags ?? ["e2e", "callout", "badge"],
    props_schema: overrides.props_schema ?? {
      headline: { type: "string", label: "Headline", default: "Solaris E2E" },
    },
    default_props: overrides.default_props ?? {
      headline: "Solaris E2E",
    },
    html_source:
      overrides.html_source ??
      `<div class="clip" data-start="0" data-duration="2.0" style="padding:16px 24px;border-radius:12px;background:var(--brand-surface,#1A0E0E);color:var(--brand-ink,#F7F5EF);border:2px solid var(--brand-accent,#F05A00);font-family:var(--brand-font-display,Sora);font-weight:700;">{{headline}}</div>`,
    default_duration_sec: overrides.default_duration_sec ?? 2.0,
    created_at: overrides.created_at ?? new Date().toISOString(),
    ...overrides,
  };
}
