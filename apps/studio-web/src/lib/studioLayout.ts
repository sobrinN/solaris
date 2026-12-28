export interface StudioGridInput {
  width: number;
  height: number;
  /** CSS viewport width used to stay aligned with Tailwind `lg:`/`xl:` breakpoints; defaults to `width`. */
  viewportWidth?: number;
  /** Computed CSS grid column gap in pixels; defaults to `8` (`gap-2` at 100% text size). */
  gapPx?: number;
  canvasAspect: number;
  scopesOpen: boolean;
  viewerMode: "program" | "source";
}

export interface StudioGridLayout {
  gridTemplateColumns: string;
  directorPx: number;
  programPx: number;
  scopesPx: number;
  inspectorPx: number;
}

export const SCOPES_MIN_VIEWPORT_WIDTH = 1280;

/**
 * Whether Broadcast Scopes renders as the docked 4th desktop grid column.
 * Matches the Tailwind `xl:` breakpoint (>= 1280px) used by `StudioWorkspace`.
 */
export function isScopesDocked(
  scopesOpen: boolean,
  viewportWidth: number,
): boolean {
  return (
    scopesOpen &&
    Number.isFinite(viewportWidth) &&
    viewportWidth >= SCOPES_MIN_VIEWPORT_WIDTH
  );
}

/**
 * Whether Broadcast Scopes renders inside a slide-over `SolarDialog` drawer
 * on narrow/tablet viewports (< 1280px).
 */
export function isScopesOverlay(
  scopesOpen: boolean,
  viewportWidth: number,
): boolean {
  return (
    scopesOpen &&
    Number.isFinite(viewportWidth) &&
    viewportWidth > 0 &&
    viewportWidth < SCOPES_MIN_VIEWPORT_WIDTH
  );
}

/**
 * Backwards-compatible alias for `isScopesDocked`.
 */
export function areScopesVisible(
  scopesOpen: boolean,
  viewportWidth: number,
): boolean {
  return isScopesDocked(scopesOpen, viewportWidth);
}

/**
 * Computes exact pixel column tracks for the desktop Studio grid across
 * 9:16, 1:1, 16:9, and Source Monitor modes so Program stays horizontally
 * centered, Scopes stay compact, and columns never overflow the container.
 */
export function computeStudioGridLayout(
  input: StudioGridInput,
): StudioGridLayout | null {
  const { width, height, viewportWidth, gapPx, canvasAspect, scopesOpen, viewerMode } = input;
  const bpWidth = viewportWidth ?? width;
  if (
    !Number.isFinite(width) ||
    !Number.isFinite(height) ||
    !Number.isFinite(bpWidth) ||
    width <= 0 ||
    bpWidth < 1024 ||
    height <= 0
  ) {
    return null;
  }

  const isXl = bpWidth >= SCOPES_MIN_VIEWPORT_WIDTH;
  const showScopes = isScopesDocked(scopesOpen, bpWidth);
  const safeGapPx =
    gapPx !== undefined && Number.isFinite(gapPx) && gapPx >= 0 ? gapPx : 8;
  const gapsTotal = safeGapPx * (showScopes ? 3 : 2);
  let scopesPx = showScopes
    ? bpWidth >= 1600
      ? 216
      : bpWidth >= 1400
        ? 204
        : 196
    : 0;

  const minDirector = isXl ? 300 : 260;
  const minInspector = isXl ? 272 : 252;

  const safeAspect =
    Number.isFinite(canvasAspect) && canvasAspect > 0 ? canvasAspect : 9 / 16;
  const effectiveAspect =
    viewerMode === "source" ? Math.max(safeAspect, 16 / 9) : safeAspect;

  const stageInnerH = Math.max(240, height - 52);
  const idealProgramPx = Math.round(stageInnerH * effectiveAspect + 20);
  const minProgramPx =
    effectiveAspect < 0.85
      ? 268
      : effectiveAspect <= 1.2
        ? 340
        : isXl
          ? 440
          : 360;

  const availableTracks = Math.max(0, Math.floor(width - gapsTotal));
  const minSideAndScopes = minDirector + minInspector + scopesPx;
  const minProgramFloor = Math.min(minProgramPx, 200);

  let directorPx: number;
  let programPx: number;
  let inspectorPx: number;

  if (availableTracks < minSideAndScopes + minProgramFloor) {
    const totalMin = minDirector + minProgramPx + scopesPx + minInspector;
    const scale = totalMin > 0 ? availableTracks / totalMin : 0;
    directorPx = Math.floor(minDirector * scale);
    programPx = Math.floor(minProgramPx * scale);
    scopesPx = showScopes ? Math.floor(scopesPx * scale) : 0;
    inspectorPx = Math.max(0, availableTracks - directorPx - programPx - scopesPx);
  } else {
    const maxProgramPx = availableTracks - minSideAndScopes;
    const effectiveMinProgramPx = Math.min(minProgramPx, maxProgramPx);
    programPx = Math.round(
      Math.max(effectiveMinProgramPx, Math.min(idealProgramPx, maxProgramPx)),
    );

    const remaining = availableTracks - programPx - scopesPx;

    if (showScopes) {
      const idealInspector = Math.round((remaining - scopesPx - safeGapPx) / 2);
      inspectorPx = Math.max(
        minInspector,
        Math.min(remaining - minDirector, idealInspector),
      );
      directorPx = remaining - inspectorPx;
    } else {
      directorPx = Math.max(
        minDirector,
        Math.min(remaining - minInspector, Math.round(remaining / 2)),
      );
      inspectorPx = remaining - directorPx;
    }
  }

  const gridTemplateColumns = showScopes
    ? `${directorPx}px ${programPx}px ${scopesPx}px ${inspectorPx}px`
    : `${directorPx}px ${programPx}px ${inspectorPx}px`;

  return {
    gridTemplateColumns,
    directorPx,
    programPx,
    scopesPx,
    inspectorPx,
  };
}
