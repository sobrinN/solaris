import {
  memo,
  useCallback,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
} from "react";
import { X } from "lucide-react";
import { formatCompactDuration } from "../../lib/timelineFormat";
import { usePopoverFocus } from "../../lib/usePopoverFocus";
import { CompactIconButton } from "../ui/CompactIconButton";
import { FluidBar, FluidBarGroup } from "../ui/FluidBar";
import { SolarLiveRegion } from "../ui/SolarLiveRegion";
import { SolarToggleButton } from "../ui/SolarToggleGroup";

const SHORTCUTS_PANEL_ID = "solaris-status-shortcuts-popover";
const SHORTCUTS_HEADING_ID = "solaris-status-shortcuts-heading";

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
  const [shortcutsOpen, setShortcutsOpen] = useState(false);
  const shortcutsContainerRef = useRef<HTMLDivElement | null>(null);
  const shortcutsTriggerRef = useRef<HTMLButtonElement | null>(null);
  const shortcutsPanelRef = useRef<HTMLDivElement | null>(null);

  const handleCloseShortcuts = useCallback(() => {
    setShortcutsOpen(false);
  }, []);

  usePopoverFocus({
    open: shortcutsOpen,
    onClose: handleCloseShortcuts,
    containerRef: shortcutsContainerRef,
    panelRef: shortcutsPanelRef,
    triggerRef: shortcutsTriggerRef,
  });

  const handleShortcutsKeyDown = (e: ReactKeyboardEvent<HTMLDivElement>) => {
    if (!shortcutsOpen || e.key !== "Escape") return;
    e.preventDefault();
    e.stopPropagation();
    setShortcutsOpen(false);
  };

  const splitKey = singleKeyShortcuts ? "S" : "⌘⇧S";
  const shortcuts = [
    { key: "Space", action: "Play" },
    { key: splitKey, action: "Split" },
    { key: "⌘Z", action: "Undo" },
    { key: "Drag", action: "Marquee" },
  ] as const;

  return (
    <FluidBar
      as="footer"
      size="status"
      className="relative z-20 border-t border-areia/[0.08] bg-carbono/90 text-2xs leading-tight text-text-muted"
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
        <span>{splitKey} Split</span>
        <span aria-hidden="true">·</span>
        <span>⌘Z Undo</span>
        <span aria-hidden="true">·</span>
        <span>Drag Marquee</span>
      </FluidBarGroup>

      <FluidBarGroup className="gap-x-2 gap-y-0.5 tabular-nums text-areia/65">
        <div
          ref={shortcutsContainerRef}
          onKeyDown={handleShortcutsKeyDown}
          className="relative xl:hidden"
        >
          <SolarToggleButton
            ref={shortcutsTriggerRef}
            mode="expanded"
            active={shortcutsOpen}
            controlsId={SHORTCUTS_PANEL_ID}
            outlined
            accentTone="gold"
            aria-haspopup="dialog"
            onClick={() => setShortcutsOpen((v) => !v)}
            className={`solaris-target-24 inline-flex min-h-6 items-center gap-1 rounded-full px-2 py-0.5 text-2xs leading-tight font-medium transition-colors motion-reduce:transition-none ${
              shortcutsOpen
                ? "bg-amarelo-ideias/12 text-amarelo-ideias"
                : "bg-void/70 text-areia/80 hover:bg-accent hover:text-areia"
            }`}
          >
            <span>Shortcuts</span>
          </SolarToggleButton>

          {shortcutsOpen && (
            <div
              ref={shortcutsPanelRef}
              id={SHORTCUTS_PANEL_ID}
              role="dialog"
              aria-labelledby={SHORTCUTS_HEADING_ID}
              tabIndex={-1}
              className="fixed inset-x-3 bottom-16 z-[60] max-w-[calc(100vw-1.5rem)] rounded-xl border border-areia/15 bg-carbono/95 p-3 text-areia shadow-2xl backdrop-blur-xl sm:absolute sm:inset-x-auto sm:right-0 sm:bottom-full sm:mb-2 sm:w-64"
            >
              <div className="mb-2 flex items-center justify-between gap-2 border-b border-areia/10 pb-2">
                <h2
                  id={SHORTCUTS_HEADING_ID}
                  className="text-2xs font-semibold uppercase tracking-[0.14em] text-areia/75"
                >
                  Keyboard Shortcuts
                </h2>
                <CompactIconButton
                  shape="pill"
                  outlined
                  onClick={handleCloseShortcuts}
                  aria-label="Close keyboard shortcuts"
                  className="text-areia/75 hover:border-areia/50 hover:bg-accent hover:text-areia"
                >
                  <X className="h-3 w-3" aria-hidden="true" />
                </CompactIconButton>
              </div>
              <ul className="space-y-1.5 text-caption">
                {shortcuts.map((item) => (
                  <li
                    key={item.action}
                    className="flex items-center justify-between gap-3 rounded-lg bg-void/60 px-2.5 py-1.5"
                  >
                    <kbd className="rounded border border-areia/15 bg-grafite px-1.5 py-0.5 text-2xs font-semibold text-amarelo-ideias">
                      {item.key}
                    </kbd>
                    <span className="text-areia/85">{item.action}</span>
                  </li>
                ))}
              </ul>
            </div>
          )}
        </div>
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
