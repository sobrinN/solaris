export interface SolarFieldControlProps {
  id: string;
  "aria-describedby"?: string;
  "aria-invalid"?: true;
}

export interface ResolveSolarFieldOptions {
  controlId: string;
  hasHint: boolean;
  hasError: boolean;
  existingDescribedBy?: string;
}

export interface ResolvedSolarField {
  hintId?: string;
  errorId?: string;
  controlProps: SolarFieldControlProps;
}

/**
 * Determines whether a ReactNode (hint or error) contains renderable content.
 * Matches SolarLiveRegion's empty-node semantics so empty strings, booleans,
 * null, and undefined do not activate aria-invalid or aria-describedby.
 */
export function hasFieldContent(node: unknown): boolean {
  if (node === null || node === undefined || typeof node === "boolean") {
    return false;
  }
  if (typeof node === "string") {
    return node.length > 0;
  }
  if (Array.isArray(node)) {
    return node.some(hasFieldContent);
  }
  return true;
}

/**
 * Merges one or more space-separated aria-describedby strings into a single
 * deduplicated token list, or undefined when no tokens remain.
 */
export function mergeDescribedBy(...values: Array<string | undefined>): string | undefined {
  const seen = new Set<string>();
  const tokens: string[] = [];

  for (const value of values) {
    if (!value) continue;
    for (const token of value.split(/\s+/)) {
      if (token && !seen.has(token)) {
        seen.add(token);
        tokens.push(token);
      }
    }
  }

  return tokens.length > 0 ? tokens.join(" ") : undefined;
}

/**
 * Computes deterministic hint/error IDs and ARIA control props for SolarField.
 */
export function resolveSolarFieldProps({
  controlId,
  hasHint,
  hasError,
  existingDescribedBy,
}: ResolveSolarFieldOptions): ResolvedSolarField {
  const hintId = hasHint ? `${controlId}-hint` : undefined;
  const errorId = hasError ? `${controlId}-error` : undefined;
  const describedBy = mergeDescribedBy(existingDescribedBy, hintId, errorId);

  const controlProps: SolarFieldControlProps = {
    id: controlId,
    ...(describedBy ? { "aria-describedby": describedBy } : {}),
    ...(hasError ? { "aria-invalid": true } : {}),
  };

  return {
    hintId,
    errorId,
    controlProps,
  };
}
