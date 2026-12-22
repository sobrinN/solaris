import { memo } from "react";
import { formatCompactDuration } from "../../lib/timelineFormat";
import { FluidBar, FluidBarGroup } from "../ui/FluidBar";
import { SolarLiveRegion } from "../ui/SolarLiveRegion";

interface StudioStatusBarProps {
  wsConnected: boolean;
  revision: number;
  clipCount: number;
  totalDurationSec: number;
  aspectBadge: string;
  width: number;
  height: number;
  fps: number;
  singleKeyShortcuts?: boolean;
}

export const StudioStatusBar = memo(function StudioStatusBar({
  wsConnected,
  revision,
  clipCount,
  totalDurationSec,
  aspectBadge,
  width,
  height,
  fps,
  singleKeyShortcuts = false,
}: StudioStatusBarProps) {
  return (
    <FluidBar
      as="footer"
      size="status"
      className="border-t border-areia/[0.08] bg-carbono/90 text-2xs leading-tight text-text-muted"
    >
      <FluidBarGroup className="gap-x-2.5 gap-y-0.5">
        <SolarLiveRegion as="span" variant="status" className="inline-flex items-center gap-1.5">
          <span
            aria-hidden="true"
            className={`h-1.5 w-1.5 shrink-0 rounded-full ${
              wsConnected ? "bg-track-a1" : "bg-vermelho-foco"
            }`}
          />
          <span className={wsConnected ? "text-areia/75" : "text-areia"}>
            {wsConnected ? "Engine Live" : "Reconnecting"}
          </span>
        </SolarLiveRegion>
        <span aria-hidden="true" className="text-text-muted">·</span>
        <span className="tabular-nums text-areia/65">r{revision}</span>
        <span aria-hidden="true" className="text-text-muted">·</span>
        <span className="tabular-nums">
          {clipCount} {clipCount === 1 ? "clip" : "clips"}
        </span>
        <span aria-hidden="true" className="text-text-muted">·</span>
        <span className="tabular-nums text-amarelo-ideias/85">
          {formatCompactDuration(totalDurationSec)}
        </span>
      </FluidBarGroup>

      <FluidBarGroup className="hidden gap-x-3 gap-y-0.5 text-2xs text-text-muted xl:flex">
        <span>Space Play</span>
        <span aria-hidden="true">·</span>
        <span>{singleKeyShortcuts ? "S Split" : "⌘⇧S Split"}</span>
        <span aria-hidden="true">·</span>
        <span>⌘Z Undo</span>
        <span aria-hidden="true">·</span>
        <span>Drag Marquee</span>
      </FluidBarGroup>

      <FluidBarGroup className="gap-x-2 gap-y-0.5 tabular-nums text-areia/65">
        <span>{aspectBadge}</span>
        <span aria-hidden="true" className="text-text-muted">·</span>
        <span>
          {width}×{height}
        </span>
        <span aria-hidden="true" className="text-text-muted">·</span>
        <span>{Math.round(fps)} FPS</span>
      </FluidBarGroup>
    </FluidBar>
  );
});
