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

export interface PopoverOutsideDismissOptions {
  isInside: (target: EventTarget | null) => boolean;
  onDismiss: () => void;
}

export interface PopoverOutsideDismissController {
  handlePointerDown: (event: Pick<PointerEvent, "target" | "pointerId">) => void;
  handlePointerUp: (event: Pick<PointerEvent, "target" | "pointerId">) => void;
  handlePointerCancel: (event: Pick<PointerEvent, "pointerId">) => void;
  isOutsidePointerActive: () => boolean;
  reset: () => void;
}

/**
 * Tracks outside pointer presses for a popover so dismissal occurs only on the
 * up-event when both `pointerdown` and `pointerup` land outside the container
 * (WCAG 2.2 SC 2.5.2 Pointer Cancellation / G212). Sliding back inside before
 * release or firing `pointercancel` aborts dismissal cleanly.
 */
export function createPopoverOutsideDismissController({
  isInside,
  onDismiss,
}: PopoverOutsideDismissOptions): PopoverOutsideDismissController {
  let pendingPointerId: number | null = null;
  let pendingOutside = false;

  const reset = () => {
    pendingPointerId = null;
    pendingOutside = false;
  };

  const matchesPendingPointer = (pointerId: number | undefined): boolean =>
    pendingPointerId === null || pointerId === undefined || pointerId === pendingPointerId;

  const handlePointerDown = (event: Pick<PointerEvent, "target" | "pointerId">) => {
    if (event.target !== null && !isInside(event.target)) {
      pendingOutside = true;
      pendingPointerId = event.pointerId ?? null;
    } else {
      reset();
    }
  };

  const handlePointerUp = (event: Pick<PointerEvent, "target" | "pointerId">) => {
    if (!pendingOutside || !matchesPendingPointer(event.pointerId)) {
      return;
    }
    const releasedOutside = event.target !== null && !isInside(event.target);
    reset();
    if (releasedOutside) {
      onDismiss();
    }
  };

  const handlePointerCancel = (event: Pick<PointerEvent, "pointerId">) => {
    if (!pendingOutside || !matchesPendingPointer(event.pointerId)) {
      return;
    }
    reset();
  };

  const isOutsidePointerActive = () => pendingOutside;

  return {
    handlePointerDown,
    handlePointerUp,
    handlePointerCancel,
    isOutsidePointerActive,
    reset,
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

    const dismissController = createPopoverOutsideDismissController({
      isInside: (target) => target instanceof Node && container.contains(target),
      onDismiss: () => {
        closedByOutsideInteractionRef.current = true;
        onCloseRef.current();
      },
    });

    const handlePointerDown = (event: PointerEvent) => {
      dismissController.handlePointerDown(event);
    };

    const handlePointerUp = (event: PointerEvent) => {
      dismissController.handlePointerUp(event);
    };

    const handlePointerCancel = (event: PointerEvent) => {
      dismissController.handlePointerCancel(event);
    };

    const handleFocusOut = (event: FocusEvent) => {
      // Do not dismiss on focusout while an outside pointer press is active;
      // the user may drag back inside before releasing to abort dismissal.
      if (dismissController.isOutsidePointerActive()) return;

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
        if (!wasOpenRef.current || dismissController.isOutsidePointerActive()) return;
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

    const handleWindowBlur = () => {
      dismissController.reset();
    };

    container.addEventListener("focusout", handleFocusOut);
    window.addEventListener("pointerdown", handlePointerDown, true);
    window.addEventListener("pointerup", handlePointerUp, true);
    window.addEventListener("pointercancel", handlePointerCancel, true);
    window.addEventListener("blur", handleWindowBlur);
    return () => {
      dismissController.reset();
      container.removeEventListener("focusout", handleFocusOut);
      window.removeEventListener("pointerdown", handlePointerDown, true);
      window.removeEventListener("pointerup", handlePointerUp, true);
      window.removeEventListener("pointercancel", handlePointerCancel, true);
      window.removeEventListener("blur", handleWindowBlur);
    };
  }, [open, containerRef]);
}
