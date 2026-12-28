import { useId, type CSSProperties, type ReactNode, type Ref } from "react";
import { SLIDER_COMMIT_KEYS } from "../../lib/inspectorConstants";
import { resolveSolarSliderProps } from "../../lib/solarSliderField";

export type SolarSliderLayout = "inline" | "stacked";
export type SolarSliderVariant = "default" | "gold";

export interface SolarSliderFieldProps {
  label: ReactNode;
  id?: string;
  layout?: SolarSliderLayout;
  variant?: SolarSliderVariant;
  min: number;
  max: number;
  step: number;
  value: number;
  displayValue?: ReactNode;
  ariaLabel?: string;
  ariaValueText?: string;
  ariaDescribedBy?: string;
  formatValueText?: (value: number) => string;
  mixed?: boolean;
  hasDraft?: boolean;
  trackGradient?: string;
  inputRef?: Ref<HTMLInputElement>;
  onChange: (value: number) => void;
  onCommit?: (value: number) => void;
  onBlur?: () => void;
  onLabelDoubleClick?: () => void;
  labelTitle?: string;
  endAdornment?: ReactNode;
  className?: string;
  headerClassName?: string;
  labelClassName?: string;
  inputClassName?: string;
  valueClassName?: string;
}

export function SolarSliderField({
  label,
  id,
  layout = "inline",
  variant = "default",
  min,
  max,
  step,
  value,
  displayValue,
  ariaLabel,
  ariaValueText,
  ariaDescribedBy,
  formatValueText,
  mixed = false,
  hasDraft = false,
  trackGradient,
  inputRef,
  onChange,
  onCommit,
  onBlur,
  onLabelDoubleClick,
  labelTitle,
  endAdornment,
  className,
  headerClassName,
  labelClassName,
  inputClassName,
  valueClassName,
}: SolarSliderFieldProps) {
  const generatedId = useId();
  const sliderId = id ?? generatedId;
  const isMixedActive = mixed && !hasDraft;

  const sliderProps = resolveSolarSliderProps({
    sliderId,
    value,
    min,
    max,
    mixed,
    hasDraft,
    ariaLabel,
    ariaValueText,
    ariaDescribedBy,
    formatValueText,
  });

  const resolvedDisplayValue =
    displayValue !== undefined
      ? displayValue
      : isMixedActive
        ? "Mixed"
        : (sliderProps["aria-valuetext"] ?? String(sliderProps.value));

  const sliderVariantClass = variant === "gold" ? "solaris-slider--gold" : "";
  const sliderStyle: CSSProperties | undefined = trackGradient
    ? ({ "--slider-track": trackGradient } as CSSProperties)
    : undefined;

  const sliderInput = (
    <input
      ref={inputRef}
      type="range"
      min={min}
      max={max}
      step={step}
      {...sliderProps}
      style={sliderStyle}
      onChange={(e) => {
        const parsed = parseFloat(e.target.value);
        if (!Number.isFinite(parsed)) return;
        onChange(parsed);
      }}
      onPointerUp={
        onCommit
          ? (e) => {
              const parsed = parseFloat(e.currentTarget.value);
              if (!Number.isFinite(parsed)) return;
              onCommit(parsed);
            }
          : undefined
      }
      onKeyUp={
        onCommit
          ? (e) => {
              if (!SLIDER_COMMIT_KEYS.has(e.key)) return;
              const parsed = parseFloat(e.currentTarget.value);
              if (!Number.isFinite(parsed)) return;
              onCommit(parsed);
            }
          : undefined
      }
      onBlur={onBlur}
      className={
        layout === "stacked"
          ? `solaris-slider ${sliderVariantClass} w-full cursor-pointer ${inputClassName ?? ""}`.trim()
          : `solaris-slider ${sliderVariantClass} flex-1 cursor-pointer ${inputClassName ?? ""}`.trim()
      }
    />
  );

  if (layout === "stacked") {
    const resolvedWrapperClass = className ?? "flex flex-col gap-0.5";
    const resolvedHeaderClass = headerClassName ?? "flex justify-between text-areia/55";
    const resolvedValueClass =
      valueClassName ??
      `tabular-nums ${isMixedActive ? "text-amarelo-ideias/80" : "text-areia/80"}`;

    return (
      <div className={resolvedWrapperClass}>
        <div className={resolvedHeaderClass}>
          <label
            htmlFor={sliderId}
            onDoubleClick={onLabelDoubleClick}
            title={labelTitle}
            className={labelClassName}
          >
            {label}
          </label>
          <span className={resolvedValueClass}>{resolvedDisplayValue}</span>
        </div>
        {sliderInput}
      </div>
    );
  }

  const resolvedWrapperClass = className ?? "flex items-center gap-2";
  const resolvedLabelClass = labelClassName ?? "w-14 text-areia/60";
  const resolvedValueClass =
    valueClassName ??
    `w-10 text-right tabular-nums ${isMixedActive ? "text-amarelo-ideias/80" : "text-areia/80"}`;

  return (
    <div className={resolvedWrapperClass}>
      <label
        htmlFor={sliderId}
        onDoubleClick={onLabelDoubleClick}
        title={labelTitle}
        className={resolvedLabelClass}
      >
        {label}
      </label>
      {sliderInput}
      <span className={resolvedValueClass}>{resolvedDisplayValue}</span>
      {endAdornment}
    </div>
  );
}
