import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
  type MouseEvent as ReactMouseEvent,
  type ReactNode,
  type Ref,
} from "react";
import {
  formatInlineConfirmAnnouncement,
  handleInlineConfirmKeyDown,
  resolveInlineConfirmState,
} from "../../lib/inlineConfirm";
import { useRemovalFocusHandoff } from "../../lib/useRemovalFocusHandoff";
import { useLiveAnnouncer } from "./SolarLiveRegion";

export type SolarInlineConfirmSize = "sm" | "md";

export interface SolarInlineConfirmProps {
  /** Content rendered inside the idle trigger button (icon, label, or both). */
  triggerContent: ReactNode;
  /** Accessible name for the idle trigger button (required for icon-only triggers). */
  triggerAriaLabel?: string;
  /** Optional tooltip title for the idle trigger button. */
  triggerTitle?: string;
  /** Optional extra class names for the idle trigger button. */
  triggerClassName?: string;
  /** Optional ref forwarded to the idle trigger button (e.g. for list focus handoff). */
  triggerRef?: Ref<HTMLButtonElement>;
  /** Controlled armed state. When omitted, component manages armed state internally. */
  armed?: boolean;
  /** Called when armed state changes. */
  onArmedChange?: (armed: boolean) => void;
  /** External busy/in-flight state combined with internal async confirm tracking. */
  busy?: boolean;
  /** Disables both idle trigger and armed buttons. */
  disabled?: boolean;
  /** Visual density matching either compact rows (`sm`) or modal form rows (`md`). */
  size?: SolarInlineConfirmSize;
  /** Destructive confirm button label (default: `"Delete"`). */
  confirmLabel?: string;
  /** Label displayed on the confirm button while busy (default: `"..."`). */
  busyLabel?: string;
  /** Optional contextual aria-label for the confirm button (should include `confirmLabel`). */
  confirmAriaLabel?: string;
  /** Safe cancel button label (default: `"Cancel"`). */
  cancelLabel?: string;
  /** Optional custom cancel button content (e.g. compact X icon for tight popovers). */
  cancelContent?: ReactNode;
  /** Optional contextual aria-label for the cancel button (should include `cancelLabel`). */
  cancelAriaLabel?: string;
  /** Accessible label for the armed `role="group"` container. */
  groupAriaLabel?: string;
  /** Target item name used to format default screen-reader announcements. */
  targetName?: string;
  /** Custom polite announcement spoken when entering armed state. */
  armedAnnouncement?: string;
  /** Polite announcement spoken when `onConfirm` completes without returning `false`. */
  completedAnnouncement?: string;
  /** Optional polite announcement spoken when the user cancels. */
  cancelAnnouncement?: string;
  /** Invoked when the user confirms the destructive action. Return `false` to signal failure. */
  onConfirm: () => void | boolean | Promise<void | boolean>;
  /** Optional callback invoked when the user cancels via Cancel button or Escape. */
  onCancel?: () => void;
  /** Optional class name for the armed confirmation group container. */
  className?: string;
  /** Optional extra class names for the destructive confirm button. */
  confirmClassName?: string;
  /** Optional extra class names for the safe cancel button. */
  cancelClassName?: string;
}

const SIZE_CLASSES: Record<
  SolarInlineConfirmSize,
  { group: string; confirm: string; cancel: string }
> = {
  sm: {
    group: "gap-1",
    confirm: "min-h-6 px-2.5 py-0.5 text-2xs font-semibold",
    cancel: "min-h-6 px-2 py-0.5 text-2xs font-medium",
  },
  md: {
    group: "gap-1.5",
    confirm: "min-h-9 px-3.5 py-1.5 text-xs font-medium",
    cancel: "min-h-9 px-3.5 py-1.5 text-xs font-medium",
  },
};

/**
 * Reusable inline two-step confirmation primitive for irreversible destructive
 * actions (WCAG 2.2 SC 3.3.4 / G168 & G199).
 *
 * - Idle state renders the trigger button in place.
 * - Armed state swaps in explicit destructive confirm and safe cancel buttons
 *   and hands focus to `Cancel` via `useRemovalFocusHandoff`.
 * - `Escape` cancels only the armed confirmation (`preventDefault` + `stopPropagation`)
 *   so parent `SolarDialog` modals/drawers remain open and focus returns to the trigger.
 * - Armed prompts and completed deletions are announced via `useLiveAnnouncer`.
 */
export function SolarInlineConfirm({
  triggerContent,
  triggerAriaLabel,
  triggerTitle,
  triggerClassName = "",
  triggerRef,
  armed: controlledArmed,
  onArmedChange,
  busy = false,
  disabled = false,
  size = "sm",
  confirmLabel = "Delete",
  busyLabel = "...",
  confirmAriaLabel,
  cancelLabel = "Cancel",
  cancelContent,
  cancelAriaLabel,
  groupAriaLabel,
  targetName,
  armedAnnouncement,
  completedAnnouncement,
  cancelAnnouncement,
  onConfirm,
  onCancel,
  className = "",
  confirmClassName = "",
  cancelClassName = "",
}: SolarInlineConfirmProps) {
  const [uncontrolledArmed, setUncontrolledArmed] = useState(false);
  const [internalBusy, setInternalBusy] = useState(false);

  const isControlled = controlledArmed !== undefined;
  const isArmed = isControlled ? controlledArmed : uncontrolledArmed;
  const isBusy = busy || internalBusy;
  const state = resolveInlineConfirmState(isArmed, isBusy);

  const internalTriggerRef = useRef<HTMLButtonElement | null>(null);
  const cancelButtonRef = useRef<HTMLButtonElement | null>(null);
  const groupRef = useRef<HTMLDivElement | null>(null);
  const mountedRef = useRef(true);

  const { scheduleFocusHandoff, cancelFocusHandoff } = useRemovalFocusHandoff();
  const { announce } = useLiveAnnouncer();

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      cancelFocusHandoff();
    };
  }, [cancelFocusHandoff]);

  const setArmed = useCallback(
    (next: boolean) => {
      if (!isControlled) {
        setUncontrolledArmed(next);
      }
      onArmedChange?.(next);
    },
    [isControlled, onArmedChange],
  );

  const attachTriggerRef = useCallback(
    (node: HTMLButtonElement | null) => {
      internalTriggerRef.current = node;
      if (!triggerRef) return;
      if (typeof triggerRef === "function") {
        triggerRef(node);
      } else {
        triggerRef.current = node;
      }
    },
    [triggerRef],
  );

  const handleArm = (event: ReactMouseEvent<HTMLButtonElement>) => {
    event.stopPropagation();
    if (disabled || isBusy) return;
    scheduleFocusHandoff([() => cancelButtonRef.current], {
      removedControl: event.currentTarget,
    });
    setArmed(true);
    announce(
      armedAnnouncement ?? formatInlineConfirmAnnouncement(confirmLabel, targetName),
      "polite",
    );
  };

  const handleCancel = useCallback(() => {
    if (isBusy) return;
    scheduleFocusHandoff([() => internalTriggerRef.current], {
      removedControl: groupRef.current,
    });
    setArmed(false);
    if (cancelAnnouncement) {
      announce(cancelAnnouncement, "polite");
    }
    onCancel?.();
  }, [announce, cancelAnnouncement, isBusy, onCancel, scheduleFocusHandoff, setArmed]);

  const handleGroupKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    handleInlineConfirmKeyDown(event, {
      armed: isArmed,
      busy: isBusy,
      onCancel: handleCancel,
    });
  };

  const handleConfirmClick = async (event: ReactMouseEvent<HTMLButtonElement>) => {
    event.stopPropagation();
    if (disabled || isBusy) return;
    setInternalBusy(true);
    try {
      const result = await onConfirm();
      if (result !== false) {
        if (completedAnnouncement) {
          announce(completedAnnouncement, "polite");
        }
        if (mountedRef.current) {
          setArmed(false);
        }
      } else if (mountedRef.current) {
        scheduleFocusHandoff([() => cancelButtonRef.current]);
      }
    } finally {
      if (mountedRef.current) {
        setInternalBusy(false);
      }
    }
  };

  if (state === "idle") {
    return (
      <button
        ref={attachTriggerRef}
        type="button"
        disabled={disabled || isBusy}
        onClick={handleArm}
        aria-label={triggerAriaLabel}
        title={triggerTitle}
        className={`solaris-target-24 solaris-focus-ring inline-flex shrink-0 items-center justify-center transition-[background-color,border-color,color,opacity] disabled:opacity-45 motion-reduce:transition-none ${triggerClassName}`.trim()}
      >
        {triggerContent}
      </button>
    );
  }

  const sizeStyles = SIZE_CLASSES[size];

  return (
    <div
      ref={groupRef}
      role="group"
      aria-label={groupAriaLabel ?? `Confirm ${confirmLabel.toLowerCase()}`}
      onKeyDown={handleGroupKeyDown}
      className={`inline-flex shrink-0 flex-wrap items-center ${sizeStyles.group} ${className}`.trim()}
    >
      <button
        type="button"
        disabled={disabled || isBusy}
        aria-busy={state === "busy" ? true : undefined}
        onClick={(e) => void handleConfirmClick(e)}
        aria-label={confirmAriaLabel}
        className={`solaris-target-24 solaris-focus-ring inline-flex items-center justify-center whitespace-nowrap rounded-full bg-vermelho-foco leading-tight text-areia transition-[filter,opacity] hover:brightness-110 disabled:opacity-45 motion-reduce:transition-none ${sizeStyles.confirm} ${confirmClassName}`.trim()}
      >
        {state === "busy" ? busyLabel : confirmLabel}
      </button>
      <button
        ref={cancelButtonRef}
        type="button"
        disabled={disabled || isBusy}
        onClick={(e) => {
          e.stopPropagation();
          handleCancel();
        }}
        aria-label={cancelAriaLabel}
        className={`solaris-target-24 solaris-focus-ring inline-flex items-center justify-center whitespace-nowrap rounded-full border border-border-control bg-transparent leading-tight text-areia/85 transition-[background-color,border-color,color,opacity] hover:bg-accent hover:text-areia disabled:opacity-45 motion-reduce:transition-none ${sizeStyles.cancel} ${cancelClassName}`.trim()}
      >
        {cancelContent ?? cancelLabel}
      </button>
    </div>
  );
}
