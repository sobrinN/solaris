import type { ButtonHTMLAttributes, Ref } from "react";

export interface CompactTabButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  /** Visual shape of the 24px-tall interactive pill/tab/chip. */
  shape?: "pill" | "rounded";
  ref?: Ref<HTMLButtonElement>;
}

/**
 * Compact tab, toggle, and chip button primitive enforcing a minimum 24x24 CSS px
 * pointer target per WCAG 2.2 SC 2.5.8 (W3C Technique C42) without inflating layout.
 */
export function CompactTabButton({
  type = "button",
  shape = "pill",
  className = "",
  children,
  ref,
  ...rest
}: CompactTabButtonProps) {
  const shapeClass = shape === "pill" ? "rounded-full" : "rounded-md";
  return (
    <button
      ref={ref}
      type={type}
      {...rest}
      className={`solaris-target-24 inline-flex min-h-6 min-w-6 max-w-full items-center justify-center py-0.5 text-center leading-tight whitespace-normal transition-colors focus-visible:outline-offset-0 disabled:opacity-45 motion-reduce:transition-none ${shapeClass} ${className}`}
    >
      {children}
    </button>
  );
}
