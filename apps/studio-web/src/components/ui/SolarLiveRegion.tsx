import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type HTMLAttributes,
  type ReactNode,
} from "react";
import {
  LiveAnnouncerController,
  type LivePoliteness,
  type ProgressAnnouncementOptions,
} from "../../lib/liveAnnouncer";

export interface LiveAnnouncerContextValue {
  announce: (message: string, politeness?: LivePoliteness) => void;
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
  announceProgress: () => {},
  resetProgress: () => {},
};

const LiveAnnouncerContext = createContext<LiveAnnouncerContextValue>(NOOP_ANNOUNCER);

/**
 * Renders always-mounted visually hidden polite (ARIA22) and assertive (ARIA19)
 * live regions so conditionally mounted toasts and transient notices are reliably
 * announced by screen readers without shifting focus.
 */
export function LiveAnnouncerProvider({ children }: { children: ReactNode }) {
  const controllerRef = useRef<LiveAnnouncerController | null>(null);
  if (!controllerRef.current) {
    controllerRef.current = new LiveAnnouncerController();
  }

  const [politeText, setPoliteText] = useState("");
  const [assertiveText, setAssertiveText] = useState("");
  const politeFrameRef = useRef<number | null>(null);
  const assertiveFrameRef = useRef<number | null>(null);

  useEffect(() => {
    return () => {
      if (politeFrameRef.current !== null) cancelAnimationFrame(politeFrameRef.current);
      if (assertiveFrameRef.current !== null) cancelAnimationFrame(assertiveFrameRef.current);
    };
  }, []);

  const commitAnnouncement = useCallback(
    (politeness: LivePoliteness, message: string) => {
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
    },
    [],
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
    () => ({ announce, announceProgress, resetProgress }),
    [announce, announceProgress, resetProgress],
  );

  return (
    <LiveAnnouncerContext.Provider value={value}>
      {children}
      <div
        role="status"
        aria-live="polite"
        aria-atomic="true"
        data-live-announcer="polite"
        className="sr-only"
      >
        {politeText}
      </div>
      <div
        role="alert"
        aria-live="assertive"
        aria-atomic="true"
        data-live-announcer="assertive"
        className="sr-only"
      >
        {assertiveText}
      </div>
    </LiveAnnouncerContext.Provider>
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
