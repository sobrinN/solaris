import type { InputHTMLAttributes, ReactNode, Ref } from "react";

export type SolarNumericInputDensity = "default" | "compact";

export interface SolarNumericInputProps
  extends Omit<InputHTMLAttributes<HTMLInputElement>, "type"> {
  /** Density preset: "default" for standard inspector fields, "compact" for dense controls such as color wheel RGB inputs. */
  density?: SolarNumericInputDensity;
  /** Optional trailing unit suffix (e.g. "s") rendered inside the right edge without hiding the input focus ring. */
  suffix?: ReactNode;
  /** Emphasizes the border when this numeric field is the active target. */
  active?: boolean;
  /** Optional className for the outer wrapper when a trailing suffix is rendered. */
  wrapperClassName?: string;
  /** Optional ref forwarded to the underlying native <input type="number"> element. */
  ref?: Ref<HTMLInputElement>;
}

const DENSITY_CLASSES: Record<SolarNumericInputDensity, string> = {
  default: "rounded-lg bg-carbono py-1 text-caption",
  compact:
    "solaris-target-24 min-h-6 rounded bg-carbono/90 py-0.5 text-right text-3xs leading-tight [appearance:textfield] [&::-webkit-inner-spin-button]:appearance-none [&::-webkit-outer-spin-button]:appearance-none",
};

/**
 * Shared numeric input primitive wrapping a native `<input type="number">`.
 * Always preserves the high-contrast `solaris-focus-ring` (:focus-visible outline)
 * per WCAG 2.2 SC 2.4.7 / SC 1.4.11 (Techniques C45 & G195).
 */
export function SolarNumericInput({
  density = "default",
  suffix,
  active = false,
  className = "",
  wrapperClassName = "",
  ref,
  ...rest
}: SolarNumericInputProps) {
  const hasSuffix =
    suffix !== undefined && suffix !== null && suffix !== false && suffix !== "";

  const paddingClass =
    density === "compact"
      ? hasSuffix
        ? "pl-1 pr-4"
        : "px-1"
      : hasSuffix
        ? "pl-2 pr-4"
        : "px-2";

  const borderClass = active
    ? "border-laranja-criacao/65 focus:border-laranja-criacao"
    : "border-border-control focus:border-laranja-criacao";

  const inputEl = (
    <input
      ref={ref}
      type="number"
      {...rest}
      className={`solaris-focus-ring tabular-nums w-full min-w-0 border text-areia transition-[border-color] disabled:opacity-45 motion-reduce:transition-none ${DENSITY_CLASSES[density]} ${paddingClass} ${borderClass} ${className}`.trim()}
    />
  );

  if (hasSuffix) {
    return (
      <div className={`relative ${wrapperClassName}`.trim()}>
        {inputEl}
        <span
          aria-hidden="true"
          className="pointer-events-none absolute top-1/2 right-1.5 -translate-y-1/2 text-3xs text-text-muted"
        >
          {suffix}
        </span>
      </div>
    );
  }

  return inputEl;
}
