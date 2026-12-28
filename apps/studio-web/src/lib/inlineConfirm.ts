export type InlineConfirmState = "idle" | "armed" | "busy";

export interface InlineConfirmKeyEvent {
  key: string;
  preventDefault: () => void;
  stopPropagation: () => void;
}

export interface InlineConfirmKeyOptions {
  armed: boolean;
  busy?: boolean;
  onCancel: () => void;
}

/**
 * Resolves the discrete visual and interaction state of an inline confirmation control.
 */
export function resolveInlineConfirmState(
  armed: boolean,
  busy: boolean,
): InlineConfirmState {
  if (!armed) return "idle";
  return busy ? "busy" : "armed";
}

/**
 * Intercepts Escape inside an armed inline confirmation group so it cancels only
 * the confirmation without closing a parent SolarDialog or popover.
 */
export function handleInlineConfirmKeyDown(
  event: InlineConfirmKeyEvent,
  options: InlineConfirmKeyOptions,
): boolean {
  if (!options.armed || options.busy) {
    return false;
  }
  if (event.key !== "Escape") {
    return false;
  }
  event.preventDefault();
  event.stopPropagation();
  options.onCancel();
  return true;
}

/**
 * Formats a polite screen-reader prompt when an inline destructive confirmation is armed.
 */
export function formatInlineConfirmAnnouncement(
  confirmLabel: string,
  targetName?: string | null,
): string {
  const action = confirmLabel.trim() || "Delete";
  const target = targetName?.trim();
  if (target) {
    return `Confirm ${action.toLowerCase()} "${target}"? Choose ${action} to continue or Cancel to dismiss.`;
  }
  return `Confirm ${action.toLowerCase()}? Choose ${action} to continue or Cancel to dismiss.`;
}
