import soraWoff2Url from "@fontsource-variable/sora/files/sora-latin-wght-normal.woff2?url";
import instrumentSerifNormalWoff2Url from "@fontsource/instrument-serif/files/instrument-serif-latin-400-normal.woff2?url";
import instrumentSerifItalicWoff2Url from "@fontsource/instrument-serif/files/instrument-serif-latin-400-italic.woff2?url";
import interWoff2Url from "@fontsource-variable/inter/files/inter-latin-wght-normal.woff2?url";
import jetbrainsMonoWoff2Url from "@fontsource-variable/jetbrains-mono/files/jetbrains-mono-latin-wght-normal.woff2?url";
import type { BuildGfxDocOptions, BundledFontId } from "@solaris/gfx-runtime/compile";
import { createGfxBrowserCompiler } from "./gfxBrowserAssets";

const VITE_BUNDLED_FONT_URLS: Record<BundledFontId, string> = {
  sora: soraWoff2Url,
  "instrument-serif-normal": instrumentSerifNormalWoff2Url,
  "instrument-serif-italic": instrumentSerifItalicWoff2Url,
  inter: interWoff2Url,
  "jetbrains-mono": jetbrainsMonoWoff2Url,
};

const browserGfxCompiler = createGfxBrowserCompiler({
  fontUrls: VITE_BUNDLED_FONT_URLS,
  loadGsapSource: async () => {
    const mod = await import("gsap/dist/gsap.min.js?raw");
    return mod.default;
  },
});

export function compileSandboxedGfxDocInBrowser(
  options: BuildGfxDocOptions,
): Promise<string> {
  return browserGfxCompiler.compileDoc(options);
}
