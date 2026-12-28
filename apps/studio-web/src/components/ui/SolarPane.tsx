import { useId, type ComponentPropsWithRef, type HTMLAttributes, type ReactNode } from "react";

export type SolarPaneElement = "section" | "aside";

interface SolarPaneBaseProps
  extends Omit<ComponentPropsWithRef<"section">, "title" | "children"> {
  /** Landmark element to render (`<section>` for region, `<aside>` for complementary). Defaults to `"section"`. */
  as?: SolarPaneElement;
  /** Visibility of the rendered `<h2>` when `title` is supplied. Defaults to `"sr-only"`. */
  titleVisibility?: "visible" | "sr-only";
  /** Optional className applied to the rendered `<h2>` when `title` is supplied. */
  titleClassName?: string;
}

export type SolarPaneProps = SolarPaneBaseProps &
  (
    | {
        /** Heading text rendered as `<h2>` and wired to the landmark via `aria-labelledby`. */
        title: ReactNode;
        "aria-label"?: string;
        children: ReactNode;
      }
    | {
        title?: undefined;
        /** Explicit accessible name when the pane manages its own heading markup. */
        "aria-label": string;
        children: ReactNode;
      }
    | {
        title?: undefined;
        "aria-label"?: undefined;
        /** Render prop receiving `{ headingId }` to attach to a custom `<h2>` inside the pane header. */
        children: (props: { headingId: string }) => ReactNode;
      }
  );

/**
 * Shared accessible workspace pane landmark primitive (`<section>` or `<aside>`).
 * Enforces an accessible landmark name via `aria-labelledby` (wired with `useId()`)
 * or an explicit `aria-label` per WCAG 2.2 SC 1.3.1 (H101, ARIA11, ARIA13, ARIA20).
 */
export function SolarPane({
  as = "section",
  title,
  titleVisibility = "sr-only",
  titleClassName = "",
  "aria-label": ariaLabel,
  "aria-labelledby": ariaLabelledBy,
  children,
  ref,
  ...rest
}: SolarPaneProps) {
  const headingId = useId();
  const isRenderProp = typeof children === "function";
  const hasTitle = title !== undefined && title !== null;
  const resolvedLabelledBy =
    ariaLabelledBy ?? (!ariaLabel && (hasTitle || isRenderProp) ? headingId : undefined);

  const resolvedTitleClass =
    titleVisibility === "sr-only"
      ? `sr-only ${titleClassName}`.trim()
      : titleClassName || undefined;

  const content = (
    <>
      {hasTitle && (
        <h2 id={headingId} className={resolvedTitleClass}>
          {title}
        </h2>
      )}
      {isRenderProp ? children({ headingId }) : children}
    </>
  );

  const landmarkProps = {
    ...rest,
    ref,
    "aria-label": ariaLabel,
    "aria-labelledby": resolvedLabelledBy,
  };

  if (as === "aside") {
    return <aside {...landmarkProps}>{content}</aside>;
  }

  return <section {...landmarkProps}>{content}</section>;
}

export interface SolarSectionProps extends Omit<HTMLAttributes<HTMLDivElement>, "title"> {
  /** Subsection heading rendered as a semantic `<h2>` or `<h3>`. */
  title: ReactNode;
  /** Semantic heading level (`"h2"` or `"h3"`). Defaults to `"h3"`. */
  headingLevel?: "h2" | "h3";
  /** Optional DOM `id` attached to the heading element (e.g. for `aria-labelledby`). */
  headingId?: string;
  /** Optional subtitle content rendered below the heading. */
  subtitle?: ReactNode;
  /** Optional controls or badges rendered opposite the heading in the header row. */
  actions?: ReactNode;
  /** Optional className for the header row container. */
  headerClassName?: string;
  /** Optional className for the heading element. */
  titleClassName?: string;
  children: ReactNode;
}

/**
 * Shared non-landmark subsection/card container with a semantic `<h2>` or `<h3>` heading
 * per WCAG 2.2 SC 1.3.1 (G115, G140) and SC 2.4.6 (G130).
 * Intentionally renders a `<div>` rather than `<section>` to avoid landmark clutter.
 */
export function SolarSection({
  title,
  headingLevel = "h3",
  headingId,
  subtitle,
  actions,
  headerClassName,
  titleClassName,
  className = "",
  children,
  ...rest
}: SolarSectionProps) {
  const defaultHeaderClass =
    "flex flex-wrap items-center justify-between gap-2 text-2xs font-semibold uppercase tracking-[0.14em] text-areia/65";
  const defaultTitleClass =
    "text-2xs font-semibold uppercase tracking-[0.14em] text-areia/65";

  const hasActions = actions !== undefined && actions !== null && actions !== false;
  const hasSubtitle = subtitle !== undefined && subtitle !== null && subtitle !== false;
  const resolvedTitleClass = hasActions
    ? titleClassName
    : (titleClassName ?? (hasSubtitle ? defaultTitleClass : (headerClassName ?? defaultTitleClass)));

  const headingElement =
    headingLevel === "h2" ? (
      <h2 id={headingId} className={resolvedTitleClass}>
        {title}
      </h2>
    ) : (
      <h3 id={headingId} className={resolvedTitleClass}>
        {title}
      </h3>
    );

  return (
    <div {...rest} className={className || undefined}>
      {hasActions ? (
        <div className={headerClassName ?? defaultHeaderClass}>
          {hasSubtitle ? (
            <div className="min-w-0">
              {headingElement}
              {subtitle}
            </div>
          ) : (
            headingElement
          )}
          {actions}
        </div>
      ) : hasSubtitle ? (
        <div className={headerClassName ?? "min-w-0"}>
          {headingElement}
          {subtitle}
        </div>
      ) : (
        headingElement
      )}
      {children}
    </div>
  );
}
