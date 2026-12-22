import type { ButtonHTMLAttributes, Ref } from "react";

export type CompactAccentTone = "orange" | "gold" | "fx";

const ACCENT_TONE_CLASSES: Record<CompactAccentTone, string> = {
  orange: "border border-border-accent-orange hover:border-laranja-criacao",
  gold: "border border-border-accent-gold hover:border-amarelo-ideias",
  fx: "border border-border-track-fx hover:border-track-fx",
};

export interface CompactTabButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  /** Visual shape of the 24px-tall interactive pill/tab/chip. */
  shape?: "pill" | "rounded";
  /** Optional semantic accent border tone for active or accented controls (WCAG 2.2 SC 1.4.11). */
  accentTone?: CompactAccentTone;
  ref?: Ref<HTMLButtonElement>;
}

/**
 * Compact tab, toggle, and chip button primitive enforcing a minimum 24x24 CSS px
 * pointer target per WCAG 2.2 SC 2.5.8 (W3C Technique C42) without inflating layout.
 */
export function CompactTabButton({
  type = "button",
  shape = "pill",
  accentTone,
  className = "",
  children,
  ref,
  ...rest
}: CompactTabButtonProps) {
  const shapeClass = shape === "pill" ? "rounded-full" : "rounded-md";
  const accentClass = accentTone ? ACCENT_TONE_CLASSES[accentTone] : "";
  return (
    <button
      ref={ref}
      type={type}
      {...rest}
      className={`solaris-target-24 inline-flex min-h-6 min-w-6 max-w-full items-center justify-center py-0.5 text-center leading-tight whitespace-normal transition-colors focus-visible:outline-offset-0 disabled:opacity-45 motion-reduce:transition-none ${shapeClass} ${accentClass} ${className}`}
    >
      {children}
    </button>
  );
}
