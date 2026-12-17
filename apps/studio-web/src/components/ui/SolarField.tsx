import {
  cloneElement,
  isValidElement,
  useId,
  type ReactElement,
  type ReactNode,
} from "react";
import {
  hasFieldContent,
  mergeDescribedBy,
  resolveSolarFieldProps,
  type SolarFieldControlProps,
} from "../../lib/solarField";
import { SolarLiveRegion } from "./SolarLiveRegion";

export type { SolarFieldControlProps };

export interface SolarFieldProps {
  label: ReactNode;
  id?: string;
  labelVisibility?: "visible" | "sr-only";
  hint?: ReactNode;
  error?: ReactNode;
  className?: string;
  labelClassName?: string;
  hintClassName?: string;
  errorClassName?: string;
  children: ReactNode | ((controlProps: SolarFieldControlProps) => ReactNode);
}

interface FormControlElementProps {
  id?: string;
  "aria-describedby"?: string;
  "aria-invalid"?: boolean | "true" | "false" | "grammar" | "spelling";
}

export function SolarField({
  label,
  id,
  labelVisibility = "visible",
  hint,
  error,
  className = "",
  labelClassName,
  hintClassName = "",
  errorClassName = "",
  children,
}: SolarFieldProps) {
  const generatedId = useId();
  const controlId = id ?? generatedId;
  const hasHint = hasFieldContent(hint);
  const hasError = hasFieldContent(error);
  const { hintId, errorId, controlProps } = resolveSolarFieldProps({
    controlId,
    hasHint,
    hasError,
  });

  const resolvedLabelClass =
    labelVisibility === "sr-only"
      ? `sr-only ${labelClassName ?? ""}`.trim()
      : `block font-medium uppercase text-areia/60 ${
          labelClassName ?? "mb-1.5 text-[11px] tracking-[0.14em]"
        }`.trim();

  let renderedControl: ReactNode;
  if (typeof children === "function") {
    renderedControl = children(controlProps);
  } else if (isValidElement<FormControlElementProps>(children)) {
    const existingDescribedBy = children.props["aria-describedby"];
    const mergedDescribedBy = mergeDescribedBy(existingDescribedBy, hintId, errorId);
    renderedControl = cloneElement(children as ReactElement<FormControlElementProps>, {
      id: children.props.id ?? controlId,
      ...(mergedDescribedBy ? { "aria-describedby": mergedDescribedBy } : {}),
      ...(hasError ? { "aria-invalid": true } : {}),
    });
  } else {
    renderedControl = children;
  }

  return (
    <div className={className || undefined}>
      <label htmlFor={controlId} className={resolvedLabelClass}>
        {label}
      </label>
      {renderedControl}
      {hasHint && (
        <p id={hintId} className={`mt-1 text-[10px] text-areia/55 ${hintClassName}`.trim()}>
          {hint}
        </p>
      )}
      <SolarLiveRegion
        variant="alert"
        id={errorId}
        className={`mt-2 rounded-lg border border-vermelho-foco/45 bg-vermelho-foco/15 px-3 py-2 text-xs text-areia ${errorClassName}`.trim()}
      >
        {hasError ? error : null}
      </SolarLiveRegion>
    </div>
  );
}
