import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type HTMLAttributes,
  type ReactNode,
} from "react";
import {
  LiveAnnouncerController,
  LiveSinkRegistry,
  type DebouncedAnnouncementOptions,
  type LiveAnnouncementSink,
  type LivePoliteness,
  type ProgressAnnouncementOptions,
} from "../../lib/liveAnnouncer";

export interface LiveAnnouncerContextValue {
  announce: (message: string, politeness?: LivePoliteness) => void;
  announceDebounced: (
    key: string,
    message: string,
    options?: DebouncedAnnouncementOptions,
  ) => void;
  cancelDebounced: (key?: string) => void;
  announceProgress: (
    key: string,
    percent: number,
    message: string,
    options?: ProgressAnnouncementOptions,
  ) => void;
  resetProgress: (key: string) => void;
}

const NOOP_ANNOUNCER: LiveAnnouncerContextValue = {
  announce: () => {},
  announceDebounced: () => {},
  cancelDebounced: () => {},
  announceProgress: () => {},
  resetProgress: () => {},
};

const LiveAnnouncerContext = createContext<LiveAnnouncerContextValue>(NOOP_ANNOUNCER);

interface LiveSinkRegistryContextValue {
  registerLiveSink: (id: string, sink: LiveAnnouncementSink) => void;
  unregisterLiveSink: (id: string) => void;
}

const NOOP_SINK_REGISTRY: LiveSinkRegistryContextValue = {
  registerLiveSink: () => {},
  unregisterLiveSink: () => {},
};

const LiveSinkRegistryContext =
  createContext<LiveSinkRegistryContextValue>(NOOP_SINK_REGISTRY);

type LiveAnnouncerScope = "root" | "dialog";

function useLiveRegionSink() {
  const [politeText, setPoliteText] = useState("");
  const [assertiveText, setAssertiveText] = useState("");
  const politeFrameRef = useRef<number | null>(null);
  const assertiveFrameRef = useRef<number | null>(null);

  const cancelPendingFrames = useCallback(() => {
    if (politeFrameRef.current !== null) {
      cancelAnimationFrame(politeFrameRef.current);
      politeFrameRef.current = null;
    }
    if (assertiveFrameRef.current !== null) {
      cancelAnimationFrame(assertiveFrameRef.current);
      assertiveFrameRef.current = null;
    }
  }, []);

  useEffect(() => {
    return () => {
      cancelPendingFrames();
    };
  }, [cancelPendingFrames]);

  const commit = useCallback((politeness: LivePoliteness, message: string) => {
    const setText = politeness === "assertive" ? setAssertiveText : setPoliteText;
    const frameRef = politeness === "assertive" ? assertiveFrameRef : politeFrameRef;

    if (frameRef.current !== null) {
      cancelAnimationFrame(frameRef.current);
      frameRef.current = null;
    }

    // Clear then set on the next animation frame so identical consecutive messages
    // (such as clicking Copy twice) still trigger a DOM text mutation for AT.
    setText("");
    frameRef.current = requestAnimationFrame(() => {
      frameRef.current = null;
      setText(message);
    });
  }, []);

  const clear = useCallback(() => {
    cancelPendingFrames();
    setPoliteText("");
    setAssertiveText("");
  }, [cancelPendingFrames]);

  const sink = useMemo<LiveAnnouncementSink>(
    () => ({ commit, clear }),
    [commit, clear],
  );

  return { politeText, assertiveText, sink };
}

interface LiveAnnouncerRegionsProps {
  scope: LiveAnnouncerScope;
  politeText: string;
  assertiveText: string;
}

function LiveAnnouncerRegions({
  scope,
  politeText,
  assertiveText,
}: LiveAnnouncerRegionsProps) {
  return (
    <>
      <SolarLiveRegion
        variant="status"
        data-live-announcer="polite"
        data-live-announcer-scope={scope}
        className="sr-only"
      >
        {politeText}
      </SolarLiveRegion>
      <SolarLiveRegion
        variant="alert"
        data-live-announcer="assertive"
        data-live-announcer-scope={scope}
        className="sr-only"
      >
        {assertiveText}
      </SolarLiveRegion>
    </>
  );
}

/**
 * Pre-mounted visually hidden polite (ARIA22) and assertive (ARIA19) live regions
 * scoped to a native <dialog>. Always stays mounted inside <dialog> so the regions
 * exist in the accessibility tree before showModal() promotes the dialog to the top
 * layer; registers with LiveAnnouncerProvider only while `active` is true and clears
 * stale announcements when deactivated or unmounted.
 */
export function DialogLiveRegions({ active }: { active: boolean }) {
  const sinkId = useId();
  const { registerLiveSink, unregisterLiveSink } = useContext(LiveSinkRegistryContext);
  const { politeText, assertiveText, sink } = useLiveRegionSink();

  useLayoutEffect(() => {
    if (!active) return;
    registerLiveSink(sinkId, sink);
    return () => {
      unregisterLiveSink(sinkId);
      sink.clear();
    };
  }, [active, sinkId, sink, registerLiveSink, unregisterLiveSink]);

  return (
    <LiveAnnouncerRegions
      scope="dialog"
      politeText={politeText}
      assertiveText={assertiveText}
    />
  );
}

/**
 * Renders always-mounted visually hidden polite (ARIA22) and assertive (ARIA19)
 * live regions so conditionally mounted toasts and transient notices are reliably
 * announced by screen readers without shifting focus. When a SolarDialog is open,
 * announcements route to the topmost active dialog's live regions so top-layer
 * inertness does not silence them.
 */
export function LiveAnnouncerProvider({ children }: { children: ReactNode }) {
  const controllerRef = useRef<LiveAnnouncerController | null>(null);
  if (!controllerRef.current) {
    controllerRef.current = new LiveAnnouncerController();
  }

  const sinkRegistryRef = useRef<LiveSinkRegistry | null>(null);
  if (!sinkRegistryRef.current) {
    sinkRegistryRef.current = new LiveSinkRegistry();
  }

  const { politeText, assertiveText, sink: rootSink } = useLiveRegionSink();

  const registerLiveSink = useCallback((id: string, sink: LiveAnnouncementSink) => {
    sinkRegistryRef.current?.register(id, sink);
  }, []);

  const unregisterLiveSink = useCallback((id: string) => {
    sinkRegistryRef.current?.unregister(id);
  }, []);

  const commitAnnouncement = useCallback(
    (politeness: LivePoliteness, message: string) => {
      const targetSink = sinkRegistryRef.current?.getActiveSink(rootSink) ?? rootSink;
      targetSink.commit(politeness, message);
    },
    [rootSink],
  );

  const announce = useCallback(
    (message: string, politeness: LivePoliteness = "polite") => {
      const event = controllerRef.current?.announce(message, politeness);
      if (event) {
        commitAnnouncement(event.politeness, event.message);
      }
    },
    [commitAnnouncement],
  );

  const announceDebounced = useCallback(
    (key: string, message: string, options?: DebouncedAnnouncementOptions) => {
      controllerRef.current?.announceDebounced(
        key,
        message,
        (event) => {
          commitAnnouncement(event.politeness, event.message);
        },
        options,
      );
    },
    [commitAnnouncement],
  );

  const cancelDebounced = useCallback((key?: string) => {
    controllerRef.current?.cancelDebounced(key);
  }, []);

  useEffect(() => {
    const controller = controllerRef.current;
    return () => {
      controller?.cancelDebounced();
    };
  }, []);

  const announceProgress = useCallback(
    (
      key: string,
      percent: number,
      message: string,
      options?: ProgressAnnouncementOptions,
    ) => {
      const event = controllerRef.current?.announceProgress(key, percent, message, options);
      if (event) {
        commitAnnouncement(event.politeness, event.message);
      }
    },
    [commitAnnouncement],
  );

  const resetProgress = useCallback((key: string) => {
    controllerRef.current?.resetProgress(key);
  }, []);

  const value = useMemo<LiveAnnouncerContextValue>(
    () => ({ announce, announceDebounced, cancelDebounced, announceProgress, resetProgress }),
    [announce, announceDebounced, cancelDebounced, announceProgress, resetProgress],
  );

  const registryValue = useMemo<LiveSinkRegistryContextValue>(
    () => ({ registerLiveSink, unregisterLiveSink }),
    [registerLiveSink, unregisterLiveSink],
  );

  return (
    <LiveSinkRegistryContext value={registryValue}>
      <LiveAnnouncerContext value={value}>
        {children}
        <LiveAnnouncerRegions
          scope="root"
          politeText={politeText}
          assertiveText={assertiveText}
        />
      </LiveAnnouncerContext>
    </LiveSinkRegistryContext>
  );
}

export function useLiveAnnouncer(): LiveAnnouncerContextValue {
  return useContext(LiveAnnouncerContext);
}

export type SolarLiveRegionVariant = "status" | "alert" | "log";
export type SolarLiveRegionElement = "div" | "span" | "p" | "section";

export interface SolarLiveRegionProps extends HTMLAttributes<HTMLElement> {
  variant?: SolarLiveRegionVariant;
  as?: SolarLiveRegionElement;
  children?: ReactNode;
}

const VARIANT_ARIA: Record<
  SolarLiveRegionVariant,
  {
    role: "status" | "alert" | "log";
    "aria-live": "polite" | "assertive";
    "aria-atomic": boolean;
    "aria-relevant"?: "additions text";
  }
> = {
  status: {
    role: "status",
    "aria-live": "polite",
    "aria-atomic": true,
  },
  alert: {
    role: "alert",
    "aria-live": "assertive",
    "aria-atomic": true,
  },
  log: {
    role: "log",
    "aria-live": "polite",
    "aria-atomic": false,
    "aria-relevant": "additions text",
  },
};

/**
 * Inline live region primitive for status banners (ARIA22), error alerts (ARIA19),
 * and sequential activity logs (ARIA23). When `children` is empty/null, the container
 * stays mounted with `sr-only` so subsequent insertions are reliably announced without
 * introducing visual whitespace or layout shifts.
 */
function isEmptyLiveNode(node: ReactNode): boolean {
  if (node === null || node === undefined || typeof node === "boolean") {
    return true;
  }
  if (typeof node === "string") {
    return node.length === 0;
  }
  if (Array.isArray(node)) {
    return node.every(isEmptyLiveNode);
  }
  return false;
}

export function SolarLiveRegion({
  variant = "status",
  as = "div",
  className = "",
  children,
  ...rest
}: SolarLiveRegionProps) {
  const isEmpty = isEmptyLiveNode(children);

  const ariaProps = VARIANT_ARIA[variant];
  const resolvedClassName = isEmpty ? "sr-only" : className;
  const Component = as;

  return (
    <Component {...ariaProps} {...rest} className={resolvedClassName}>
      {children}
    </Component>
  );
}
