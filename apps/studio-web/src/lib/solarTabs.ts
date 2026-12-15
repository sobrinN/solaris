export type TabNavigationKey = "ArrowLeft" | "ArrowRight" | "Home" | "End";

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
