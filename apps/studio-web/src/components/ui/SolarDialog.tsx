import {
  useEffect,
  useRef,
  type HTMLAttributes,
  type KeyboardEvent as ReactKeyboardEvent,
  type MouseEvent as ReactMouseEvent,
  type PointerEvent as ReactPointerEvent,
  type ReactNode,
  type RefObject,
} from "react";
import {
  focusFirstInContainer,
  getFocusableElements,
  restoreFocus,
} from "../../lib/focusManagement";
import { DialogLiveRegions } from "./SolarLiveRegion";

export interface SolarDialogProps {
  open: boolean;
  onClose?: () => void;
  variant?: "modal" | "drawer";
  "aria-labelledby"?: string;
  "aria-label"?: string;
  initialFocusRef?: RefObject<HTMLElement | null>;
  dismissible?: boolean;
  className?: string;
  children: ReactNode;
}

const VARIANT_CLASSES: Record<NonNullable<SolarDialogProps["variant"]>, string> = {
  modal: "open:grid open:grid-cols-[minmax(0,1fr)] open:place-items-center-safe",
  drawer: "open:flex open:justify-end",
};

export function SolarDialog({
  open,
  onClose,
  variant = "modal",
  "aria-labelledby": ariaLabelledBy,
  "aria-label": ariaLabel,
  initialFocusRef,
  dismissible = true,
  className = "",
  children,
}: SolarDialogProps) {
  const dialogRef = useRef<HTMLDialogElement | null>(null);
  const previousActiveElementRef = useRef<HTMLElement | null>(null);
  const wasOpenRef = useRef(false);
  const pointerDownOnBackdropRef = useRef(false);
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;
  const dismissibleRef = useRef(dismissible);
  dismissibleRef.current = dismissible;
  const initialFocusRefHolder = useRef(initialFocusRef);
  initialFocusRefHolder.current = initialFocusRef;

  useEffect(() => {
    const dialog = dialogRef.current;
    if (!dialog) return;

    if (open && !wasOpenRef.current) {
      wasOpenRef.current = true;
      previousActiveElementRef.current =
        document.activeElement instanceof HTMLElement ? document.activeElement : null;

      if (!dialog.open) {
        dialog.showModal();
      }

      focusFirstInContainer(dialog, initialFocusRefHolder.current?.current ?? null);
    } else if (!open && wasOpenRef.current) {
      wasOpenRef.current = false;
      if (dialog.open) {
        dialog.close();
      }
      const prev = previousActiveElementRef.current;
      previousActiveElementRef.current = null;
      restoreFocus(prev);
    }
  }, [open]);

  useEffect(() => {
    const dialog = dialogRef.current;
    if (!dialog) return;

    const handleCancel = (event: Event) => {
      event.preventDefault();
      if (dismissibleRef.current) {
        onCloseRef.current?.();
      }
    };

    dialog.addEventListener("cancel", handleCancel);
    return () => {
      dialog.removeEventListener("cancel", handleCancel);
      if (dialog.open) {
        dialog.close();
      }
      if (wasOpenRef.current) {
        wasOpenRef.current = false;
        const prev = previousActiveElementRef.current;
        previousActiveElementRef.current = null;
        restoreFocus(prev);
      }
    };
  }, []);

  const handleKeyDown = (event: ReactKeyboardEvent<HTMLDialogElement>) => {
    if (event.key === "Escape") {
      event.stopPropagation();
      if (!dismissible) {
        event.preventDefault();
      }
      return;
    }

    if (event.key === "Tab") {
      const dialog = dialogRef.current;
      if (!dialog) return;
      const focusables = getFocusableElements(dialog);
      if (focusables.length === 0) {
        event.preventDefault();
        dialog.focus();
        return;
      }
      const first = focusables[0];
      const last = focusables[focusables.length - 1];
      const active = document.activeElement;

      if (event.shiftKey) {
        if (active === first || active === dialog || !dialog.contains(active)) {
          event.preventDefault();
          last.focus();
        }
      } else if (active === last || !dialog.contains(active)) {
        event.preventDefault();
        first.focus();
      }
    }
  };

  const handlePointerDown = (event: ReactPointerEvent<HTMLDialogElement>) => {
    pointerDownOnBackdropRef.current = event.target === dialogRef.current;
  };

  const handleClick = (event: ReactMouseEvent<HTMLDialogElement>) => {
    const clickedBackdrop =
      pointerDownOnBackdropRef.current && event.target === dialogRef.current;
    pointerDownOnBackdropRef.current = false;
    if (dismissible && clickedBackdrop) {
      onClose?.();
    }
  };

  return (
    <dialog
      ref={dialogRef}
      tabIndex={-1}
      aria-labelledby={open ? ariaLabelledBy : undefined}
      aria-label={ariaLabel}
      onKeyDown={handleKeyDown}
      onPointerDown={handlePointerDown}
      onClick={handleClick}
      className={`solar-dialog fixed inset-0 z-50 overflow-x-hidden overflow-y-auto ${VARIANT_CLASSES[variant]} ${className}`}
    >
      <DialogLiveRegions active={open} />
      {open ? children : null}
    </dialog>
  );
}

export interface SolarDialogSlotProps extends HTMLAttributes<HTMLDivElement> {
  children: ReactNode;
}

/**
 * Shrink-safe wrapping header slot for `SolarDialog` modals and drawers.
 */
export function SolarDialogHeader({
  className = "",
  children,
  ...rest
}: SolarDialogSlotProps) {
  return (
    <div
      {...rest}
      className={`flex shrink-0 flex-wrap items-center justify-between gap-2 border-b border-areia/10 px-5 py-3.5 ${className}`.trim()}
    >
      {children}
    </div>
  );
}

/**
 * Scrollable body slot for `SolarDialog` modals and drawers (`min-h-0 flex-1 overflow-y-auto`).
 */
export function SolarDialogBody({
  className = "",
  children,
  ...rest
}: SolarDialogSlotProps) {
  return (
    <div
      {...rest}
      className={`solaris-scroll min-h-0 flex-1 overflow-y-auto p-5 ${className}`.trim()}
    >
      {children}
    </div>
  );
}

/**
 * Shrink-safe wrapping footer slot for `SolarDialog` modals and drawers.
 */
export function SolarDialogFooter({
  className = "",
  children,
  ...rest
}: SolarDialogSlotProps) {
  return (
    <div
      {...rest}
      className={`flex shrink-0 flex-wrap items-center justify-end gap-2 border-t border-areia/10 px-5 py-3 ${className}`.trim()}
    >
      {children}
    </div>
  );
}
