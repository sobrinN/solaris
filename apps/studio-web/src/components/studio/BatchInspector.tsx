import { useState } from "react";
import { AlignStartVertical, Lock, Minimize2, X } from "lucide-react";
import type { TimelineCommand } from "@solaris/engine-client";
import {
  buildAudioFieldBatch,
  buildCaptionStyleBatch,
  buildTransformFieldBatch,
  mixedValue,
  summarizeSelection,
  type AudioField,
  type TransformField,
} from "../../lib/batchInspector";
import { CAPTION_PRESETS, SLIDER_COMMIT_KEYS } from "../../lib/inspectorConstants";
import {
  buildAlignStartsBatch,
  buildCloseGapsBatch,
  buildNudgeBatch,
  lockedClipCount,
  type SelectedClip,
} from "../../lib/timelineSelection";
import { SolarPane, SolarSection } from "../ui/SolarPane";
import { SolarToggleButton, SolarToggleGroup } from "../ui/SolarToggleGroup";

interface BatchInspectorProps {
  selection: SelectedClip[];
  onApplyBatch: (command: TimelineCommand, lockedSkipped?: number) => void;
  onClearSelection: () => void;
}

const NUDGE_STEPS: Array<{ delta: number; label: string }> = [
  { delta: -1, label: "−1s" },
  { delta: -0.1, label: "−0.1s" },
  { delta: 0.1, label: "+0.1s" },
  { delta: 1, label: "+1s" },
];

export function BatchInspector({
  selection,
  onApplyBatch,
  onClearSelection,
}: BatchInspectorProps) {
  const [transformDrafts, setTransformDrafts] = useState<Partial<Record<TransformField, number>>>(
    {},
  );
  const [audioDrafts, setAudioDrafts] = useState<Partial<Record<AudioField, number>>>({});
  const [captionColorDraft, setCaptionColorDraft] = useState<string | null>(null);

  const summary = summarizeSelection(selection);
  const lockedCount = lockedClipCount(selection);

  const audioClips = selection.filter((entry) => entry.clip.payload.kind === "media");
  const captionClips = selection.filter((entry) => entry.clip.payload.kind === "caption");

  const dispatchBatch = (cmd: TimelineCommand | null) => {
    if (!cmd) return;
    onApplyBatch(cmd, lockedCount);
  };

  const commitTransformField = (field: TransformField, value: number) => {
    setTransformDrafts((prev) => {
      const next = { ...prev };
      delete next[field];
      return next;
    });
    dispatchBatch(buildTransformFieldBatch(selection, field, value));
  };

  const commitAudioField = (field: AudioField, value: number) => {
    setAudioDrafts((prev) => {
      const next = { ...prev };
      delete next[field];
      return next;
    });
    dispatchBatch(buildAudioFieldBatch(selection, field, value));
  };

  const captionPresetMixed = mixedValue(
    captionClips.map((entry) =>
      entry.clip.payload.kind === "caption" ? entry.clip.payload.caption.preset : "minimal",
    ),
  );
  const captionColorMixed = mixedValue(
    captionClips.map((entry) =>
      entry.clip.payload.kind === "caption" ? entry.clip.payload.caption.highlight_color : "#F7B733",
    ),
  );

  const effectiveCaptionColor =
    captionColorDraft ??
    (captionColorMixed.value && /^#[0-9a-fA-F]{6}$/.test(captionColorMixed.value)
      ? captionColorMixed.value
      : "#F7B733");

  return (
    <SolarPane
      as="aside"
      aria-label="Batch clip inspector"
      className="solaris-panel flex h-full flex-col overflow-hidden rounded-xl text-xs"
    >
      {/* Header (h-9) */}
      <div className="flex h-9 shrink-0 items-center justify-between gap-2 border-b border-areia/[0.08] px-2.5">
        <div className="flex min-w-0 items-center gap-2">
          <h2 className="text-2xs font-semibold uppercase tracking-[0.14em] text-amarelo-ideias">
            Batch Edit
          </h2>
          <span className="truncate tabular-nums text-2xs text-areia/65">
            {summary.clipCount} clips · {summary.trackCount}{" "}
            {summary.trackCount === 1 ? "track" : "tracks"} · {summary.durationSec.toFixed(1)}s
          </span>
        </div>
        <button
          type="button"
          onClick={onClearSelection}
          aria-label="Clear selection"
          title="Clear selection (Escape)"
          className="grid h-6 w-6 shrink-0 place-items-center rounded-full border border-areia/14 text-areia/70 hover:bg-accent hover:text-areia"
        >
          <X className="h-3 w-3" />
        </button>
      </div>

      <div className="solaris-scroll flex min-h-0 flex-1 flex-col gap-2.5 overflow-y-auto p-2.5">

      {lockedCount > 0 && (
        <div className="flex items-center gap-1.5 rounded-lg border border-amarelo-ideias/30 bg-amarelo-ideias/10 px-2.5 py-1.5 text-2xs text-areia/85">
          <Lock className="h-3 w-3 shrink-0 text-amarelo-ideias" />
          <span>
            {lockedCount} locked {lockedCount === 1 ? "clip" : "clips"} will stay unchanged.
          </span>
        </div>
      )}

      {/* Timing */}
      <SolarSection
        title="Timing"
        titleClassName="text-2xs font-semibold uppercase tracking-[0.14em] text-areia/60"
        className="space-y-2 rounded-xl border border-areia/12 bg-void/70 p-2.5"
      >
        <div className="grid grid-cols-4 gap-1">
          {NUDGE_STEPS.map(({ delta, label }) => (
            <button
              key={label}
              type="button"
              onClick={() => dispatchBatch(buildNudgeBatch(selection, delta))}
              className="tabular-nums rounded-lg border border-areia/14 bg-carbono px-1.5 py-1 text-2xs text-areia/85 transition-colors hover:border-laranja-criacao/55 hover:bg-accent motion-reduce:transition-none"
            >
              {label}
            </button>
          ))}
        </div>
        <div className="grid grid-cols-2 gap-1.5 pt-0.5">
          <button
            type="button"
            onClick={() => dispatchBatch(buildAlignStartsBatch(selection))}
            className="flex items-center justify-center gap-1 rounded-lg border border-areia/14 bg-carbono px-2 py-1.5 text-2xs text-areia/85 transition-colors hover:border-amarelo-ideias/55 hover:bg-accent motion-reduce:transition-none"
          >
            <AlignStartVertical className="h-3 w-3 text-amarelo-ideias" />
            <span>Align starts</span>
          </button>
          <button
            type="button"
            onClick={() => dispatchBatch(buildCloseGapsBatch(selection))}
            className="flex items-center justify-center gap-1 rounded-lg border border-areia/14 bg-carbono px-2 py-1.5 text-2xs text-areia/85 transition-colors hover:border-laranja-criacao/55 hover:bg-accent motion-reduce:transition-none"
          >
            <Minimize2 className="h-3 w-3 text-laranja-criacao" />
            <span>Close gaps</span>
          </button>
        </div>
      </SolarSection>

      {/* Transform2D */}
      <SolarSection
        title="Transform2D"
        titleClassName="text-2xs font-semibold uppercase tracking-[0.14em] text-areia/60"
        className="space-y-2 rounded-xl border border-areia/12 bg-void/70 p-2.5"
      >
        <div className="grid grid-cols-2 gap-1.5 text-2xs">
          {(
            [
              ["x", "Pos X", -0.5, 0.5, 0.02, 0],
              ["y", "Pos Y", -0.5, 0.5, 0.02, 0],
              ["scale", "Scale", 0.2, 2.5, 0.02, 1],
              ["rotation_deg", "Rot °", -180, 180, 1, 0],
              ["opacity", "Opacity", 0, 1, 0.02, 1],
            ] as const
          ).map(([field, label, min, max, step, fallback]) => {
            const state = mixedValue(selection.map((entry) => entry.clip.transform[field]));
            const draft = transformDrafts[field];
            const numericVal = draft ?? state.value ?? fallback;
            const displayLabel =
              draft !== undefined
                ? field === "rotation_deg"
                  ? `${Math.round(draft)}°`
                  : draft.toFixed(2)
                : state.mixed
                  ? "Mixed"
                  : state.value !== null
                    ? field === "rotation_deg"
                      ? `${Math.round(state.value)}°`
                      : state.value.toFixed(2)
                    : "—";

            return (
              <label key={field} className="flex flex-col gap-0.5">
                <div className="flex justify-between text-areia/55">
                  <span>{label}</span>
                  <span
                    className={`tabular-nums ${
                      state.mixed && draft === undefined ? "text-amarelo-ideias/80" : "text-areia/80"
                    }`}
                  >
                    {displayLabel}
                  </span>
                </div>
                <input
                  type="range"
                  aria-label={`Batch ${label}`}
                  min={min}
                  max={max}
                  step={step}
                  value={Math.max(min, Math.min(max, numericVal))}
                  onChange={(e) => {
                    const val = parseFloat(e.target.value);
                    if (!Number.isFinite(val)) return;
                    setTransformDrafts((prev) => ({ ...prev, [field]: val }));
                  }}
                  onPointerUp={(e) => {
                    const val = parseFloat(e.currentTarget.value);
                    if (Number.isFinite(val)) commitTransformField(field, val);
                  }}
                  onKeyUp={(e) => {
                    if (!SLIDER_COMMIT_KEYS.has(e.key)) return;
                    const val = parseFloat(e.currentTarget.value);
                    if (Number.isFinite(val)) commitTransformField(field, val);
                  }}
                  onBlur={() => {
                    if (draft !== undefined) commitTransformField(field, draft);
                  }}
                  className="solaris-slider w-full cursor-pointer"
                />
              </label>
            );
          })}
        </div>
      </SolarSection>

      {/* Audio (media clips only) */}
      {audioClips.length > 0 && (
        <SolarSection
          title="Audio"
          headerClassName="flex items-center justify-between text-2xs font-semibold uppercase tracking-[0.14em] text-track-a1"
          actions={
            <span className="tabular-nums font-normal normal-case text-areia/55">
              {audioClips.length} {audioClips.length === 1 ? "clip" : "clips"}
            </span>
          }
          className="space-y-2 rounded-xl border border-track-a1/30 bg-void/70 p-2.5"
        >
          <div className="space-y-0 text-2xs">
            {(
              [
                ["gain_db", "Gain dB", -48, 12, 0.5, 0],
                ["fade_in_sec", "Fade In", 0, 3, 0.05, 0],
                ["fade_out_sec", "Fade Out", 0, 3, 0.05, 0],
              ] as const
            ).map(([field, label, min, max, step, fallback]) => {
              const state = mixedValue(audioClips.map((entry) => entry.clip.audio[field]));
              const draft = audioDrafts[field];
              const numericVal = draft ?? state.value ?? fallback;
              const displayLabel =
                draft !== undefined
                  ? draft.toFixed(1)
                  : state.mixed
                    ? "Mixed"
                    : state.value !== null
                      ? state.value.toFixed(1)
                      : "—";

              return (
                <label key={field} className="flex items-center gap-2">
                  <span className="w-14 text-areia/60">{label}</span>
                  <input
                    type="range"
                    aria-label={`Batch ${label}`}
                    min={min}
                    max={max}
                    step={step}
                    value={Math.max(min, Math.min(max, numericVal))}
                    onChange={(e) => {
                      const val = parseFloat(e.target.value);
                      if (!Number.isFinite(val)) return;
                      setAudioDrafts((prev) => ({ ...prev, [field]: val }));
                    }}
                    onPointerUp={(e) => {
                      const val = parseFloat(e.currentTarget.value);
                      if (Number.isFinite(val)) commitAudioField(field, val);
                    }}
                    onKeyUp={(e) => {
                      if (!SLIDER_COMMIT_KEYS.has(e.key)) return;
                      const val = parseFloat(e.currentTarget.value);
                      if (Number.isFinite(val)) commitAudioField(field, val);
                    }}
                    onBlur={() => {
                      if (draft !== undefined) commitAudioField(field, draft);
                    }}
                    className="solaris-slider solaris-slider--gold flex-1 cursor-pointer"
                  />
                  <span
                    className={`w-10 text-right tabular-nums ${
                      state.mixed && draft === undefined ? "text-amarelo-ideias/80" : "text-areia/80"
                    }`}
                  >
                    {displayLabel}
                  </span>
                </label>
              );
            })}
          </div>
        </SolarSection>
      )}

      {/* Captions (caption clips only) */}
      {captionClips.length > 0 && (
        <SolarSection
          title={`Captions (${captionClips.length})`}
          headerClassName="flex items-center justify-between"
          titleClassName="text-2xs font-semibold uppercase tracking-[0.14em] text-track-t1"
          actions={
            <label className="flex items-center gap-1.5 text-2xs text-areia/65">
              {captionColorMixed.mixed && !captionColorDraft && (
                <span className="text-amarelo-ideias/80">Mixed</span>
              )}
              <input
                type="color"
                aria-label="Batch caption highlight color"
                title="Highlight color"
                value={effectiveCaptionColor}
                onChange={(e) => {
                  const nextColor = e.target.value;
                  setCaptionColorDraft(nextColor);
                  dispatchBatch(
                    buildCaptionStyleBatch(selection, { highlight_color: nextColor }),
                  );
                }}
                onBlur={() => setCaptionColorDraft(null)}
                className="solaris-target-24 h-6 w-6 cursor-pointer rounded border-0 bg-transparent p-0.5"
              />
            </label>
          }
          className="space-y-2 rounded-xl border border-track-t1/35 bg-void/70 p-2.5"
        >
          <SolarToggleGroup label="Batch caption style presets" className="grid grid-cols-2 gap-1.5">
            {CAPTION_PRESETS.map((preset) => {
              const active = !captionPresetMixed.mixed && captionPresetMixed.value === preset.id;
              return (
                <SolarToggleButton
                  key={preset.id}
                  active={active}
                  onClick={() =>
                    dispatchBatch(buildCaptionStyleBatch(selection, { preset: preset.id }))
                  }
                  className={`rounded-xl border px-2.5 py-1.5 text-left text-caption transition-colors motion-reduce:transition-none ${
                    active
                      ? "border-amarelo-ideias/60 bg-accent text-areia"
                      : "border-areia/10 bg-carbono/80 text-areia/75 hover:bg-accent"
                  }`}
                >
                  {preset.label}
                </SolarToggleButton>
              );
            })}
          </SolarToggleGroup>
        </SolarSection>
      )}
      </div>
    </SolarPane>
  );
}
