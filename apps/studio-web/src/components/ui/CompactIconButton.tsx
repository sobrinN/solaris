import type { ButtonHTMLAttributes, Ref } from "react";

export interface CompactIconButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  /** Visual shape of the 24x24 transparent hit box. */
  shape?: "rounded" | "pill";
  ref?: Ref<HTMLButtonElement>;
}

/**
 * Compact icon button primitive enforcing a minimum 24x24 CSS px pointer target
 * per WCAG 2.2 SC 2.5.8 (W3C Technique C42) while keeping inner glyphs compact.
 */
export function CompactIconButton({
  type = "button",
  shape = "rounded",
  className = "",
  children,
  ref,
  ...rest
}: CompactIconButtonProps) {
  const shapeClass = shape === "pill" ? "rounded-full" : "rounded";
  return (
    <button
      ref={ref}
      type={type}
      {...rest}
      className={`solaris-target-24 inline-flex h-6 w-6 shrink-0 items-center justify-center transition-colors focus-visible:outline-offset-0 disabled:opacity-40 motion-reduce:transition-none ${shapeClass} ${className}`}
    >
      {children}
    </button>
  );
}
