import { useCallback, useEffect, useRef, useState } from "react";
import {
  restoreFocusAfterRemoval,
  shouldTransferFocusAfterRemoval,
  type FocusCandidate,
} from "./focusManagement";

export interface RemovalFocusHandoffOptions {
  /** Element (or container) being removed; used to avoid stealing focus after async work. */
  removedControl?: HTMLElement | null;
}

interface PendingFocusHandoff {
  candidates: ReadonlyArray<FocusCandidate>;
  removedControl: HTMLElement | null;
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
 * Captures an ordered list of post-removal focus candidates before or during a
 * destructive action and applies focus after the React commit completes.
 */
export function useRemovalFocusHandoff(): RemovalFocusHandoffController {
  const pendingRef = useRef<PendingFocusHandoff | null>(null);
  const [pendingVersion, setPendingVersion] = useState(0);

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
      pendingRef.current = { candidates, removedControl };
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
    pendingRef.current = null;

    if (!shouldTransferFocusAfterRemoval(pending.removedControl)) {
      return;
    }
    restoreFocusAfterRemoval(pending.candidates);
  }, [pendingVersion]);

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
