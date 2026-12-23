import { useEffect, useRef, type RefObject } from "react";
import { focusFirstInContainer, restoreFocus } from "./focusManagement.ts";

export interface PopoverFocusObserverLike {
  observe(target: Node, options?: MutationObserverInit): void;
  disconnect(): void;
}

export interface ObservePopoverPanelFocusOptions {
  container: HTMLElement | null;
  getPanel: () => HTMLElement | null;
  getInitialFocus?: () => HTMLElement | null;
  onFocused?: () => void;
  focusPanel?: (panel: HTMLElement, initialFocus: HTMLElement | null) => void;
  createObserver?: (callback: () => void) => PopoverFocusObserverLike;
}

/**
 * Moves focus into a popover panel immediately if already mounted, or observes
 * `container` via `MutationObserver` until a `<Suspense>`-deferred panel
 * attaches, then focuses it and disconnects.
 */
export function observeAndFocusPopoverPanel({
  container,
  getPanel,
  getInitialFocus,
  onFocused,
  focusPanel = focusFirstInContainer,
  createObserver,
}: ObservePopoverPanelFocusOptions): () => void {
  const tryFocusPanel = (): boolean => {
    const panel = getPanel();
    if (!panel) return false;
    focusPanel(panel, getInitialFocus?.() ?? null);
    onFocused?.();
    return true;
  };

  if (tryFocusPanel()) {
    return () => {};
  }

  if (!container) return () => {};

  const makeObserver =
    createObserver ??
    (typeof MutationObserver !== "undefined"
      ? (cb: () => void) => new MutationObserver(cb)
      : null);

  if (!makeObserver) return () => {};

  let cancelled = false;
  const observer = makeObserver(() => {
    if (cancelled) return;
    if (tryFocusPanel()) {
      cancelled = true;
      observer.disconnect();
    }
  });

  observer.observe(container, { childList: true, subtree: true });

  return () => {
    cancelled = true;
    observer.disconnect();
  };
}

export interface UsePopoverFocusOptions {
  open: boolean;
  onClose: () => void;
  containerRef: RefObject<HTMLElement | null>;
  panelRef: RefObject<HTMLElement | null>;
  triggerRef?: RefObject<HTMLElement | null>;
  initialFocusRef?: RefObject<HTMLElement | null>;
}

export function usePopoverFocus({
  open,
  onClose,
  containerRef,
  panelRef,
  triggerRef,
  initialFocusRef,
}: UsePopoverFocusOptions): void {
  const wasOpenRef = useRef(false);
  const hasFocusedPanelRef = useRef(false);
  const previousActiveElementRef = useRef<HTMLElement | null>(null);
  const closedByOutsideInteractionRef = useRef(false);
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;
  const initialFocusRefHolder = useRef(initialFocusRef);
  initialFocusRefHolder.current = initialFocusRef;

  useEffect(() => {
    if (open) {
      if (!wasOpenRef.current) {
        wasOpenRef.current = true;
        hasFocusedPanelRef.current = false;
        closedByOutsideInteractionRef.current = false;
        previousActiveElementRef.current =
          triggerRef?.current ??
          (document.activeElement instanceof HTMLElement ? document.activeElement : null);
      }

      if (!hasFocusedPanelRef.current) {
        return observeAndFocusPopoverPanel({
          container: containerRef.current,
          getPanel: () => panelRef.current,
          getInitialFocus: () => initialFocusRefHolder.current?.current ?? null,
          onFocused: () => {
            hasFocusedPanelRef.current = true;
          },
        });
      }
    } else if (!open && wasOpenRef.current) {
      wasOpenRef.current = false;
      hasFocusedPanelRef.current = false;
      const shouldRestore = !closedByOutsideInteractionRef.current;
      closedByOutsideInteractionRef.current = false;
      const fallbackTrigger = triggerRef?.current ?? previousActiveElementRef.current;
      previousActiveElementRef.current = null;

      if (shouldRestore) {
        restoreFocus(fallbackTrigger);
      }
    }
  }, [open, containerRef, panelRef, triggerRef]);

  useEffect(() => {
    if (!open) return;
    const container = containerRef.current;
    if (!container) return;

    const handlePointerDown = (event: PointerEvent) => {
      if (event.target instanceof Node && !container.contains(event.target)) {
        closedByOutsideInteractionRef.current = true;
        onCloseRef.current();
      }
    };

    const handleFocusOut = (event: FocusEvent) => {
      const nextTarget = event.relatedTarget;
      if (nextTarget instanceof Node) {
        if (!container.contains(nextTarget)) {
          closedByOutsideInteractionRef.current = true;
          onCloseRef.current();
        }
        return;
      }

      // Defer when relatedTarget is null (e.g. inline DOM swaps or button disable)
      // so we only close if focus actually moved to an external element.
      queueMicrotask(() => {
        if (!wasOpenRef.current) return;
        const active = document.activeElement;
        if (
          active instanceof HTMLElement &&
          active !== document.body &&
          active !== document.documentElement &&
          !container.contains(active)
        ) {
          closedByOutsideInteractionRef.current = true;
          onCloseRef.current();
        }
      });
    };

    container.addEventListener("focusout", handleFocusOut);
    window.addEventListener("pointerdown", handlePointerDown);
    return () => {
      container.removeEventListener("focusout", handleFocusOut);
      window.removeEventListener("pointerdown", handlePointerDown);
    };
  }, [open, containerRef]);
}
