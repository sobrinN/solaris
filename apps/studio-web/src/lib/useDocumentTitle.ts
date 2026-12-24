import { useEffect } from "react";

export const DEFAULT_DOCUMENT_TITLE = "Solaris — Autonomous AI Video Editor";
export const AUTH_DOCUMENT_TITLE = "Sign In — Solaris";
export const PRE_EDITOR_DOCUMENT_TITLE = "New Project — Solaris";
export const STUDIO_DOCUMENT_TITLE = "Solaris Studio";

export interface DocumentTitleState {
  authRequired: boolean;
  hasClient: boolean;
  hasActiveProject: boolean;
  activeProjectName?: string | null;
}

export interface DocumentTitleTarget {
  title: string;
}

/**
 * Computes a descriptive `document.title` for the active Solaris view and
 * project so screen reader and multi-tab users can identify the current screen
 * (WCAG 2.2 SC 2.4.2 Page Titled).
 */
export function formatDocumentTitle(state: DocumentTitleState): string {
  if (state.authRequired) {
    return AUTH_DOCUMENT_TITLE;
  }

  if (!state.hasClient) {
    return DEFAULT_DOCUMENT_TITLE;
  }

  if (state.hasActiveProject) {
    const normalizedName = (state.activeProjectName ?? "")
      .replace(/\s+/g, " ")
      .trim();
    return normalizedName
      ? `${normalizedName} — ${STUDIO_DOCUMENT_TITLE}`
      : STUDIO_DOCUMENT_TITLE;
  }

  return PRE_EDITOR_DOCUMENT_TITLE;
}

/**
 * Applies `title` to the given document target (or global `document` when
 * available). Safely no-ops in non-DOM environments such as Node unit tests.
 */
export function applyDocumentTitle(
  title: string,
  doc?: DocumentTitleTarget | null,
): boolean {
  const target =
    doc !== undefined
      ? doc
      : typeof document !== "undefined"
        ? document
        : null;

  if (!target) {
    return false;
  }

  if (target.title !== title) {
    target.title = title;
  }

  return true;
}

/**
 * Synchronizes `document.title` whenever `title` changes.
 */
export function useDocumentTitle(title: string): void {
  useEffect(() => {
    applyDocumentTitle(title);
  }, [title]);
}
