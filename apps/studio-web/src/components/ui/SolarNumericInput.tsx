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

  const borderClass = active
    ? "border-laranja-criacao/65 focus:border-laranja-criacao"
    : "border-border-control focus:border-laranja-criacao";

  if (hasSuffix) {
    const shellDensityClass =
      density === "compact"
        ? "solaris-target-24 min-h-6 rounded bg-carbono/90 px-1.5 py-0.5 text-3xs leading-tight"
        : "rounded-lg bg-carbono px-2 py-1 text-caption";

    const shellBorderClass = active
      ? "border-laranja-criacao/65 focus-within:border-laranja-criacao"
      : "border-border-control focus-within:border-laranja-criacao";

    return (
      <div
        className={`solaris-focus-within flex w-full min-w-0 items-center gap-1 border transition-[border-color] motion-reduce:transition-none ${shellDensityClass} ${shellBorderClass} ${rest.disabled ? "opacity-45" : ""} ${wrapperClassName}`.trim()}
      >
        <input
          ref={ref}
          type="number"
          {...rest}
          className={`tabular-nums w-full min-w-0 flex-1 border-0 bg-transparent p-0 text-areia outline-none [appearance:textfield] [&::-webkit-inner-spin-button]:appearance-none [&::-webkit-outer-spin-button]:appearance-none disabled:cursor-not-allowed ${density === "compact" ? "text-right" : ""} ${className}`.trim()}
        />
        <span
          aria-hidden="true"
          className="shrink-0 select-none text-3xs text-text-muted"
        >
          {suffix}
        </span>
      </div>
    );
  }

  const paddingClass = density === "compact" ? "px-1" : "px-2";

  return (
    <input
      ref={ref}
      type="number"
      {...rest}
      className={`solaris-focus-ring tabular-nums w-full min-w-0 border text-areia transition-[border-color] disabled:opacity-45 motion-reduce:transition-none ${DENSITY_CLASSES[density]} ${paddingClass} ${borderClass} ${className}`.trim()}
    />
  );
}
