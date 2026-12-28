import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  SCOPES_MIN_VIEWPORT_WIDTH,
  areScopesVisible,
  computeStudioGridLayout,
  isScopesDocked,
  isScopesOverlay,
} from "./studioLayout.ts";

describe("studioLayout", () => {
  it("isScopesDocked requires scopesOpen and viewportWidth >= 1280", () => {
    assert.equal(SCOPES_MIN_VIEWPORT_WIDTH, 1280);
    assert.equal(isScopesDocked(false, 1920), false);
    assert.equal(isScopesDocked(false, 1280), false);
    assert.equal(isScopesDocked(true, 0), false);
    assert.equal(isScopesDocked(true, 320), false);
    assert.equal(isScopesDocked(true, 768), false);
    assert.equal(isScopesDocked(true, 1024), false);
    assert.equal(isScopesDocked(true, 1279), false);
    assert.equal(isScopesDocked(true, Number.NaN), false);
    assert.equal(isScopesDocked(true, Number.POSITIVE_INFINITY), false);
    assert.equal(isScopesDocked(true, 1280), true);
    assert.equal(isScopesDocked(true, 1440), true);
    assert.equal(isScopesDocked(true, 1920), true);
  });

  it("isScopesOverlay requires scopesOpen and 0 < viewportWidth < 1280", () => {
    assert.equal(isScopesOverlay(false, 320), false);
    assert.equal(isScopesOverlay(false, 1024), false);
    assert.equal(isScopesOverlay(false, 1279), false);
    assert.equal(isScopesOverlay(true, 0), false);
    assert.equal(isScopesOverlay(true, -320), false);
    assert.equal(isScopesOverlay(true, Number.NaN), false);
    assert.equal(isScopesOverlay(true, Number.POSITIVE_INFINITY), false);
    assert.equal(isScopesOverlay(true, 320), true);
    assert.equal(isScopesOverlay(true, 768), true);
    assert.equal(isScopesOverlay(true, 1023), true);
    assert.equal(isScopesOverlay(true, 1024), true);
    assert.equal(isScopesOverlay(true, 1279), true);
    assert.equal(isScopesOverlay(true, 1280), false);
    assert.equal(isScopesOverlay(true, 1440), false);
  });

  it("areScopesVisible requires scopesOpen and viewportWidth >= 1280", () => {
    assert.equal(SCOPES_MIN_VIEWPORT_WIDTH, 1280);
    assert.equal(areScopesVisible(false, 1920), false);
    assert.equal(areScopesVisible(false, 1280), false);
    assert.equal(areScopesVisible(true, 0), false);
    assert.equal(areScopesVisible(true, 1024), false);
    assert.equal(areScopesVisible(true, 1279), false);
    assert.equal(areScopesVisible(true, Number.NaN), false);
    assert.equal(areScopesVisible(true, Number.POSITIVE_INFINITY), false);
    assert.equal(areScopesVisible(true, 1280), true);
    assert.equal(areScopesVisible(true, 1440), true);
    assert.equal(areScopesVisible(true, 1920), true);
  });

  it("returns null below 1024px", () => {
    assert.equal(
      computeStudioGridLayout({
        width: 1023,
        height: 560,
        canvasAspect: 9 / 16,
        scopesOpen: true,
        viewerMode: "program",
      }),
      null,
    );
  });

  it("sums columns + gaps to exact container width across aspects and viewports", () => {
    const widths = [1024, 1280, 1440, 1920];
    const aspects = [9 / 16, 1, 16 / 9];
    for (const width of widths) {
      for (const canvasAspect of aspects) {
        for (const scopesOpen of [true, false]) {
          for (const viewerMode of ["program", "source"] as const) {
            const layout = computeStudioGridLayout({
              width,
              height: 580,
              canvasAspect,
              scopesOpen,
              viewerMode,
            });
            assert.ok(layout);
            const showScopes = width >= 1280 && scopesOpen;
            const gaps = showScopes ? 24 : 16;
            assert.equal(
              layout.directorPx +
                layout.programPx +
                layout.scopesPx +
                layout.inspectorPx +
                gaps,
              width,
            );
            assert.ok(layout.scopesPx <= 216);
          }
        }
      }
    }
  });

  it("scales program width monotonically 9:16 < 1:1 < 16:9", () => {
    for (const width of [1440, 1920]) {
      const portrait = computeStudioGridLayout({
        width,
        height: 580,
        canvasAspect: 9 / 16,
        scopesOpen: true,
        viewerMode: "program",
      })!;
      const square = computeStudioGridLayout({
        width,
        height: 580,
        canvasAspect: 1,
        scopesOpen: true,
        viewerMode: "program",
      })!;
      const landscape = computeStudioGridLayout({
        width,
        height: 580,
        canvasAspect: 16 / 9,
        scopesOpen: true,
        viewerMode: "program",
      })!;
      assert.ok(portrait.programPx < square.programPx);
      assert.ok(square.programPx < landscape.programPx);
    }
  });

  it("centers the Program monitor horizontally on 1920px when side minimums allow", () => {
    for (const [canvasAspect, height] of [
      [9 / 16, 600],
      [1, 600],
      [16 / 9, 460],
    ] as const) {
      const layout = computeStudioGridLayout({
        width: 1920,
        height,
        canvasAspect,
        scopesOpen: true,
        viewerMode: "program",
      })!;
      const leftWidth = layout.directorPx;
      const rightWidth = layout.scopesPx + 8 + layout.inspectorPx;
      assert.ok(
        Math.abs(leftWidth - rightWidth) <= 2,
        `aspect ${canvasAspect}: left=${leftWidth}, right=${rightWidth}`,
      );
    }
  });

  it("syncs lg and xl breakpoints to viewportWidth when grid width is inset by padding", () => {
    assert.equal(
      computeStudioGridLayout({
        width: 1007,
        viewportWidth: 1023,
        height: 580,
        canvasAspect: 9 / 16,
        scopesOpen: true,
        viewerMode: "program",
      }),
      null,
    );

    const lgLayout = computeStudioGridLayout({
      width: 1008,
      viewportWidth: 1024,
      height: 580,
      canvasAspect: 9 / 16,
      scopesOpen: true,
      viewerMode: "program",
    });
    assert.ok(lgLayout);
    assert.equal(lgLayout.scopesPx, 0);
    assert.equal(
      lgLayout.directorPx + lgLayout.programPx + lgLayout.scopesPx + lgLayout.inspectorPx + 16,
      1008,
    );

    const justBelowXl = computeStudioGridLayout({
      width: 1263,
      viewportWidth: 1279,
      height: 580,
      canvasAspect: 9 / 16,
      scopesOpen: true,
      viewerMode: "program",
    });
    assert.ok(justBelowXl);
    assert.equal(justBelowXl.scopesPx, 0);
    assert.equal(
      justBelowXl.directorPx +
        justBelowXl.programPx +
        justBelowXl.scopesPx +
        justBelowXl.inspectorPx +
        16,
      1263,
    );

    const xlBoundary = computeStudioGridLayout({
      width: 1264,
      viewportWidth: 1280,
      height: 580,
      canvasAspect: 9 / 16,
      scopesOpen: true,
      viewerMode: "program",
    });
    assert.ok(xlBoundary);
    assert.ok(xlBoundary.scopesPx > 0);
    assert.equal(
      xlBoundary.directorPx +
        xlBoundary.programPx +
        xlBoundary.scopesPx +
        xlBoundary.inspectorPx +
        24,
      1264,
    );
  });

  it("keeps narrow 9:16 monitor width >= 268px so Preview + 9:16 + Scopes never clip", () => {
    for (const [viewportWidth, width] of [
      [1024, 1008],
      [1280, 1264],
      [1440, 1424],
    ] as const) {
      for (const height of [320, 480]) {
        const layout = computeStudioGridLayout({
          width,
          viewportWidth,
          height,
          canvasAspect: 9 / 16,
          scopesOpen: true,
          viewerMode: "program",
        });
        assert.ok(layout);
        assert.ok(
          layout.programPx >= 268,
          `expected programPx >= 268 at ${viewportWidth}x${height}, got ${layout.programPx}`,
        );
      }
    }
  });

  it("never overflows at 200% text resize (gapPx = 16, 32px horizontal padding) at 1024px and 1280px", () => {
    const viewports = [
      { viewportWidth: 1024, width: 992 },
      { viewportWidth: 1280, width: 1248 },
    ] as const;
    const aspects = [9 / 16, 1, 16 / 9] as const;
    const gapPx = 16;

    for (const { viewportWidth, width } of viewports) {
      for (const canvasAspect of aspects) {
        for (const scopesOpen of [true, false]) {
          for (const viewerMode of ["program", "source"] as const) {
            const layout = computeStudioGridLayout({
              width,
              viewportWidth,
              height: 580,
              gapPx,
              canvasAspect,
              scopesOpen,
              viewerMode,
            });
            assert.ok(layout);
            const showScopes = areScopesVisible(scopesOpen, viewportWidth);
            const gapsTotal = gapPx * (showScopes ? 3 : 2);
            const total =
              layout.directorPx +
              layout.programPx +
              layout.scopesPx +
              layout.inspectorPx +
              gapsTotal;
            assert.equal(
              total,
              width,
              `overflow/mismatch at ${viewportWidth}px aspect=${canvasAspect} scopes=${scopesOpen} mode=${viewerMode}: total=${total}, width=${width}`,
            );
            assert.ok(total <= width);
          }
        }
      }
    }

    // Specific 1280px + 16:9 + Scopes open + 200% text resize case:
    // 1248 - 48 (3*16 gaps) = 1200 available; fixed sides/scopes = 300 + 196 + 272 = 768 -> programPx capped to 432
    const tightXl = computeStudioGridLayout({
      width: 1248,
      viewportWidth: 1280,
      height: 580,
      gapPx: 16,
      canvasAspect: 16 / 9,
      scopesOpen: true,
      viewerMode: "program",
    });
    assert.ok(tightXl);
    assert.equal(tightXl.directorPx, 300);
    assert.equal(tightXl.programPx, 432);
    assert.equal(tightXl.scopesPx, 196);
    assert.equal(tightXl.inspectorPx, 272);
    assert.equal(
      tightXl.directorPx + tightXl.programPx + tightXl.scopesPx + tightXl.inspectorPx + 48,
      1248,
    );
  });

  it("falls back to 8px gap for non-finite or negative gapPx and scales proportionally under extreme squeeze", () => {
    const baseline = computeStudioGridLayout({
      width: 1264,
      viewportWidth: 1280,
      height: 580,
      canvasAspect: 16 / 9,
      scopesOpen: true,
      viewerMode: "program",
    });
    for (const invalidGap of [Number.NaN, Number.POSITIVE_INFINITY, -4]) {
      const layout = computeStudioGridLayout({
        width: 1264,
        viewportWidth: 1280,
        height: 580,
        gapPx: invalidGap,
        canvasAspect: 16 / 9,
        scopesOpen: true,
        viewerMode: "program",
      });
      assert.deepEqual(layout, baseline);
    }

    // Above 200% text scale where availableTracks < combined minimums
    const extreme = computeStudioGridLayout({
      width: 900,
      viewportWidth: 1280,
      height: 580,
      gapPx: 24,
      canvasAspect: 16 / 9,
      scopesOpen: true,
      viewerMode: "program",
    });
    assert.ok(extreme);
    const gapsTotal = 24 * 3;
    const total =
      extreme.directorPx +
      extreme.programPx +
      extreme.scopesPx +
      extreme.inspectorPx +
      gapsTotal;
    assert.equal(total, 900);
    assert.ok(extreme.directorPx > 0);
    assert.ok(extreme.programPx > 0);
    assert.ok(extreme.scopesPx > 0);
    assert.ok(extreme.inspectorPx > 0);
  });
});
