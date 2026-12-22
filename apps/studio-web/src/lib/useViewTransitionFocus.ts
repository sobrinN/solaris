import { useEffect, useRef } from "react";
import {
  restoreFocusAfterRemoval,
  shouldTransferFocusAfterRemoval,
  type RemovalFocusDocument,
} from "./focusManagement.ts";

export interface ViewTransitionDocument extends RemovalFocusDocument {
  getElementById(id: string): HTMLElement | null;
}

export interface ViewTransitionObserverLike {
  observe(target: Node, options?: MutationObserverInit): void;
  disconnect(): void;
}

export interface ObserveViewTransitionOptions {
  doc?: ViewTransitionDocument | null;
  createObserver?: (callback: () => void) => ViewTransitionObserverLike;
}

/**
 * Attempts to move programmatic focus to the destination view landmark once it
 * is mounted. When the destination view is suspended behind `<Suspense>`,
 * observes `doc.body` until the landmark appears and then focuses it (unless
 * the user has already moved focus elsewhere or the transition is cancelled).
 *
 * Returns a cleanup function that cancels any pending observation.
 */
export function observeAndFocusViewTarget(
  targetId: string,
  options?: ObserveViewTransitionOptions,
): () => void {
  const doc =
    options && "doc" in options
      ? options.doc
      : typeof document !== "undefined"
        ? (document as unknown as ViewTransitionDocument)
        : null;

  if (!doc) return () => {};

  const tryFocusTarget = (): boolean => {
    const target = doc.getElementById(targetId);
    if (!target) return false;
    if (!shouldTransferFocusAfterRemoval(null, doc)) {
      // User already moved focus to a live, non-body control (e.g. modal input).
      return true;
    }
    return restoreFocusAfterRemoval([target]) !== null;
  };

  if (tryFocusTarget()) {
    return () => {};
  }

  const root = doc.body ?? doc.documentElement;
  if (!root) return () => {};

  const createObserver =
    options?.createObserver ??
    (typeof MutationObserver !== "undefined"
      ? (cb: () => void) => new MutationObserver(cb)
      : null);

  if (!createObserver) return () => {};

  let cancelled = false;
  const observer = createObserver(() => {
    if (cancelled) return;
    if (tryFocusTarget()) {
      cancelled = true;
      observer.disconnect();
    }
  });

  observer.observe(root as unknown as Node, {
    childList: true,
    subtree: true,
  });

  return () => {
    cancelled = true;
    observer.disconnect();
  };
}

export interface UseViewTransitionFocusOptions {
  /** Skip focusing while a higher-priority surface (e.g. auth modal or drawer) owns focus. */
  disabled?: boolean;
}

/**
 * Moves focus to the destination `<main>` landmark whenever `viewKey` changes
 * (for example, switching between `PreEditorChat` and `StudioWorkspace`).
 * Skips the initial mount so screen readers start naturally at the document top.
 */
export function useViewTransitionFocus(
  viewKey: string,
  targetId: string,
  options?: UseViewTransitionFocusOptions,
): void {
  const prevViewKeyRef = useRef<string>(viewKey);
  const disabled = Boolean(options?.disabled);

  useEffect(() => {
    const prevViewKey = prevViewKeyRef.current;
    prevViewKeyRef.current = viewKey;
    if (prevViewKey === viewKey || disabled) {
      return;
    }
    return observeAndFocusViewTarget(targetId);
  }, [viewKey, targetId, disabled]);
}
