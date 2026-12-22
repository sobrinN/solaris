import type { HTMLAttributes, ReactNode } from "react";

export type StudioToolbarElement = "div" | "header" | "nav" | "section";

export interface StudioToolbarProps extends HTMLAttributes<HTMLElement> {
  /** Semantic container element (defaults to `"div"`). */
  as?: StudioToolbarElement;
  children: ReactNode;
}

/**
 * Shared responsive wrapping toolbar container using CSS Flexbox wrapping
 * (`flex-wrap`) and shrink-safe sizing (`min-w-0 max-w-full`) to satisfy
 * WCAG 2.2 SC 1.4.10 Reflow via Sufficient Technique C31.
 */
export function StudioToolbar({
  as = "div",
  className = "",
  children,
  ...rest
}: StudioToolbarProps) {
  const Component = as;
  return (
    <Component
      {...rest}
      className={`flex min-w-0 max-w-full flex-wrap items-center justify-between ${className}`.trim()}
    >
      {children}
    </Component>
  );
}

export interface StudioToolbarGroupProps extends HTMLAttributes<HTMLDivElement> {
  /** Whether items within the group can wrap onto multiple lines (defaults to `true`). */
  wrap?: boolean;
  children: ReactNode;
}

/**
 * Shrink-safe toolbar control group (`min-w-0 max-w-full`) designed to pair
 * with `StudioToolbar` so controls reflow cleanly at 320 CSS pixels without
 * horizontal overflow or overlapping hit targets.
 */
export function StudioToolbarGroup({
  wrap = true,
  className = "",
  children,
  ...rest
}: StudioToolbarGroupProps) {
  return (
    <div
      {...rest}
      className={`flex min-w-0 max-w-full items-center ${wrap ? "flex-wrap" : "flex-nowrap"} ${className}`.trim()}
    >
      {children}
    </div>
  );
}
