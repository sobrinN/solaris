import { useEffect, useRef, type RefObject } from "react";
import { focusFirstInContainer, restoreFocus } from "./focusManagement";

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
  const previousActiveElementRef = useRef<HTMLElement | null>(null);
  const closedByOutsideInteractionRef = useRef(false);
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;
  const initialFocusRefHolder = useRef(initialFocusRef);
  initialFocusRefHolder.current = initialFocusRef;

  useEffect(() => {
    if (open && !wasOpenRef.current) {
      wasOpenRef.current = true;
      closedByOutsideInteractionRef.current = false;
      previousActiveElementRef.current =
        triggerRef?.current ??
        (document.activeElement instanceof HTMLElement ? document.activeElement : null);

      const panel = panelRef.current;
      if (panel) {
        focusFirstInContainer(panel, initialFocusRefHolder.current?.current ?? null);
      }
    } else if (!open && wasOpenRef.current) {
      wasOpenRef.current = false;
      const shouldRestore = !closedByOutsideInteractionRef.current;
      closedByOutsideInteractionRef.current = false;
      const fallbackTrigger = triggerRef?.current ?? previousActiveElementRef.current;
      previousActiveElementRef.current = null;

      if (shouldRestore) {
        restoreFocus(fallbackTrigger);
      }
    }
  }, [open, panelRef, triggerRef]);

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
