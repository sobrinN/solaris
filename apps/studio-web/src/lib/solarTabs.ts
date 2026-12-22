/**
 * Resolves the next tab index for horizontal WAI-ARIA tablist keyboard navigation.
 * Returns null if the key is not a tab navigation key or if there are no tabs.
 */
export function resolveNextTabIndex(
  currentIndex: number,
  tabCount: number,
  key: string,
): number | null {
  if (tabCount <= 0) return null;
  const safeCurrent = Math.max(0, Math.min(tabCount - 1, currentIndex));

  switch (key) {
    case "ArrowRight":
      return (safeCurrent + 1) % tabCount;
    case "ArrowLeft":
      return (safeCurrent - 1 + tabCount) % tabCount;
    case "Home":
      return 0;
    case "End":
      return tabCount - 1;
    default:
      return null;
  }
}

/**
 * Resolves the `aria-controls` attribute value for a tab button.
 * Only emits a panel ID reference when the tab is selected or its panel is
 * currently mounted (e.g. `keepMounted`), avoiding dangling ID references
 * (WCAG 2.2 SC 4.1.2 / ARIA16).
 */
export function resolveTabAriaControls(
  isSelected: boolean,
  isPanelMounted: boolean,
  panelId: string,
): string | undefined {
  return isSelected || isPanelMounted ? panelId : undefined;
}
