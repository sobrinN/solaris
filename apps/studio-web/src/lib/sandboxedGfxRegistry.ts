import { hashGfxHtml, type SolarisEngineClient } from "@solaris/engine-client";

export interface SandboxRegistrationClient {
  getBaseUrl(): string;
  registerGfxSandbox(html: string, cacheKey?: string): Promise<string>;
}

export interface SandboxedGfxState {
  doc: string;
  url: string | null;
  fallbackSrcDoc: boolean;
}

export interface SandboxedGfxDisplay {
  shouldRender: boolean;
  src: string | undefined;
  srcDoc: string | undefined;
}

export function buildInFlightSandboxKey(
  baseUrl: string,
  doc: string,
  cacheKey?: string,
): string {
  const docKey = cacheKey ? `k:${cacheKey}` : hashGfxHtml(doc);
  return `${baseUrl}:${docKey}`;
}

export function createSandboxRegistrationRegistry() {
  const inFlight = new Map<string, Promise<string>>();

  function getOrRegister(
    client: SandboxRegistrationClient,
    doc: string,
    cacheKey?: string,
  ): Promise<string> {
    const key = buildInFlightSandboxKey(client.getBaseUrl(), doc, cacheKey);
    const existing = inFlight.get(key);
    if (existing) return existing;

    const pending = client.registerGfxSandbox(doc, cacheKey).finally(() => {
      if (inFlight.get(key) === pending) {
        inFlight.delete(key);
      }
    });
    inFlight.set(key, pending);
    return pending;
  }

  return {
    getOrRegister,
    getInFlightKeys: () => Array.from(inFlight.keys()),
    size: () => inFlight.size,
  };
}

const defaultRegistry = createSandboxRegistrationRegistry();

export function getOrRegisterSandboxUrl(
  client: SolarisEngineClient,
  doc: string,
  cacheKey?: string,
): Promise<string> {
  return defaultRegistry.getOrRegister(client, doc, cacheKey);
}

/**
 * Resolves the iframe attributes to render while keeping the last resolved
 * iframe mounted during in-flight sandbox registration so edits swap seamlessly
 * without blank-frame unmounts.
 */
export function resolveSandboxedGfxDisplay(
  state: SandboxedGfxState,
  options: {
    hasClient: boolean;
    doc: string;
    visible: boolean;
  },
): SandboxedGfxDisplay {
  const { hasClient, doc, visible } = options;
  if (!visible) {
    return { shouldRender: false, src: undefined, srcDoc: undefined };
  }

  if (!hasClient) {
    return { shouldRender: true, src: undefined, srcDoc: doc };
  }

  if (state.url) {
    return { shouldRender: true, src: state.url, srcDoc: undefined };
  }

  if (state.fallbackSrcDoc) {
    return { shouldRender: true, src: undefined, srcDoc: state.doc };
  }

  return { shouldRender: false, src: undefined, srcDoc: undefined };
}
