import { useId, type ReactNode, type SelectHTMLAttributes } from "react";
import { ChevronDown } from "lucide-react";

type AccessibleSelectName =
  | { label: ReactNode; "aria-label"?: string; "aria-labelledby"?: string; id?: string }
  | { label?: ReactNode; "aria-label": string; "aria-labelledby"?: string; id?: string }
  | { label?: ReactNode; "aria-label"?: string; "aria-labelledby": string; id?: string }
  | { label?: ReactNode; "aria-label"?: string; "aria-labelledby"?: string; id: string };

interface SolarSelectBaseProps
  extends Omit<SelectHTMLAttributes<HTMLSelectElement>, "id" | "aria-label" | "aria-labelledby"> {
  variant?: "pill" | "field" | "ghost";
  wrapperClassName?: string;
  labelClassName?: string;
}

export type SolarSelectProps = SolarSelectBaseProps & AccessibleSelectName;

const VARIANT_CLASSES: Record<NonNullable<SolarSelectProps["variant"]>, string> = {
  pill: "solaris-target-24 min-h-9 rounded-full border border-border-control bg-grafite/75 py-1.5 pl-3 pr-7 text-xs leading-snug text-areia hover:border-areia/50",
  field:
    "solaris-target-24 min-h-9 w-full rounded-xl border border-border-control bg-void/75 py-1.5 pl-3 pr-8 text-xs leading-snug text-areia hover:border-areia/50",
  ghost:
    "solaris-target-24 min-h-7 rounded-full border border-transparent bg-transparent py-1 pl-2 pr-6 text-caption leading-snug font-medium text-areia hover:bg-areia/[0.06]",
};

export function SolarSelect({
  variant = "pill",
  className = "",
  wrapperClassName = "",
  label,
  labelClassName,
  id,
  children,
  ...rest
}: SolarSelectProps) {
  const generatedId = useId();
  const selectId = id ?? (label !== undefined ? generatedId : undefined);

  const selectControl = (
    <div
      className={`relative min-w-0 max-w-full ${
        label !== undefined ? "flex w-full items-center" : `inline-flex items-center ${wrapperClassName}`
      }`.trim()}
    >
      <select
        {...rest}
        id={selectId}
        className={`solaris-focus-ring min-w-0 max-w-full appearance-none truncate transition-colors motion-reduce:transition-none disabled:opacity-45 ${VARIANT_CLASSES[variant]} ${className}`}
      >
        {children}
      </select>
      <ChevronDown
        aria-hidden="true"
        className={`pointer-events-none absolute text-icon-muted ${
          variant === "ghost" ? "right-1.5 h-3 w-3" : "right-2.5 h-3.5 w-3.5"
        }`}
      />
    </div>
  );

  if (label !== undefined) {
    return (
      <div className={`min-w-0 max-w-full ${wrapperClassName}`.trim()}>
        <label
          htmlFor={selectId}
          className={`block font-medium uppercase text-areia/60 ${
            labelClassName ?? "mb-1.5 text-caption tracking-[0.14em]"
          }`.trim()}
        >
          {label}
        </label>
        {selectControl}
      </div>
    );
  }

  return selectControl;
}
