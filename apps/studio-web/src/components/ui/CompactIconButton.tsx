import type { ButtonHTMLAttributes, Ref } from "react";

export interface CompactIconButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  /** Visual shape of the 24x24 transparent hit box. */
  shape?: "rounded" | "pill";
  /** Apply the shared `--color-border-control` outline for WCAG 2.2 SC 1.4.11 >= 3:1 contrast. */
  outlined?: boolean;
  ref?: Ref<HTMLButtonElement>;
}

/**
 * Compact icon button primitive enforcing a minimum 24x24 CSS px pointer target
 * per WCAG 2.2 SC 2.5.8 (W3C Technique C42) while keeping inner glyphs compact.
 */
export function CompactIconButton({
  type = "button",
  shape = "rounded",
  outlined = false,
  className = "",
  children,
  ref,
  ...rest
}: CompactIconButtonProps) {
  const shapeClass = shape === "pill" ? "rounded-full" : "rounded";
  const outlineClass = outlined ? "border border-border-control" : "";
  const classes = [
    "solaris-target-24 inline-flex h-6 w-6 shrink-0 items-center justify-center transition-colors focus-visible:outline-offset-0 disabled:opacity-40 motion-reduce:transition-none",
    shapeClass,
    outlineClass,
    className,
  ]
    .filter(Boolean)
    .join(" ");

  return (
    <button ref={ref} type={type} {...rest} className={classes}>
      {children}
    </button>
  );
}
