import {
  buildBundledFontsCss,
  buildSandboxedGfxDocCore,
  interpolateProps,
  selectBundledFontIds,
  type BuildGfxDocOptions,
  type BundledFontId,
} from "./compileCore.js";
import {
  GSAP_UMD_SOURCE,
  INSTRUMENT_SERIF_ITALIC_WOFF2_BASE64,
  INSTRUMENT_SERIF_NORMAL_WOFF2_BASE64,
  INTER_WOFF2_BASE64,
  JETBRAINS_MONO_WOFF2_BASE64,
  SORA_WOFF2_BASE64,
} from "./vendorAssets.js";

export * from "./compileCore.js";

const VENDOR_FONT_BASE64: Record<BundledFontId, string> = {
  sora: SORA_WOFF2_BASE64,
  "instrument-serif-normal": INSTRUMENT_SERIF_NORMAL_WOFF2_BASE64,
  "instrument-serif-italic": INSTRUMENT_SERIF_ITALIC_WOFF2_BASE64,
  inter: INTER_WOFF2_BASE64,
  "jetbrains-mono": JETBRAINS_MONO_WOFF2_BASE64,
};

export function buildSandboxedGfxDoc(options: BuildGfxDocOptions): string {
  const bodyContent = interpolateProps(options.htmlSource, options.props);
  const fontIds = selectBundledFontIds(bodyContent, options.brandTokens);
  const bundledFontsCss = buildBundledFontsCss(fontIds, VENDOR_FONT_BASE64);
  return buildSandboxedGfxDocCore({
    ...options,
    bundledFontsCss,
    gsapSource: GSAP_UMD_SOURCE,
  });
}
