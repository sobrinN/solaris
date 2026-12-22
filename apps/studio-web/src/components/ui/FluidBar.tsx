import type { HTMLAttributes, ReactNode } from "react";

export type FluidBarElement = "div" | "header" | "footer" | "nav";
export type FluidBarSize = "header" | "panel" | "status";

export interface FluidBarProps extends HTMLAttributes<HTMLElement> {
  /** Semantic landmark or container element. Defaults to `"div"`. */
  as?: FluidBarElement;
  /**
   * Density preset matching Solaris NLE chrome at 100% text size while expanding
   * vertically via `min-h-*` + `flex-wrap` when text scales to 200% or spacing
   * overrides apply (WCAG 2.2 Techniques G179 & C36).
   */
  size?: FluidBarSize;
  children: ReactNode;
}

const SIZE_CLASSES: Record<FluidBarSize, string> = {
  header: "min-h-11 gap-x-2.5 gap-y-1.5 px-3 py-1.5",
  panel: "min-h-9 gap-x-2 gap-y-1 px-2.5 py-1",
  status: "min-h-6 gap-x-3 gap-y-1 px-3 py-1",
};

/**
 * Shared responsive toolbar, panel header, and status bar primitive.
 * Replaces fixed heights (`h-11`, `h-9`, `h-6`) and single-row clipping with
 * `min-h-*`, vertical padding, and `flex-wrap`.
 */
export function FluidBar({
  as = "div",
  size = "panel",
  className = "",
  children,
  ...rest
}: FluidBarProps) {
  const Component = as;
  return (
    <Component
      {...rest}
      className={`flex shrink-0 flex-wrap items-center justify-between ${SIZE_CLASSES[size]} ${className}`.trim()}
    >
      {children}
    </Component>
  );
}

export interface FluidBarGroupProps extends HTMLAttributes<HTMLDivElement> {
  children: ReactNode;
}

/**
 * Wrapping cluster inside a `FluidBar` that keeps related controls aligned on a
 * single row at 100% text size and wraps cleanly without collisions at 200%.
 */
export function FluidBarGroup({
  className = "",
  children,
  ...rest
}: FluidBarGroupProps) {
  return (
    <div
      {...rest}
      className={`flex min-w-0 max-w-full flex-wrap items-center ${className}`.trim()}
    >
      {children}
    </div>
  );
}
