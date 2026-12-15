import { useEffect, useRef, useState, type CSSProperties, type SyntheticEvent } from "react";
import type { SolarisEngineClient } from "@solaris/engine-client";

interface SandboxedGfxFrameProps {
  client?: SolarisEngineClient;
  doc: string;
  title: string;
  lazy?: boolean;
  iframeRef?: (el: HTMLIFrameElement | null) => void;
  onLoad?: (e: SyntheticEvent<HTMLIFrameElement>) => void;
  style?: CSSProperties;
  className?: string;
  containerClassName?: string;
  tabIndex?: number;
}

const inFlightSandboxRegistrations = new Map<string, Promise<string>>();

function getOrRegisterSandboxUrl(
  client: SolarisEngineClient,
  doc: string,
): Promise<string> {
  const key = `${client.getBaseUrl()}:${doc}`;
  const inFlight = inFlightSandboxRegistrations.get(key);
  if (inFlight) return inFlight;

  const pending = client.registerGfxSandbox(doc).finally(() => {
    if (inFlightSandboxRegistrations.get(key) === pending) {
      inFlightSandboxRegistrations.delete(key);
    }
  });
  inFlightSandboxRegistrations.set(key, pending);
  return pending;
}

export function SandboxedGfxFrame({
  client,
  doc,
  title,
  lazy = false,
  iframeRef,
  onLoad,
  style,
  className,
  containerClassName = "relative h-full w-full",
  tabIndex,
}: SandboxedGfxFrameProps) {
  const containerRef = useRef<HTMLDivElement | null>(null);
  const [visible, setVisible] = useState(!lazy);
  const [sandboxState, setSandboxState] = useState<{
    doc: string;
    url: string | null;
    fallbackSrcDoc: boolean;
  }>({
    doc,
    url: null,
    fallbackSrcDoc: !client,
  });

  useEffect(() => {
    if (!lazy || visible) return;
    const el = containerRef.current;
    if (!el || typeof IntersectionObserver === "undefined") {
      setVisible(true);
      return;
    }
    const observer = new IntersectionObserver(
      (entries) => {
        if (entries.some((entry) => entry.isIntersecting)) {
          setVisible(true);
          observer.disconnect();
        }
      },
      { rootMargin: "80px" },
    );
    observer.observe(el);
    return () => observer.disconnect();
  }, [lazy, visible]);

  useEffect(() => {
    if (!visible) return;
    if (!client) {
      setSandboxState({ doc, url: null, fallbackSrcDoc: true });
      return;
    }
    let cancelled = false;
    void getOrRegisterSandboxUrl(client, doc)
      .then((url) => {
        if (!cancelled) {
          setSandboxState({ doc, url, fallbackSrcDoc: false });
        }
      })
      .catch(() => {
        if (!cancelled) {
          setSandboxState({ doc, url: null, fallbackSrcDoc: true });
        }
      });
    return () => {
      cancelled = true;
    };
  }, [client, doc, visible]);

  const isCurrent = sandboxState.doc === doc;
  const resolvedUrl = isCurrent ? sandboxState.url : null;
  const useSrcDoc = !client || (isCurrent && sandboxState.fallbackSrcDoc);

  const iframeNode =
    visible && (resolvedUrl || useSrcDoc) ? (
      <iframe
        ref={iframeRef}
        title={title}
        sandbox="allow-scripts"
        src={resolvedUrl ?? undefined}
        srcDoc={resolvedUrl ? undefined : doc}
        onLoad={onLoad}
        style={{ colorScheme: "dark", ...style }}
        className={className}
        tabIndex={tabIndex}
      />
    ) : null;

  if (lazy) {
    return (
      <div ref={containerRef} className={containerClassName}>
        {iframeNode}
      </div>
    );
  }

  return iframeNode;
}
