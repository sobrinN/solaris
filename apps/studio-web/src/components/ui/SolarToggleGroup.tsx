import type { ComponentPropsWithRef, HTMLAttributes, ReactNode } from "react";

export interface SolarToggleGroupProps extends HTMLAttributes<HTMLDivElement> {
  label: string;
  children: ReactNode;
}

/**
 * Accessible toggle/filter/preset group container (`role="group"` with `aria-label`).
 */
export function SolarToggleGroup({
  label,
  className = "",
  children,
  ...rest
}: SolarToggleGroupProps) {
  return (
    <div {...rest} role="group" aria-label={label} className={className}>
      {children}
    </div>
  );
}

export type SolarToggleMode = "pressed" | "expanded" | "current";
export type SolarAriaCurrent = "page" | "step" | "location" | "date" | "time" | "true";
export type SolarAccentTone = "orange" | "gold" | "fx";

const ACTIVE_ACCENT_BORDER_CLASSES: Record<SolarAccentTone, string> = {
  orange: "border border-border-accent-orange hover:border-laranja-criacao",
  gold: "border border-border-accent-gold hover:border-amarelo-ideias",
  fx: "border border-border-track-fx hover:border-track-fx",
};

type SolarToggleButtonBaseProps = Omit<
  ComponentPropsWithRef<"button">,
  "aria-pressed" | "aria-expanded" | "aria-current"
> & {
  /** Apply the shared `--color-border-control` outline on inactive states for WCAG 2.2 SC 1.4.11 >= 3:1 contrast. */
  outlined?: boolean;
  /** Optional semantic accent border tone applied when `active` is true (WCAG 2.2 SC 1.4.11). */
  accentTone?: SolarAccentTone;
  children: ReactNode;
};

export type SolarToggleButtonProps =
  | (SolarToggleButtonBaseProps & {
      /** Which ARIA state attribute to expose (defaults to `"pressed"`). */
      mode?: "pressed";
      /** Active state of the toggle. Pass `undefined` to default `aria-pressed` to `false`. */
      active?: boolean;
      currentValue?: never;
      controlsId?: never;
    })
  | (SolarToggleButtonBaseProps & {
      /** Expose `aria-current` for navigation/selection items. */
      mode: "current";
      /** Active state of the current selection. */
      active?: boolean;
      /** Value for `aria-current` when `mode="current"` and `active` is true (defaults to `"true"`). */
      currentValue?: SolarAriaCurrent;
      controlsId?: never;
    })
  | (SolarToggleButtonBaseProps & {
      /** Expose `aria-expanded` and `aria-controls` for disclosure controls. */
      mode: "expanded";
      /** Expanded state of the controlled panel/dialog. */
      active: boolean;
      /** Controlled panel/dialog ID; emits `aria-controls` only when `active` is true. */
      controlsId: string;
      currentValue?: never;
    });

/**
 * Accessible toggle/disclosure/selection button enforcing `aria-pressed`,
 * `aria-expanded`, or `aria-current` per WCAG 2.2 SC 4.1.2 / G108.
 */
export function SolarToggleButton({
  mode = "pressed",
  active,
  currentValue = "true",
  outlined = false,
  accentTone,
  controlsId,
  type = "button",
  className = "",
  children,
  ref,
  ...rest
}: SolarToggleButtonProps) {
  const ariaStateProps =
    mode === "expanded"
      ? {
          "aria-expanded": active,
          "aria-controls": active ? controlsId : undefined,
        }
      : mode === "current"
        ? { "aria-current": active ? currentValue : undefined }
        : { "aria-pressed": active ?? false };

  const outlineClass = outlined
    ? active
      ? accentTone
        ? "disabled:opacity-40"
        : "border disabled:opacity-40"
      : "border border-border-control disabled:opacity-40"
    : "";
  const accentClass = active && accentTone ? ACTIVE_ACCENT_BORDER_CLASSES[accentTone] : "";
  const mergedClassName = [outlineClass, accentClass, className].filter(Boolean).join(" ") || undefined;

  return (
    <button {...rest} {...ariaStateProps} ref={ref} type={type} className={mergedClassName}>
      {children}
    </button>
  );
}
