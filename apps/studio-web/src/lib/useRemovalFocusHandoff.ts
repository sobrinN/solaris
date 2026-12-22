import { useCallback, useEffect, useRef, useState } from "react";
import {
  isControlRemovedOrDisabled,
  restoreFocusAfterRemoval,
  shouldTransferFocusAfterRemoval,
  type FocusCandidate,
  type RemovalFocusDocument,
} from "./focusManagement.ts";

export interface RemovalFocusHandoffOptions {
  /** Element (or container) being removed or disabled; used to avoid stealing focus after async work. */
  removedControl?: HTMLElement | null;
  /**
   * When true, wait across subsequent renders until `removedControl` unmounts
   * or becomes disabled before transferring focus (for async prop updates).
   */
  deferUntilRemoved?: boolean;
}

export interface PendingFocusHandoff {
  candidates: ReadonlyArray<FocusCandidate>;
  removedControl: HTMLElement | null;
  deferUntilRemoved: boolean;
}

export type PendingFocusHandoffDecision = "wait" | "cancel" | "transfer";

export function evaluatePendingFocusHandoff(
  pending: Pick<PendingFocusHandoff, "removedControl" | "deferUntilRemoved">,
  doc: RemovalFocusDocument | null = typeof document !== "undefined" ? document : null,
): PendingFocusHandoffDecision {
  if (!shouldTransferFocusAfterRemoval(pending.removedControl, doc)) {
    return "cancel";
  }
  if (
    pending.deferUntilRemoved &&
    pending.removedControl &&
    !isControlRemovedOrDisabled(pending.removedControl)
  ) {
    return "wait";
  }
  return "transfer";
}

export interface RemovalFocusHandoffController {
  scheduleFocusHandoff: (
    candidates: ReadonlyArray<FocusCandidate>,
    options?: RemovalFocusHandoffOptions,
  ) => void;
  cancelFocusHandoff: () => void;
  hasPendingHandoff: () => boolean;
}

/**
 * Captures an ordered list of post-removal/post-disable focus candidates before
 * or during an action and applies focus after the React commit completes (or
 * after a deferred async prop update removes/disables the trigger control).
 */
export function useRemovalFocusHandoff(): RemovalFocusHandoffController {
  const pendingRef = useRef<PendingFocusHandoff | null>(null);
  const [, setPendingVersion] = useState(0);

  const scheduleFocusHandoff = useCallback(
    (
      candidates: ReadonlyArray<FocusCandidate>,
      options?: RemovalFocusHandoffOptions,
    ) => {
      const removedControl =
        options && "removedControl" in options
          ? (options.removedControl ?? null)
          : typeof document !== "undefined" && document.activeElement instanceof HTMLElement
            ? document.activeElement
            : null;
      pendingRef.current = {
        candidates,
        removedControl,
        deferUntilRemoved: Boolean(options?.deferUntilRemoved),
      };
      setPendingVersion((v) => v + 1);
    },
    [],
  );

  const cancelFocusHandoff = useCallback(() => {
    pendingRef.current = null;
  }, []);

  const hasPendingHandoff = useCallback(() => pendingRef.current !== null, []);

  useEffect(() => {
    const pending = pendingRef.current;
    if (!pending) return;

    const decision = evaluatePendingFocusHandoff(pending);
    if (decision === "wait") {
      return;
    }
    pendingRef.current = null;
    if (decision === "transfer") {
      restoreFocusAfterRemoval(pending.candidates);
    }
  });

  useEffect(() => {
    return () => {
      pendingRef.current = null;
    };
  }, []);

  return {
    scheduleFocusHandoff,
    cancelFocusHandoff,
    hasPendingHandoff,
  };
}
