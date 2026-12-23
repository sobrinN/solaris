import type { HTMLAttributes } from "react";

export type SolarStatusDotTone = "ready" | "active" | "warning" | "error";
export type SolarStatusDotSize = "sm" | "md";

export interface SolarStatusDotProps
  extends Omit<HTMLAttributes<HTMLSpanElement>, "children" | "aria-hidden"> {
  /** Semantic status tone. Ignored for dot fill when `colorClass` is provided. */
  tone?: SolarStatusDotTone;
  /** Explicit Tailwind background utility (e.g., specialist track colors). */
  colorClass?: string;
  /** Dot diameter: `sm` (6px) for badges/banners, `md` (8px) for presence avatars. */
  size?: SolarStatusDotSize;
  /** Play a finite 2.4s (2-cycle) entrance pulse on mount/activation (WCAG 2.2 SC 2.2.2 / G11). */
  pulseOnEnter?: boolean;
  /** Render a crisp static concentric halo ring around the resting dot. */
  halo?: boolean;
}

const TONE_COLOR_CLASS: Record<SolarStatusDotTone, string> = {
  ready: "bg-amarelo-ideias",
  active: "bg-laranja-criacao",
  warning: "bg-laranja-criacao",
  error: "bg-vermelho-foco",
};

const TONE_HALO_CLASS: Record<SolarStatusDotTone, string> = {
  ready: "shadow-[0_0_0_3px_rgba(247,183,51,0.22)]",
  active: "shadow-[0_0_0_3px_rgba(240,90,0,0.28)]",
  warning: "shadow-[0_0_0_3px_rgba(240,90,0,0.22)]",
  error: "shadow-[0_0_0_3px_rgba(195,24,24,0.28)]",
};

const SIZE_CLASS: Record<SolarStatusDotSize, string> = {
  sm: "h-1.5 w-1.5",
  md: "h-2 w-2",
};

/**
 * Shared decorative status indicator dot (WCAG 2.2 SC 2.2.2 / Technique G11).
 * Uses a finite 2.4s entrance pulse when `pulseOnEnter` is enabled and settles into
 * a steady high-contrast dot with an optional static concentric halo ring.
 */
export function SolarStatusDot({
  tone = "ready",
  colorClass,
  size = "sm",
  pulseOnEnter = false,
  halo = false,
  className = "",
  ...rest
}: SolarStatusDotProps) {
  const fillClass = colorClass ?? TONE_COLOR_CLASS[tone];
  const haloClass = halo
    ? colorClass
      ? "shadow-[0_0_0_2.5px_rgba(247,183,51,0.35)]"
      : TONE_HALO_CLASS[tone]
    : "";

  const resolvedClassName = [
    "inline-block shrink-0 rounded-full",
    SIZE_CLASS[size],
    fillClass,
    haloClass,
    pulseOnEnter ? "solar-status-dot-enter" : "",
    className,
  ]
    .filter(Boolean)
    .join(" ");

  return <span {...rest} aria-hidden="true" className={resolvedClassName} />;
}
