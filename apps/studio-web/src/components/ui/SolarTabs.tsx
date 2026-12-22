import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
  type ButtonHTMLAttributes,
  type HTMLAttributes,
  type KeyboardEvent,
  type ReactNode,
} from "react";
import { resolveNextTabIndex, resolveTabAriaControls } from "../../lib/solarTabs";

interface SolarTabsContextValue {
  activeValue: string;
  onValueChange: (value: string) => void;
  getTabId: (value: string) => string;
  getPanelId: (value: string) => string;
  isPanelMounted: (value: string) => boolean;
  registerPanel: (value: string) => void;
  unregisterPanel: (value: string) => void;
}

const SolarTabsContext = createContext<SolarTabsContextValue | null>(null);

function useSolarTabsContext(componentName: string): SolarTabsContextValue {
  const ctx = useContext(SolarTabsContext);
  if (!ctx) {
    throw new Error(`${componentName} must be rendered inside <SolarTabs>`);
  }
  return ctx;
}

export interface SolarTabsProps<T extends string = string> {
  value: T;
  onValueChange: (value: T) => void;
  children: ReactNode;
}

/**
 * Compound WAI-ARIA tabs primitive (ARIA16) providing `useId()` tab/tabpanel
 * bindings, roving `tabIndex`, `ArrowLeft`/`ArrowRight`/`Home`/`End` navigation,
 * and optional keep-mounted hidden panels.
 */
export function SolarTabs<T extends string = string>({
  value,
  onValueChange,
  children,
}: SolarTabsProps<T>) {
  const baseId = useId();
  const [mountedPanels, setMountedPanels] = useState<ReadonlySet<string>>(() => new Set());

  const handleValueChange = useCallback(
    (nextValue: string) => {
      onValueChange(nextValue as T);
    },
    [onValueChange],
  );

  const registerPanel = useCallback((panelValue: string) => {
    setMountedPanels((prev) => {
      if (prev.has(panelValue)) return prev;
      const next = new Set(prev);
      next.add(panelValue);
      return next;
    });
  }, []);

  const unregisterPanel = useCallback((panelValue: string) => {
    setMountedPanels((prev) => {
      if (!prev.has(panelValue)) return prev;
      const next = new Set(prev);
      next.delete(panelValue);
      return next;
    });
  }, []);

  const contextValue = useMemo<SolarTabsContextValue>(
    () => ({
      activeValue: value,
      onValueChange: handleValueChange,
      getTabId: (tabValue: string) => `${baseId}-tab-${tabValue}`,
      getPanelId: (tabValue: string) => `${baseId}-panel-${tabValue}`,
      isPanelMounted: (tabValue: string) => mountedPanels.has(tabValue),
      registerPanel,
      unregisterPanel,
    }),
    [baseId, handleValueChange, mountedPanels, registerPanel, unregisterPanel, value],
  );

  return (
    <SolarTabsContext value={contextValue}>
      {children}
    </SolarTabsContext>
  );
}

export interface SolarTabListProps extends HTMLAttributes<HTMLDivElement> {
  label: string;
  children: ReactNode;
}

export function SolarTabList({
  label,
  className = "",
  onKeyDown,
  children,
  ...rest
}: SolarTabListProps) {
  const { onValueChange } = useSolarTabsContext("SolarTabList");
  const listRef = useRef<HTMLDivElement | null>(null);

  const handleKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    onKeyDown?.(event);
    if (event.defaultPrevented) return;

    const listEl = listRef.current;
    if (!listEl) return;

    const tabs = Array.from(
      listEl.querySelectorAll<HTMLButtonElement>('[role="tab"]:not([disabled])'),
    );
    if (tabs.length === 0) return;

    const focusedEl = document.activeElement as HTMLButtonElement | null;
    const currentIndex = tabs.indexOf(focusedEl as HTMLButtonElement);
    if (currentIndex === -1) return;

    const nextIndex = resolveNextTabIndex(currentIndex, tabs.length, event.key);
    if (nextIndex === null) return;

    event.preventDefault();
    const nextTab = tabs[nextIndex];
    const nextValue = nextTab?.dataset.tabValue;
    if (nextTab && nextValue !== undefined) {
      onValueChange(nextValue);
      nextTab.focus();
    }
  };

  return (
    <div
      {...rest}
      ref={listRef}
      role="tablist"
      aria-label={label}
      onKeyDown={handleKeyDown}
      className={className}
    >
      {children}
    </div>
  );
}

export interface SolarTabProps
  extends Omit<ButtonHTMLAttributes<HTMLButtonElement>, "role" | "value"> {
  value: string;
  children: ReactNode;
}

export function SolarTab({
  value,
  onClick,
  children,
  ...rest
}: SolarTabProps) {
  const { activeValue, onValueChange, getTabId, getPanelId, isPanelMounted } =
    useSolarTabsContext("SolarTab");
  const isSelected = activeValue === value;
  const ariaControls = resolveTabAriaControls(
    isSelected,
    isPanelMounted(value),
    getPanelId(value),
  );

  return (
    <button
      {...rest}
      type="button"
      role="tab"
      id={getTabId(value)}
      aria-selected={isSelected}
      aria-controls={ariaControls}
      tabIndex={isSelected ? 0 : -1}
      data-tab-value={value}
      onClick={(event) => {
        onValueChange(value);
        onClick?.(event);
      }}
    >
      {children}
    </button>
  );
}

export interface SolarTabPanelProps extends HTMLAttributes<HTMLDivElement> {
  value: string;
  /** Keep the panel mounted in the DOM using `hidden` when inactive (preserves local state). */
  keepMounted?: boolean;
  children: ReactNode;
}

export function SolarTabPanel({
  value,
  keepMounted = false,
  className = "",
  children,
  ...rest
}: SolarTabPanelProps) {
  const {
    activeValue,
    getTabId,
    getPanelId,
    registerPanel,
    unregisterPanel,
  } = useSolarTabsContext("SolarTabPanel");
  const isSelected = activeValue === value;
  const shouldRender = keepMounted || isSelected;

  useEffect(() => {
    if (!shouldRender) {
      return;
    }
    registerPanel(value);
    return () => {
      unregisterPanel(value);
    };
  }, [registerPanel, shouldRender, unregisterPanel, value]);

  if (!shouldRender) {
    return null;
  }

  return (
    <div
      {...rest}
      role="tabpanel"
      id={getPanelId(value)}
      aria-labelledby={getTabId(value)}
      tabIndex={isSelected ? 0 : undefined}
      hidden={!isSelected}
      className={isSelected ? className : "hidden"}
    >
      {children}
    </div>
  );
}
