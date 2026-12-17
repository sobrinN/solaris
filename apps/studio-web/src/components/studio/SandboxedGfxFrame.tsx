import { useEffect, useRef, useState, type CSSProperties, type SyntheticEvent } from "react";
import type { SolarisEngineClient } from "@solaris/engine-client";
import {
  getOrRegisterSandboxUrl,
  resolveSandboxedGfxDisplay,
  type SandboxedGfxState,
} from "../../lib/sandboxedGfxRegistry";

interface SandboxedGfxFrameProps {
  client?: SolarisEngineClient;
  doc: string;
  cacheKey?: string;
  title: string;
  lazy?: boolean;
  iframeRef?: (el: HTMLIFrameElement | null) => void;
  onLoad?: (e: SyntheticEvent<HTMLIFrameElement>) => void;
  style?: CSSProperties;
  className?: string;
  containerClassName?: string;
  tabIndex?: number;
}

export function SandboxedGfxFrame({
  client,
  doc,
  cacheKey,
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
  const [sandboxState, setSandboxState] = useState<SandboxedGfxState>({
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
    void getOrRegisterSandboxUrl(client, doc, cacheKey)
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
  }, [client, doc, cacheKey, visible]);

  const display = resolveSandboxedGfxDisplay(sandboxState, {
    hasClient: Boolean(client),
    doc,
    visible,
  });

  const iframeNode = display.shouldRender ? (
    <iframe
      ref={iframeRef}
      title={title}
      sandbox="allow-scripts"
      src={display.src}
      srcDoc={display.srcDoc}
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
