import {
  buildBundledFontsCss,
  buildSandboxedGfxDocCore,
  interpolateProps,
  selectBundledFontIds,
  type BuildGfxDocOptions,
  type BundledFontId,
} from "@solaris/gfx-runtime/compile";

export function arrayBufferToBase64(buf: ArrayBuffer): string {
  const bytes = new Uint8Array(buf);
  let bin = "";
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    bin += String.fromCharCode(...bytes.subarray(i, i + chunk));
  }
  return btoa(bin);
}

async function defaultFetchFont(url: string): Promise<ArrayBuffer> {
  const resp = await fetch(url);
  if (!resp.ok) {
    throw new Error(`Failed to fetch font asset ${url}: ${resp.status}`);
  }
  return resp.arrayBuffer();
}

export interface GfxBrowserAssetLoaderOptions {
  fontUrls: Record<BundledFontId, string>;
  fetchFont?: (url: string) => Promise<ArrayBuffer>;
  loadGsapSource: () => Promise<string>;
}

export interface GfxBrowserCompiler {
  loadFontBase64(id: BundledFontId): Promise<string>;
  loadGsapSource(): Promise<string>;
  compileDoc(options: BuildGfxDocOptions): Promise<string>;
}

export function createGfxBrowserCompiler({
  fontUrls,
  fetchFont = defaultFetchFont,
  loadGsapSource,
}: GfxBrowserAssetLoaderOptions): GfxBrowserCompiler {
  const fontBase64Cache = new Map<BundledFontId, Promise<string>>();
  let gsapSourcePromise: Promise<string> | null = null;

  const getFontBase64 = (id: BundledFontId): Promise<string> => {
    const cached = fontBase64Cache.get(id);
    if (cached) return cached;

    const url = fontUrls[id];
    const pending = fetchFont(url)
      .then((buf) => {
        if (buf.byteLength === 0) {
          throw new Error(`Empty font asset for ${id}`);
        }
        return arrayBufferToBase64(buf);
      })
      .catch((err) => {
        fontBase64Cache.delete(id);
        throw err;
      });
    fontBase64Cache.set(id, pending);
    return pending;
  };

  const getGsapSource = (): Promise<string> => {
    if (gsapSourcePromise) return gsapSourcePromise;
    gsapSourcePromise = loadGsapSource().catch((err) => {
      gsapSourcePromise = null;
      throw err;
    });
    return gsapSourcePromise;
  };

  const compileDoc = async (options: BuildGfxDocOptions): Promise<string> => {
    const bodyContent = interpolateProps(options.htmlSource, options.props);
    const fontIds = selectBundledFontIds(bodyContent, options.brandTokens);

    const [gsapSource, fontEntries] = await Promise.all([
      getGsapSource(),
      Promise.all(
        fontIds.map(async (id): Promise<readonly [BundledFontId, string | null]> => {
          try {
            return [id, await getFontBase64(id)] as const;
          } catch {
            return [id, null] as const;
          }
        }),
      ),
    ]);

    const base64ByFontId: Partial<Record<BundledFontId, string>> = {};
    for (const [id, b64] of fontEntries) {
      if (b64) base64ByFontId[id] = b64;
    }

    const bundledFontsCss = buildBundledFontsCss(fontIds, base64ByFontId);
    return buildSandboxedGfxDocCore({
      ...options,
      bundledFontsCss,
      gsapSource,
    });
  };

  return {
    loadFontBase64: getFontBase64,
    loadGsapSource: getGsapSource,
    compileDoc,
  };
}
