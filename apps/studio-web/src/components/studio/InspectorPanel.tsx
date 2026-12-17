import { memo, useEffect, useId, useMemo, useRef, useState } from "react";
import { AlertTriangle, Captions, Loader2, Lock, Plus, RotateCcw, Volume2, VolumeX } from "lucide-react";
import type {
  AudioSettings,
  CaptionBlock,
  CaptionPreset,
  Clip,
  ColorGrade,
  GfxLintFinding,
  MediaKind,
  SolarisEngineClient,
  SpeedRampPreset,
  TimelineCommand,
  Track,
  Transform2D,
  TransitionKind,
  TransitionSpec,
} from "@solaris/engine-client";
import { extractPropFields } from "@solaris/gfx-runtime/schema";
import {
  applyColorLook,
  COLOR_LOOK_PRESETS,
  matchingColorLookId,
  resolveEffectiveColorGrade,
  sliderTrackGradient,
} from "../../lib/colorLooks";
import {
  CAPTION_PRESETS,
  getCaptionFontOptions,
  resolveCaptionFontForPreset,
  resolveSelectedCaptionFont,
  SLIDER_COMMIT_KEYS,
} from "../../lib/inspectorConstants";
import type { SelectedClip } from "../../lib/timelineSelection";
import { clampClipTimingEdit } from "../../lib/timelineKeyboard";
import {
  restoreFocusAfterRemoval,
  shouldTransferFocusAfterRemoval,
} from "../../lib/focusManagement";
import { useRemovalFocusHandoff } from "../../lib/useRemovalFocusHandoff";
import { CompactIconButton } from "../ui/CompactIconButton";
import { CompactTabButton } from "../ui/CompactTabButton";
import { BatchInspector } from "./BatchInspector";
import { ColorWheelControl } from "./ColorWheelControl";
import { SolarField } from "../ui/SolarField";
import { SolarSelect } from "../ui/SolarSelect";
import { SolarTab, SolarTabList, SolarTabPanel, SolarTabs } from "../ui/SolarTabs";
import { SolarToggleButton, SolarToggleGroup } from "../ui/SolarToggleGroup";
import { buildReassignTrackOptions } from "../../lib/targetTracks";

interface InspectorPanelProps {
  client: SolarisEngineClient;
  grade: ColorGrade;
  gradeTargetLabel?: string;
  hasBrandLut: boolean;
  onPreviewGrade: (next: ColorGrade) => void;
  onCommitGrade: (next: ColorGrade) => void;
  selectedClip: { trackId: string; clip: Clip } | null;
  selectedClips?: SelectedClip[];
  onApplyBatchCommand?: (command: TimelineCommand, lockedSkipped?: number) => void;
  onClearSelection?: () => void;
  activeCaptionPreset?: CaptionPreset | null;
  activeCaptionFont?: string | null;
  activeCaptionHighlightColor?: string | null;
  activeCaptionTrackId?: string;
  onUpdateGfxProps: (
    trackId: string,
    clipId: string,
    props: Record<string, unknown>,
  ) => void;
  onUpdateClipTransform?: (
    trackId: string,
    clipId: string,
    transform: Transform2D,
  ) => void;
  onUpdateClipAudio?: (
    trackId: string,
    clipId: string,
    audio: AudioSettings,
  ) => void;
  onUpdateClipTransition?: (
    trackId: string,
    clipId: string,
    transitionIn: TransitionSpec | null,
  ) => void;
  onUpdateClipSpeed?: (
    trackId: string,
    clipId: string,
    playbackRate: number | null,
    speedRamp: SpeedRampPreset | null,
  ) => void;
  onTrimOrMoveClip?: (
    trackId: string,
    clipId: string,
    patch: {
      new_start_sec?: number;
      new_duration_sec?: number;
      new_source_in_sec?: number;
    },
  ) => void;
  selectedClipLocked?: boolean;
  selectedMediaDurationSec?: number | null;
  tracks?: Track[];
  onReassignClipTrack?: (
    fromTrackId: string,
    clipId: string,
    toTrackId: string,
  ) => void;
  onUpdateCaptionClip?: (
    trackId: string,
    clipId: string,
    caption: CaptionBlock,
  ) => void;
  onUpdateCaptionPreset?: (preset: CaptionPreset) => void;
  onApplyStyleToAllCaptions?: (style: {
    preset?: CaptionPreset;
    font_family?: string;
    highlight_color?: string;
  }) => void;
  onAutoCaptions?: (preset: CaptionPreset) => Promise<void>;
  autoCaptionsBusy?: boolean;
  onAddFxGradeClip?: () => void;
  selectedMediaKind?: MediaKind | null;
  swarmRoleCounts: Record<string, number>;
}

const TRANSITION_KINDS: Array<{ id: TransitionKind; label: string }> = [
  { id: "crossfade", label: "Crossfade" },
  { id: "wipe_left", label: "Wipe Left" },
  { id: "wipe_right", label: "Wipe Right" },
  { id: "dip_black", label: "Dip to Black" },
  { id: "zoom_in", label: "Zoom In" },
];

const SPEED_QUICK_RATES = [0.5, 1, 1.5, 2] as const;

const SPEED_RAMPS: Array<{ id: SpeedRampPreset; label: string }> = [
  { id: "uniform", label: "Uniform" },
  { id: "ease_in", label: "Ease In" },
  { id: "ease_out", label: "Ease Out" },
  { id: "pulse", label: "Pulse" },
];

const TIMING_STEP_DELTAS: Array<{ delta: number; label: string }> = [
  { delta: -1, label: "−1s" },
  { delta: -0.1, label: "−0.1s" },
  { delta: 0.1, label: "+0.1s" },
  { delta: 1, label: "+1s" },
];

type TimingField = "start" | "duration" | "source_in";

const TIMING_FIELD_LABELS: Record<TimingField, string> = {
  start: "Start",
  duration: "Duration",
  source_in: "Trim In",
};

export const InspectorPanel = memo(function InspectorPanel({
  client,
  grade,
  gradeTargetLabel = "Master Grade",
  hasBrandLut,
  onPreviewGrade,
  onCommitGrade,
  selectedClip,
  selectedClips,
  onApplyBatchCommand,
  onClearSelection,
  activeCaptionPreset,
  activeCaptionFont,
  activeCaptionHighlightColor,
  activeCaptionTrackId = "t1",
  onUpdateGfxProps,
  onUpdateClipTransform,
  onUpdateClipAudio,
  onUpdateClipTransition,
  onUpdateClipSpeed,
  onTrimOrMoveClip,
  selectedClipLocked = false,
  selectedMediaDurationSec = null,
  tracks,
  onReassignClipTrack,
  onUpdateCaptionClip,
  onUpdateCaptionPreset,
  onApplyStyleToAllCaptions,
  onAutoCaptions,
  autoCaptionsBusy = false,
  onAddFxGradeClip,
  selectedMediaKind = null,
  swarmRoleCounts,
}: InspectorPanelProps) {
  const [captionPreset, setCaptionPreset] = useState<CaptionPreset>(
    activeCaptionPreset ?? "neon_glow",
  );
  const [inspectorTab, setInspectorTab] = useState<"color" | "captions" | "clip">("color");
  const [localProps, setLocalProps] = useState<Record<string, unknown>>({});
  const [captionTextDraft, setCaptionTextDraft] = useState("");
  const [captionFontDraft, setCaptionFontDraft] = useState<string>(() =>
    resolveSelectedCaptionFont(activeCaptionFont, activeCaptionPreset),
  );
  const [captionColorDraft, setCaptionColorDraft] = useState("#F7B733");
  const colorSliderIdPrefix = useId();
  const [transformDraft, setTransformDraft] = useState<Transform2D | null>(null);
  const [audioDraft, setAudioDraft] = useState<AudioSettings | null>(null);
  const [transitionDurDraft, setTransitionDurDraft] = useState<number | null>(null);
  const [speedDraft, setSpeedDraft] = useState<number | null>(null);
  const [timingDrafts, setTimingDrafts] = useState<{
    start: string;
    duration: string;
    source_in: string;
  }>({ start: "0.00", duration: "0.00", source_in: "0.00" });
  const [activeTimingField, setActiveTimingField] = useState<TimingField>("start");
  const editingTimingFieldRef = useRef<TimingField | null>(null);
  const propDebounceRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const captionColorDebounceRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const lastPropsClipIdRef = useRef<string | null>(null);
  const editingPropsRef = useRef(false);
  const editingTransformRef = useRef(false);
  const editingAudioRef = useRef(false);
  const editingTransDurRef = useRef(false);
  const editingSpeedRef = useRef(false);
  const captionTextareaFocusedRef = useRef(false);

  const selectedGfx =
    selectedClip?.clip.payload.kind === "gfx" ? selectedClip.clip.payload.gfx : null;
  const selectedCaption =
    selectedClip?.clip.payload.kind === "caption"
      ? selectedClip.clip.payload.caption
      : null;
  const captionTrackCode = (
    (selectedCaption ? selectedClip?.trackId : activeCaptionTrackId) ?? "t1"
  ).toUpperCase();

  const captionWordsSig = selectedCaption
    ? selectedCaption.words.map((w) => `${w.text}:${w.start_sec}:${w.end_sec}`).join("|")
    : "";

  // Clear pending debounce timers on unmount
  useEffect(() => {
    return () => {
      if (propDebounceRef.current) clearTimeout(propDebounceRef.current);
      if (captionColorDebounceRef.current) clearTimeout(captionColorDebounceRef.current);
    };
  }, []);

  // Avoid mid-keystroke/mid-drag resets while syncing external agent edits or Cmd+Z
  useEffect(() => {
    const cid = selectedClip?.clip.id ?? null;
    if (cid !== lastPropsClipIdRef.current) {
      if (propDebounceRef.current) {
        clearTimeout(propDebounceRef.current);
        propDebounceRef.current = null;
      }
      if (captionColorDebounceRef.current) {
        clearTimeout(captionColorDebounceRef.current);
        captionColorDebounceRef.current = null;
      }
      lastPropsClipIdRef.current = cid;
      editingPropsRef.current = false;
      editingTransformRef.current = false;
      editingAudioRef.current = false;
      editingTransDurRef.current = false;
      editingSpeedRef.current = false;
      captionTextareaFocusedRef.current = false;
      setLocalProps(selectedGfx?.props ?? {});
      setTransformDraft(selectedClip?.clip.transform ?? null);
      setAudioDraft(selectedClip?.clip.audio ?? null);
      setTransitionDurDraft(selectedClip?.clip.transition_in?.duration_sec ?? null);
      setSpeedDraft(selectedClip?.clip.playback_rate ?? null);
      editingTimingFieldRef.current = null;
      setActiveTimingField("start");
      setTimingDrafts({
        start: (selectedClip?.clip.start_sec ?? 0).toFixed(2),
        duration: (selectedClip?.clip.duration_sec ?? 0).toFixed(2),
        source_in: (selectedClip?.clip.source_in_sec ?? 0).toFixed(2),
      });
      if (selectedCaption) {
        setCaptionTextDraft(
          selectedCaption.words.map((w) => w.text).join(" ") ||
            selectedClip?.clip.label ||
            "",
        );
        setCaptionColorDraft(
          /^#[0-9a-fA-F]{6}$/.test(selectedCaption.highlight_color)
            ? selectedCaption.highlight_color
            : "#F7B733",
        );
      } else {
        setCaptionTextDraft("");
        setCaptionColorDraft("#F7B733");
      }
      return;
    }
    if (!editingPropsRef.current && selectedGfx) {
      setLocalProps(selectedGfx.props ?? {});
    }
    if (!editingTransformRef.current && selectedClip) {
      setTransformDraft(selectedClip.clip.transform);
    }
    if (!editingAudioRef.current && selectedClip) {
      setAudioDraft(selectedClip.clip.audio);
    }
    if (!editingTransDurRef.current && selectedClip) {
      setTransitionDurDraft(selectedClip.clip.transition_in?.duration_sec ?? null);
    }
    if (!editingSpeedRef.current && selectedClip) {
      setSpeedDraft(selectedClip.clip.playback_rate ?? null);
    }
    if (selectedClip) {
      setTimingDrafts((prev) => ({
        start:
          editingTimingFieldRef.current === "start"
            ? prev.start
            : selectedClip.clip.start_sec.toFixed(2),
        duration:
          editingTimingFieldRef.current === "duration"
            ? prev.duration
            : selectedClip.clip.duration_sec.toFixed(2),
        source_in:
          editingTimingFieldRef.current === "source_in"
            ? prev.source_in
            : selectedClip.clip.source_in_sec.toFixed(2),
      }));
    }
    if (!captionTextareaFocusedRef.current && selectedCaption) {
      setCaptionTextDraft(
        selectedCaption.words.map((w) => w.text).join(" ") ||
          selectedClip?.clip.label ||
          "",
      );
    }
    if (!captionColorDebounceRef.current && selectedCaption) {
      setCaptionColorDraft(
        /^#[0-9a-fA-F]{6}$/.test(selectedCaption.highlight_color)
          ? selectedCaption.highlight_color
          : "#F7B733",
      );
    }
  }, [
    selectedClip?.clip.id,
    selectedClip?.clip.label,
    selectedClip?.clip.start_sec,
    selectedClip?.clip.duration_sec,
    selectedClip?.clip.source_in_sec,
    selectedClip?.clip.transform,
    selectedClip?.clip.audio,
    selectedClip?.clip.transition_in,
    selectedClip?.clip.playback_rate,
    selectedGfx,
    selectedCaption,
    captionWordsSig,
  ]);

  useEffect(() => {
    if (selectedCaption) {
      setCaptionPreset(selectedCaption.preset);
      setCaptionFontDraft(
        resolveSelectedCaptionFont(selectedCaption.font_family, selectedCaption.preset),
      );
    } else if (
      activeCaptionPreset == null &&
      activeCaptionFont == null &&
      activeCaptionHighlightColor == null
    ) {
      setCaptionPreset("neon_glow");
      setCaptionFontDraft("Sora");
      setCaptionColorDraft("#F7B733");
    } else {
      if (activeCaptionPreset) {
        setCaptionPreset(activeCaptionPreset);
      }
      if (activeCaptionFont != null || activeCaptionPreset != null) {
        setCaptionFontDraft(
          resolveSelectedCaptionFont(activeCaptionFont, activeCaptionPreset),
        );
      }
      if (
        activeCaptionHighlightColor &&
        /^#[0-9a-fA-F]{6}$/.test(activeCaptionHighlightColor)
      ) {
        setCaptionColorDraft(activeCaptionHighlightColor);
      }
    }
  }, [activeCaptionFont, activeCaptionHighlightColor, activeCaptionPreset, selectedCaption]);

  const gfxFields = selectedGfx ? extractPropFields({}, localProps) : [];
  const selectedGfxHtml = selectedGfx?.inline_html ?? null;

  const [gfxLintIssues, setGfxLintIssues] = useState<GfxLintFinding[]>(() => {
    if (!selectedGfxHtml) return [];
    const cached = client.getCachedGfxLint(selectedGfxHtml);
    return cached
      ? cached.findings.filter((issue) => issue.code !== "missing-brand-tokens")
      : [];
  });

  useEffect(() => {
    if (!selectedGfxHtml) {
      setGfxLintIssues([]);
      return;
    }
    const cached = client.getCachedGfxLint(selectedGfxHtml);
    if (cached) {
      // Omit the advisory brand-token hint on bespoke inline scenes so custom-palette
      // prompts don't show a false-positive warning in the Clip Inspector.
      setGfxLintIssues(
        cached.findings.filter((issue) => issue.code !== "missing-brand-tokens"),
      );
      return;
    }

    let cancelled = false;
    setGfxLintIssues([]);
    void client
      .lintGfxHtml(selectedGfxHtml)
      .then((report) => {
        if (cancelled) return;
        setGfxLintIssues(
          report.findings.filter((issue) => issue.code !== "missing-brand-tokens"),
        );
      })
      .catch(() => {
        if (cancelled) return;
        setGfxLintIssues([]);
      });
    return () => {
      cancelled = true;
    };
  }, [client, selectedGfxHtml]);

  const handlePropChange = (key: string, nextVal: unknown) => {
    if (!selectedClip || !selectedGfx) return;
    editingPropsRef.current = true;
    const updated = { ...localProps, [key]: nextVal };
    setLocalProps(updated);
    if (propDebounceRef.current) clearTimeout(propDebounceRef.current);
    const tid = selectedClip.trackId;
    const cid = selectedClip.clip.id;
    propDebounceRef.current = setTimeout(() => {
      editingPropsRef.current = false;
      onUpdateGfxProps(tid, cid, updated);
    }, 240);
  };

  const commitCaptionText = () => {
    if (!selectedClip || !selectedCaption || !onUpdateCaptionClip) return;
    const tokens = captionTextDraft
      .trim()
      .split(/\s+/)
      .filter(Boolean);
    if (tokens.length === 0) return;
    const words =
      tokens.length === selectedCaption.words.length
        ? selectedCaption.words.map((orig, idx) => ({
            ...orig,
            text: tokens[idx],
          }))
        : (() => {
            const start = selectedClip.clip.start_sec;
            const dur = Math.max(0.25, selectedClip.clip.duration_sec);
            const step = dur / tokens.length;
            return tokens.map((text, idx) => ({
              text,
              start_sec: Number((start + idx * step).toFixed(3)),
              end_sec: Number((start + (idx + 1) * step).toFixed(3)),
            }));
          })();
    onUpdateCaptionClip(selectedClip.trackId, selectedClip.clip.id, {
      ...selectedCaption,
      words,
    });
  };

  const handleCaptionColorChange = (nextColor: string) => {
    if (!selectedClip || !selectedCaption || !onUpdateCaptionClip) return;
    setCaptionColorDraft(nextColor);
    if (captionColorDebounceRef.current) {
      clearTimeout(captionColorDebounceRef.current);
    }
    const tid = selectedClip.trackId;
    const cid = selectedClip.clip.id;
    const captionSnapshot = selectedCaption;
    captionColorDebounceRef.current = setTimeout(() => {
      captionColorDebounceRef.current = null;
      onUpdateCaptionClip(tid, cid, {
        ...captionSnapshot,
        highlight_color: nextColor,
      });
    }, 180);
  };

  const commitTransform = (next: Transform2D) => {
    if (!selectedClip || !onUpdateClipTransform) return;
    editingTransformRef.current = false;
    setTransformDraft(next);
    onUpdateClipTransform(selectedClip.trackId, selectedClip.clip.id, next);
  };

  const commitAudio = (next: AudioSettings) => {
    if (!selectedClip || !onUpdateClipAudio) return;
    editingAudioRef.current = false;
    setAudioDraft(next);
    onUpdateClipAudio(selectedClip.trackId, selectedClip.clip.id, next);
  };

  const commitTimingField = (field: TimingField, rawValue: string) => {
    if (!selectedClip || !onTrimOrMoveClip || selectedClipLocked) return;
    const parsed = parseFloat(rawValue);
    if (!Number.isFinite(parsed)) {
      setTimingDrafts({
        start: selectedClip.clip.start_sec.toFixed(2),
        duration: selectedClip.clip.duration_sec.toFixed(2),
        source_in: selectedClip.clip.source_in_sec.toFixed(2),
      });
      return;
    }
    const patch = clampClipTimingEdit(
      selectedClip.clip,
      field,
      parsed,
      selectedMediaDurationSec,
    );
    if (patch) {
      onTrimOrMoveClip(selectedClip.trackId, selectedClip.clip.id, patch);
    } else {
      setTimingDrafts({
        start: selectedClip.clip.start_sec.toFixed(2),
        duration: selectedClip.clip.duration_sec.toFixed(2),
        source_in: selectedClip.clip.source_in_sec.toFixed(2),
      });
    }
  };

  const stepTimingField = (field: TimingField, deltaSec: number) => {
    if (!selectedClip || !onTrimOrMoveClip || selectedClipLocked) return;
    const base =
      field === "start"
        ? selectedClip.clip.start_sec
        : field === "duration"
          ? selectedClip.clip.duration_sec
          : selectedClip.clip.source_in_sec;
    const patch = clampClipTimingEdit(
      selectedClip.clip,
      field,
      base + deltaSec,
      selectedMediaDurationSec,
    );
    if (patch) {
      onTrimOrMoveClip(selectedClip.trackId, selectedClip.clip.id, patch);
    }
  };

  const effectiveTransform = transformDraft ?? selectedClip?.clip.transform ?? null;
  const effectiveAudio = audioDraft ?? selectedClip?.clip.audio ?? null;

  const showTransformControls =
    selectedClip !== null &&
    effectiveTransform !== null &&
    onUpdateClipTransform !== undefined &&
    (selectedClip.clip.payload.kind === "media" ||
      selectedClip.clip.payload.kind === "gfx" ||
      selectedClip.clip.payload.kind === "caption") &&
    selectedClip.trackId !== "a1" &&
    selectedClip.trackId !== "a2";

  const showAudioControls =
    selectedClip !== null &&
    effectiveAudio !== null &&
    onUpdateClipAudio !== undefined &&
    selectedClip.clip.payload.kind === "media" &&
    selectedMediaKind !== "image";

  const showTransitionControls =
    selectedClip !== null &&
    onUpdateClipTransition !== undefined &&
    selectedClip.clip.payload.kind === "media";

  const showSpeedControls =
    selectedClip !== null &&
    onUpdateClipSpeed !== undefined &&
    selectedClip.clip.payload.kind === "media" &&
    selectedMediaKind !== "image";

  const showTimingControls =
    selectedClip !== null && onTrimOrMoveClip !== undefined;

  const reassignTrackOptions = useMemo(
    () =>
      selectedClip && tracks
        ? buildReassignTrackOptions(tracks, selectedClip.clip, selectedClip.trackId)
        : [],
    [selectedClip, tracks],
  );

  const hasClipControls = Boolean(
    selectedClip &&
      (showTimingControls ||
        selectedGfx ||
        (selectedCaption && onUpdateCaptionClip) ||
        showTransformControls ||
        showAudioControls ||
        showTransitionControls ||
        showSpeedControls),
  );

  const prevSelectedClipIdRef = useRef<string | null>(null);
  useEffect(() => {
    const cid = selectedClip?.clip.id ?? null;
    if (cid !== prevSelectedClipIdRef.current) {
      prevSelectedClipIdRef.current = cid;
      if (cid && hasClipControls) {
        setInspectorTab("clip");
      } else if (!cid && inspectorTab === "clip") {
        setInspectorTab("color");
      }
    }
  }, [selectedClip?.clip.id, hasClipControls, inspectorTab]);

  const effectiveGrade = useMemo(() => resolveEffectiveColorGrade(grade), [grade]);
  const activeLookId = useMemo(() => matchingColorLookId(grade), [grade]);
  const inspectorAsideRef = useRef<HTMLElement | null>(null);
  const { scheduleFocusHandoff, hasPendingHandoff } = useRemovalFocusHandoff();
  const isBatchMode = Boolean(
    selectedClips && selectedClips.length > 1 && onApplyBatchCommand,
  );
  const wasBatchModeRef = useRef(isBatchMode);

  useEffect(() => {
    const exitedBatchMode = wasBatchModeRef.current && !isBatchMode;
    wasBatchModeRef.current = isBatchMode;
    if (!exitedBatchMode || hasPendingHandoff()) return;
    if (!shouldTransferFocusAfterRemoval()) return;
    restoreFocusAfterRemoval([
      () =>
        inspectorAsideRef.current?.querySelector<HTMLElement>(
          '[role="tablist"] [role="tab"][aria-selected="true"]',
        ),
      () =>
        inspectorAsideRef.current?.querySelector<HTMLElement>(
          '[role="tablist"] [role="tab"]',
        ),
      () => inspectorAsideRef.current,
    ]);
  }, [isBatchMode, hasPendingHandoff]);

  const handleClearBatchSelection = () => {
    const removedControl =
      document.activeElement instanceof HTMLElement ? document.activeElement : null;
    scheduleFocusHandoff(
      [
        () =>
          inspectorAsideRef.current?.querySelector<HTMLElement>(
            '[role="tablist"] [role="tab"][aria-selected="true"]',
          ),
        () =>
          inspectorAsideRef.current?.querySelector<HTMLElement>(
            '[role="tablist"] [role="tab"]',
          ),
        () => inspectorAsideRef.current,
      ],
      { removedControl },
    );
    onClearSelection?.();
  };

  if (isBatchMode && selectedClips && onApplyBatchCommand) {
    return (
      <BatchInspector
        selection={selectedClips}
        onApplyBatch={onApplyBatchCommand}
        onClearSelection={handleClearBatchSelection}
      />
    );
  }

  const activeTab = inspectorTab === "clip" && !hasClipControls ? "color" : inspectorTab;
  const isGradeModified =
    Math.abs(grade.temp) > 0.005 ||
    Math.abs(grade.tint) > 0.005 ||
    Math.abs(grade.contrast - 1) > 0.005 ||
    Math.abs(grade.saturation - 1) > 0.005 ||
    Math.abs(grade.exposure) > 0.005 ||
    Math.abs(grade.brightness ?? 0) > 0.005 ||
    Math.abs(grade.vignette ?? 0) > 0.005 ||
    Math.abs(grade.grain ?? 0) > 0.005 ||
    Boolean(grade.look_preset) ||
    Math.abs(grade.lift.r) > 0.005 ||
    Math.abs(grade.lift.g) > 0.005 ||
    Math.abs(grade.lift.b) > 0.005 ||
    Math.abs(grade.gamma.r) > 0.005 ||
    Math.abs(grade.gamma.g) > 0.005 ||
    Math.abs(grade.gamma.b) > 0.005 ||
    Math.abs(grade.gain.r) > 0.005 ||
    Math.abs(grade.gain.g) > 0.005 ||
    Math.abs(grade.gain.b) > 0.005;

  return (
    <SolarTabs value={activeTab} onValueChange={setInspectorTab}>
    <aside
      ref={inspectorAsideRef}
      tabIndex={-1}
      className="solaris-panel flex h-full flex-col overflow-hidden rounded-xl text-xs focus:outline-none"
    >
      {/* Pro Segmented Inspector Tabs (h-9) */}
      <div className="solaris-scroll flex h-9 shrink-0 items-center justify-between gap-2 overflow-x-auto border-b border-areia/[0.08] px-2.5">
        <SolarTabList
          label="Inspector sections"
          className="flex items-center gap-0.5 rounded-full border border-border-control bg-void/75 p-0.5 text-2xs"
        >
          <SolarTab
            value="color"
            className={`solaris-target-24 inline-flex min-h-6 min-w-6 shrink-0 items-center justify-center rounded-full px-2.5 font-medium transition-colors focus-visible:outline-offset-0 motion-reduce:transition-none ${
              activeTab === "color"
                ? "bg-laranja-criacao/25 text-areia"
                : "text-areia/55 hover:text-areia"
            }`}
          >
            Color
          </SolarTab>
          <SolarTab
            value="captions"
            className={`solaris-target-24 inline-flex min-h-6 min-w-6 shrink-0 items-center justify-center rounded-full px-2.5 font-medium transition-colors focus-visible:outline-offset-0 motion-reduce:transition-none ${
              activeTab === "captions"
                ? "bg-laranja-criacao/25 text-areia"
                : "text-areia/55 hover:text-areia"
            }`}
          >
            Captions
          </SolarTab>
          {hasClipControls && (
            <SolarTab
              value="clip"
              className={`solaris-target-24 inline-flex min-h-6 min-w-6 shrink-0 items-center justify-center gap-1 rounded-full px-2.5 font-medium transition-colors focus-visible:outline-offset-0 motion-reduce:transition-none ${
                activeTab === "clip"
                  ? "bg-amarelo-ideias/20 text-amarelo-ideias"
                  : "text-areia/65 hover:text-areia"
              }`}
            >
              <span aria-hidden="true" className="h-1.5 w-1.5 rounded-full bg-amarelo-ideias" />
              <span>Clip</span>
            </SolarTab>
          )}
        </SolarTabList>
        {activeTab !== "color" && (
          <span className="truncate text-2xs font-medium text-text-muted">
            {activeTab === "clip" && selectedClip ? selectedClip.clip.label : "Word-sync"}
          </span>
        )}
      </div>

      <div className="solaris-scroll flex min-h-0 flex-1 flex-col gap-2 overflow-y-auto p-2">
      <SolarTabPanel value="clip" className="flex flex-col gap-2">
      {/* Single-pointer Timing Card */}
      {showTimingControls && selectedClip && (
        <div className="space-y-2 rounded-xl border border-areia/12 bg-void/70 p-2.5">
          <div className="flex items-center justify-between gap-2">
            <span className="text-2xs font-semibold uppercase tracking-[0.14em] text-areia/65">
              Timing
            </span>
            <span className="flex min-w-0 items-center gap-1 truncate text-2xs font-medium text-amarelo-ideias/90">
              {selectedClipLocked && <Lock className="h-3 w-3 shrink-0 text-amarelo-ideias" />}
              <span className="truncate">{selectedClip.clip.label}</span>
            </span>
          </div>

          {reassignTrackOptions.length > 0 && onReassignClipTrack && (
            <SolarField
              label="Track"
              labelClassName="mb-1 text-2xs tracking-[0.12em]"
              hint={
                selectedClipLocked
                  ? "Unlock this track to reassign the clip."
                  : undefined
              }
            >
              {(controlProps) => (
                <SolarSelect
                  {...controlProps}
                  variant="field"
                  disabled={selectedClipLocked}
                  value={selectedClip.trackId}
                  onChange={(e) => {
                    const nextTrackId = e.target.value;
                    if (nextTrackId && nextTrackId !== selectedClip.trackId) {
                      onReassignClipTrack(
                        selectedClip.trackId,
                        selectedClip.clip.id,
                        nextTrackId,
                      );
                    }
                  }}
                  wrapperClassName="w-full"
                  className="!h-7 !rounded-lg !bg-carbono !text-caption"
                >
                  {reassignTrackOptions.map((opt) => (
                    <option
                      key={opt.value}
                      value={opt.value}
                      disabled={opt.disabled && opt.value !== selectedClip.trackId}
                    >
                      {opt.label}
                    </option>
                  ))}
                </SolarSelect>
              )}
            </SolarField>
          )}

          <div className="grid grid-cols-3 gap-1.5">
            {(
              [
                ["start", "Start", 0],
                ["duration", "Duration", 0.15],
                ["source_in", "Trim In", 0],
              ] as const
            ).map(([field, label, minVal]) => {
              const isActive = activeTimingField === field;
              return (
                <label key={field} className="block space-y-1">
                  <span
                    className={`block text-2xs ${
                      isActive ? "font-medium text-amarelo-ideias" : "text-text-muted"
                    }`}
                  >
                    {label}
                  </span>
                  <div className="relative">
                    <input
                      type="number"
                      step="0.1"
                      min={minVal}
                      disabled={selectedClipLocked}
                      aria-label={`${label} seconds`}
                      value={timingDrafts[field]}
                      onFocus={() => {
                        editingTimingFieldRef.current = field;
                        setActiveTimingField(field);
                      }}
                      onChange={(e) =>
                        setTimingDrafts((prev) => ({ ...prev, [field]: e.target.value }))
                      }
                      onBlur={(e) => {
                        editingTimingFieldRef.current = null;
                        commitTimingField(field, e.currentTarget.value);
                      }}
                      onKeyDown={(e) => {
                        if (e.key === "Enter") {
                          e.preventDefault();
                          editingTimingFieldRef.current = null;
                          commitTimingField(field, e.currentTarget.value);
                        }
                      }}
                      className={`tabular-nums w-full rounded-lg border bg-carbono py-1 pr-4 pl-2 text-caption text-areia outline-none transition-colors disabled:opacity-45 motion-reduce:transition-none ${
                        isActive
                          ? "border-laranja-criacao/65 focus:border-laranja-criacao"
                          : "border-border-control focus:border-laranja-criacao"
                      }`}
                    />
                    <span
                      aria-hidden="true"
                      className="pointer-events-none absolute top-1/2 right-1.5 -translate-y-1/2 text-3xs text-text-muted"
                    >
                      s
                    </span>
                  </div>
                </label>
              );
            })}
          </div>

          <div className="grid grid-cols-4 gap-1 pt-0.5">
            {TIMING_STEP_DELTAS.map(({ delta, label }) => (
              <button
                key={label}
                type="button"
                disabled={selectedClipLocked}
                onClick={() => stepTimingField(activeTimingField, delta)}
                aria-label={`Adjust ${TIMING_FIELD_LABELS[activeTimingField]} by ${label}`}
                title={`Adjust ${TIMING_FIELD_LABELS[activeTimingField]} by ${label}`}
                className="tabular-nums rounded-lg border border-border-control bg-carbono px-1.5 py-1 text-2xs text-areia/85 transition-colors hover:border-laranja-criacao/55 hover:bg-accent disabled:opacity-40 motion-reduce:transition-none"
              >
                {label}
              </button>
            ))}
          </div>
        </div>
      )}
      {/* Contextual Selected GFX Prop Editor */}
      {selectedClip && selectedGfx && (
        <div
          className={`space-y-2.5 rounded-xl border bg-void/70 p-2.5 ${
            selectedClip.trackId === "t2" ? "border-track-t2/35" : "border-track-g1/35"
          }`}
        >
          <div className="flex items-center justify-between gap-1">
            <span
              className={`truncate text-2xs font-semibold uppercase tracking-[0.14em] ${
                selectedClip.trackId === "t2" ? "text-track-t2" : "text-track-g1"
              }`}
            >
              {selectedClip.trackId === "t2" ? "T2 GFX" : "GFX"} · {selectedClip.clip.label}
            </span>
          </div>

          {gfxLintIssues.length > 0 && (
            <div className="flex items-start gap-1.5 rounded-lg border border-amarelo-ideias/35 bg-amarelo-ideias/10 px-2 py-1.5 text-2xs text-areia/85">
              <AlertTriangle className="mt-0.5 h-3 w-3 shrink-0 text-amarelo-ideias" />
              <span>{gfxLintIssues[0].message}</span>
            </div>
          )}

          {gfxFields.length === 0 ? (
            <div className="text-2xs text-text-muted">No editable props</div>
          ) : (
            <div className="space-y-2">
              {gfxFields.map((field) =>
                field.kind === "boolean" ? (
                  <label
                    key={field.key}
                    className="flex min-h-8 cursor-pointer items-center justify-between rounded-lg border border-border-control bg-carbono px-2.5 py-1"
                  >
                    <span className="text-2xs uppercase tracking-[0.1em] text-areia/65">
                      {field.label}
                    </span>
                    <input
                      type="checkbox"
                      checked={Boolean(field.value)}
                      onChange={(e) => handlePropChange(field.key, e.target.checked)}
                      className="solaris-checkbox"
                    />
                  </label>
                ) : (
                  <label key={field.key} className="block space-y-1">
                    <span className="block text-2xs uppercase tracking-[0.1em] text-areia/55">
                      {field.label}
                    </span>
                    <input
                      type={
                        field.kind === "number"
                          ? "number"
                          : field.kind === "color"
                            ? "color"
                            : "text"
                      }
                      value={String(field.value)}
                      onChange={(e) => {
                        const nextVal =
                          field.kind === "number"
                            ? Number(e.target.value)
                            : e.target.value;
                        handlePropChange(field.key, nextVal);
                      }}
                      className="solaris-focus-ring w-full rounded-lg border border-border-control bg-carbono px-2.5 py-1 text-caption text-areia"
                    />
                  </label>
                ),
              )}
            </div>
          )}
        </div>
      )}

      {/* Contextual Caption Text & Highlight Editor */}
      {selectedClip && selectedCaption && onUpdateCaptionClip && (
        <div
          className={`space-y-2 rounded-xl border bg-void/70 p-2.5 ${
            selectedClip.trackId === "t2" ? "border-track-t2/35" : "border-track-t1/35"
          }`}
        >
          <div className="flex items-center justify-between gap-2">
            <span
              className={`text-2xs font-semibold uppercase tracking-[0.14em] ${
                selectedClip.trackId === "t2" ? "text-track-t2" : "text-track-t1"
              }`}
            >
              Caption Clip · {selectedClip.trackId.toUpperCase()}
            </span>
            <SolarField
              label="Highlight Color"
              className="flex items-center gap-1.5"
              labelClassName="mb-0 text-2xs tracking-[0.1em]"
            >
              {(field) => (
                <input
                  {...field}
                  type="color"
                  title="Highlight color"
                  value={captionColorDraft}
                  onChange={(e) => handleCaptionColorChange(e.target.value)}
                  className="solaris-target-24 h-6 w-6 cursor-pointer rounded border-0 bg-transparent p-0.5"
                />
              )}
            </SolarField>
          </div>
          <SolarField
            label="Caption Text"
            labelClassName="mb-1 text-2xs tracking-[0.14em]"
          >
            {(field) => (
              <textarea
                {...field}
                rows={2}
                value={captionTextDraft}
                onFocus={() => {
                  captionTextareaFocusedRef.current = true;
                }}
                onChange={(e) => setCaptionTextDraft(e.target.value)}
                onBlur={() => {
                  captionTextareaFocusedRef.current = false;
                  commitCaptionText();
                }}
                onKeyDown={(e) => {
                  if (e.key === "Enter" && !e.shiftKey) {
                    e.preventDefault();
                    commitCaptionText();
                  }
                }}
                placeholder="Edit caption words..."
                className="solaris-focus-ring w-full resize-none rounded-lg border border-border-control bg-carbono px-2 py-1 text-caption text-areia placeholder:text-text-muted"
              />
            )}
          </SolarField>
        </div>
      )}

      {/* Contextual Transform2D Controls */}
      {showTransformControls && selectedClip && effectiveTransform && (
        <div className="space-y-2 rounded-xl border border-areia/12 bg-void/70 p-2.5">
          <div className="flex items-center justify-between text-2xs font-semibold uppercase tracking-[0.14em] text-areia/65">
            <span className="truncate">Transform · {selectedClip.clip.label}</span>
            <CompactTabButton
              shape="rounded"
              onClick={() =>
                commitTransform({
                  ...effectiveTransform,
                  x: 0,
                  y: 0,
                  scale: 1,
                  rotation_deg: 0,
                  opacity: 1,
                })
              }
              className="px-1.5 text-2xs font-normal normal-case text-amarelo-ideias/80 hover:underline"
            >
              Reset
            </CompactTabButton>
          </div>
          <div className="grid grid-cols-2 gap-1.5 text-2xs">
            {(
              [
                ["x", "Pos X", -0.5, 0.5, 0.02],
                ["y", "Pos Y", -0.5, 0.5, 0.02],
                ["scale", "Scale", 0.2, 2.5, 0.02],
                ["rotation_deg", "Rot °", -180, 180, 1],
                ["opacity", "Opacity", 0, 1, 0.02],
              ] as const
            ).map(([field, label, min, max, step]) => (
              <label key={field} className="flex flex-col gap-0.5">
                <div className="flex justify-between text-areia/55">
                  <span>{label}</span>
                  <span className="tabular-nums text-areia/80">
                    {field === "rotation_deg"
                      ? `${Math.round(effectiveTransform[field])}°`
                      : effectiveTransform[field].toFixed(2)}
                  </span>
                </div>
                <input
                  type="range"
                  min={min}
                  max={max}
                  step={step}
                  value={effectiveTransform[field]}
                  onChange={(e) => {
                    const val = parseFloat(e.target.value);
                    if (!Number.isFinite(val)) return;
                    editingTransformRef.current = true;
                    setTransformDraft({
                      ...effectiveTransform,
                      [field]: val,
                    });
                  }}
                  onPointerUp={(e) => {
                    const val = parseFloat(e.currentTarget.value);
                    if (!Number.isFinite(val)) return;
                    commitTransform({
                      ...effectiveTransform,
                      [field]: val,
                    });
                  }}
                  onKeyUp={(e) => {
                    if (!SLIDER_COMMIT_KEYS.has(e.key)) return;
                    const val = parseFloat(e.currentTarget.value);
                    if (!Number.isFinite(val)) return;
                    commitTransform({
                      ...effectiveTransform,
                      [field]: val,
                    });
                  }}
                  onBlur={() => {
                    if (editingTransformRef.current) {
                      commitTransform(effectiveTransform);
                    }
                  }}
                  className="solaris-slider w-full cursor-pointer"
                />
              </label>
            ))}
          </div>
        </div>
      )}

      {/* Contextual AudioSettings Controls */}
      {showAudioControls && selectedClip && effectiveAudio && (
        <div className="space-y-2 rounded-xl border border-track-a1/30 bg-void/70 p-2.5">
          <div className="flex flex-wrap items-center justify-between gap-1 text-2xs font-semibold uppercase tracking-[0.14em] text-track-a1">
            <span>Audio Mix</span>
            <div className="flex flex-wrap items-center gap-1">
              <CompactTabButton
                shape="rounded"
                onClick={() => {
                  const isMuted = effectiveAudio.gain_db <= -80;
                  commitAudio({
                    ...effectiveAudio,
                    gain_db: isMuted ? 0 : -99,
                  });
                }}
                title={effectiveAudio.gain_db <= -80 ? "Unmute clip audio" : "Mute clip audio"}
                className={`gap-1 px-1.5 text-2xs font-medium normal-case ${
                  effectiveAudio.gain_db <= -80
                    ? "border border-vermelho-foco/50 bg-vermelho-foco/20 text-areia"
                    : "border border-border-control bg-carbono text-areia/75 hover:text-areia"
                }`}
              >
                {effectiveAudio.gain_db <= -80 ? (
                  <>
                    <VolumeX className="h-3 w-3" />
                    <span>Muted</span>
                  </>
                ) : (
                  <>
                    <Volume2 className="h-3 w-3" />
                    <span>Mute</span>
                  </>
                )}
              </CompactTabButton>
              <label className="flex min-h-6 cursor-pointer items-center gap-0.5 text-2xs font-normal normal-case text-areia/80">
                <input
                  type="checkbox"
                  checked={effectiveAudio.ducking_enabled}
                  onChange={(e) =>
                    commitAudio({
                      ...effectiveAudio,
                      ducking_enabled: e.target.checked,
                    })
                  }
                  className="solaris-checkbox"
                />
                <span>Duck</span>
              </label>
              <label
                title="Carve 2.5–3.5 kHz presence band when A1 voice is active"
                className="flex min-h-6 cursor-pointer items-center gap-0.5 text-2xs font-normal normal-case text-areia/80"
              >
                <input
                  type="checkbox"
                  checked={effectiveAudio.carve_against_voice ?? false}
                  onChange={(e) =>
                    commitAudio({
                      ...effectiveAudio,
                      carve_against_voice: e.target.checked,
                    })
                  }
                  className="solaris-checkbox"
                />
                <span>Carve</span>
              </label>
              <label
                title="Gentle broadcast voice compression"
                className="flex min-h-6 cursor-pointer items-center gap-0.5 text-2xs font-normal normal-case text-areia/80"
              >
                <input
                  type="checkbox"
                  checked={effectiveAudio.compress ?? false}
                  onChange={(e) =>
                    commitAudio({
                      ...effectiveAudio,
                      compress: e.target.checked,
                    })
                  }
                  className="solaris-checkbox"
                />
                <span>Comp</span>
              </label>
            </div>
          </div>
          <div className="space-y-0 text-2xs">
            {(
              [
                ["gain_db", "Gain dB", -48, 12, 0.5],
                ["duck_target_db", "Duck dB", -36, -6, 1],
                ["fade_in_sec", "Fade In", 0, 3, 0.05],
                ["fade_out_sec", "Fade Out", 0, 3, 0.05],
              ] as const
            ).map(([field, label, min, max, step]) => (
              <label key={field} className="flex items-center gap-2">
                <span className="w-14 text-areia/60">{label}</span>
                <input
                  type="range"
                  min={min}
                  max={max}
                  step={step}
                  value={Math.max(min, Math.min(max, effectiveAudio[field]))}
                  onChange={(e) => {
                    const val = parseFloat(e.target.value);
                    if (!Number.isFinite(val)) return;
                    editingAudioRef.current = true;
                    setAudioDraft({
                      ...effectiveAudio,
                      [field]: val,
                    });
                  }}
                  onPointerUp={(e) => {
                    const val = parseFloat(e.currentTarget.value);
                    if (!Number.isFinite(val)) return;
                    commitAudio({
                      ...effectiveAudio,
                      [field]: val,
                    });
                  }}
                  onKeyUp={(e) => {
                    if (!SLIDER_COMMIT_KEYS.has(e.key)) return;
                    const val = parseFloat(e.currentTarget.value);
                    if (!Number.isFinite(val)) return;
                    commitAudio({
                      ...effectiveAudio,
                      [field]: val,
                    });
                  }}
                  onBlur={() => {
                    if (editingAudioRef.current) {
                      commitAudio(effectiveAudio);
                    }
                  }}
                  className="solaris-slider solaris-slider--gold flex-1 cursor-pointer"
                />
                <span className="w-10 text-right tabular-nums text-areia/80">
                  {effectiveAudio[field].toFixed(1)}
                </span>
              </label>
            ))}

            {/* Highpass Rumble Cleanup (Hz) */}
            <label className="flex items-center gap-2">
              <span className="w-14 text-areia/60">HPF Hz</span>
              <input
                type="range"
                min={0}
                max={200}
                step={5}
                value={Math.max(0, Math.min(200, effectiveAudio.highpass_hz ?? 0))}
                onChange={(e) => {
                  const val = parseFloat(e.target.value);
                  if (!Number.isFinite(val)) return;
                  editingAudioRef.current = true;
                  setAudioDraft({
                    ...effectiveAudio,
                    highpass_hz: val <= 0 ? null : val,
                  });
                }}
                onPointerUp={(e) => {
                  const val = parseFloat(e.currentTarget.value);
                  if (!Number.isFinite(val)) return;
                  commitAudio({
                    ...effectiveAudio,
                    highpass_hz: val <= 0 ? null : val,
                  });
                }}
                onKeyUp={(e) => {
                  if (!SLIDER_COMMIT_KEYS.has(e.key)) return;
                  const val = parseFloat(e.currentTarget.value);
                  if (!Number.isFinite(val)) return;
                  commitAudio({
                    ...effectiveAudio,
                    highpass_hz: val <= 0 ? null : val,
                  });
                }}
                onBlur={() => {
                  if (editingAudioRef.current) {
                    commitAudio(effectiveAudio);
                  }
                }}
                className="solaris-slider solaris-slider--gold flex-1 cursor-pointer"
              />
              <span className="w-10 text-right tabular-nums text-areia/80">
                {effectiveAudio.highpass_hz && effectiveAudio.highpass_hz > 0
                  ? `${Math.round(effectiveAudio.highpass_hz)}`
                  : "Off"}
              </span>
            </label>

            {/* Vocal Presence Boost/Cut (~3 kHz, dB) */}
            <label className="flex items-center gap-2">
              <span className="w-14 text-areia/60">3kHz dB</span>
              <input
                type="range"
                min={-6}
                max={6}
                step={0.5}
                value={Math.max(-6, Math.min(6, effectiveAudio.presence_db ?? 0))}
                onChange={(e) => {
                  const val = parseFloat(e.target.value);
                  if (!Number.isFinite(val)) return;
                  editingAudioRef.current = true;
                  setAudioDraft({
                    ...effectiveAudio,
                    presence_db: Math.abs(val) < 0.05 ? null : val,
                  });
                }}
                onPointerUp={(e) => {
                  const val = parseFloat(e.currentTarget.value);
                  if (!Number.isFinite(val)) return;
                  commitAudio({
                    ...effectiveAudio,
                    presence_db: Math.abs(val) < 0.05 ? null : val,
                  });
                }}
                onKeyUp={(e) => {
                  if (!SLIDER_COMMIT_KEYS.has(e.key)) return;
                  const val = parseFloat(e.currentTarget.value);
                  if (!Number.isFinite(val)) return;
                  commitAudio({
                    ...effectiveAudio,
                    presence_db: Math.abs(val) < 0.05 ? null : val,
                  });
                }}
                onBlur={() => {
                  if (editingAudioRef.current) {
                    commitAudio(effectiveAudio);
                  }
                }}
                className="solaris-slider solaris-slider--gold flex-1 cursor-pointer"
              />
              <span className="w-10 text-right tabular-nums text-areia/80">
                {(effectiveAudio.presence_db ?? 0).toFixed(1)}
              </span>
            </label>
          </div>
        </div>
      )}

      {/* Contextual Transition In Controls */}
      {showTransitionControls && selectedClip && onUpdateClipTransition && (() => {
        const trans = selectedClip.clip.transition_in ?? null;
        const defaultDur = Math.min(
          0.5,
          Math.max(0.05, Number((selectedClip.clip.duration_sec * 0.4).toFixed(2))),
        );
        const durVal = Math.max(
          0.05,
          Math.min(5.0, transitionDurDraft ?? trans?.duration_sec ?? defaultDur),
        );
        return (
          <div className="space-y-2 rounded-xl border border-areia/12 bg-void/70 p-2.5">
            <div className="flex items-center justify-between text-2xs font-semibold uppercase tracking-[0.14em] text-areia/65">
              <span>Transition In</span>
              {trans && (
                <CompactTabButton
                  shape="rounded"
                  onClick={() => {
                    editingTransDurRef.current = false;
                    setTransitionDurDraft(null);
                    onUpdateClipTransition(selectedClip.trackId, selectedClip.clip.id, null);
                  }}
                  className="px-1.5 text-2xs font-normal normal-case text-amarelo-ideias/80 hover:underline"
                >
                  Clear
                </CompactTabButton>
              )}
            </div>
            <label className="flex items-center justify-between gap-2 text-2xs">
              <span className="text-areia/60">Kind</span>
              <select
                aria-label="Clip transition in kind"
                value={trans?.kind ?? ""}
                onChange={(e) => {
                  const val = e.target.value as TransitionKind | "";
                  if (!val) {
                    editingTransDurRef.current = false;
                    setTransitionDurDraft(null);
                    onUpdateClipTransition(selectedClip.trackId, selectedClip.clip.id, null);
                    return;
                  }
                  const nextDur = Math.max(
                    0.05,
                    Math.min(5.0, trans?.duration_sec ?? defaultDur),
                  );
                  setTransitionDurDraft(nextDur);
                  onUpdateClipTransition(selectedClip.trackId, selectedClip.clip.id, {
                    kind: val,
                    duration_sec: nextDur,
                  });
                }}
                className="solaris-focus-ring h-6 rounded-lg border border-border-control bg-carbono px-2 text-2xs text-areia"
              >
                <option value="">None</option>
                {TRANSITION_KINDS.map((kind) => (
                  <option key={kind.id} value={kind.id}>
                    {kind.label}
                  </option>
                ))}
              </select>
            </label>
            {trans && (
              <label className="flex items-center gap-2 text-2xs">
                <span className="w-14 text-areia/60">Duration</span>
                <input
                  type="range"
                  aria-label="Transition duration seconds"
                  min={0.05}
                  max={5.0}
                  step={0.05}
                  value={durVal}
                  style={
                    {
                      "--slider-track": sliderTrackGradient(durVal, 0.05, 5.0, 0.05),
                    } as React.CSSProperties
                  }
                  onChange={(e) => {
                    const val = parseFloat(e.target.value);
                    if (!Number.isFinite(val)) return;
                    editingTransDurRef.current = true;
                    setTransitionDurDraft(val);
                  }}
                  onPointerUp={(e) => {
                    const val = parseFloat(e.currentTarget.value);
                    if (!Number.isFinite(val)) return;
                    editingTransDurRef.current = false;
                    setTransitionDurDraft(val);
                    onUpdateClipTransition(selectedClip.trackId, selectedClip.clip.id, {
                      kind: trans.kind,
                      duration_sec: val,
                    });
                  }}
                  onKeyUp={(e) => {
                    if (!SLIDER_COMMIT_KEYS.has(e.key)) return;
                    const val = parseFloat(e.currentTarget.value);
                    if (!Number.isFinite(val)) return;
                    editingTransDurRef.current = false;
                    setTransitionDurDraft(val);
                    onUpdateClipTransition(selectedClip.trackId, selectedClip.clip.id, {
                      kind: trans.kind,
                      duration_sec: val,
                    });
                  }}
                  onBlur={() => {
                    if (editingTransDurRef.current && transitionDurDraft !== null) {
                      editingTransDurRef.current = false;
                      onUpdateClipTransition(selectedClip.trackId, selectedClip.clip.id, {
                        kind: trans.kind,
                        duration_sec: transitionDurDraft,
                      });
                    }
                  }}
                  className="solaris-slider flex-1 cursor-pointer"
                />
                <span className="w-10 text-right tabular-nums text-areia/80">
                  {durVal.toFixed(2)}s
                </span>
              </label>
            )}
          </div>
        );
      })()}

      {/* Contextual Speed & Ramp Controls */}
      {showSpeedControls && selectedClip && onUpdateClipSpeed && (() => {
        const clipRate = selectedClip.clip.playback_rate ?? null;
        const clipRamp = selectedClip.clip.speed_ramp ?? null;
        const effectiveRate = Math.max(0.25, Math.min(4.0, speedDraft ?? clipRate ?? 1.0));
        const activeRamp: SpeedRampPreset = clipRamp ?? "uniform";
        const isSpeedModified =
          (clipRate !== null && Math.abs(clipRate - 1.0) > 0.005) || clipRamp !== null;

        return (
          <div className="space-y-2 rounded-xl border border-areia/12 bg-void/70 p-2.5">
            <div className="flex items-center justify-between text-2xs font-semibold uppercase tracking-[0.14em] text-areia/65">
              <span>Speed &amp; Ramp</span>
              {isSpeedModified && (
                <CompactTabButton
                  shape="rounded"
                  onClick={() => {
                    editingSpeedRef.current = false;
                    setSpeedDraft(null);
                    onUpdateClipSpeed(selectedClip.trackId, selectedClip.clip.id, null, null);
                  }}
                  className="px-1.5 text-2xs font-normal normal-case text-amarelo-ideias/80 hover:underline"
                >
                  Reset
                </CompactTabButton>
              )}
            </div>
            <label className="flex items-center gap-2 text-2xs">
              <span className="w-10 text-areia/60">Rate</span>
              <input
                type="range"
                aria-label="Clip playback rate"
                min={0.25}
                max={4.0}
                step={0.05}
                value={effectiveRate}
                style={
                  {
                    "--slider-track": sliderTrackGradient(effectiveRate, 0.25, 4.0, 1.0),
                  } as React.CSSProperties
                }
                onChange={(e) => {
                  const val = parseFloat(e.target.value);
                  if (!Number.isFinite(val)) return;
                  editingSpeedRef.current = true;
                  setSpeedDraft(val);
                }}
                onPointerUp={(e) => {
                  const val = parseFloat(e.currentTarget.value);
                  if (!Number.isFinite(val)) return;
                  editingSpeedRef.current = false;
                  setSpeedDraft(val);
                  onUpdateClipSpeed(selectedClip.trackId, selectedClip.clip.id, val, clipRamp);
                }}
                onKeyUp={(e) => {
                  if (!SLIDER_COMMIT_KEYS.has(e.key)) return;
                  const val = parseFloat(e.currentTarget.value);
                  if (!Number.isFinite(val)) return;
                  editingSpeedRef.current = false;
                  setSpeedDraft(val);
                  onUpdateClipSpeed(selectedClip.trackId, selectedClip.clip.id, val, clipRamp);
                }}
                onBlur={() => {
                  if (editingSpeedRef.current && speedDraft !== null) {
                    editingSpeedRef.current = false;
                    onUpdateClipSpeed(
                      selectedClip.trackId,
                      selectedClip.clip.id,
                      speedDraft,
                      clipRamp,
                    );
                  }
                }}
                className="solaris-slider flex-1 cursor-pointer"
              />
              <span className="w-10 text-right tabular-nums text-areia/80">
                {effectiveRate.toFixed(2)}×
              </span>
            </label>
            <SolarToggleGroup label="Playback speed presets" className="grid grid-cols-4 gap-1">
              {SPEED_QUICK_RATES.map((rate) => {
                const active = Math.abs(effectiveRate - rate) < 0.01;
                return (
                  <SolarToggleButton
                    key={rate}
                    active={active}
                    onClick={() => {
                      editingSpeedRef.current = false;
                      setSpeedDraft(rate);
                      onUpdateClipSpeed(selectedClip.trackId, selectedClip.clip.id, rate, clipRamp);
                    }}
                    className={`tabular-nums rounded-lg border px-1.5 py-1 text-2xs transition-colors motion-reduce:transition-none ${
                      active
                        ? "border-amarelo-ideias/55 bg-accent text-areia"
                        : "border-border-control bg-carbono text-areia/75 hover:border-laranja-criacao/40 hover:bg-accent hover:text-areia"
                    }`}
                  >
                    {rate}×
                  </SolarToggleButton>
                );
              })}
            </SolarToggleGroup>
            <SolarToggleGroup label="Speed ramp presets" className="grid grid-cols-2 gap-1.5">
              {SPEED_RAMPS.map((ramp) => {
                const active = activeRamp === ramp.id;
                return (
                  <SolarToggleButton
                    key={ramp.id}
                    active={active}
                    onClick={() =>
                      onUpdateClipSpeed(
                        selectedClip.trackId,
                        selectedClip.clip.id,
                        clipRate,
                        ramp.id,
                      )
                    }
                    className={`rounded-lg border px-2 py-1 text-left text-2xs transition-colors motion-reduce:transition-none ${
                      active
                        ? "border-amarelo-ideias/55 bg-accent text-areia"
                        : "border-border-control bg-carbono/80 text-areia/70 hover:border-laranja-criacao/40 hover:bg-accent hover:text-areia"
                    }`}
                  >
                    {ramp.label}
                  </SolarToggleButton>
                );
              })}
            </SolarToggleGroup>
          </div>
        );
      })()}

      </SolarTabPanel>

      {/* Interactive 3-Way Color Wheels + Sliders */}
      <SolarTabPanel
        value="color"
        keepMounted
        data-cursor-anchor="color.inspector"
        className="space-y-2.5"
      >
        <div className="flex items-center justify-between gap-1.5 text-3xs font-semibold uppercase tracking-[0.14em] text-areia/60">
          <span>Master Wheels</span>
          <div className="flex items-center gap-1.5">
            {isGradeModified && (
              <CompactTabButton
                shape="rounded"
                onClick={() => {
                  const resetGrade: ColorGrade = {
                    ...grade,
                    lift: { r: 0, g: 0, b: 0 },
                    gamma: { r: 0, g: 0, b: 0 },
                    gain: { r: 0, g: 0, b: 0 },
                    temp: 0,
                    tint: 0,
                    contrast: 1,
                    saturation: 1,
                    exposure: 0,
                    brightness: 0,
                    vignette: 0,
                    grain: 0,
                    look_preset: null,
                  };
                  onPreviewGrade(resetGrade);
                  onCommitGrade(resetGrade);
                }}
                className="px-1.5 text-2xs font-medium normal-case tracking-normal text-areia/70 hover:text-amarelo-ideias"
              >
                Reset
              </CompactTabButton>
            )}
            {onAddFxGradeClip && (
              <CompactTabButton
                onClick={onAddFxGradeClip}
                title="Add time-ranged FX adjustment clip on track FX"
                className="gap-0.5 border border-track-fx/45 bg-track-fx/15 px-2 text-3xs font-semibold normal-case tracking-normal text-areia hover:bg-track-fx/30"
              >
                <Plus className="h-2.5 w-2.5" />
                <span>FX Clip</span>
              </CompactTabButton>
            )}
            <span
              className={`truncate rounded-full px-2 py-0.5 text-3xs font-semibold normal-case tracking-normal ${
                gradeTargetLabel.startsWith("FX")
                  ? "border border-track-fx/45 bg-track-fx/15 text-areia"
                  : "border border-amarelo-ideias/25 bg-amarelo-ideias/10 text-amarelo-ideias"
              }`}
              title={`Color controls currently target ${gradeTargetLabel}`}
            >
              {gradeTargetLabel}
            </span>
          </div>
        </div>

        <div className="grid grid-cols-3 gap-1.5 rounded-lg border border-areia/[0.07] bg-void/70 px-1.5 py-2 text-center">
          <ColorWheelControl
            label="LIFT"
            value={grade.lift}
            onChange={(lift) => onPreviewGrade({ ...grade, lift })}
            onCommit={(lift) => onCommitGrade({ ...grade, lift })}
          />
          <ColorWheelControl
            label="GAMMA"
            value={grade.gamma}
            onChange={(gamma) => onPreviewGrade({ ...grade, gamma })}
            onCommit={(gamma) => onCommitGrade({ ...grade, gamma })}
          />
          <ColorWheelControl
            label="GAIN"
            value={grade.gain}
            onChange={(gain) => onPreviewGrade({ ...grade, gain })}
            onCommit={(gain) => onCommitGrade({ ...grade, gain })}
          />
        </div>

        <div className="space-y-0 rounded-lg border border-areia/[0.07] bg-void/55 px-2 py-1">
          {(
            [
              ["temp", "Temp", -1, 1, 0.02, 0],
              ["tint", "Tint", -1, 1, 0.02, 0],
              ["contrast", "Contrast", 0.4, 1.6, 0.02, 1],
              ["saturation", "Saturation", 0, 2, 0.02, 1],
              ["exposure", "Exposure", -1, 1, 0.02, 0],
              ["brightness", "Brightness", -0.5, 0.5, 0.01, 0],
            ] as const
          ).map(([field, label, min, max, step, neutral]) => {
            const val = grade[field] ?? neutral;
            const isChanged = Math.abs(val - neutral) > 0.005;
            const trackBg = sliderTrackGradient(val, min, max, neutral);
            const sliderId = `${colorSliderIdPrefix}-color-${field}`;
            const handleReset = () => {
              const next = { ...grade, [field]: neutral };
              onPreviewGrade(next);
              onCommitGrade(next);
            };
            return (
              <div key={field} className="flex items-center gap-1.5 text-caption">
                <label
                  htmlFor={sliderId}
                  onDoubleClick={handleReset}
                  title="Double-click label to reset"
                  className="w-14 shrink-0 cursor-pointer select-none text-2xs text-areia/65 hover:text-areia"
                >
                  {label}
                </label>
                <input
                  id={sliderId}
                  type="range"
                  min={min}
                  max={max}
                  step={step}
                  value={val}
                  style={{ "--slider-track": trackBg } as React.CSSProperties}
                  onChange={(e) =>
                    onPreviewGrade({
                      ...grade,
                      [field]: parseFloat(e.target.value),
                    })
                  }
                  onPointerUp={(e) =>
                    onCommitGrade({
                      ...grade,
                      [field]: parseFloat(e.currentTarget.value),
                    })
                  }
                  onKeyUp={(e) => {
                    if (!SLIDER_COMMIT_KEYS.has(e.key)) return;
                    onCommitGrade({
                      ...grade,
                      [field]: parseFloat(e.currentTarget.value),
                    });
                  }}
                  className="solaris-slider min-w-0 flex-1 cursor-pointer"
                />
                <span
                  className={`w-8 shrink-0 text-right tabular-nums text-2xs ${
                    isChanged ? "font-medium text-amarelo-ideias" : "text-areia/65"
                  }`}
                >
                  {val.toFixed(2)}
                </span>
                <CompactIconButton
                  shape="pill"
                  aria-label={`Reset ${label}`}
                  title={`Reset ${label}`}
                  disabled={!isChanged}
                  onClick={handleReset}
                  className="border border-areia/10 bg-carbono/80 text-areia/60 hover:border-laranja-criacao/45 hover:text-areia focus-visible:outline-2 focus-visible:outline-laranja-criacao disabled:cursor-default disabled:opacity-30"
                >
                  <RotateCcw className="h-2.5 w-2.5" aria-hidden="true" />
                </CompactIconButton>
              </div>
            );
          })}

          {(
            [
              ["vignette", "Vignette"],
              ["grain", "Grain"],
            ] as const
          ).map(([field, label]) => {
            const rawVal = grade[field] ?? 0;
            const val = rawVal > 0.001 ? rawVal : (effectiveGrade[field] ?? 0);
            const isChanged = Math.abs(val) > 0.005;
            const trackBg = sliderTrackGradient(val, 0, 1, 0);
            const sliderId = `${colorSliderIdPrefix}-color-${field}`;
            const handleReset = () => {
              const next = { ...grade, [field]: 0 };
              onPreviewGrade(next);
              onCommitGrade(next);
            };
            return (
              <div key={field} className="flex items-center gap-1.5 text-caption">
                <label
                  htmlFor={sliderId}
                  onDoubleClick={handleReset}
                  title="Double-click label to reset"
                  className="w-14 shrink-0 cursor-pointer select-none text-2xs text-areia/65 hover:text-areia"
                >
                  {label}
                </label>
                <input
                  id={sliderId}
                  type="range"
                  min={0}
                  max={1}
                  step={0.02}
                  value={val}
                  style={{ "--slider-track": trackBg } as React.CSSProperties}
                  onChange={(e) =>
                    onPreviewGrade({
                      ...grade,
                      [field]: parseFloat(e.target.value),
                    })
                  }
                  onPointerUp={(e) =>
                    onCommitGrade({
                      ...grade,
                      [field]: parseFloat(e.currentTarget.value),
                    })
                  }
                  onKeyUp={(e) => {
                    if (!SLIDER_COMMIT_KEYS.has(e.key)) return;
                    onCommitGrade({
                      ...grade,
                      [field]: parseFloat(e.currentTarget.value),
                    });
                  }}
                  className="solaris-slider min-w-0 flex-1 cursor-pointer"
                />
                <span
                  className={`w-8 shrink-0 text-right tabular-nums text-2xs ${
                    isChanged ? "font-medium text-amarelo-ideias" : "text-areia/65"
                  }`}
                >
                  {val.toFixed(2)}
                </span>
                <CompactIconButton
                  shape="pill"
                  aria-label={`Reset ${label}`}
                  title={`Reset ${label}`}
                  disabled={!isChanged}
                  onClick={handleReset}
                  className="border border-areia/10 bg-carbono/80 text-areia/60 hover:border-laranja-criacao/45 hover:text-areia focus-visible:outline-2 focus-visible:outline-laranja-criacao disabled:cursor-default disabled:opacity-30"
                >
                  <RotateCcw className="h-2.5 w-2.5" aria-hidden="true" />
                </CompactIconButton>
              </div>
            );
          })}

          {hasBrandLut && (
            <label className="flex items-center gap-2 text-caption">
              <span className="w-16 text-2xs text-amarelo-ideias/85">LUT Mix</span>
              <input
                type="range"
                min={0}
                max={1}
                step={0.02}
                value={grade.lut_intensity}
                style={
                  {
                    "--slider-track": sliderTrackGradient(
                      grade.lut_intensity,
                      0,
                      1,
                      0,
                      "#F7B733",
                    ),
                  } as React.CSSProperties
                }
                onChange={(e) =>
                  onPreviewGrade({
                    ...grade,
                    lut_intensity: parseFloat(e.target.value),
                  })
                }
                onPointerUp={(e) =>
                  onCommitGrade({
                    ...grade,
                    lut_intensity: parseFloat(e.currentTarget.value),
                  })
                }
                onKeyUp={(e) => {
                  if (!SLIDER_COMMIT_KEYS.has(e.key)) return;
                  onCommitGrade({
                    ...grade,
                    lut_intensity: parseFloat(e.currentTarget.value),
                  });
                }}
                className="solaris-slider solaris-slider--gold flex-1 cursor-pointer"
              />
              <span className="w-9 text-right tabular-nums text-2xs text-amarelo-ideias">
                {Math.round(grade.lut_intensity * 100)}%
              </span>
            </label>
          )}
        </div>

        {/* Look Presets */}
        <div className="space-y-1.5">
          <div className="flex items-center justify-between text-3xs font-semibold uppercase tracking-[0.14em] text-areia/55">
            <span>Look Presets</span>
            {grade.look_preset ? (
              <CompactTabButton
                shape="rounded"
                onClick={() => {
                  const next = { ...grade, look_preset: null };
                  onPreviewGrade(next);
                  onCommitGrade(next);
                }}
                className="px-1.5 text-2xs font-medium normal-case tracking-normal text-amarelo-ideias/85 hover:underline"
              >
                Clear look
              </CompactTabButton>
            ) : (
              <span className="text-text-muted">1-click grade</span>
            )}
          </div>
          <SolarToggleGroup label="Color look presets" className="grid grid-cols-2 gap-1.5">
            {COLOR_LOOK_PRESETS.map((preset) => {
              const active = activeLookId === preset.id;
              return (
                <SolarToggleButton
                  key={preset.id}
                  active={active}
                  title={preset.description}
                  onClick={() => {
                    const next = applyColorLook(grade, preset);
                    onPreviewGrade(next);
                    onCommitGrade(next);
                  }}
                  className={`flex min-h-6 items-center gap-2 rounded-lg border px-2 py-1 text-left transition-colors motion-reduce:transition-none ${
                    active
                      ? "border-amarelo-ideias/55 bg-accent text-areia"
                      : "border-border-control bg-void/65 text-areia/75 hover:border-laranja-criacao/40 hover:bg-accent hover:text-areia"
                  }`}
                >
                  <span
                    aria-hidden="true"
                    className="h-3.5 w-3.5 shrink-0 rounded-full border border-areia/20"
                    style={{
                      background: `linear-gradient(135deg, ${preset.swatchColors[0]} 0%, ${preset.swatchColors[1]} 52%, ${preset.swatchColors[2]} 100%)`,
                    }}
                  />
                  <span className="truncate text-2xs font-medium">{preset.label}</span>
                </SolarToggleButton>
              );
            })}
          </SolarToggleGroup>
        </div>
      </SolarTabPanel>

      {/* Captions */}
      <SolarTabPanel
        value="captions"
        keepMounted
        data-cursor-anchor="captions.inspector"
        className="space-y-3"
      >
        {onAutoCaptions && (
          <button
            type="button"
            disabled={autoCaptionsBusy}
            onClick={() => void onAutoCaptions(captionPreset)}
            className="flex h-8 w-full items-center justify-center gap-1.5 rounded-lg border border-track-t1/45 bg-track-t1/15 px-3 text-caption font-semibold text-areia transition-colors hover:bg-track-t1/25 disabled:opacity-45 motion-reduce:transition-none"
          >
            {autoCaptionsBusy ? (
              <Loader2 className="h-3.5 w-3.5 animate-spin motion-reduce:animate-none" />
            ) : (
              <Captions className="h-3.5 w-3.5 text-amarelo-ideias" />
            )}
            <span>{autoCaptionsBusy ? "Generating Captions…" : "Auto Captions (Whisper)"}</span>
          </button>
        )}

        <div className="flex items-center justify-between text-2xs font-semibold uppercase tracking-[0.14em] text-areia/60">
          <span>Caption Style</span>
          <span className="text-text-muted">word-by-word</span>
        </div>
        <SolarToggleGroup label="Caption style presets" className="grid grid-cols-2 gap-1.5">
          {CAPTION_PRESETS.map((preset) => (
            <SolarToggleButton
              key={preset.id}
              active={captionPreset === preset.id}
              onClick={() => {
                setCaptionPreset(preset.id);
                const presetFont = resolveCaptionFontForPreset(captionFontDraft, preset.id);
                if (presetFont) {
                  setCaptionFontDraft(presetFont);
                }
                onUpdateCaptionPreset?.(preset.id);
              }}
              className={`rounded-xl border px-2.5 py-1.5 text-left text-caption transition-colors motion-reduce:transition-none ${
                captionPreset === preset.id
                  ? "border-amarelo-ideias/60 bg-accent text-areia"
                  : "border-border-control bg-void/60 text-areia/70 hover:bg-accent"
              }`}
            >
              {preset.label}
            </SolarToggleButton>
          ))}
        </SolarToggleGroup>

        {onApplyStyleToAllCaptions && (() => {
          const selectedCaptionFont = selectedCaption
            ? resolveSelectedCaptionFont(selectedCaption.font_family, selectedCaption.preset)
            : captionFontDraft;
          const captionFontOptions = getCaptionFontOptions(selectedCaptionFont);
          return (
          <div className="space-y-2 rounded-lg border border-areia/[0.08] bg-void/55 p-2.5">
            <div className="flex items-center justify-between gap-2 text-2xs">
              <span className="text-areia/65">Font</span>
              <select
                aria-label="Caption font family"
                value={selectedCaptionFont}
                onChange={(e) => {
                  const nextFont = e.target.value;
                  setCaptionFontDraft(nextFont);
                  onApplyStyleToAllCaptions({ font_family: nextFont });
                }}
                className="solaris-focus-ring h-6 rounded border border-border-control bg-carbono px-2 text-2xs text-areia"
              >
                {captionFontOptions.map((f) => (
                  <option key={f} value={f}>
                    {f}
                  </option>
                ))}
              </select>
            </div>
            <div className="flex items-center justify-between gap-2 text-2xs">
              <span className="text-areia/65">Highlight</span>
              <input
                type="color"
                aria-label="Caption highlight color"
                value={
                  selectedCaption && /^#[0-9a-fA-F]{6}$/.test(selectedCaption.highlight_color)
                    ? selectedCaption.highlight_color
                    : captionColorDraft
                }
                onChange={(e) => {
                  const nextColor = e.target.value;
                  setCaptionColorDraft(nextColor);
                  if (captionColorDebounceRef.current) {
                    clearTimeout(captionColorDebounceRef.current);
                  }
                  captionColorDebounceRef.current = setTimeout(() => {
                    captionColorDebounceRef.current = null;
                    onApplyStyleToAllCaptions({ highlight_color: nextColor });
                  }, 180);
                }}
                className="solaris-target-24 h-6 w-7 cursor-pointer rounded border-0 bg-transparent p-0.5"
              />
            </div>
            <button
              type="button"
              onClick={() => onApplyStyleToAllCaptions({ preset: captionPreset })}
              className="solaris-target-24 w-full rounded-md border border-border-control bg-carbono py-1 text-2xs font-medium text-areia/85 hover:border-amarelo-ideias/45 hover:text-areia"
            >
              Apply Preset to All {captionTrackCode} Captions
            </button>
          </div>
          );
        })()}
      </SolarTabPanel>

      {/* Swarm Telemetry */}
      <div className="mt-auto space-y-1.5 border-t border-areia/[0.08] pt-2.5">
        <div className="flex items-center justify-between text-3xs font-semibold uppercase tracking-[0.14em] text-areia/55">
          <span>Swarm Roles</span>
          <span className="tabular-nums text-amarelo-ideias/85">6 roles</span>
        </div>
          <div className="grid grid-cols-2 gap-x-2.5 gap-y-1.5 text-2xs">
            {[
              ["caps", "bg-track-t1"],
              ["b_roll", "bg-track-v2"],
              ["grade", "bg-track-fx"],
              ["razor", "bg-track-v1"],
              ["gfx", "bg-track-g1"],
              ["mix", "bg-track-a1"],
            ].map(([role, colorClass]) => {
              const count = swarmRoleCounts[role] ?? 0;
              const widthPct = count === 0 ? 0 : Math.min(100, 24 + count * 18);
              return (
                <div key={role} className="flex items-center gap-1.5">
                  <span
                    className={`h-1.5 w-1.5 shrink-0 rounded-full ${count > 0 ? colorClass : "bg-areia/20"}`}
                  />
                  <span className="w-9 truncate text-areia/70">{role}</span>
                  <div className="h-1 flex-1 overflow-hidden rounded-full bg-grafite">
                    <div
                      className={`h-full rounded-full ${colorClass}`}
                      style={{ width: `${widthPct}%` }}
                    />
                  </div>
                  <span className="w-3 text-right tabular-nums text-3xs text-areia/60">
                    {count}
                  </span>
                </div>
              );
            })}
          </div>
        </div>
      </div>
    </aside>
    </SolarTabs>
  );
});
