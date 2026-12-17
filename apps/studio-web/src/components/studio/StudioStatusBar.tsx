import { memo } from "react";
import { formatCompactDuration } from "../../lib/timelineFormat";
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
    <footer className="flex h-6 shrink-0 items-center justify-between gap-3 border-t border-areia/[0.08] bg-carbono/90 px-3 text-[10px] text-text-muted">
      <div className="flex min-w-0 items-center gap-2.5">
        <SolarLiveRegion as="span" variant="status" className="flex items-center gap-1.5">
          <span
            aria-hidden="true"
            className={`h-1.5 w-1.5 rounded-full ${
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
      </div>

      <div className="hidden items-center gap-3 text-[10px] text-text-muted xl:flex">
        <span>Space Play</span>
        <span aria-hidden="true">·</span>
        <span>{singleKeyShortcuts ? "S Split" : "Shift+S Split"}</span>
        <span aria-hidden="true">·</span>
        <span>⌘Z Undo</span>
        <span aria-hidden="true">·</span>
        <span>Drag Marquee</span>
      </div>

      <div className="flex shrink-0 items-center gap-2 tabular-nums text-areia/65">
        <span>{aspectBadge}</span>
        <span aria-hidden="true" className="text-text-muted">·</span>
        <span>
          {width}×{height}
        </span>
        <span aria-hidden="true" className="text-text-muted">·</span>
        <span>{Math.round(fps)} FPS</span>
      </div>
    </footer>
  );
});
