import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type FocusEvent,
  type KeyboardEvent,
  type Ref,
} from "react";
import { Pin, X } from "lucide-react";
import {
  DEFAULT_STATUS_TOAST_DURATION_MS,
  shouldDismissToastOnWindowEscape,
  ToastTimerController,
} from "../../lib/toastTimer";
import { CompactIconButton } from "./CompactIconButton";

export type SolarToastVariant = "status" | "error";

export interface SolarToastProps {
  variant: SolarToastVariant;
  message: string;
  onDismiss: () => void;
  /**
   * Auto-dismiss duration in ms for `variant="status"`.
   * Ignored for `variant="error"`, which always remains open until dismissed.
   */
  durationMs?: number | null;
  /**
   * Optional monotonic identifier for replacement messages so identical
   * consecutive status messages still reset `pinned` and remaining time.
   */
  toastKey?: string | number;
  dismissLabel?: string;
  onFocus?: (e: FocusEvent<HTMLDivElement>) => void;
  onBlur?: (e: FocusEvent<HTMLDivElement>) => void;
  className?: string;
  ref?: Ref<HTMLDivElement>;
}

/**
 * Accessible toast notification primitive.
 *
 * - Error toasts (`variant="error"`) never auto-dismiss (WCAG 2.2 SC 2.2.1 / G198).
 * - Status toasts (`variant="status"`) pause on hover or focus (G4), offer a
 *   keep-open toggle (`aria-pressed`, G198), and use 24x24 `CompactIconButton`
 *   targets (SC 2.5.8 / C42).
 * - Long messages wrap cleanly without `truncate` or mouse-only `title` tooltips.
 * - Intentionally omits `role="status"`, `role="alert"`, and `aria-live` so
 *   `useLiveAnnouncer()` in `SolarLiveRegion` remains the single screen reader
 *   announcement channel (ARIA22 / ARIA19).
 */
export function SolarToast({
  variant,
  message,
  onDismiss,
  durationMs,
  toastKey,
  dismissLabel,
  onFocus,
  onBlur,
  className = "",
  ref,
}: SolarToastProps) {
  const effectiveDurationMs =
    variant === "error"
      ? null
      : durationMs === undefined
        ? DEFAULT_STATUS_TOAST_DURATION_MS
        : durationMs;

  const [pinned, setPinned] = useState(false);
  const onDismissRef = useRef(onDismiss);
  onDismissRef.current = onDismiss;

  const timerRef = useRef<ToastTimerController | null>(null);
  const initialMountResetSkippedRef = useRef(false);

  useEffect(() => {
    const controller = new ToastTimerController({
      durationMs: effectiveDurationMs,
      onExpire: () => onDismissRef.current(),
    });
    timerRef.current = controller;
    initialMountResetSkippedRef.current = false;
    controller.start();
    return () => {
      controller.dispose();
      if (timerRef.current === controller) {
        timerRef.current = null;
      }
    };
    // Mount/unmount lifecycle only; updates are handled via controller.reset below
    // so active hover/focus pause reasons are preserved across replacement messages.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    if (!initialMountResetSkippedRef.current) {
      initialMountResetSkippedRef.current = true;
      return;
    }
    setPinned(false);
    timerRef.current?.reset(effectiveDurationMs);
  }, [toastKey, message, variant, effectiveDurationMs]);

  useEffect(() => {
    const handleWindowKeyDown = (event: globalThis.KeyboardEvent) => {
      if (!shouldDismissToastOnWindowEscape(event)) return;
      event.preventDefault();
      onDismissRef.current();
    };
    window.addEventListener("keydown", handleWindowKeyDown);
    return () => window.removeEventListener("keydown", handleWindowKeyDown);
  }, []);

  const handleMouseEnter = useCallback(() => {
    timerRef.current?.pause("hover");
  }, []);

  const handleMouseLeave = useCallback(() => {
    timerRef.current?.resume("hover");
  }, []);

  const handleFocus = useCallback(
    (e: FocusEvent<HTMLDivElement>) => {
      timerRef.current?.pause("focus");
      onFocus?.(e);
    },
    [onFocus],
  );

  const handleBlur = useCallback(
    (e: FocusEvent<HTMLDivElement>) => {
      if (!e.currentTarget.contains(e.relatedTarget as Node | null)) {
        timerRef.current?.resume("focus");
      }
      onBlur?.(e);
    },
    [onBlur],
  );

  const handleKeyDown = useCallback((e: KeyboardEvent<HTMLDivElement>) => {
    if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      onDismissRef.current();
    }
  }, []);

  const handleTogglePinned = useCallback(() => {
    const nextPinned = timerRef.current?.togglePinned() ?? false;
    setPinned(nextPinned);
  }, []);

  const borderClass =
    variant === "error" ? "border-vermelho-foco/55" : "border-amarelo-ideias/45";
  const resolvedDismissLabel =
    dismissLabel ?? (variant === "error" ? "Dismiss error" : "Dismiss notification");

  return (
    <div
      ref={ref}
      data-solar-toast={variant}
      data-toast-pinned={variant === "status" ? (pinned ? "true" : "false") : undefined}
      onMouseEnter={handleMouseEnter}
      onMouseLeave={handleMouseLeave}
      onFocus={handleFocus}
      onBlur={handleBlur}
      onKeyDown={handleKeyDown}
      className={`fixed right-4 bottom-8 z-50 flex max-w-sm items-start gap-2 rounded-xl border ${borderClass} bg-carbono/95 px-3.5 py-2.5 text-xs text-areia shadow-2xl backdrop-blur-md ${className}`}
    >
      <span className="min-w-0 flex-1 whitespace-normal break-words pt-0.5 leading-5">
        {message}
      </span>
      <div className="flex shrink-0 items-center gap-1">
        {variant === "status" && (
          <CompactIconButton
            shape="pill"
            aria-pressed={pinned}
            aria-label={
              pinned
                ? "Allow notification to auto-dismiss"
                : "Keep notification open"
            }
            onClick={handleTogglePinned}
            className={
              pinned
                ? "bg-amarelo-ideias/20 text-amarelo-ideias hover:bg-amarelo-ideias/30"
                : "text-areia/65 hover:bg-areia/10 hover:text-areia"
            }
          >
            <Pin className="h-3.5 w-3.5" aria-hidden="true" />
          </CompactIconButton>
        )}
        <CompactIconButton
          shape="pill"
          aria-label={resolvedDismissLabel}
          onClick={onDismiss}
          className="text-areia/65 hover:bg-areia/10 hover:text-areia"
        >
          <X className="h-3.5 w-3.5" aria-hidden="true" />
        </CompactIconButton>
      </div>
    </div>
  );
}
