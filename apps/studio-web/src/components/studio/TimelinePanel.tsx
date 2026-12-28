import {
  memo,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
  type Ref,
} from "react";
import {
  ChevronLeft,
  ChevronRight,
  ChevronsUpDown,
  Keyboard,
  ListChecks,
  Lock,
  LockOpen,
  Magnet,
  Pause,
  Play,
  Scissors,
  SkipBack,
  Trash2,
  Volume2,
  VolumeX,
  ZoomIn,
  ZoomOut,
} from "lucide-react";
import type {
  Clip,
  MediaAsset,
  Track,
  TrackKind,
} from "@solaris/engine-client";
import {
  usePlayheadSelector,
  type PlayheadStore,
} from "../../lib/playheadStore";
import {
  computeRulerTicks,
  formatCompactDuration,
  snapTimeSec,
  type RulerTick,
} from "../../lib/timelineFormat";
import { CompactIconButton } from "../ui/CompactIconButton";
import { CompactTabButton } from "../ui/CompactTabButton";
import { useRemovalFocusHandoff } from "../../lib/useRemovalFocusHandoff";
import { SolarButton } from "../ui/SolarButton";
import { useLiveAnnouncer } from "../ui/SolarLiveRegion";
import { SolarToggleButton } from "../ui/SolarToggleGroup";
import { StudioToolbar, StudioToolbarGroup } from "../ui/StudioToolbar";
import { TargetTrackSelect } from "./TargetTrackSelect";
import {
  DEFAULT_TARGET_TRACKS,
  type AudioTargetTrack,
  type TargetMediaGroup,
  type TargetTrackState,
  type VideoTargetTrack,
} from "../../lib/targetTracks";
import {
  computeKeyboardClipEdit,
  computePlayheadKeySeek,
  formatClipAriaLabel,
} from "../../lib/timelineKeyboard";
import {
  SINGLE_KEY_SPLIT_VISIBLE_LABEL,
  formatSingleKeySplitAriaLabel,
} from "../../lib/studioAccessibility";
import {
  computeNextMarqueeSelection,
  countOf,
  resolveClipClickSelection,
} from "../../lib/timelineSelection";
import {
  computeClipMaxDurationSec,
  createClipDragController,
  createMarqueeController,
  createPlayheadScrubController,
  type ClipDragController,
  type ClipDragPreview,
  type MarqueeController,
  type MarqueeDraft,
  type PlayheadScrubController,
} from "../../lib/timelinePointer";
import { buildWaveformPath, sliceWaveformPeaks } from "../../lib/timelineWaveform";
import {
  computePlayheadOffsetPx,
  formatPlayheadTransform,
  shouldSyncPlayheadAria,
} from "../../lib/timelinePlayhead";

interface TimelinePanelProps {
  containerRef?: Ref<HTMLElement>;
  tracks: Track[];
  activeTrackIds?: string[];
  mediaPool?: MediaAsset[];
  playheadStore: PlayheadStore;
  totalDurationSec: number;
  fps?: number;
  heightPx?: number;
  heightPresetLabel?: string;
  onCycleHeight?: () => void;
  singleKeyShortcuts?: boolean;
  onToggleSingleKeyShortcuts?: () => void;
  isPlaying: boolean;
  selectedClipIds: string[];
  selectionAnchorId: string | null;
  onSelectionChange: (ids: string[], anchorId: string | null) => void;
  onTogglePlay: () => void;
  onSeek: (sec: number) => void;
  onSplitSelected?: () => void;
  onDeleteSelected?: () => void;
  onGroupMove?: (deltaSec: number, options?: { suppressAnnouncement?: boolean }) => void;
  onTrimOrMoveClip?: (
    trackId: string,
    clipId: string,
    patch: {
      new_start_sec?: number;
      new_duration_sec?: number;
      new_source_in_sec?: number;
    },
    options?: { suppressAnnouncement?: boolean },
  ) => void;
  onDropMediaOnTrack?: (trackId: string, mediaId: string, startSec: number) => void;
  onToggleTrackFlag: (
    trackId: string,
    field: "muted" | "solo" | "locked",
    value: boolean,
  ) => void;
  targetTracks?: TargetTrackState;
  activeTargetGroup?: TargetMediaGroup;
  onTargetTrackChange?: (
    group: TargetMediaGroup,
    value: VideoTargetTrack | AudioTargetTrack,
  ) => void;
}

const TRACK_STRIP_COLORS: Record<TrackKind, string> = {
  text: "bg-track-t1",
  gfx: "bg-track-g1",
  b_roll: "bg-track-v2",
  a_roll: "bg-track-v1",
  grade: "bg-track-fx",
  voice: "bg-track-a1",
  music: "bg-track-a2",
};

const TRACK_CLIP_TINTS: Record<TrackKind, string> = {
  text: "bg-track-t1/[0.16] border-border-track-t1 hover:border-track-t1 shadow-[inset_0_1px_0_rgba(247,245,239,0.08)]",
  gfx: "bg-track-g1/[0.16] border-border-track-g1 hover:border-track-g1 shadow-[inset_0_1px_0_rgba(247,245,239,0.08)]",
  b_roll: "bg-track-v2/[0.16] border-border-track-v2 hover:border-track-v2 shadow-[inset_0_1px_0_rgba(247,245,239,0.08)]",
  a_roll: "bg-track-v1/[0.16] border-border-track-v1 hover:border-track-v1 shadow-[inset_0_1px_0_rgba(247,245,239,0.08)]",
  grade: "bg-track-fx/[0.18] border-border-track-fx hover:border-track-fx shadow-[inset_0_1px_0_rgba(247,245,239,0.08)]",
  voice: "bg-track-a1/[0.16] border-border-track-a1 hover:border-track-a1 shadow-[inset_0_1px_0_rgba(247,245,239,0.08)]",
  music: "bg-track-a2/[0.16] border-border-track-a2 hover:border-track-a2 shadow-[inset_0_1px_0_rgba(247,245,239,0.08)]",
};

const TRACK_WAVEFORM_COLORS: Record<TrackKind, string> = {
  text: "text-track-t1",
  gfx: "text-track-g1",
  b_roll: "text-track-v2",
  a_roll: "text-track-v1",
  grade: "text-track-fx",
  voice: "text-track-a1",
  music: "text-track-a2",
};

function getTrackStripColor(track: Track): string {
  if (track.id === "t2") return "bg-track-t2";
  return TRACK_STRIP_COLORS[track.kind];
}

function getTrackWaveformColor(track: Track): string {
  if (track.id === "t2") return "text-track-t2";
  return TRACK_WAVEFORM_COLORS[track.kind];
}

function getTrackClipTint(track: Track): string {
  if (track.id === "t2") {
    return "bg-track-t2/[0.16] border-border-track-t2 hover:border-track-t2 shadow-[inset_0_1px_0_rgba(247,245,239,0.08)]";
  }
  return TRACK_CLIP_TINTS[track.kind];
}

function formatTimecode(sec: number, fps: number): string {
  const clamped = Math.max(0, Number.isFinite(sec) ? sec : 0);
  const hours = Math.floor(clamped / 3600);
  const mins = Math.floor((clamped % 3600) / 60);
  const secs = Math.floor(clamped % 60);
  const frames = Math.floor((clamped % 1) * fps);
  return `${String(hours).padStart(2, "0")}:${String(mins).padStart(2, "0")}:${String(secs).padStart(2, "0")}:${String(frames).padStart(2, "0")}`;
}

function PlayheadTimecode({
  playheadStore,
  fps,
}: {
  playheadStore: PlayheadStore;
  fps: number;
}) {
  const formatted = usePlayheadSelector(playheadStore, (sec) =>
    formatTimecode(sec, fps),
  );
  return (
    <span className="tabular-nums text-timecode font-semibold tracking-tight text-amarelo-ideias">
      {formatted}
    </span>
  );
}

const EMPTY_PEAKS: readonly number[] = [];

const ClipWaveformSvg = memo(function ClipWaveformSvg({
  peaks,
  colorClass,
}: {
  peaks: readonly number[];
  colorClass: string;
}) {
  const path = useMemo(() => buildWaveformPath(peaks), [peaks]);
  if (!path) return null;
  return (
    <svg
      aria-hidden="true"
      viewBox="0 0 100 100"
      preserveAspectRatio="none"
      data-waveform-svg="true"
      className={`pointer-events-none absolute right-1 bottom-0 left-1 h-3 w-[calc(100%-0.5rem)] opacity-35 ${colorClass}`}
    >
      <path d={path} fill="currentColor" />
    </svg>
  );
});

const TimelineGridlinesLayer = memo(function TimelineGridlinesLayer({
  ticks,
  zoom,
}: {
  ticks: readonly RulerTick[];
  zoom: number;
}) {
  const majorTicks = useMemo(
    () => ticks.filter((tick) => tick.major && tick.sec !== 0),
    [ticks],
  );
  return (
    <div
      aria-hidden="true"
      data-timeline-gridlines="true"
      className="pointer-events-none absolute inset-0 z-[1] flex items-stretch"
    >
      <div className="w-48 shrink-0" />
      <div
        className="relative min-w-0 flex-1"
        style={zoom > 1 ? { minWidth: `${Math.round(zoom * 100)}%` } : undefined}
      >
        {majorTicks.map((tick) => (
          <span
            key={tick.sec}
            className="absolute top-0 bottom-0 w-px bg-areia/[0.045]"
            style={{ left: `${tick.pct}%` }}
          />
        ))}
      </div>
    </div>
  );
});

const TimelinePlayheadOverlay = memo(function TimelinePlayheadOverlay({
  zoom,
  lineRef,
}: {
  zoom: number;
  lineRef: Ref<HTMLDivElement>;
}) {
  return (
    <div
      aria-hidden="true"
      data-timeline-playhead-overlay="true"
      className="pointer-events-none absolute inset-0 z-10 flex items-stretch"
    >
      <div className="w-48 shrink-0" />
      <div
        className="relative min-w-0 flex-1"
        style={zoom > 1 ? { minWidth: `${Math.round(zoom * 100)}%` } : undefined}
      >
        <div
          ref={lineRef}
          data-timeline-playhead-line="true"
          className="pointer-events-none absolute top-0 bottom-0 left-0 w-[1.5px] bg-laranja-criacao shadow-[0_0_8px_rgba(240,90,0,0.85)] will-change-transform"
          style={{ transform: "translate3d(0px, 0, 0)" }}
        />
      </div>
    </div>
  );
});

interface TimelineClipItemProps {
  track: Track;
  clip: Clip;
  selected: boolean;
  multiSelectMode: boolean;
  canTrim: boolean;
  timelineSpan: number;
  previewStartSec?: number;
  previewDurSec?: number;
  previewSourceInSec?: number;
  baseWaveformPeaks?: readonly number[];
  rawWaveformPeaks?: readonly number[];
  mediaDurationSec: number;
  maxMediaDurationSec: number | null;
  onBeginClipDrag: (
    e: React.PointerEvent,
    track: Track,
    clip: Clip,
    mode: "move" | "trim-left" | "trim-right",
  ) => void;
  onUpdateClipDrag: (e: React.PointerEvent) => void;
  onFinishClipDrag: (e: React.PointerEvent) => void;
  onCancelClipDrag: (e: React.PointerEvent) => void;
  onClipClick: (e: React.MouseEvent | React.KeyboardEvent, clipId: string) => void;
  onClipKeyDown: (
    e: React.KeyboardEvent,
    track: Track,
    clip: Clip,
    selected: boolean,
    maxMediaDurationSec: number | null,
  ) => void;
}

const TimelineClipItem = memo(function TimelineClipItem({
  track,
  clip,
  selected,
  multiSelectMode,
  canTrim,
  timelineSpan,
  previewStartSec,
  previewDurSec,
  previewSourceInSec,
  baseWaveformPeaks,
  rawWaveformPeaks,
  mediaDurationSec,
  maxMediaDurationSec,
  onBeginClipDrag,
  onUpdateClipDrag,
  onFinishClipDrag,
  onCancelClipDrag,
  onClipClick,
  onClipKeyDown,
}: TimelineClipItemProps) {
  const effectiveStart = previewStartSec ?? clip.start_sec;
  const effectiveDur = previewDurSec ?? clip.duration_sec;
  const effectiveSourceIn = previewSourceInSec ?? clip.source_in_sec;

  const leftPct = (effectiveStart / timelineSpan) * 100;
  const widthPct = Math.max(1.8, (effectiveDur / timelineSpan) * 100);

  const slicedPeaks = useMemo(() => {
    if (
      rawWaveformPeaks &&
      rawWaveformPeaks.length > 0 &&
      (effectiveSourceIn !== clip.source_in_sec || effectiveDur !== clip.duration_sec)
    ) {
      return sliceWaveformPeaks(
        rawWaveformPeaks,
        mediaDurationSec,
        effectiveSourceIn,
        effectiveDur,
      );
    }
    return baseWaveformPeaks ?? EMPTY_PEAKS;
  }, [
    baseWaveformPeaks,
    rawWaveformPeaks,
    mediaDurationSec,
    clip.source_in_sec,
    clip.duration_sec,
    effectiveSourceIn,
    effectiveDur,
  ]);
  const showWave = slicedPeaks.length > 0;

  return (
    <div
      role="button"
      tabIndex={0}
      aria-pressed={selected}
      aria-label={formatClipAriaLabel(
        {
          label: clip.label,
          start_sec: effectiveStart,
          duration_sec: effectiveDur,
        },
        track.code,
        track.locked,
      )}
      data-timeline-clip-id={clip.id}
      data-cursor-anchor={`timeline.clip.${clip.id}`}
      onPointerDown={(e) => onBeginClipDrag(e, track, clip, "move")}
      onPointerMove={onUpdateClipDrag}
      onPointerUp={onFinishClipDrag}
      onPointerCancel={onCancelClipDrag}
      onClick={(e) => onClipClick(e, clip.id)}
      onKeyDown={(e) => onClipKeyDown(e, track, clip, selected, maxMediaDurationSec)}
      title={`${clip.label} (${effectiveStart.toFixed(2)}s · ${effectiveDur.toFixed(2)}s)`}
      className={`solaris-focus-inset group absolute top-[1px] bottom-[1px] z-[2] flex items-center justify-between gap-1.5 overflow-hidden rounded-[5px] border px-2 text-left text-2xs text-areia/95 transition-colors motion-reduce:transition-none ${
        track.locked
          ? "cursor-not-allowed opacity-75"
          : multiSelectMode
            ? "cursor-pointer"
            : "cursor-grab active:cursor-grabbing"
      } ${
        selected
          ? "border-amarelo-ideias bg-carbono/95 ring-1 ring-laranja-criacao/75 shadow-[0_0_12px_-3px_rgba(247,183,51,0.45)]"
          : getTrackClipTint(track)
      }`}
      style={{
        left: `${leftPct}%`,
        width: `${widthPct}%`,
      }}
    >
      <div
        className={`absolute inset-x-0 top-0 h-[2px] ${getTrackStripColor(track)}`}
      />
      {canTrim && (
        <div
          data-trim-handle="left"
          aria-hidden="true"
          onClick={(e) => e.stopPropagation()}
          onPointerDown={(e) => onBeginClipDrag(e, track, clip, "trim-left")}
          onPointerMove={onUpdateClipDrag}
          onPointerUp={onFinishClipDrag}
          onPointerCancel={onCancelClipDrag}
          title="Drag to trim clip start"
          className="solaris-trim-handle absolute top-0 bottom-0 left-0 z-10 flex cursor-ew-resize items-center justify-start pl-[2.5px]"
        >
          <span className="h-3 w-[2.5px] rounded-full bg-amarelo-ideias/0 transition-colors group-hover:bg-amarelo-ideias/75 motion-reduce:transition-none" />
        </div>
      )}
      {canTrim && (
        <div
          data-trim-handle="right"
          aria-hidden="true"
          onClick={(e) => e.stopPropagation()}
          onPointerDown={(e) => onBeginClipDrag(e, track, clip, "trim-right")}
          onPointerMove={onUpdateClipDrag}
          onPointerUp={onFinishClipDrag}
          onPointerCancel={onCancelClipDrag}
          title="Drag to trim clip duration"
          className="solaris-trim-handle absolute top-0 right-0 bottom-0 z-10 flex cursor-ew-resize items-center justify-end pr-[2.5px]"
        >
          <span className="h-3 w-[2.5px] rounded-full bg-amarelo-ideias/0 transition-colors group-hover:bg-amarelo-ideias/75 motion-reduce:transition-none" />
        </div>
      )}
      {showWave && (
        <ClipWaveformSvg
          peaks={slicedPeaks}
          colorClass={getTrackWaveformColor(track)}
        />
      )}
      <span className="relative min-w-0 font-medium leading-tight break-words">
        {clip.label}
      </span>{" "}
      <span className="relative tabular-nums shrink-0 text-3xs leading-none text-areia/55">
        {formatCompactDuration(effectiveDur)}
      </span>
    </div>
  );
});

export const TimelinePanel = memo(function TimelinePanel({
  containerRef,
  tracks,
  activeTrackIds = [],
  mediaPool = [],
  playheadStore,
  totalDurationSec,
  fps = 30,
  heightPx,
  heightPresetLabel,
  onCycleHeight,
  singleKeyShortcuts = false,
  onToggleSingleKeyShortcuts,
  isPlaying,
  selectedClipIds,
  selectionAnchorId,
  onSelectionChange,
  onTogglePlay,
  onSeek,
  onSplitSelected,
  onDeleteSelected,
  onGroupMove,
  onTrimOrMoveClip,
  onDropMediaOnTrack,
  onToggleTrackFlag,
  targetTracks = DEFAULT_TARGET_TRACKS,
  activeTargetGroup = "video",
  onTargetTrackChange,
}: TimelinePanelProps) {
  const { announce, announceDebounced } = useLiveAnnouncer();
  const [zoom, setZoom] = useState(1);
  const [snapEnabled, setSnapEnabled] = useState(true);
  const [multiSelectMode, setMultiSelectMode] = useState(false);
  const [dragPreview, setDragPreview] = useState<ClipDragPreview | null>(null);
  const [marquee, setMarquee] = useState<MarqueeDraft | null>(null);
  const lastMarqueeSelectionRef = useRef<string[]>(selectedClipIds);
  const tracksContainerRef = useRef<HTMLDivElement | null>(null);
  const multiSelectButtonRef = useRef<HTMLButtonElement | null>(null);
  const snapButtonRef = useRef<HTMLButtonElement | null>(null);
  const zoomOutButtonRef = useRef<HTMLButtonElement | null>(null);
  const zoomInButtonRef = useRef<HTMLButtonElement | null>(null);
  const { scheduleFocusHandoff } = useRemovalFocusHandoff();
  const [dropHoverTrackId, setDropHoverTrackId] = useState<string | null>(null);
  const [emptyDropHover, setEmptyDropHover] = useState(false);
  const [showAllTracks, setShowAllTracks] = useState(true);
  const [draggingPayload, setDraggingPayload] = useState<"media" | null>(null);
  const playheadPointerRef = useRef<{ element: HTMLElement; pointerId: number } | null>(null);
  const clipDragPointerRef = useRef<{ element: HTMLElement; pointerId: number } | null>(null);
  const suppressNextClipClickRef = useRef(false);
  const dragControllerRef = useRef<ClipDragController | null>(null);
  if (dragControllerRef.current === null) {
    dragControllerRef.current = createClipDragController({
      onPreviewChange: setDragPreview,
    });
  }

  const playheadScrubControllerRef = useRef<PlayheadScrubController | null>(null);
  if (playheadScrubControllerRef.current === null) {
    playheadScrubControllerRef.current = createPlayheadScrubController({
      onPreviewTime: (sec) => {
        applyPlayheadTransformRef.current(sec);
      },
    });
  }

  const marqueeControllerRef = useRef<MarqueeController | null>(null);
  if (marqueeControllerRef.current === null) {
    marqueeControllerRef.current = createMarqueeController({
      onMarqueeEmit: (draft) => {
        setMarquee(draft);
        if (draft.active) {
          const nextSelection = computeNextMarqueeSelection(
            marqueeControllerRef.current?.getClipRects() ?? [],
            {
              x: draft.originX,
              y: draft.originY,
              width: draft.curX - draft.originX,
              height: draft.curY - draft.originY,
            },
            draft.additive,
            draft.baseIds,
            lastMarqueeSelectionRef.current,
          );
          if (nextSelection) {
            lastMarqueeSelectionRef.current = nextSelection.ids;
            latestStateRef.current.onSelectionChange(
              nextSelection.ids,
              nextSelection.anchorId,
            );
          }
        }
      },
      onMarqueeClear: () => {
        setMarquee(null);
      },
    });
  }

  useEffect(() => {
    return () => {
      dragControllerRef.current?.dispose();
      playheadScrubControllerRef.current?.dispose();
      marqueeControllerRef.current?.dispose();
    };
  }, []);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;

      const scrubController = playheadScrubControllerRef.current;
      if (scrubController?.isActive()) {
        e.preventDefault();
        e.stopPropagation();
        e.stopImmediatePropagation();
        const activePointer = playheadPointerRef.current;
        playheadPointerRef.current = null;
        if (activePointer?.element.hasPointerCapture(activePointer.pointerId)) {
          activePointer.element.releasePointerCapture(activePointer.pointerId);
        }
        const initialTime = scrubController.cancel();
        if (initialTime !== null) {
          applyPlayheadTransformRef.current(initialTime);
        }
        return;
      }

      const dragController = dragControllerRef.current;
      const activeDrag = dragController?.getCurrent();
      if (dragController && activeDrag) {
        e.preventDefault();
        e.stopPropagation();
        e.stopImmediatePropagation();
        const activePointer = clipDragPointerRef.current;
        clipDragPointerRef.current = null;
        if (activePointer?.element.hasPointerCapture(activePointer.pointerId)) {
          activePointer.element.releasePointerCapture(activePointer.pointerId);
        }
        if (activeDrag.mode === "move" || activeDrag.mode === "group-move") {
          suppressNextClipClickRef.current = true;
        }
        dragController.cancel();
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, []);

  const panTimeline = (direction: -1 | 1) => {
    const el = tracksContainerRef.current;
    if (!el) return;
    const step = Math.max(120, Math.round(el.clientWidth * 0.25));
    el.scrollLeft = Math.max(
      0,
      Math.min(el.scrollWidth - el.clientWidth, el.scrollLeft + direction * step),
    );
  };

  const activeTrackSet = useMemo(() => new Set(activeTrackIds), [activeTrackIds]);
  const visibleTracks = useMemo(() => {
    if (showAllTracks) return tracks;
    return tracks.filter((t) => {
      if (t.clips.length > 0 || activeTrackSet.has(t.id)) return true;
      if (
        draggingPayload === "media" &&
        !t.locked &&
        (t.id === "v1" || t.id === "v2" || t.id === "a1" || t.id === "a2")
      ) {
        return true;
      }
      return false;
    });
  }, [tracks, activeTrackSet, showAllTracks, draggingPayload]);
  const selectedSet = useMemo(() => new Set(selectedClipIds), [selectedClipIds]);
  const timelineClipOrder = useMemo(
    () =>
      tracks.flatMap((track) =>
        [...track.clips].sort((a, b) => a.start_sec - b.start_sec).map((clip) => clip.id),
      ),
    [tracks],
  );
  const unlockedSelectedClips = useMemo(
    () =>
      tracks.flatMap((track) =>
        track.locked ? [] : track.clips.filter((clip) => selectedSet.has(clip.id)),
      ),
    [tracks, selectedSet],
  );

  const mediaById = useMemo(
    () => new Map(mediaPool.map((asset) => [asset.id, asset])),
    [mediaPool],
  );
  const waveformPeaksByClipId = useMemo(() => {
    const map = new Map<string, number[]>();
    for (const track of tracks) {
      if (track.kind !== "a_roll" && track.kind !== "voice" && track.kind !== "music") {
        continue;
      }
      for (const clip of track.clips) {
        if (clip.payload.kind !== "media") continue;
        const asset = mediaById.get(clip.payload.media_id);
        const rawPeaks = asset?.intelligence.waveform_peaks ?? [];
        if (rawPeaks.length === 0) continue;
        map.set(
          clip.id,
          sliceWaveformPeaks(
            rawPeaks,
            asset?.intelligence.duration_sec ?? 0,
            clip.source_in_sec,
            clip.duration_sec,
          ),
        );
      }
    }
    return map;
  }, [tracks, mediaById]);

  const playheadSliderRef = useRef<HTMLDivElement | null>(null);
  const rulerPlayheadRef = useRef<HTMLDivElement | null>(null);
  const tracksPlayheadRef = useRef<HTMLDivElement | null>(null);
  const laneWidthRef = useRef<number>(0);
  const isSliderFocusedRef = useRef<boolean>(false);
  const isPlayingRef = useRef<boolean>(isPlaying);
  const lastAriaWriteMsRef = useRef<number>(-Infinity);
  const lastAriaNowRef = useRef<string | null>(null);
  const lastAriaTextRef = useRef<string | null>(null);
  const safeFps = Math.max(1, Math.round(fps));
  const timelineSpan = totalDurationSec > 0 ? Math.max(12, Math.ceil(totalDurationSec + 2)) : 20;
  const hasVisibleTracks = visibleTracks.length > 0;

  const applyPlayheadTransform = useCallback(
    (sec: number) => {
      const xPx = computePlayheadOffsetPx(sec, timelineSpan, laneWidthRef.current);
      const transform = formatPlayheadTransform(xPx);
      if (rulerPlayheadRef.current) {
        rulerPlayheadRef.current.style.transform = transform;
      }
      if (tracksPlayheadRef.current) {
        tracksPlayheadRef.current.style.transform = transform;
      }
    },
    [timelineSpan],
  );
  const applyPlayheadTransformRef = useRef(applyPlayheadTransform);
  applyPlayheadTransformRef.current = applyPlayheadTransform;

  const syncPlayheadAria = useCallback(
    (sec: number, forceImmediate: boolean) => {
      const slider = playheadSliderRef.current;
      if (!slider) return;
      const nowMs = performance.now();
      if (
        !shouldSyncPlayheadAria({
          isPlaying: isPlayingRef.current,
          isSliderFocused: isSliderFocusedRef.current,
          forceImmediate,
          nowMs,
          lastWriteMs: lastAriaWriteMsRef.current,
        })
      ) {
        return;
      }
      const nextNow = String(Number(sec.toFixed(2)));
      const nextText = `${formatTimecode(sec, safeFps)} of ${formatTimecode(timelineSpan, safeFps)}`;
      if (lastAriaNowRef.current !== nextNow) {
        slider.setAttribute("aria-valuenow", nextNow);
        lastAriaNowRef.current = nextNow;
      }
      if (lastAriaTextRef.current !== nextText) {
        slider.setAttribute("aria-valuetext", nextText);
        lastAriaTextRef.current = nextText;
      }
      lastAriaWriteMsRef.current = nowMs;
    },
    [timelineSpan, safeFps],
  );
  const syncPlayheadAriaRef = useRef(syncPlayheadAria);
  syncPlayheadAriaRef.current = syncPlayheadAria;

  useLayoutEffect(() => {
    const slider = playheadSliderRef.current;
    if (!slider) return;
    laneWidthRef.current = slider.getBoundingClientRect().width;
    applyPlayheadTransformRef.current(playheadStore.getTime());

    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver((entries) => {
      const entry = entries[entries.length - 1];
      if (!entry) return;
      const nextWidth = entry.contentRect.width;
      if (nextWidth !== laneWidthRef.current) {
        laneWidthRef.current = nextWidth;
        applyPlayheadTransformRef.current(playheadStore.getTime());
      }
    });
    observer.observe(slider);
    return () => observer.disconnect();
  }, [playheadStore]);

  useLayoutEffect(() => {
    const slider = playheadSliderRef.current;
    if (slider) {
      laneWidthRef.current = slider.getBoundingClientRect().width;
    }
    applyPlayheadTransform(playheadStore.getTime());
  }, [zoom, timelineSpan, hasVisibleTracks, playheadStore, applyPlayheadTransform]);

  useLayoutEffect(() => {
    const cur = playheadStore.getTime();
    applyPlayheadTransform(cur);
    syncPlayheadAria(cur, true);
    return playheadStore.subscribe((sec) => {
      if (!playheadScrubControllerRef.current?.isScrubbing()) {
        applyPlayheadTransform(sec);
        syncPlayheadAria(sec, false);
      }
    });
  }, [playheadStore, applyPlayheadTransform, syncPlayheadAria]);

  useLayoutEffect(() => {
    const wasPlaying = isPlayingRef.current;
    isPlayingRef.current = isPlaying;
    if (wasPlaying && !isPlaying) {
      syncPlayheadAria(playheadStore.getTime(), true);
    }
  }, [isPlaying, playheadStore, syncPlayheadAria]);

  const { ticks: rulerTicks } = useMemo(
    () => computeRulerTicks(timelineSpan, zoom),
    [timelineSpan, zoom],
  );

  const latestStateRef = useRef({
    selectedClipIds,
    selectedSet,
    selectionAnchorId,
    timelineClipOrder,
    unlockedSelectedClips,
    snapEnabled,
    multiSelectMode,
    timelineSpan,
    mediaById,
    onSelectionChange,
    onGroupMove,
    onTrimOrMoveClip,
    onSeek,
  });
  latestStateRef.current = {
    selectedClipIds,
    selectedSet,
    selectionAnchorId,
    timelineClipOrder,
    unlockedSelectedClips,
    snapEnabled,
    multiSelectMode,
    timelineSpan,
    mediaById,
    onSelectionChange,
    onGroupMove,
    onTrimOrMoveClip,
    onSeek,
  };

  const seekFromPointer = useCallback((el: HTMLDivElement, clientX: number) => {
    const rect = el.getBoundingClientRect();
    if (rect.width <= 0) return;
    const span = latestStateRef.current.timelineSpan;
    const ratio = Math.max(0, Math.min(1, (clientX - rect.left) / rect.width));
    const nextSec = Math.min(span, ratio * span);
    latestStateRef.current.onSeek(nextSec);
    syncPlayheadAriaRef.current(nextSec, true);
  }, []);

  const beginPlayheadScrub = useCallback(
    (e: React.PointerEvent<HTMLDivElement>) => {
      if (e.button !== 0) return;
      const controller = playheadScrubControllerRef.current;
      if (!controller) return;
      const rect = e.currentTarget.getBoundingClientRect();
      const started = controller.begin(
        rect,
        playheadStore.getTime(),
        e.clientX,
        e.clientY,
        latestStateRef.current.timelineSpan,
      );
      if (!started) return;
      e.currentTarget.setPointerCapture(e.pointerId);
      playheadPointerRef.current = {
        element: e.currentTarget,
        pointerId: e.pointerId,
      };
    },
    [playheadStore],
  );

  const updatePlayheadScrub = useCallback(
    (e: React.PointerEvent<HTMLDivElement>) => {
      const controller = playheadScrubControllerRef.current;
      if (!controller || !controller.isActive()) return;
      controller.move(e.clientX, e.clientY);
    },
    [],
  );

  const finishPlayheadScrub = useCallback(
    (e: React.PointerEvent<HTMLDivElement>) => {
      const controller = playheadScrubControllerRef.current;
      if (!controller || !controller.isActive()) return;
      if (e.currentTarget.hasPointerCapture(e.pointerId)) {
        e.currentTarget.releasePointerCapture(e.pointerId);
      }
      playheadPointerRef.current = null;
      const result = controller.finish(e.clientX, e.clientY);
      if (!result) return;
      if (result.committed) {
        latestStateRef.current.onSeek(result.finalTimeSec);
        syncPlayheadAriaRef.current(result.finalTimeSec, true);
      } else {
        applyPlayheadTransformRef.current(result.initialTimeSec);
      }
    },
    [],
  );

  const cancelPlayheadScrub = useCallback(
    (e: React.PointerEvent<HTMLDivElement>) => {
      const controller = playheadScrubControllerRef.current;
      if (!controller || !controller.isActive()) return;
      if (e.currentTarget.hasPointerCapture(e.pointerId)) {
        e.currentTarget.releasePointerCapture(e.pointerId);
      }
      playheadPointerRef.current = null;
      const initialTime = controller.cancel();
      if (initialTime !== null) {
        applyPlayheadTransformRef.current(initialTime);
      }
    },
    [],
  );

  const resetZoomFit = () => {
    const removedControl =
      document.activeElement instanceof HTMLElement ? document.activeElement : null;
    scheduleFocusHandoff(
      [() => zoomInButtonRef.current, () => snapButtonRef.current],
      { removedControl },
    );
    setZoom(1);
    if (tracksContainerRef.current) {
      tracksContainerRef.current.scrollLeft = 0;
    }
  };

  const handleClipClick = useCallback(
    (e: React.MouseEvent | React.KeyboardEvent, clipId: string) => {
      e.stopPropagation();
      if (e.type === "click" && suppressNextClipClickRef.current) {
        suppressNextClipClickRef.current = false;
        return;
      }
      const {
        selectedClipIds: curSelectedIds,
        selectionAnchorId: curAnchorId,
        timelineClipOrder: curOrder,
        multiSelectMode: curMultiSelectMode,
        onSelectionChange: emitSelection,
      } = latestStateRef.current;
      const isToggle = e.metaKey || e.ctrlKey;
      const result = resolveClipClickSelection({
        selectedIds: curSelectedIds,
        clipId,
        order: curOrder,
        anchorId: curAnchorId,
        shiftKey: e.shiftKey,
        toggleKey: isToggle,
        multiSelectMode: curMultiSelectMode,
      });
      emitSelection(result.ids, result.anchorId);
      if (curMultiSelectMode || isToggle || e.shiftKey) {
        announce(
          result.ids.length === 0
            ? "Selection cleared."
            : `${countOf(result.ids.length, "clip")} selected.`,
          "polite",
        );
      }
    },
    [announce],
  );

  const handleClipKeyDown = useCallback(
    (
      e: React.KeyboardEvent,
      track: Track,
      clip: Clip,
      selected: boolean,
      maxMediaDurationSec: number | null,
    ) => {
      const {
        selectedClipIds: curSelectedIds,
        multiSelectMode: curMultiSelectMode,
        onSelectionChange: emitSelection,
        onGroupMove: emitGroupMove,
        onTrimOrMoveClip: emitTrimOrMove,
      } = latestStateRef.current;

      if (e.key === "Enter") {
        e.preventDefault();
        e.stopPropagation();
        if (e.shiftKey || e.metaKey || e.ctrlKey || curMultiSelectMode) {
          handleClipClick(e, clip.id);
        } else if (selected && curSelectedIds.length === 1) {
          emitSelection([], null);
        } else {
          emitSelection([clip.id], clip.id);
        }
        return;
      }

      const edit = computeKeyboardClipEdit(
        clip,
        track,
        e.key,
        {
          shiftKey: e.shiftKey,
          altKey: e.altKey,
          ctrlKey: e.ctrlKey,
          metaKey: e.metaKey,
        },
        {
          maxMediaDurationSec,
          isMultiSelected:
            selected && curSelectedIds.length > 1 && Boolean(emitGroupMove),
        },
      );
      if (!edit.handled) return;
      e.preventDefault();
      e.stopPropagation();
      const suppressWorkspaceAnnouncement = Boolean(edit.announcement);
      if (edit.isGroupMove && edit.groupDeltaSec !== undefined && emitGroupMove) {
        emitGroupMove(edit.groupDeltaSec, {
          suppressAnnouncement: suppressWorkspaceAnnouncement,
        });
      } else if (edit.patch && emitTrimOrMove) {
        emitTrimOrMove(track.id, clip.id, edit.patch, {
          suppressAnnouncement: suppressWorkspaceAnnouncement,
        });
      }
      if (edit.announcement) {
        announceDebounced("timeline-edit", edit.announcement, {
          politeness: "polite",
        });
      }
    },
    [announceDebounced, handleClipClick],
  );

  const beginClipDrag = useCallback(
    (
      e: React.PointerEvent,
      track: Track,
      clip: Clip,
      mode: "move" | "trim-left" | "trim-right",
    ) => {
      suppressNextClipClickRef.current = false;
      if (e.button !== 0) return;
      const {
        multiSelectMode: curMultiSelectMode,
        onGroupMove: emitGroupMove,
        onTrimOrMoveClip: emitTrimOrMove,
        selectedSet: curSelectedSet,
        selectedClipIds: curSelectedIds,
        unlockedSelectedClips: curUnlockedSelected,
        mediaById: curMediaById,
      } = latestStateRef.current;
      // Let modifier clicks or multi-select mode select without starting a drag
      if (mode === "move" && (curMultiSelectMode || e.metaKey || e.ctrlKey || e.shiftKey)) {
        e.stopPropagation();
        return;
      }

      const isGroupMove =
        mode === "move" &&
        Boolean(emitGroupMove) &&
        curSelectedSet.has(clip.id) &&
        curSelectedIds.length > 1;
      if (!isGroupMove && (track.locked || !emitTrimOrMove)) return;
      if (isGroupMove && curUnlockedSelected.length === 0) return;

      e.stopPropagation();
      const laneEl = (e.currentTarget as HTMLElement).closest<HTMLElement>(
        "[data-timeline-lane]",
      );
      const laneWidth = laneEl?.getBoundingClientRect().width ?? 0;
      if (laneWidth <= 0) return;

      const targetEl = e.currentTarget as HTMLElement;
      targetEl.setPointerCapture(e.pointerId);
      clipDragPointerRef.current = { element: targetEl, pointerId: e.pointerId };
      const state: ClipDragPreview = {
        trackId: track.id,
        clipId: clip.id,
        mode: isGroupMove ? "group-move" : mode,
        originX: e.clientX,
        laneWidth,
        origStart: clip.start_sec,
        origDur: clip.duration_sec,
        origSourceIn: clip.source_in_sec,
        maxDur: computeClipMaxDurationSec(clip, curMediaById),
        curStart: clip.start_sec,
        curDur: clip.duration_sec,
        curSourceIn: clip.source_in_sec,
        groupDeltaSec: 0,
        groupMoved: false,
        active: false,
      };
      dragControllerRef.current?.begin(state);
    },
    [],
  );

  const updateClipDrag = useCallback((e: React.PointerEvent) => {
    const controller = dragControllerRef.current;
    if (!controller || !controller.getCurrent()) return;
    e.stopPropagation();
    const {
      timelineSpan: curSpan,
      snapEnabled: curSnap,
      unlockedSelectedClips: curUnlockedSelected,
    } = latestStateRef.current;
    controller.move(e.clientX, {
      timelineSpan: curSpan,
      snapEnabled: curSnap,
      unlockedSelectedClips: curUnlockedSelected,
    });
  }, []);

  const finishClipDrag = useCallback((e: React.PointerEvent) => {
    const controller = dragControllerRef.current;
    if (!controller || !controller.getCurrent()) return;
    e.stopPropagation();
    const targetEl = e.currentTarget as HTMLElement;
    if (targetEl.hasPointerCapture(e.pointerId)) {
      targetEl.releasePointerCapture(e.pointerId);
    }
    clipDragPointerRef.current = null;
    const st = controller.finish();
    if (!st) return;

    if (!st.active) {
      // Tap did not exceed drag threshold: let click select only if released within bounds.
      const rect = targetEl.getBoundingClientRect();
      const releasedInside =
        e.clientX >= rect.left &&
        e.clientX <= rect.right &&
        e.clientY >= rect.top &&
        e.clientY <= rect.bottom;
      if (!releasedInside && (st.mode === "move" || st.mode === "group-move")) {
        suppressNextClipClickRef.current = true;
      }
      return;
    }

    if (st.mode === "move" || st.mode === "group-move") {
      suppressNextClipClickRef.current = true;
    }

    const {
      onGroupMove: emitGroupMove,
      onTrimOrMoveClip: emitTrimOrMove,
      onSelectionChange: emitSelection,
    } = latestStateRef.current;

    if (st.mode === "group-move") {
      if (Math.abs(st.groupDeltaSec) > 0.01 && emitGroupMove) {
        emitGroupMove(st.groupDeltaSec);
      }
      return;
    }

    emitSelection([st.clipId], st.clipId);

    const changed =
      Math.abs(st.curStart - st.origStart) > 0.01 ||
      Math.abs(st.curDur - st.origDur) > 0.01 ||
      Math.abs(st.curSourceIn - st.origSourceIn) > 0.01;
    if (changed && emitTrimOrMove) {
      emitTrimOrMove(st.trackId, st.clipId, {
        new_start_sec: st.curStart,
        new_duration_sec: st.curDur,
        new_source_in_sec: st.curSourceIn,
      });
    }
  }, []);

  const cancelClipDrag = useCallback((e: React.PointerEvent) => {
    const controller = dragControllerRef.current;
    const activeDrag = controller?.getCurrent();
    if (!controller || !activeDrag) return;
    e.stopPropagation();
    const targetEl = e.currentTarget as HTMLElement;
    if (targetEl.hasPointerCapture(e.pointerId)) {
      targetEl.releasePointerCapture(e.pointerId);
    }
    clipDragPointerRef.current = null;
    if (activeDrag.mode === "move" || activeDrag.mode === "group-move") {
      suppressNextClipClickRef.current = true;
    }
    controller.cancel();
  }, []);

  const beginLanePointerDown = useCallback(
    (e: React.PointerEvent<HTMLDivElement>) => {
      if (e.button !== 0) return;
      const container = tracksContainerRef.current;
      if (!container) {
        seekFromPointer(e.currentTarget, e.clientX);
        return;
      }
      const {
        selectedClipIds: curSelectedIds,
        multiSelectMode: curMultiSelectMode,
      } = latestStateRef.current;
      lastMarqueeSelectionRef.current = curSelectedIds;
      e.currentTarget.setPointerCapture(e.pointerId);
      marqueeControllerRef.current?.begin(
        container,
        e.clientX,
        e.clientY,
        e.shiftKey || curMultiSelectMode,
        curSelectedIds,
      );
    },
    [seekFromPointer],
  );

  const updateLanePointerMove = useCallback(
    (e: React.PointerEvent<HTMLDivElement>) => {
      const controller = marqueeControllerRef.current;
      if (
        !controller ||
        !controller.isActive() ||
        dragControllerRef.current?.getCurrent()
      ) {
        return;
      }
      const container = tracksContainerRef.current;
      if (!container) return;
      controller.move(e.clientX, e.clientY, container.scrollLeft, container.scrollTop);
    },
    [],
  );

  const finishLanePointerUp = useCallback(
    (e: React.PointerEvent<HTMLDivElement>) => {
      const controller = marqueeControllerRef.current;
      if (!controller || !controller.isActive()) return;
      if (e.currentTarget.hasPointerCapture(e.pointerId)) {
        e.currentTarget.releasePointerCapture(e.pointerId);
      }
      const draft = controller.finish();
      if (draft && !draft.active) {
        seekFromPointer(e.currentTarget, e.clientX);
      }
    },
    [seekFromPointer],
  );

  const cancelLanePointer = useCallback(
    (e: React.PointerEvent<HTMLDivElement>) => {
      const controller = marqueeControllerRef.current;
      if (!controller || !controller.isActive()) return;
      if (e.currentTarget.hasPointerCapture(e.pointerId)) {
        e.currentTarget.releasePointerCapture(e.pointerId);
      }
      controller.cancel();
    },
    [],
  );

  const marqueeBoxStyle =
    marquee && marquee.active
      ? {
          left: Math.min(marquee.originX, marquee.curX),
          top: Math.min(marquee.originY, marquee.curY),
          width: Math.abs(marquee.curX - marquee.originX),
          height: Math.abs(marquee.curY - marquee.originY),
        }
      : null;

  return (
    <section
      ref={containerRef}
      tabIndex={-1}
      aria-label="Timeline"
      data-cursor-anchor="timeline"
      style={
        heightPx
          ? ({ "--timeline-height": `${heightPx}px` } as CSSProperties)
          : undefined
      }
      className={`solaris-panel flex flex-col overflow-hidden rounded-xl focus:outline-none ${
        heightPx
          ? "min-h-[var(--timeline-height)] lg:h-[var(--timeline-height)] lg:min-h-0"
          : "min-h-0"
      }`}
    >
      {/* Transport Bar */}
      <StudioToolbar className="min-h-9 shrink-0 gap-x-2 gap-y-1.5 border-b border-areia/[0.08] px-3 py-1.5 sm:py-1">
        <StudioToolbarGroup className="gap-x-2 gap-y-1.5">
          <div className="flex shrink-0 items-center gap-1.5">
            <button
              type="button"
              onClick={() => onSeek(0)}
              className="solaris-target-24 grid min-h-6 min-w-6 place-items-center rounded-full border border-border-control text-areia/75 transition-colors hover:bg-accent hover:text-areia motion-reduce:transition-none"
              aria-label="Jump to start"
              title="Jump to start"
            >
              <SkipBack className="h-3 w-3" />
            </button>
            <button
              type="button"
              onClick={() => onSeek(Math.max(0, playheadStore.getTime() - 1))}
              className="solaris-target-24 grid min-h-6 min-w-6 place-items-center rounded-full border border-border-control text-areia/65 transition-colors hover:bg-accent hover:text-areia motion-reduce:transition-none"
              aria-label="Step back 1 second"
              title="Step back 1s"
            >
              <ChevronLeft className="h-3 w-3" />
            </button>
            <button
              type="button"
              onClick={onTogglePlay}
              className="solaris-target-24 grid h-7 w-7 shrink-0 place-items-center rounded-full bg-primary text-primary-ink shadow-[0_0_14px_-2px_rgba(240,90,0,0.7)] transition-transform hover:scale-105 active:scale-95 motion-reduce:transition-none"
              aria-label={isPlaying ? "Pause" : "Play"}
              title={isPlaying ? "Pause (Space)" : "Play (Space)"}
            >
              {isPlaying ? (
                <Pause className="h-3.5 w-3.5 fill-current" />
              ) : (
                <Play className="h-3.5 w-3.5 translate-x-[0.5px] fill-current" />
              )}
            </button>
            <button
              type="button"
              onClick={() => onSeek(Math.min(timelineSpan, playheadStore.getTime() + 1))}
              className="solaris-target-24 grid min-h-6 min-w-6 place-items-center rounded-full border border-border-control text-areia/65 transition-colors hover:bg-accent hover:text-areia motion-reduce:transition-none"
              aria-label="Step forward 1 second"
              title="Step forward 1s"
            >
              <ChevronRight className="h-3 w-3" />
            </button>
          </div>

          <div className="flex shrink-0 flex-wrap items-baseline gap-1.5 sm:ml-1">
            <PlayheadTimecode playheadStore={playheadStore} fps={safeFps} />
            <span className="tabular-nums text-caption text-text-muted">
              / {formatTimecode(timelineSpan, safeFps)}
            </span>
          </div>

          {onTargetTrackChange && (
            <div className="flex min-w-0 max-w-full items-center sm:ml-1 sm:border-l sm:border-areia/12 sm:pl-2">
              <TargetTrackSelect
                tracks={tracks}
                group={activeTargetGroup}
                targetTracks={targetTracks}
                onTargetTrackChange={onTargetTrackChange}
              />
            </div>
          )}

          {selectedClipIds.length > 0 && (
            <div className="flex min-w-0 max-w-full flex-wrap items-center gap-1 sm:ml-1.5 sm:border-l sm:border-areia/12 sm:pl-2">
              {selectedClipIds.length > 1 && (
                <span className="tabular-nums mr-0.5 rounded-full border border-amarelo-ideias/35 bg-amarelo-ideias/15 px-2 py-0.5 text-2xs leading-tight font-medium text-amarelo-ideias">
                  {selectedClipIds.length} selected
                </span>
              )}
              {onSplitSelected && (
                <button
                  type="button"
                  onClick={onSplitSelected}
                  className="solaris-target-24 flex min-h-6 items-center gap-1 rounded-full border border-border-control bg-void/70 px-2.5 py-0.5 text-2xs leading-tight text-areia/85 transition-colors hover:border-laranja-criacao/50 hover:bg-accent motion-reduce:transition-none"
                  title={`Split selected clip(s) at playhead (${singleKeyShortcuts ? "S or Ctrl/Cmd+Shift+S" : "Ctrl/Cmd+Shift+S"})`}
                >
                  <Scissors className="h-3 w-3 shrink-0 text-laranja-criacao" />
                  <span>Split</span>
                </button>
              )}
              {onDeleteSelected && (
                <button
                  type="button"
                  onClick={onDeleteSelected}
                  className="solaris-target-24 flex min-h-6 items-center gap-1 rounded-full border border-border-control bg-void/70 px-2.5 py-0.5 text-2xs leading-tight text-areia/85 transition-colors hover:border-vermelho-foco/60 hover:bg-vermelho-foco/20 motion-reduce:transition-none"
                  title="Delete selected clip(s) (Delete)"
                >
                  <Trash2 className="h-3 w-3 shrink-0 text-vermelho-foco" />
                  <span>Delete</span>
                </button>
              )}
              <SolarButton
                onClick={(e) => {
                  scheduleFocusHandoff(
                    [() => multiSelectButtonRef.current, () => snapButtonRef.current],
                    {
                      removedControl: e.currentTarget,
                      deferUntilRemoved: true,
                    },
                  );
                  onSelectionChange([], null);
                  announce("Selection cleared.");
                }}
                aria-label="Clear selection"
                title="Clear selection (Escape)"
                className="solaris-target-24 flex min-h-6 items-center gap-1 rounded-full bg-void/70 px-2.5 py-0.5 text-2xs leading-tight text-areia/75 hover:bg-accent hover:text-areia"
              >
                <span>Clear</span>
              </SolarButton>
            </div>
          )}
        </StudioToolbarGroup>

        <StudioToolbarGroup className="gap-x-2 gap-y-1.5 text-caption text-areia/60">
          <SolarToggleButton
            ref={multiSelectButtonRef}
            mode="pressed"
            outlined
            active={multiSelectMode}
            accentTone="gold"
            onClick={() => {
              const next = !multiSelectMode;
              setMultiSelectMode(next);
              announce(
                next
                  ? "Multi-select mode on. Click clips to add or remove them from selection."
                  : "Multi-select mode off.",
                "polite",
              );
            }}
            aria-label="Multi-select"
            title={
              multiSelectMode
                ? "Multi-select mode on — click clips to toggle selection (click to exit before dragging clips)"
                : "Multi-select mode — click multiple clips without dragging or holding modifier keys"
            }
            className={`solaris-target-24 flex min-h-6 items-center gap-1 rounded-full px-2 py-0.5 text-2xs leading-tight font-medium transition-colors motion-reduce:transition-none ${
              multiSelectMode
                ? "bg-amarelo-ideias/12 text-amarelo-ideias"
                : "bg-void/65 text-areia/55 hover:bg-accent hover:text-areia"
            }`}
          >
            <ListChecks className="h-3 w-3 shrink-0" />
            <span className="hidden sm:inline">Multi-select</span>
          </SolarToggleButton>
          <SolarToggleButton
            ref={snapButtonRef}
            active={snapEnabled}
            accentTone="gold"
            onClick={() => setSnapEnabled((v) => !v)}
            title={snapEnabled ? "Snapping enabled (0.1s grid)" : "Snapping disabled"}
            className={`solaris-target-24 flex min-h-6 items-center gap-1 rounded-full border px-2 py-0.5 text-2xs leading-tight font-medium transition-colors motion-reduce:transition-none ${
              snapEnabled
                ? "bg-amarelo-ideias/12 text-amarelo-ideias"
                : "border-border-control bg-void/65 text-areia/55 hover:bg-accent hover:text-areia"
            }`}
          >
            <Magnet className="h-3 w-3 shrink-0" />
            <span className="hidden sm:inline">Snap</span>
          </SolarToggleButton>

          <div className="flex items-center gap-0.5 rounded-full border border-border-control bg-void/65 px-0.5 py-0">
            <CompactIconButton
              ref={zoomOutButtonRef}
              shape="pill"
              onClick={() => {
                const nextZoom = Math.max(1, Number((zoom - 0.5).toFixed(1)));
                if (nextZoom <= 1) {
                  scheduleFocusHandoff(
                    [() => zoomInButtonRef.current, () => snapButtonRef.current],
                    { removedControl: zoomOutButtonRef.current },
                  );
                }
                setZoom(nextZoom);
              }}
              disabled={zoom <= 1}
              className="text-areia/75 hover:bg-accent hover:text-areia disabled:opacity-35"
              aria-label="Zoom out timeline"
              title="Zoom out"
            >
              <ZoomOut className="h-3 w-3" />
            </CompactIconButton>
            <span className="tabular-nums min-w-[2rem] px-0.5 text-center text-2xs text-areia/85">
              {zoom.toFixed(1)}×
            </span>
            <CompactIconButton
              ref={zoomInButtonRef}
              shape="pill"
              onClick={() => {
                const nextZoom = Math.min(4, Number((zoom + 0.5).toFixed(1)));
                if (nextZoom >= 4) {
                  scheduleFocusHandoff(
                    [() => zoomOutButtonRef.current, () => snapButtonRef.current],
                    { removedControl: zoomInButtonRef.current },
                  );
                }
                setZoom(nextZoom);
              }}
              disabled={zoom >= 4}
              className="text-areia/75 hover:bg-accent hover:text-areia disabled:opacity-35"
              aria-label="Zoom in timeline"
              title="Zoom in"
            >
              <ZoomIn className="h-3 w-3" />
            </CompactIconButton>
            {zoom > 1 && (
              <CompactTabButton
                onClick={resetZoomFit}
                className="ml-0.5 border border-border-control bg-carbono px-2 text-3xs font-medium text-amarelo-ideias hover:border-amarelo-ideias/50"
                title="Reset zoom to fit timeline"
              >
                Fit
              </CompactTabButton>
            )}
          </div>

          {onCycleHeight && (
            <SolarButton
              onClick={onCycleHeight}
              aria-label={`Timeline height: ${heightPresetLabel ?? "Standard"}. Click to cycle preset`}
              title="Cycle timeline height (Compact, Standard, Tall)"
              className="solaris-target-24 flex min-h-6 items-center gap-1 rounded-full bg-void/65 px-2 py-0.5 text-2xs leading-tight font-medium text-areia/75 hover:border-laranja-criacao/45 hover:bg-accent hover:text-areia"
            >
              <ChevronsUpDown className="h-3 w-3 shrink-0 text-areia/60" />
              <span>{heightPresetLabel ?? "Height"}</span>
            </SolarButton>
          )}

          {zoom > 1 && (
            <div className="flex items-center overflow-hidden rounded-full border border-border-control bg-void/65">
              <button
                type="button"
                onClick={() => panTimeline(-1)}
                aria-label="Pan timeline left"
                title="Pan timeline left"
                className="solaris-target-24 grid min-h-6 min-w-6 place-items-center border-r border-border-control text-areia/75 transition-colors hover:bg-accent hover:text-areia motion-reduce:transition-none"
              >
                <ChevronLeft className="h-3 w-3" />
              </button>
              <button
                type="button"
                onClick={() => panTimeline(1)}
                aria-label="Pan timeline right"
                title="Pan timeline right"
                className="solaris-target-24 grid min-h-6 min-w-6 place-items-center text-areia/75 transition-colors hover:bg-accent hover:text-areia motion-reduce:transition-none"
              >
                <ChevronRight className="h-3 w-3" />
              </button>
            </div>
          )}

          {onToggleSingleKeyShortcuts && (
            <SolarToggleButton
              active={singleKeyShortcuts}
              outlined
              accentTone="gold"
              onClick={onToggleSingleKeyShortcuts}
              aria-label={formatSingleKeySplitAriaLabel()}
              title={
                singleKeyShortcuts
                  ? "Single-key S split enabled (off by default). Ctrl/Cmd+Shift+S also splits. Click to disable single-key S."
                  : "Single-key S split is off by default (use Ctrl/Cmd+Shift+S to split). Click to enable single-key S."
              }
              className={`solaris-target-24 flex min-h-6 items-center gap-1 rounded-full px-2 py-0.5 text-2xs leading-tight font-medium transition-colors motion-reduce:transition-none ${
                singleKeyShortcuts
                  ? "bg-amarelo-ideias/12 text-amarelo-ideias"
                  : "bg-void/65 text-areia/70 hover:bg-accent hover:text-areia"
              }`}
            >
              <Keyboard className="h-3 w-3 shrink-0" aria-hidden="true" />
              <span className="hidden md:inline">{SINGLE_KEY_SPLIT_VISIBLE_LABEL}</span>
            </SolarToggleButton>
          )}
        </StudioToolbarGroup>
      </StudioToolbar>

      {/* Tracks */}
      <div
        ref={tracksContainerRef}
        onWheel={(e) => {
          const el = tracksContainerRef.current;
          if (!el) return;
          if (e.ctrlKey || e.metaKey) {
            e.preventDefault();
            const delta = e.deltaY < 0 ? 0.25 : -0.25;
            setZoom((z) => Math.max(1, Math.min(4, Number((z + delta).toFixed(2)))));
            return;
          }
          if (zoom > 1 && (Math.abs(e.deltaX) > 0 || e.shiftKey)) {
            const pan = Math.abs(e.deltaX) > 0 ? e.deltaX : e.deltaY;
            el.scrollLeft += pan;
          }
        }}
        onDragOver={(e) => {
          if (
            Boolean(onDropMediaOnTrack) &&
            e.dataTransfer.types.includes("application/x-solaris-media-id")
          ) {
            if (draggingPayload !== "media") setDraggingPayload("media");
          }
        }}
        onDragLeave={(e) => {
          if (!e.currentTarget.contains(e.relatedTarget as Node | null)) {
            setDraggingPayload(null);
          }
        }}
        onDrop={() => setDraggingPayload(null)}
        className={`relative flex min-h-[160px] flex-1 flex-col divide-y divide-areia/[0.06] overflow-y-auto solaris-scroll scroll-pl-48 scroll-pt-6 lg:min-h-0 ${
          zoom > 1 ? "overflow-x-auto" : "overflow-x-hidden"
        }`}
      >
        {/* Timecode Ruler */}
        <div className="sticky top-0 z-20 flex min-h-6 shrink-0 items-stretch bg-void/95 backdrop-blur-sm">
          <div className="sticky left-0 z-30 flex w-48 shrink-0 flex-wrap items-center justify-between gap-1 border-r border-areia/10 bg-void/95 px-2.5 py-0.5 text-2xs font-medium uppercase tracking-[0.12em] text-areia/50 backdrop-blur-sm">
            <h2>Tracks</h2>
            <button
              type="button"
              onClick={() => setShowAllTracks((v) => !v)}
              className="solaris-target-24 tabular-nums inline-flex min-h-6 items-center justify-center rounded-full border border-border-control bg-carbono/80 px-2 py-0.5 text-3xs leading-tight font-semibold tracking-normal text-areia/70 transition-colors hover:border-laranja-criacao/40 hover:bg-accent hover:text-areia motion-reduce:transition-none"
              title={
                showAllTracks
                  ? "Show only active tracks"
                  : `Show all ${tracks.length} tracks`
              }
              aria-pressed={showAllTracks}
            >
              {showAllTracks ? `All ${tracks.length}` : `${visibleTracks.length}/${tracks.length}`}
            </button>
          </div>
          <div
            ref={playheadSliderRef}
            role="slider"
            tabIndex={0}
            aria-label="Timeline playhead"
            aria-valuemin={0}
            aria-valuemax={timelineSpan}
            aria-valuenow={Number(playheadStore.getTime().toFixed(2))}
            aria-valuetext={`${formatTimecode(playheadStore.getTime(), safeFps)} of ${formatTimecode(timelineSpan, safeFps)}`}
            style={zoom > 1 ? { minWidth: `${Math.round(zoom * 100)}%` } : undefined}
            onPointerDown={beginPlayheadScrub}
            onPointerMove={updatePlayheadScrub}
            onPointerUp={finishPlayheadScrub}
            onPointerCancel={cancelPlayheadScrub}
            onFocus={() => {
              isSliderFocusedRef.current = true;
              syncPlayheadAria(playheadStore.getTime(), true);
            }}
            onBlur={() => {
              isSliderFocusedRef.current = false;
            }}
            onKeyDown={(e) => {
              const nextSec = computePlayheadKeySeek(
                playheadStore.getTime(),
                timelineSpan,
                e.key,
                e.shiftKey,
              );
              if (nextSec !== null) {
                e.preventDefault();
                onSeek(nextSec);
                syncPlayheadAria(nextSec, true);
              }
            }}
            className="group/ruler relative min-w-0 flex-1 cursor-pointer select-none focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-laranja-criacao"
          >
            {rulerTicks.map((tick) => (
              <div
                key={`${tick.sec}-${tick.major ? "M" : "m"}`}
                className="pointer-events-none absolute top-0 bottom-0 flex flex-col justify-between"
                style={{ left: `${tick.pct}%` }}
              >
                <span
                  className={
                    tick.major
                      ? "h-2 w-px bg-areia/25"
                      : "h-1 w-px bg-areia/12"
                  }
                />
                {tick.major && tick.pct < 98.5 && (
                  <span
                    className={`tabular-nums pb-0.5 text-3xs text-text-muted ${
                      tick.edge === "start"
                        ? "translate-x-1"
                        : tick.edge === "end"
                          ? "-translate-x-full pr-1"
                          : "-translate-x-1/2"
                    }`}
                  >
                    {tick.sec === 0 ? "0s" : `${tick.sec}s`}
                  </span>
                )}
              </div>
            ))}
            {/* Playhead Chevron Cap */}
            <div
              ref={rulerPlayheadRef}
              data-timeline-playhead-cap="true"
              className="pointer-events-none absolute top-0 bottom-0 left-0 z-10 will-change-transform"
              style={{ transform: "translate3d(0px, 0, 0)" }}
            >
              <div className="mx-auto flex -translate-x-1/2 flex-col items-center">
                <div className="h-[2px] w-3 rounded-t-sm bg-amarelo-ideias" />
                <div
                  className="h-2.5 w-3 bg-laranja-criacao shadow-[0_0_8px_rgba(240,90,0,0.85)]"
                  style={{ clipPath: "polygon(0 0, 100% 0, 100% 55%, 50% 100%, 0 55%)" }}
                />
              </div>
            </div>
          </div>
        </div>

        {visibleTracks.length === 0 ? (
          <div
            onDragOver={(e) => {
              const hasMedia =
                Boolean(onDropMediaOnTrack) &&
                e.dataTransfer.types.includes("application/x-solaris-media-id");
              if (hasMedia) {
                e.preventDefault();
                e.dataTransfer.dropEffect = "copy";
                setEmptyDropHover(true);
              }
            }}
            onDragLeave={() => setEmptyDropHover(false)}
            onDrop={(e) => {
              setEmptyDropHover(false);
              if (onDropMediaOnTrack) {
                const mediaId = e.dataTransfer.getData("application/x-solaris-media-id");
                if (mediaId) {
                  e.preventDefault();
                  const item = mediaById.get(mediaId);
                  const target =
                    item?.kind === "audio"
                      ? item.role_hint === "voice" || item.role_hint === "voiceover"
                        ? "a1"
                        : "a2"
                      : "v1";
                  onDropMediaOnTrack(target, mediaId, 0);
                }
              }
            }}
            className={`flex h-16 items-center justify-center px-4 text-center text-caption transition-colors motion-reduce:transition-none ${
              emptyDropHover
                ? "bg-laranja-criacao/15 text-areia"
                : "bg-void/35 text-text-muted"
            }`}
          >
            <span className="pointer-events-none">
              Timeline is empty — direct the swarm or drop media here to create channels.
            </span>
          </div>
        ) : null}

        {visibleTracks.length > 0 && (
          <div className="relative">
            <div className="flex flex-col divide-y divide-areia/[0.06]">
              {visibleTracks.map((track, trackIdx) => {
                const acceptsMediaDrop =
                  Boolean(onDropMediaOnTrack) &&
                  !track.locked &&
                  (track.id === "v1" || track.id === "v2" || track.id === "a1" || track.id === "a2");
                const isPopulated =
                  track.clips.length > 0 ||
                  activeTrackSet.has(track.id) ||
                  dropHoverTrackId === track.id;
                const isActiveTargetTrack =
                  !track.locked &&
                  (targetTracks.video === track.id || targetTracks.audio === track.id);
                const canTrimTrack = !track.locked && Boolean(onTrimOrMoveClip);
                const canShowWave =
                  track.kind === "a_roll" ||
                  track.kind === "voice" ||
                  track.kind === "music";

                return (
                  <div
                    key={track.id}
                    data-cursor-anchor={`timeline.track.${track.id}`}
                    className="flex min-h-[1.625rem] shrink-0 items-stretch"
                  >
                    {/* Track Header */}
                    <div
                      className={`sticky left-0 z-20 flex w-48 shrink-0 items-center justify-between gap-1 border-r border-areia/10 py-0.5 pr-1.5 pl-0 backdrop-blur-sm ${
                        isActiveTargetTrack ? "bg-carbono/95" : "bg-void/95"
                      }`}
                    >
                      <div
                        className="flex min-w-0 items-center gap-1.5"
                        title={`${track.code} ${track.name} · ${track.subtitle}`}
                      >
                        <span
                          className={`w-[3px] shrink-0 self-stretch ${
                            isActiveTargetTrack
                              ? "bg-amarelo-ideias opacity-100"
                              : `${isPopulated ? "opacity-100" : "opacity-45"} ${getTrackStripColor(track)}`
                          }`}
                        />
                        <div className="flex min-w-0 flex-wrap items-center gap-1">
                          <span
                            className={`text-2xs leading-tight font-semibold tracking-[0.08em] break-words ${
                              isActiveTargetTrack
                                ? "text-amarelo-ideias"
                                : isPopulated
                                  ? "text-areia"
                                  : "text-areia/65"
                            }`}
                          >
                            {track.code} {track.name}
                          </span>
                          {track.clips.length > 0 && (
                            <span className="tabular-nums shrink-0 rounded bg-grafite/90 px-1 text-3xs font-medium text-areia/60">
                              {track.clips.length}
                            </span>
                          )}
                        </div>
                      </div>
                      <div className="flex shrink-0 items-center gap-0">
                        <CompactIconButton
                          onClick={() => onToggleTrackFlag(track.id, "solo", !track.solo)}
                          aria-pressed={track.solo}
                          className={`text-3xs font-bold ${
                            track.solo
                              ? "bg-amarelo-ideias text-void"
                              : "text-text-muted hover:bg-accent hover:text-areia"
                          }`}
                          aria-label={`Solo ${track.code}`}
                          title={`Solo ${track.code}`}
                        >
                          S
                        </CompactIconButton>
                        <CompactIconButton
                          onClick={() => onToggleTrackFlag(track.id, "muted", !track.muted)}
                          aria-pressed={track.muted}
                          className={
                            track.muted
                              ? "border border-vermelho-foco/55 bg-vermelho-foco/25 text-areia"
                              : "text-icon-muted hover:bg-accent hover:text-areia"
                          }
                          aria-label={`Mute ${track.code}`}
                          title={`Mute ${track.code}`}
                        >
                          {track.muted ? <VolumeX className="h-3 w-3" /> : <Volume2 className="h-3 w-3" />}
                        </CompactIconButton>
                        <SolarToggleButton
                          mode="pressed"
                          active={track.locked}
                          accentTone="gold"
                          onClick={() => onToggleTrackFlag(track.id, "locked", !track.locked)}
                          className={`solaris-target-24 inline-flex h-6 w-6 shrink-0 items-center justify-center rounded transition-colors focus-visible:outline-offset-0 disabled:opacity-40 motion-reduce:transition-none ${
                            track.locked
                              ? "bg-amarelo-ideias/15 text-amarelo-ideias"
                              : "text-icon-muted hover:bg-accent hover:text-areia"
                          }`}
                          aria-label={`Lock ${track.code}`}
                          title={`Lock ${track.code}`}
                        >
                          {track.locked ? <Lock className="h-3 w-3" /> : <LockOpen className="h-3 w-3" />}
                        </SolarToggleButton>
                      </div>
                    </div>

                    {/* Track Lane */}
                    <div
                      data-timeline-lane
                      style={zoom > 1 ? { minWidth: `${Math.round(zoom * 100)}%` } : undefined}
                      onDragOver={(e) => {
                        const hasMedia =
                          acceptsMediaDrop &&
                          e.dataTransfer.types.includes("application/x-solaris-media-id");
                        if (hasMedia) {
                          e.preventDefault();
                          e.dataTransfer.dropEffect = "copy";
                          setDropHoverTrackId(track.id);
                        }
                      }}
                      onDragLeave={() => {
                        if (dropHoverTrackId === track.id) setDropHoverTrackId(null);
                      }}
                      onDrop={(e) => {
                        setDropHoverTrackId(null);
                        const rect = e.currentTarget.getBoundingClientRect();
                        const ratio =
                          rect.width > 0
                            ? Math.max(0, Math.min(1, (e.clientX - rect.left) / rect.width))
                            : 0;
                        const dropSec = ratio * timelineSpan;

                        if (!acceptsMediaDrop || !onDropMediaOnTrack) return;
                        const mediaId = e.dataTransfer.getData("application/x-solaris-media-id");
                        if (!mediaId) return;
                        e.preventDefault();
                        onDropMediaOnTrack(track.id, mediaId, snapTimeSec(dropSec, snapEnabled));
                      }}
                      onPointerDown={beginLanePointerDown}
                      onPointerMove={updateLanePointerMove}
                      onPointerUp={finishLanePointerUp}
                      onPointerCancel={cancelLanePointer}
                      className={`relative min-w-0 flex-1 cursor-pointer select-none transition-colors motion-reduce:transition-none ${
                        dropHoverTrackId === track.id
                          ? "bg-laranja-criacao/15"
                          : isActiveTargetTrack
                            ? "bg-amarelo-ideias/[0.06]"
                            : trackIdx % 2 === 0
                              ? "bg-void/55"
                              : "bg-void/38"
                      }`}
                    >
                      {track.clips.map((clip) => {
                        const selected = selectedSet.has(clip.id);
                        const isSinglePreview =
                          dragPreview !== null &&
                          dragPreview.mode !== "group-move" &&
                          dragPreview.trackId === track.id &&
                          dragPreview.clipId === clip.id;
                        const isGroupPreview =
                          dragPreview?.mode === "group-move" && selected && !track.locked;

                        const previewStartSec = isSinglePreview
                          ? dragPreview.curStart
                          : isGroupPreview
                            ? Math.max(0, clip.start_sec + dragPreview.groupDeltaSec)
                            : undefined;
                        const previewDurSec = isSinglePreview
                          ? dragPreview.curDur
                          : undefined;
                        const previewSourceInSec = isSinglePreview
                          ? dragPreview.curSourceIn
                          : undefined;

                        const mediaAsset =
                          clip.payload.kind === "media"
                            ? mediaById.get(clip.payload.media_id)
                            : undefined;
                        const rawWaveformPeaks =
                          canShowWave && clip.payload.kind === "media"
                            ? mediaAsset?.intelligence.waveform_peaks
                            : undefined;
                        const maxMediaDurationSec =
                          mediaAsset &&
                          (mediaAsset.kind === "video" || mediaAsset.kind === "audio") &&
                          mediaAsset.intelligence.duration_sec > 0
                            ? mediaAsset.intelligence.duration_sec
                            : null;

                        return (
                          <TimelineClipItem
                            key={clip.id}
                            track={track}
                            clip={clip}
                            selected={selected}
                            multiSelectMode={multiSelectMode}
                            canTrim={canTrimTrack}
                            timelineSpan={timelineSpan}
                            previewStartSec={previewStartSec}
                            previewDurSec={previewDurSec}
                            previewSourceInSec={previewSourceInSec}
                            baseWaveformPeaks={waveformPeaksByClipId.get(clip.id)}
                            rawWaveformPeaks={rawWaveformPeaks}
                            mediaDurationSec={mediaAsset?.intelligence.duration_sec ?? 0}
                            maxMediaDurationSec={maxMediaDurationSec}
                            onBeginClipDrag={beginClipDrag}
                            onUpdateClipDrag={updateClipDrag}
                            onFinishClipDrag={finishClipDrag}
                            onCancelClipDrag={cancelClipDrag}
                            onClipClick={handleClipClick}
                            onClipKeyDown={handleClipKeyDown}
                          />
                        );
                      })}

                    </div>
                  </div>
                );
              })}
            </div>
            {/* Single memoized vertical timecode gridlines layer */}
            <TimelineGridlinesLayer ticks={rulerTicks} zoom={zoom} />
            {/* Single memoized compositor playhead line overlay */}
            <TimelinePlayheadOverlay zoom={zoom} lineRef={tracksPlayheadRef} />
          </div>
        )}

        {marqueeBoxStyle && (
          <div
            aria-hidden="true"
            className="pointer-events-none absolute z-30 rounded border border-amarelo-ideias/80 bg-amarelo-ideias/15"
            style={marqueeBoxStyle}
          />
        )}
      </div>
    </section>
  );
});
