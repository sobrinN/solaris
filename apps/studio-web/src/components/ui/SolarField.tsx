import {
  cloneElement,
  isValidElement,
  useId,
  type ReactElement,
  type ReactNode,
} from "react";

export interface SolarFieldControlProps {
  id: string;
  "aria-describedby"?: string;
}

export interface SolarFieldProps {
  label: ReactNode;
  id?: string;
  labelVisibility?: "visible" | "sr-only";
  hint?: ReactNode;
  className?: string;
  labelClassName?: string;
  hintClassName?: string;
  children: ReactNode | ((controlProps: SolarFieldControlProps) => ReactNode);
}

interface FormControlElementProps {
  id?: string;
  "aria-describedby"?: string;
}

export function SolarField({
  label,
  id,
  labelVisibility = "visible",
  hint,
  className = "",
  labelClassName,
  hintClassName = "",
  children,
}: SolarFieldProps) {
  const generatedId = useId();
  const controlId = id ?? generatedId;
  const hintId = hint ? `${controlId}-hint` : undefined;
  const controlProps: SolarFieldControlProps = hintId
    ? { id: controlId, "aria-describedby": hintId }
    : { id: controlId };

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
    const mergedDescribedBy = [existingDescribedBy, hintId].filter(Boolean).join(" ") || undefined;
    renderedControl = cloneElement(children as ReactElement<FormControlElementProps>, {
      id: children.props.id ?? controlId,
      ...(mergedDescribedBy ? { "aria-describedby": mergedDescribedBy } : {}),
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
      {hint && (
        <p id={hintId} className={`mt-1 text-[10px] text-areia/55 ${hintClassName}`.trim()}>
          {hint}
        </p>
      )}
    </div>
  );
}
