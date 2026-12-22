import type { ComponentPropsWithRef } from "react";

export type SolarButtonVariant = "secondary" | "dashed";

export interface SolarButtonProps extends ComponentPropsWithRef<"button"> {
  /** Outlined control border style using `--color-border-control` (`#756d66`, WCAG 2.2 SC 1.4.11 >= 3:1). */
  variant?: SolarButtonVariant;
}

const VARIANT_CLASSES: Record<SolarButtonVariant, string> = {
  secondary: "border border-border-control",
  dashed: "border border-dashed border-border-control",
};

/**
 * Shared secondary outlined Studio button primitive backed by `--color-border-control`
 * (`#756d66`) to guarantee >= 3:1 non-text border contrast (WCAG 2.2 SC 1.4.11) on dark
 * Solaris surfaces while letting callers compose surface, hover, and disabled styles.
 */
export function SolarButton({
  variant = "secondary",
  type = "button",
  className = "",
  children,
  ref,
  ...rest
}: SolarButtonProps) {
  const classes = [
    VARIANT_CLASSES[variant],
    "transition-colors motion-reduce:transition-none",
    className,
  ]
    .filter(Boolean)
    .join(" ");

  return (
    <button {...rest} ref={ref} type={type} className={classes}>
      {children}
    </button>
  );
}
