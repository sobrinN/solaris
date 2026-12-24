import type { ComponentPropsWithRef } from "react";

export interface SolarSkipLinkProps extends Omit<ComponentPropsWithRef<"a">, "href"> {
  /** ID of the focusable target landmark (with or without a leading `#`). */
  targetId: string;
}

const BASE_SKIP_LINK_CLASSES =
  "sr-only focus:not-sr-only focus:fixed focus:top-2 focus:left-2 focus:z-50 focus:rounded-lg focus:border focus:border-amarelo-ideias focus:bg-carbono focus:px-3 focus:py-2 focus:text-xs focus:font-semibold focus:text-areia focus:shadow-lg focus:outline-none focus:ring-2 focus:ring-amarelo-ideias";

/**
 * Shared WCAG 2.2 SC 2.4.1 Bypass Blocks (Technique G1) skip-link primitive.
 * Remains visually hidden until keyboard focus, then renders fixed at `z-50`
 * above sticky headers with high-contrast Solaris tokens.
 */
export function SolarSkipLink({
  targetId,
  children = "Skip to main content",
  className = "",
  ref,
  ...rest
}: SolarSkipLinkProps) {
  const normalizedTargetId = targetId.replace(/^#/, "");
  const classes = [BASE_SKIP_LINK_CLASSES, className].filter(Boolean).join(" ");

  return (
    <a {...rest} ref={ref} href={`#${normalizedTargetId}`} className={classes}>
      {children}
    </a>
  );
}
