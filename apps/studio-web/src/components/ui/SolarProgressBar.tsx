import type { HTMLAttributes } from "react";

export interface SolarProgressBarProps extends Omit<HTMLAttributes<HTMLDivElement>, "children"> {
  value: number;
  min?: number;
  max?: number;
  label: string;
  valueText?: string;
  barClassName?: string;
}

/**
 * Accessible progress bar primitive (WCAG 2.2 SC 4.1.2 / G108) using GPU-composited
 * `scaleX` transforms to stay consistent with Solaris motion guidelines.
 */
export function SolarProgressBar({
  value,
  min = 0,
  max = 100,
  label,
  valueText,
  className = "h-1.5 w-full overflow-hidden rounded-full bg-grafite",
  barClassName = "h-full w-full origin-left rounded-full bg-gradient-to-r from-laranja-criacao to-amarelo-ideias transition-transform duration-300 ease-out motion-reduce:transition-none",
  ...rest
}: SolarProgressBarProps) {
  const safeSpan = max > min ? max - min : 100;
  const clampedValue = Number.isFinite(value)
    ? Math.max(min, Math.min(max, value))
    : min;
  const ratio = Math.max(0, Math.min(1, (clampedValue - min) / safeSpan));
  const valueNow = Math.round(clampedValue);

  return (
    <div
      {...rest}
      role="progressbar"
      aria-label={label}
      aria-valuemin={min}
      aria-valuemax={max}
      aria-valuenow={valueNow}
      aria-valuetext={valueText}
      className={className}
    >
      <div
        className={barClassName}
        style={{ transform: `scaleX(${ratio})` }}
      />
    </div>
  );
}
