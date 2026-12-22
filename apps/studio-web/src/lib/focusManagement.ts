export const FOCUSABLE_SELECTOR = [
  "a[href]",
  "area[href]",
  "button:not([disabled])",
  'input:not([disabled]):not([type="hidden"])',
  "select:not([disabled])",
  "textarea:not([disabled])",
  "iframe",
  "object",
  "embed",
  "[contenteditable='true']",
  "[contenteditable='']",
  "summary",
  '[tabindex]:not([tabindex="-1"])',
].join(", ");

export function isElementFocusable(el: HTMLElement): boolean {
  if (!el.isConnected) return false;
  if (el.hasAttribute("disabled")) return false;
  if (el.hasAttribute("hidden") || el.hasAttribute("inert")) return false;
  if (typeof el.closest === "function" && el.closest("[inert], [hidden]")) {
    return false;
  }
  const tabIndexAttr = el.getAttribute("tabindex");
  if (tabIndexAttr !== null && Number.parseInt(tabIndexAttr, 10) < 0) {
    return false;
  }
  if (typeof window !== "undefined" && typeof window.getComputedStyle === "function") {
    const style = window.getComputedStyle(el);
    if (style.display === "none" || style.visibility === "hidden") {
      return false;
    }
  }
  return true;
}

export function getFocusableElements(container: HTMLElement): HTMLElement[] {
  const candidates = Array.from(
    container.querySelectorAll<HTMLElement>(FOCUSABLE_SELECTOR),
  );
  return candidates.filter(isElementFocusable);
}

export function focusFirstInContainer(
  container: HTMLElement,
  initialFocusEl?: HTMLElement | null,
): HTMLElement | null {
  if (initialFocusEl && container.contains(initialFocusEl) && isElementFocusable(initialFocusEl)) {
    initialFocusEl.focus();
    return initialFocusEl;
  }
  const focusables = getFocusableElements(container);
  if (focusables.length > 0) {
    focusables[0].focus();
    return focusables[0];
  }
  if (container.tabIndex >= 0 || container.getAttribute("tabindex") === "-1") {
    container.focus();
    return container;
  }
  return null;
}

export type FocusCandidate =
  | HTMLElement
  | null
  | undefined
  | (() => HTMLElement | null | undefined);

export interface RemovalFocusDocument {
  activeElement: Element | null;
  body: Element | null;
  documentElement: Element | null;
}

export interface ClipOrderTrack {
  id: string;
  clips: ReadonlyArray<{ id: string; start_sec: number }>;
}

function isHiddenOrInert(el: HTMLElement): boolean {
  if (!el.isConnected) return true;
  if (el.hasAttribute("disabled")) return true;
  if (el.hasAttribute("hidden") || el.hasAttribute("inert")) return true;
  if (typeof el.closest === "function" && el.closest("[inert], [hidden]")) {
    return true;
  }
  if (typeof window !== "undefined" && typeof window.getComputedStyle === "function") {
    const style = window.getComputedStyle(el);
    if (style.display === "none" || style.visibility === "hidden") {
      return true;
    }
  }
  return false;
}

function isDocumentRoot(el: HTMLElement): boolean {
  const ownerDoc = el.ownerDocument ?? (typeof document !== "undefined" ? document : null);
  return Boolean(ownerDoc && (el === ownerDoc.body || el === ownerDoc.documentElement));
}

function isProgrammaticallyFocusable(el: HTMLElement): boolean {
  if (isDocumentRoot(el)) return false;
  if (isElementFocusable(el)) return true;
  if (isHiddenOrInert(el)) return false;
  return el.getAttribute("tabindex") === "-1";
}

export function restoreFocus(target: HTMLElement | null): boolean {
  if (!target || !target.isConnected) return false;
  if (target.hasAttribute("disabled") || target.hasAttribute("inert")) return false;
  target.focus();
  return true;
}

/**
 * Focuses the first connected candidate element that passes `isElementFocusable`
 * or allows programmatic focus via `tabindex="-1"`.
 */
export function restoreFocusAfterRemoval(
  candidates: ReadonlyArray<FocusCandidate>,
): HTMLElement | null {
  for (const candidate of candidates) {
    const el = typeof candidate === "function" ? candidate() : candidate;
    if (!el || !isProgrammaticallyFocusable(el)) {
      continue;
    }
    el.focus();
    return el;
  }
  return null;
}

/**
 * Returns true when a trigger control has been unmounted, disabled, hidden, or
 * made inert, meaning it can no longer retain keyboard focus.
 */
export function isControlRemovedOrDisabled(
  el: HTMLElement | null | undefined,
): boolean {
  if (!el) return true;
  if (!el.isConnected) return true;
  if (el.hasAttribute("disabled")) return true;
  if (el.hasAttribute("hidden") || el.hasAttribute("inert")) return true;
  if (typeof el.closest === "function" && el.closest("[inert], [hidden]")) {
    return true;
  }
  return false;
}

/**
 * Guards post-removal focus transfers so async deletions or self-disabling
 * controls only move focus when focus fell back to body/documentElement, is
 * disconnected, rests on a disabled control, or remains inside the removed control.
 */
export function shouldTransferFocusAfterRemoval(
  removedControl?: HTMLElement | null,
  doc: RemovalFocusDocument | null = typeof document !== "undefined" ? document : null,
): boolean {
  if (!doc) return false;
  const active = doc.activeElement;
  if (!active) return true;
  if (active === doc.body || active === doc.documentElement) return true;
  if (!active.isConnected) return true;
  if (typeof active.hasAttribute === "function" && active.hasAttribute("disabled")) {
    return true;
  }
  if (removedControl && (active === removedControl || removedControl.contains(active))) {
    return true;
  }
  return false;
}

/**
 * Computes ordered fallback clip IDs after deleting one or more clips:
 * next clip(s) on the same track, then previous clip(s) on the same track,
 * then remaining clips on other tracks in track/time order.
 */
export function computePostDeleteClipOrder(
  tracks: ReadonlyArray<ClipOrderTrack>,
  deletedClipIds: ReadonlySet<string>,
  primaryClipId?: string | null,
): string[] {
  if (deletedClipIds.size === 0) return [];

  let anchorTrackIndex = -1;
  let anchorClipId: string | null = null;

  if (primaryClipId && deletedClipIds.has(primaryClipId)) {
    anchorTrackIndex = tracks.findIndex((t) =>
      t.clips.some((c) => c.id === primaryClipId),
    );
    if (anchorTrackIndex !== -1) {
      anchorClipId = primaryClipId;
    }
  }

  if (anchorTrackIndex === -1) {
    for (let i = 0; i < tracks.length; i += 1) {
      const sorted = [...tracks[i].clips].sort((a, b) => a.start_sec - b.start_sec);
      const firstDeleted = sorted.find((c) => deletedClipIds.has(c.id));
      if (firstDeleted) {
        anchorTrackIndex = i;
        anchorClipId = firstDeleted.id;
        break;
      }
    }
  }

  const ordered: string[] = [];

  if (anchorTrackIndex !== -1 && anchorClipId) {
    const anchorTrack = tracks[anchorTrackIndex];
    const sorted = [...anchorTrack.clips].sort((a, b) => a.start_sec - b.start_sec);
    const anchorIdx = sorted.findIndex((c) => c.id === anchorClipId);

    for (let i = anchorIdx + 1; i < sorted.length; i += 1) {
      if (!deletedClipIds.has(sorted[i].id)) {
        ordered.push(sorted[i].id);
      }
    }
    for (let i = anchorIdx - 1; i >= 0; i -= 1) {
      if (!deletedClipIds.has(sorted[i].id)) {
        ordered.push(sorted[i].id);
      }
    }
  }

  for (let i = 0; i < tracks.length; i += 1) {
    if (i === anchorTrackIndex) continue;
    const sorted = [...tracks[i].clips].sort((a, b) => a.start_sec - b.start_sec);
    for (const clip of sorted) {
      if (!deletedClipIds.has(clip.id)) {
        ordered.push(clip.id);
      }
    }
  }

  return ordered;
}
