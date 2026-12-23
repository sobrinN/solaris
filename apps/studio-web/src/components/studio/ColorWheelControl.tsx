import { useEffect, useId, useRef, useState } from "react";
import type { RgbTriplet } from "@solaris/engine-client";
import { createRafCoalescer, type RafCoalescer } from "../../lib/rafCoalescer";
import {
  COLOR_WHEEL_MAX,
  COLOR_WHEEL_MIN,
  formatColorWheelAnnouncement,
  formatColorWheelValueText,
  getColorWheelAriaValueNow,
  isRgbOffset,
  parseRgbChannelInput,
  stepColorWheelByKey,
} from "../../lib/studioAccessibility";
import { CompactTabButton } from "../ui/CompactTabButton";
import { useLiveAnnouncer } from "../ui/SolarLiveRegion";
import { SolarNumericInput } from "../ui/SolarNumericInput";
import { useRemovalFocusHandoff } from "../../lib/useRemovalFocusHandoff";

interface ColorWheelControlProps {
  label: string;
  value: RgbTriplet;
  onChange: (next: RgbTriplet) => void;
  onCommit?: (finalVal: RgbTriplet) => void;
}

const CHANNELS = [
  { key: "r", short: "R", name: "Red", tint: "text-[#ff6b6b]" },
  { key: "g", short: "G", name: "Green", tint: "text-[#4ade80]" },
  { key: "b", short: "B", name: "Blue", tint: "text-[#60a5fa]" },
] as const;

export function ColorWheelControl({
  label,
  value,
  onChange,
  onCommit,
}: ColorWheelControlProps) {
  const idPrefix = useId();
  const hintId = `${idPrefix}-hint`;
  const { announce } = useLiveAnnouncer();
  const { scheduleFocusHandoff } = useRemovalFocusHandoff();
  const wheelRef = useRef<HTMLDivElement | null>(null);
  const latestRef = useRef<RgbTriplet>(value);
  const onChangeRef = useRef(onChange);
  const draggingRef = useRef(false);
  const draggedRef = useRef(false);
  const keyCommitTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const previewCoalescerRef = useRef<RafCoalescer<RgbTriplet> | null>(null);
  const [drafts, setDrafts] = useState<Partial<Record<"r" | "g" | "b", string>>>({});
  latestRef.current = value;
  onChangeRef.current = onChange;

  if (!previewCoalescerRef.current) {
    previewCoalescerRef.current = createRafCoalescer<RgbTriplet>((next) => {
      setDrafts((prev) => (Object.keys(prev).length === 0 ? prev : {}));
      onChangeRef.current(next);
    });
  }

  useEffect(() => {
    return () => {
      if (keyCommitTimerRef.current) clearTimeout(keyCommitTimerRef.current);
      previewCoalescerRef.current?.cancel();
    };
  }, []);

  const clearPendingCommit = () => {
    if (keyCommitTimerRef.current) {
      clearTimeout(keyCommitTimerRef.current);
      keyCommitTimerRef.current = null;
    }
  };

  const scheduleCommit = (next: RgbTriplet) => {
    clearPendingCommit();
    keyCommitTimerRef.current = setTimeout(() => {
      keyCommitTimerRef.current = null;
      onCommit?.(next);
    }, 220);
  };

  const resetWheel = () => {
    clearPendingCommit();
    previewCoalescerRef.current?.cancel();
    draggingRef.current = false;
    draggedRef.current = false;
    setDrafts((prev) => (Object.keys(prev).length === 0 ? prev : {}));
    const reset = { r: 0, g: 0, b: 0 };
    latestRef.current = reset;
    onChange(reset);
    onCommit?.(reset);
    announce(formatColorWheelAnnouncement(label, reset, { reset: true }), "polite");
  };

  const computeFromPointer = (clientX: number, clientY: number): RgbTriplet | null => {
    const el = wheelRef.current;
    if (!el) return null;
    const rect = el.getBoundingClientRect();
    const cx = rect.left + rect.width / 2;
    const cy = rect.top + rect.height / 2;
    const radius = rect.width / 2;
    let dx = (clientX - cx) / radius;
    let dy = (clientY - cy) / radius;
    const mag = Math.hypot(dx, dy);
    if (mag > 1) {
      dx /= mag;
      dy /= mag;
    }

    // Map 2D wheel offset (dx, dy) into balanced RGB offset in [-0.35, +0.35]
    const angle = Math.atan2(dy, dx);
    const strength = Math.min(1, mag) * 0.35;
    const r = Math.cos(angle) * strength;
    const g = Math.cos(angle - (2 * Math.PI) / 3) * strength;
    const b = Math.cos(angle + (2 * Math.PI) / 3) * strength;
    return {
      r: Number(r.toFixed(3)),
      g: Number(g.toFixed(3)),
      b: Number(b.toFixed(3)),
    };
  };

  const updateFromPointer = (clientX: number, clientY: number, coalesce = false) => {
    const next = computeFromPointer(clientX, clientY);
    if (!next) return;
    latestRef.current = next;
    if (coalesce) {
      previewCoalescerRef.current?.schedule(next);
      return;
    }
    previewCoalescerRef.current?.cancel();
    setDrafts((prev) => (Object.keys(prev).length === 0 ? prev : {}));
    onChange(next);
  };

  // Inverse projection for handle dot position (linearly proportional to magnitude)
  const px = (value.r - 0.5 * value.g - 0.5 * value.b) * 1.9;
  const py = ((Math.sqrt(3) / 2) * (value.g - value.b)) * 1.9;
  const mag = Math.hypot(px, py);
  const norm = mag > 1 ? 1 / mag : 1;
  const dotX = px * norm * 24;
  const dotY = py * norm * 24;
  const offsetMag = Math.min(1, mag) * 0.35;
  const isOffset = isRgbOffset(value);
  const ariaValueNow = getColorWheelAriaValueNow(value);
  const ariaValueText = formatColorWheelValueText(value);

  return (
    <div
      role="group"
      aria-label={`${label} color wheel`}
      className="flex min-w-0 flex-col items-center gap-1.5"
    >
      <div className="flex w-full flex-wrap items-center justify-between gap-1 px-0.5">
        <span className="text-3xs font-semibold tracking-[0.14em] text-areia/70">
          {label}
        </span>
        <CompactTabButton
          shape="rounded"
          disabled={!isOffset}
          onClick={(e) => {
            scheduleFocusHandoff([() => wheelRef.current], {
              removedControl: e.currentTarget,
              deferUntilRemoved: true,
            });
            resetWheel();
          }}
          aria-label={`Reset ${label} color wheel`}
          className="px-1 text-4xs font-medium text-areia/65 hover:bg-areia/10 hover:text-areia focus-visible:outline-2 focus-visible:outline-laranja-criacao disabled:cursor-default disabled:opacity-30"
        >
          Reset
        </CompactTabButton>
      </div>

      <span id={hintId} className="sr-only">
        Drag to grade. Use Arrow keys to nudge hue, Page Up or Page Down to adjust luminance, and Home, 0, Backspace, or double-click to reset.
      </span>

      <div
        ref={wheelRef}
        role="slider"
        aria-roledescription="2D color wheel"
        tabIndex={0}
        aria-label={`${label} color wheel pad`}
        aria-valuemin={0}
        aria-valuemax={COLOR_WHEEL_MAX}
        aria-valuenow={ariaValueNow}
        aria-valuetext={ariaValueText}
        aria-describedby={hintId}
        onDoubleClick={(e) => {
          e.stopPropagation();
          resetWheel();
        }}
        onKeyDown={(e) => {
          const result = stepColorWheelByKey(latestRef.current, e.key);
          if (!result) return;
          e.preventDefault();
          e.stopPropagation();
          setDrafts({});
          latestRef.current = result.next;
          onChange(result.next);
          if (result.immediateCommit) {
            clearPendingCommit();
            onCommit?.(result.next);
          } else {
            scheduleCommit(result.next);
          }
          announce(
            formatColorWheelAnnouncement(label, result.next, {
              reset: result.immediateCommit,
            }),
            "polite",
          );
        }}
        onPointerDown={(e) => {
          if (e.button !== 0) return;
          if (e.detail >= 2) return; // Avoid emitting drag ops before double-click reset
          draggingRef.current = true;
          draggedRef.current = false;
          e.currentTarget.setPointerCapture(e.pointerId);
          updateFromPointer(e.clientX, e.clientY);
          draggedRef.current = true;
        }}
        onPointerMove={(e) => {
          if (draggingRef.current && e.buttons === 1) {
            draggedRef.current = true;
            updateFromPointer(e.clientX, e.clientY, true);
          }
        }}
        onPointerUp={(e) => {
          if (!draggingRef.current) return;
          draggingRef.current = false;
          if (e.currentTarget.hasPointerCapture(e.pointerId)) {
            e.currentTarget.releasePointerCapture(e.pointerId);
          }
          const flushed = previewCoalescerRef.current?.flush();
          if (flushed) {
            latestRef.current = flushed;
          }
          if (draggedRef.current) {
            draggedRef.current = false;
            onCommit?.(latestRef.current);
            announce(formatColorWheelAnnouncement(label, latestRef.current), "polite");
          }
        }}
        onPointerCancel={() => {
          previewCoalescerRef.current?.cancel();
          draggingRef.current = false;
          draggedRef.current = false;
        }}
        title="Drag to grade · Arrow/Page keys to nudge · Home or double-click to reset"
        className="relative h-16 w-16 cursor-crosshair select-none rounded-full border border-border-control shadow-[inset_0_2px_12px_rgba(0,0,0,0.88)] focus-visible:outline-2 focus-visible:outline-laranja-criacao xl:h-[70px] xl:w-[70px]"
        style={{
          background:
            "radial-gradient(circle at center, rgba(8,4,4,0.88) 0%, rgba(16,10,10,0.68) 46%, rgba(8,4,4,0.12) 100%), conic-gradient(from 90deg, #ff4d4d 0deg, #f7b733 60deg, #34d399 120deg, #38bdf8 180deg, #60a5fa 240deg, #a78bfa 300deg, #ff4d4d 360deg)",
        }}
      >
        <div className="pointer-events-none absolute inset-[6px] rounded-full border border-areia/10" />
        <div className="pointer-events-none absolute inset-[16px] rounded-full border border-areia/[0.06]" />
        <div className="pointer-events-none absolute top-1/2 right-2.5 left-2.5 h-px -translate-y-1/2 bg-areia/12" />
        <div className="pointer-events-none absolute top-2.5 bottom-2.5 left-1/2 w-px -translate-x-1/2 bg-areia/12" />
        <div
          className={`pointer-events-none absolute top-1/2 left-1/2 rounded-full border border-areia bg-laranja-criacao shadow-[0_0_8px_rgba(240,90,0,0.9)] ${
            isOffset ? "h-3 w-3" : "h-2.5 w-2.5"
          }`}
          style={{
            transform: `translate(calc(-50% + ${dotX.toFixed(1)}px), calc(-50% + ${dotY.toFixed(1)}px))`,
          }}
        />
      </div>
      <span
        className={`tabular-nums text-3xs leading-none ${
          isOffset ? "font-medium text-amarelo-ideias" : "text-text-muted"
        }`}
      >
        {offsetMag.toFixed(2)}
      </span>

      <div className="w-full space-y-0.5">
        {CHANNELS.map(({ key, short, name, tint }) => {
          const inputId = `${idPrefix}-${key}`;
          const displayValue = drafts[key] ?? value[key].toFixed(2);
          return (
            <div key={key} className="flex items-center gap-1">
              <label
                htmlFor={inputId}
                className={`w-3 shrink-0 text-left text-3xs font-semibold ${tint}`}
              >
                {short}
              </label>
              <SolarNumericInput
                id={inputId}
                density="compact"
                step="0.01"
                min={COLOR_WHEEL_MIN}
                max={COLOR_WHEEL_MAX}
                aria-label={`${label} ${name}`}
                value={displayValue}
                onChange={(e) => {
                  const raw = e.target.value;
                  setDrafts((prev) => ({ ...prev, [key]: raw }));
                  const parsed = parseRgbChannelInput(raw);
                  if (parsed === null) return;
                  const next: RgbTriplet = {
                    ...latestRef.current,
                    [key]: parsed,
                  };
                  latestRef.current = next;
                  onChange(next);
                  scheduleCommit(next);
                }}
                onBlur={() => {
                  setDrafts((prev) => {
                    if (!(key in prev)) return prev;
                    const nextDrafts = { ...prev };
                    delete nextDrafts[key];
                    return nextDrafts;
                  });
                  if (keyCommitTimerRef.current) {
                    clearPendingCommit();
                    onCommit?.(latestRef.current);
                  }
                }}
                onKeyDown={(e) => {
                  if (e.key === "Enter") {
                    setDrafts((prev) => {
                      if (!(key in prev)) return prev;
                      const nextDrafts = { ...prev };
                      delete nextDrafts[key];
                      return nextDrafts;
                    });
                    clearPendingCommit();
                    onCommit?.(latestRef.current);
                  }
                }}
              />
            </div>
          );
        })}
      </div>
    </div>
  );
}
