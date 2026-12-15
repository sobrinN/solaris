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

export function restoreFocus(target: HTMLElement | null): boolean {
  if (!target || !target.isConnected) return false;
  if (target.hasAttribute("disabled") || target.hasAttribute("inert")) return false;
  target.focus();
  return true;
}
