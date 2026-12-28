import {
  lazy,
  Suspense,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type FocusEvent,
} from "react";
import { Activity, X } from "lucide-react";
import type {
  AgentRole,
  AgentStatusResponse,
  AspectPreset,
  AudioSettings,
  BrandPlaybook,
  CaptionBlock,
  CaptionPreset,
  Clip,
  ColorGrade,
  ExportJobStatus,
  MediaAsset,
  ParsedCubeLut,
  Project,
  ProjectSummary,
  QaReport,
  SolarisEngineClient,
  SpeedRampPreset,
  SwarmRunStatus,
  TimelineCommand,
  Transform2D,
  TransitionSpec,
} from "@solaris/engine-client";
import {
  compileAudioTrackIndex,
  SolarisAudioEngine,
} from "../../lib/audioEngine";
import {
  brandFontLoader,
  computeBrandFontSignature,
  selectBrandFontAssets,
} from "../../lib/brandFontLoader";
import { composeEffectiveGrade } from "../../lib/colorLooks";
import { computePostDeleteClipOrder } from "../../lib/focusManagement";
import { useRemovalFocusHandoff } from "../../lib/useRemovalFocusHandoff";
import { resolveCaptionFontForPreset } from "../../lib/inspectorConstants";
import type { LogStore } from "../../lib/logStore";
import type { StudioEventStore } from "../../lib/studioEventStore";
import {
  collectActiveCaptionOverlays,
  collectActiveGfxOverlays,
  hasVisualTrackSolo,
  isVisualTrackActive as isVisualTrackActiveInTracks,
  resolvePrimaryCaptionEntry,
  resolveTargetCaptionTrackId,
  type StageOverlayClip,
} from "../../lib/overlayLayers";
import {
  compileWorkspaceBoundaryIndex,
  createPlayheadStore,
} from "../../lib/playheadStore";
import {
  computeStudioGridLayout,
  isScopesDocked,
  isScopesOverlay,
  SCOPES_MIN_VIEWPORT_WIDTH,
} from "../../lib/studioLayout";
import {
  isReducedMotionPreferred,
  nextSwarmCursorPreference,
  resolveInitialSwarmCursorsEnabled,
  shouldAutoEnableSwarmCursors,
  type SwarmCursorPreference,
} from "../../lib/swarmCursorPreference";
import {
  computeSplitterKeyHeight,
  getTimelineHeightPreset,
  isTextInputTarget,
  matchesSplitShortcut,
  nextTimelineHeightPreset,
  shouldIgnoreSpaceShortcut,
  shouldIgnoreSplitShortcut,
  SINGLE_KEY_SHORTCUTS_STORAGE_KEY,
  TIMELINE_HEIGHT_MAX,
  TIMELINE_HEIGHT_MIN,
} from "../../lib/timelineKeyboard";
import {
  areClipIdListsEqual,
  buildBatchDelete,
  buildBatchSplitAtPlayhead,
  buildGroupMoveBatch,
  lockedClipCount,
  resolveSelection,
} from "../../lib/timelineSelection";
import { createRafCoalescer, type RafCoalescer } from "../../lib/rafCoalescer";
import {
  AUTO_CAPTIONS_TRANSCRIBE_CONCURRENCY,
  transcribeAutoCaptionTargets,
} from "../../lib/autoCaptions";
import {
  buildReassignClipTrackBatch,
  DEFAULT_TARGET_TRACKS,
  formatTrackLabel,
  getMediaTargetGroup,
  getTrackTargetGroup,
  resolveTargetTrackForMedia,
  type AudioTargetTrack,
  type TargetMediaGroup,
  type TargetTrackState,
  type VideoTargetTrack,
} from "../../lib/targetTracks";
import {
  formatAddFxGradeAnnouncement,
  formatAddMediaAnnouncement,
  formatClipTrimOrMoveAnnouncement,
  formatDeleteAnnouncement,
  formatGroupMoveAnnouncement,
  formatQaCompleteAnnouncement,
  formatQaStartAnnouncement,
  formatRedoAnnouncement,
  formatSplitAnnouncement,
  formatTrackFlagAnnouncement,
  formatUndoAnnouncement,
} from "../../lib/statusAnnouncements";
import type {
  BroadcastScopesHandle,
  SampledPixelFrame,
} from "./BroadcastScopes";
import { InspectorPanel } from "./InspectorPanel";
import { CompactIconButton } from "../ui/CompactIconButton";
import { SolarButton } from "../ui/SolarButton";
import {
  SolarDialog,
  SolarDialogBody,
  SolarDialogHeader,
} from "../ui/SolarDialog";
import { SolarSuspenseFallback, useLiveAnnouncer } from "../ui/SolarLiveRegion";
import { FluidBar, FluidBarGroup } from "../ui/FluidBar";
import { SolarPane } from "../ui/SolarPane";
import { SolarSkipLink } from "../ui/SolarSkipLink";
import { SolarStatusDot } from "../ui/SolarStatusDot";
import { SolarToast } from "../ui/SolarToast";
import { SolarToggleButton } from "../ui/SolarToggleGroup";
import { MediaBinPanel } from "./MediaBinPanel";
import { StudioHeader } from "./StudioHeader";
import { StudioStatusBar } from "./StudioStatusBar";
import {
  SwarmActivityPanel,
  type StartSwarmOptions,
} from "./SwarmActivityPanel";
import { TimelinePanel } from "./TimelinePanel";
import { WebGLProgramStage, type StageVisualLayer } from "./WebGLProgramStage";

const BroadcastScopes = lazy(() =>
  import("./BroadcastScopes").then((m) => ({ default: m.BroadcastScopes })),
);
const ExportModal = lazy(() =>
  import("./ExportModal").then((m) => ({ default: m.ExportModal })),
);
const LogsDrawer = lazy(() =>
  import("./LogsDrawer").then((m) => ({ default: m.LogsDrawer })),
);
const SourceMonitor = lazy(() =>
  import("./SourceMonitor").then((m) => ({ default: m.SourceMonitor })),
);
const SwarmCursorLayer = lazy(() =>
  import("./SwarmCursorLayer").then((m) => ({ default: m.SwarmCursorLayer })),
);

const EMPTY_ROLES: AgentRole[] = [];

interface StudioWorkspaceProps {
  client: SolarisEngineClient;
  ticketVersion?: number;
  project: Project;
  projects: ProjectSummary[];
  activeBrand: BrandPlaybook | null;
  studioEventStore: StudioEventStore;
  logStore: LogStore;
  onClearLogs: () => Promise<void>;
  wsConnected: boolean;
  exportJob: ExportJobStatus | null;
  agentStatus: AgentStatusResponse | null;
  activeModelLabel?: string;
  selectedModelOverride?: string;
  activeSwarmRun: SwarmRunStatus | null;
  swarmError?: string | null;
  latestQaReport: QaReport | null;
  externalPlayheadSeek: { timeSec: number; seq: number } | null;
  modalsOpen?: boolean;
  onSwarmRunChange: (run: SwarmRunStatus | null) => void;
  onClearSwarmError?: () => void;
  onQaReportChange: (report: QaReport | null) => void;
  onExportJobChange: (job: ExportJobStatus | null) => void;
  onProjectUpdate: (project: Project) => void;
  onSelectProject: (projectId: string) => Promise<void>;
  onCreateBlankProject: (name: string, aspect: AspectPreset) => Promise<void>;
  onRenameProject: (name: string) => Promise<void>;
  onDeleteProject: (projectId: string) => Promise<void>;
  onBackToChat: () => void;
  onOpenBrandDrawer: () => void;
  onOpenAiSettings: () => void;
}

export function StudioWorkspace({
  client,
  ticketVersion = 0,
  project,
  projects,
  activeBrand,
  studioEventStore,
  logStore,
  onClearLogs,
  wsConnected,
  exportJob,
  agentStatus,
  activeModelLabel,
  selectedModelOverride,
  activeSwarmRun,
  swarmError,
  latestQaReport,
  externalPlayheadSeek,
  modalsOpen = false,
  onSwarmRunChange,
  onClearSwarmError,
  onQaReportChange,
  onExportJobChange,
  onProjectUpdate,
  onSelectProject,
  onCreateBlankProject,
  onRenameProject,
  onDeleteProject,
  onBackToChat,
  onOpenBrandDrawer,
  onOpenAiSettings,
}: StudioWorkspaceProps) {
  const [playheadStore] = useState(() => createPlayheadStore(0));
  const [boundaryVersion, setBoundaryVersion] = useState(0);
  const [isPlaying, setIsPlaying] = useState(false);
  const [swarmCursorPreference, setSwarmCursorPreference] =
    useState<SwarmCursorPreference>("auto");
  const [swarmCursorsEnabled, setSwarmCursorsEnabled] = useState(() =>
    resolveInitialSwarmCursorsEnabled({
      isSwarmActive:
        activeSwarmRun !== null &&
        (activeSwarmRun.state === "queued" ||
          activeSwarmRun.state === "planning" ||
          activeSwarmRun.state === "executing_spine" ||
          activeSwarmRun.state === "executing_specialists" ||
          activeSwarmRun.state === "running_qa"),
      prefersReducedMotion: isReducedMotionPreferred(),
    }),
  );
  const wasSwarmActiveRef = useRef(false);
  const [selectedClipIds, setSelectedClipIds] = useState<string[]>([]);
  const [selectionAnchorId, setSelectionAnchorId] = useState<string | null>(null);
  const [selectedMediaId, setSelectedMediaId] = useState<string | null>(null);
  const [mediaImporting, setMediaImporting] = useState(false);
  const [transcribingMediaIds, setTranscribingMediaIds] = useState<Set<string>>(
    () => new Set(),
  );
  const [autoCaptionsBusy, setAutoCaptionsBusy] = useState(false);
  const addTranscribingMediaId = useCallback((mediaId: string) => {
    setTranscribingMediaIds((prev) => {
      if (prev.has(mediaId)) return prev;
      const next = new Set(prev);
      next.add(mediaId);
      return next;
    });
  }, []);
  const removeTranscribingMediaId = useCallback((mediaId: string) => {
    setTranscribingMediaIds((prev) => {
      if (!prev.has(mediaId)) return prev;
      const next = new Set(prev);
      next.delete(mediaId);
      return next;
    });
  }, []);
  const [projectManagerOpen, setProjectManagerOpen] = useState(false);
  const [scopesOpen, setScopesOpen] = useState(
    () => typeof window === "undefined" || window.innerWidth >= SCOPES_MIN_VIEWPORT_WIDTH,
  );
  const [timelineHeight, setTimelineHeight] = useState(248);
  const timelineResizeRef = useRef<{ originY: number; originH: number } | null>(null);
  const timelineResizeCoalescerRef = useRef<RafCoalescer<number> | null>(null);
  if (!timelineResizeCoalescerRef.current) {
    timelineResizeCoalescerRef.current = createRafCoalescer<number>((nextHeight) => {
      setTimelineHeight((prev) => (prev === nextHeight ? prev : nextHeight));
    });
  }
  const [singleKeyShortcuts, setSingleKeyShortcuts] = useState<boolean>(() => {
    try {
      return window.localStorage.getItem(SINGLE_KEY_SHORTCUTS_STORAGE_KEY) === "true";
    } catch {
      return false;
    }
  });

  const handleToggleSingleKeyShortcuts = useCallback(() => {
    setSingleKeyShortcuts((prev) => {
      const next = !prev;
      try {
        window.localStorage.setItem(SINGLE_KEY_SHORTCUTS_STORAGE_KEY, String(next));
      } catch {
        // Ignore storage errors in restricted contexts
      }
      return next;
    });
  }, []);

  const activeProjectIdRef = useRef(project.id);
  activeProjectIdRef.current = project.id;

  useEffect(() => {
    setIsPlaying(false);
    playheadStore.setTime(0);
    setSelectedClipIds([]);
    setSelectionAnchorId(null);
    setSelectedMediaId(null);
    setViewerMode("program");
    setTargetTracks(DEFAULT_TARGET_TRACKS);
  }, [project.id, playheadStore]);
  const [targetTracks, setTargetTracks] = useState<TargetTrackState>(DEFAULT_TARGET_TRACKS);

  useEffect(() => {
    setTargetTracks((prev) => {
      const videoLocked =
        prev.video !== "auto" &&
        project.tracks.some((t) => t.id === prev.video && t.locked);
      const audioLocked =
        prev.audio !== "auto" &&
        project.tracks.some((t) => t.id === prev.audio && t.locked);
      if (!videoLocked && !audioLocked) return prev;
      return {
        video: videoLocked ? "auto" : prev.video,
        audio: audioLocked ? "auto" : prev.audio,
      };
    });
  }, [project.tracks]);

  const handleTargetTrackChange = useCallback(
    (group: TargetMediaGroup, value: VideoTargetTrack | AudioTargetTrack) => {
      setTargetTracks((prev) =>
        group === "audio"
          ? { ...prev, audio: value as AudioTargetTrack }
          : { ...prev, video: value as VideoTargetTrack },
      );
    },
    [],
  );
  const [exportModalOpen, setExportModalOpen] = useState(false);
  const [hasMountedExport, setHasMountedExport] = useState(false);
  const [logsDrawerOpen, setLogsDrawerOpen] = useState(false);
  const shouldMountExportModal =
    exportModalOpen || Boolean(exportJob) || hasMountedExport;
  useEffect(() => {
    if ((exportModalOpen || Boolean(exportJob)) && !hasMountedExport) {
      setHasMountedExport(true);
    }
  }, [exportModalOpen, exportJob, hasMountedExport]);
  const [brandLut, setBrandLut] = useState<ParsedCubeLut | null>(null);
  const [brandFontCss, setBrandFontCss] = useState<string>("");
  const [opErrorToast, setOpErrorToast] = useState<{ id: number; message: string } | null>(null);
  const [statusToast, setStatusToast] = useState<{ id: number; message: string } | null>(null);
  const [qaRunning, setQaRunning] = useState(false);
  const [qaError, setQaError] = useState<string | null>(null);
  const [viewerMode, setViewerMode] = useState<"program" | "source">("program");

  const studioGridRef = useRef<HTMLDivElement | null>(null);
  const [studioGridSize, setStudioGridSize] = useState<{
    w: number;
    h: number;
    viewportW: number;
    gapPx: number;
  }>(() => ({
    w: 0,
    h: 0,
    viewportW: typeof window !== "undefined" ? window.innerWidth : 0,
    gapPx: 8,
  }));
  const scopesDocked = isScopesDocked(scopesOpen, studioGridSize.viewportW);
  const scopesOverlay = isScopesOverlay(scopesOpen, studioGridSize.viewportW);
  const scopesVisible = scopesDocked || scopesOverlay;
  const prevViewportWRef = useRef(studioGridSize.viewportW);
  useEffect(() => {
    const prevW = prevViewportWRef.current;
    const nextW = studioGridSize.viewportW;
    prevViewportWRef.current = nextW;
    if (
      prevW >= SCOPES_MIN_VIEWPORT_WIDTH &&
      nextW > 0 &&
      nextW < SCOPES_MIN_VIEWPORT_WIDTH
    ) {
      setScopesOpen(false);
    }
  }, [studioGridSize.viewportW]);
  const scopesRef = useRef<BroadcastScopesHandle | null>(null);
  const pendingPixelFrameRef = useRef<SampledPixelFrame | null>(null);
  const audioEngineRef = useRef<SolarisAudioEngine | null>(null);
  const toastSequenceRef = useRef(0);
  const exportModalOpenRef = useRef(false);
  exportModalOpenRef.current = exportModalOpen;
  const activeVisualLayersCacheRef = useRef<{
    sig: string;
    layers: StageVisualLayer[];
  }>({ sig: "", layers: [] });
  const upcomingLayersCacheRef = useRef<{
    sig: string;
    layers: StageVisualLayer[];
  }>({ sig: "", layers: [] });
  const activeGfxCacheRef = useRef<StageOverlayClip[]>([]);
  const activeCaptionsCacheRef = useRef<StageOverlayClip[]>([]);

  const mediaStreamUrl = useCallback(
    (asset: MediaAsset) =>
      client.getMediaStreamUrl(
        project.id,
        asset.id,
        asset.intelligence.proxy_path ? "proxy" : "raw",
      ),
    [client, project.id],
  );

  const { announce, announceDebounced } = useLiveAnnouncer();
  const mainContentRef = useRef<HTMLElement | null>(null);
  const timelineContainerRef = useRef<HTMLElement | null>(null);
  const statusToastRef = useRef<HTMLDivElement | null>(null);
  const errorToastRef = useRef<HTMLDivElement | null>(null);
  const toastReturnFocusRef = useRef<HTMLElement | null>(null);
  const { scheduleFocusHandoff: scheduleClipDeleteFocus } = useRemovalFocusHandoff();
  const { scheduleFocusHandoff: scheduleToastDismissFocus } = useRemovalFocusHandoff();

  const handleToastFocusIn = useCallback((e: FocusEvent<HTMLDivElement>) => {
    const prev = e.relatedTarget;
    if (
      prev instanceof HTMLElement &&
      prev !== document.body &&
      prev !== document.documentElement &&
      !e.currentTarget.contains(prev)
    ) {
      toastReturnFocusRef.current = prev;
    }
  }, []);

  const dismissErrorToast = useCallback(() => {
    const removedControl =
      errorToastRef.current ??
      (document.activeElement instanceof HTMLElement ? document.activeElement : null);
    const priorFocus = toastReturnFocusRef.current;
    toastReturnFocusRef.current = null;
    scheduleToastDismissFocus([priorFocus, () => mainContentRef.current], {
      removedControl,
    });
    setOpErrorToast(null);
  }, [scheduleToastDismissFocus]);

  const dismissStatusToast = useCallback(() => {
    const removedControl =
      statusToastRef.current ??
      (document.activeElement instanceof HTMLElement ? document.activeElement : null);
    const priorFocus = toastReturnFocusRef.current;
    toastReturnFocusRef.current = null;
    scheduleToastDismissFocus([priorFocus, () => mainContentRef.current], {
      removedControl,
    });
    setStatusToast(null);
  }, [scheduleToastDismissFocus]);

  const showErrorToast = useCallback(
    (err: unknown, fallback: string) => {
      const msg = typeof err === "string" ? err : err instanceof Error ? err.message : fallback;
      toastSequenceRef.current += 1;
      setOpErrorToast({ id: toastSequenceRef.current, message: msg });
      announce(msg, "assertive");
    },
    [announce],
  );

  const showStatusToast = useCallback(
    (message: string, options?: { announce?: boolean }) => {
      toastSequenceRef.current += 1;
      setStatusToast({ id: toastSequenceRef.current, message });
      if (options?.announce !== false) {
        announce(message, "polite");
      }
    },
    [announce],
  );

  const handleExportDelivered = useCallback(
    (savedPath: string, browserDownload: boolean) => {
      if (exportModalOpenRef.current) return;
      const message = browserDownload
        ? `Downloaded to ${savedPath}`
        : `Rendered video saved to ${savedPath}`;
      showStatusToast(message);
    },
    [showStatusToast],
  );

  useEffect(() => {
    return () => {
      timelineResizeCoalescerRef.current?.cancel();
    };
  }, []);

  useEffect(() => {
    const el = studioGridRef.current;
    if (!el || typeof ResizeObserver === "undefined") return;
    const measure = () => {
      const rect = el.getBoundingClientRect();
      const computedStyle =
        typeof window !== "undefined" && typeof window.getComputedStyle === "function"
          ? window.getComputedStyle(el)
          : null;
      const parsedPaddingLeft = computedStyle
        ? Number.parseFloat(computedStyle.paddingLeft)
        : Number.NaN;
      const parsedPaddingRight = computedStyle
        ? Number.parseFloat(computedStyle.paddingRight)
        : Number.NaN;
      const paddingLeft =
        Number.isFinite(parsedPaddingLeft) && parsedPaddingLeft > 0 ? parsedPaddingLeft : 0;
      const paddingRight =
        Number.isFinite(parsedPaddingRight) && parsedPaddingRight > 0 ? parsedPaddingRight : 0;
      const horizontalPadding = Math.ceil(paddingLeft + paddingRight);

      const parsedGap = computedStyle
        ? Number.parseFloat(computedStyle.columnGap)
        : Number.NaN;
      const gapPx =
        Number.isFinite(parsedGap) && parsedGap >= 0 ? Math.ceil(parsedGap) : 8;

      // Subtract live computed horizontal padding so gridTemplateColumns fits the content box across text resize levels
      const w = Math.max(0, Math.floor(rect.width) - horizontalPadding);
      const h = Math.floor(rect.height);
      const viewportW =
        typeof window !== "undefined" ? window.innerWidth : Math.floor(rect.width);
      if (w <= 0 || h <= 0) return;
      setStudioGridSize((prev) =>
        prev.w === w &&
        prev.h === h &&
        prev.viewportW === viewportW &&
        prev.gapPx === gapPx
          ? prev
          : { w, h, viewportW, gapPx },
      );
    };
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    window.addEventListener("resize", measure);
    return () => {
      ro.disconnect();
      window.removeEventListener("resize", measure);
    };
  }, []);

  useEffect(() => {
    const engine = new SolarisAudioEngine();
    audioEngineRef.current = engine;
    return () => {
      engine.dispose();
      audioEngineRef.current = null;
    };
  }, []);

  useEffect(() => {
    if (externalPlayheadSeek !== null && Number.isFinite(externalPlayheadSeek.timeSec)) {
      setIsPlaying(false);
      playheadStore.setTime(Math.max(0, externalPlayheadSeek.timeSec));
    }
  }, [externalPlayheadSeek, playheadStore]);

  // Pause timeline playback & Web Audio whenever previewing raw clips in Source Monitor
  useEffect(() => {
    if (viewerMode === "source") {
      setIsPlaying(false);
    }
  }, [viewerMode]);

  useEffect(() => {
    if (viewerMode === "source" && project.media_pool.length === 0) {
      setViewerMode("program");
    }
  }, [viewerMode, project.media_pool.length]);

  // Load Brand Playbook uploaded custom fonts (.woff2/.ttf/.otf) as data URI @font-face CSS for sandboxed GFX iframes
  const brandFontSignature = useMemo(
    () => computeBrandFontSignature(activeBrand),
    [activeBrand],
  );
  const activeBrandRef = useRef(activeBrand);
  activeBrandRef.current = activeBrand;

  useEffect(() => {
    const brand = activeBrandRef.current;
    const fontAssets = selectBrandFontAssets(brand);
    if (!brandFontSignature || !brand || fontAssets.length === 0) {
      setBrandFontCss((prev) => (prev === "" ? prev : ""));
      return;
    }
    const controller = new AbortController();
    void brandFontLoader
      .loadBrandFontsCss({
        brandId: brand.id,
        fontAssets,
        getStreamUrl: (brandId, assetId) =>
          client.getBrandMediaStreamUrl(brandId, assetId),
        signal: controller.signal,
      })
      .then((css) => {
        if (!controller.signal.aborted) {
          setBrandFontCss((prev) => (prev === css ? prev : css));
        }
      });
    return () => {
      controller.abort();
    };
  }, [client, brandFontSignature]);

  const totalDurationSec = useMemo(() => {
    let max = 0;
    for (const track of project.tracks) {
      for (const clip of track.clips) {
        max = Math.max(max, clip.start_sec + clip.duration_sec);
      }
    }
    return max > 0 ? max : 16;
  }, [project.tracks]);

  const mediaById = useMemo(
    () => new Map(project.media_pool.map((m) => [m.id, m])),
    [project.media_pool],
  );

  // Honor track.solo across visual tracks (`v1`, `v2`, `g1`, `t1`, `t2`) + exclusive end boundary `playheadSec < start + dur`
  const anyVisualSolo = useMemo(
    () => hasVisualTrackSolo(project.tracks),
    [project.tracks],
  );

  // Precompute audio clip start-time index and sorted boundary intervals when timeline or media changes
  const playbackIndex = useMemo(
    () => ({
      audio: compileAudioTrackIndex(project.tracks),
      playingBoundaries: compileWorkspaceBoundaryIndex(
        project.tracks,
        mediaById,
        anyVisualSolo,
        false,
      ),
      pausedBoundaries: compileWorkspaceBoundaryIndex(
        project.tracks,
        mediaById,
        anyVisualSolo,
        true,
      ),
    }),
    [project.tracks, mediaById, anyVisualSolo],
  );

  // Smooth rAF playback loop (writes to external PlayheadStore without root React commits)
  useEffect(() => {
    if (!isPlaying) return;
    let rafId = 0;
    let lastTime = performance.now();
    const step = (now: number) => {
      const dt = Math.min(0.1, (now - lastTime) / 1000);
      lastTime = now;
      const next = playheadStore.getTime() + dt;
      playheadStore.setTime(next >= totalDurationSec ? 0 : next);
      rafId = requestAnimationFrame(step);
    };
    rafId = requestAnimationFrame(step);
    return () => cancelAnimationFrame(rafId);
  }, [isPlaying, totalDurationSec, playheadStore]);

  // Subscribe to PlayheadStore: drive Web Audio Engine imperatively and trigger
  // React workspace updates only when active clip or 3-second preload boundaries change.
  useEffect(() => {
    const boundaryIndex = isPlaying
      ? playbackIndex.playingBoundaries
      : playbackIndex.pausedBoundaries;

    const syncAudioAt = (sec: number) => {
      audioEngineRef.current?.sync({
        tracks: project.tracks,
        mediaById,
        audioIndex: playbackIndex.audio,
        playheadSec: sec,
        isPlaying,
        getStreamUrl: (mediaId) => {
          const found = mediaById.get(mediaId);
          return found
            ? mediaStreamUrl(found)
            : client.getMediaStreamUrl(project.id, mediaId);
        },
      });
    };

    const initialSec = playheadStore.getTime();
    syncAudioAt(initialSec);
    let interval = boundaryIndex.findInterval(initialSec);
    let lastBoundarySig = boundaryIndex.computeSignature(initialSec);

    return playheadStore.subscribe((sec) => {
      syncAudioAt(sec);
      if (sec >= interval.start && sec < interval.end) {
        return;
      }
      interval = boundaryIndex.findInterval(sec);
      const nextSig = boundaryIndex.computeSignature(sec);
      if (nextSig !== lastBoundarySig) {
        lastBoundarySig = nextSig;
        setBoundaryVersion((v) => v + 1);
      }
    });
  }, [
    client,
    mediaStreamUrl,
    mediaById,
    project.id,
    project.tracks,
    playbackIndex,
    isPlaying,
    ticketVersion,
    playheadStore,
  ]);

  // Sample real Web Audio AnalyserNode levels during playback only when scopes are visible
  useEffect(() => {
    if (!isPlaying || !scopesVisible) {
      scopesRef.current?.setLiveMeters(null);
      return;
    }
    const timer = setInterval(() => {
      const levels = audioEngineRef.current?.getLiveLevels();
      if (levels) scopesRef.current?.setLiveMeters(levels);
    }, 90);
    return () => clearInterval(timer);
  }, [isPlaying, scopesVisible]);

  const selectedMedia = useMemo(
    () =>
      (selectedMediaId
        ? project.media_pool.find((m) => m.id === selectedMediaId)
        : null) ??
      project.media_pool[0] ??
      null,
    [project.media_pool, selectedMediaId],
  );

  const selectedClips = useMemo(
    () => resolveSelection(project.tracks, selectedClipIds),
    [project.tracks, selectedClipIds],
  );

  const selectedClip = useMemo(() => {
    if (selectedClips.length !== 1) return null;
    return { trackId: selectedClips[0].trackId, clip: selectedClips[0].clip };
  }, [selectedClips]);

  const selectedClipLocked = selectedClips.length === 1 ? selectedClips[0].locked : false;

  const selectedMediaAsset = useMemo(() => {
    if (!selectedClip || selectedClip.clip.payload.kind !== "media") return null;
    const mid = selectedClip.clip.payload.media_id;
    return project.media_pool.find((m) => m.id === mid) ?? null;
  }, [selectedClip, project.media_pool]);

  const selectedMediaKind = selectedMediaAsset?.kind ?? null;
  const selectedMediaDurationSec =
    selectedMediaAsset &&
    (selectedMediaAsset.kind === "video" || selectedMediaAsset.kind === "audio") &&
    selectedMediaAsset.intelligence.duration_sec > 0
      ? selectedMediaAsset.intelligence.duration_sec
      : null;

  const hasTimelineClips = useMemo(
    () => project.tracks.some((t) => t.clips.length > 0),
    [project.tracks],
  );

  const isVisualTrackActive = useCallback(
    (trackId: string) =>
      isVisualTrackActiveInTracks(project.tracks, trackId, anyVisualSolo),
    [project.tracks, anyVisualSolo],
  );

  const activeGfxClips = useMemo<StageOverlayClip[]>(() => {
    const currentSec = playheadStore.getTime();
    const next = collectActiveGfxOverlays(project.tracks, currentSec, anyVisualSolo);
    const prev = activeGfxCacheRef.current;
    if (
      next.length === prev.length &&
      next.every((e, i) => e.trackId === prev[i].trackId && e.clip === prev[i].clip)
    ) {
      return prev;
    }
    activeGfxCacheRef.current = next;
    return next;
  }, [project.tracks, anyVisualSolo, boundaryVersion, playheadStore]);

  const activeCaptionClips = useMemo<StageOverlayClip[]>(() => {
    const currentSec = playheadStore.getTime();
    const next = collectActiveCaptionOverlays(project.tracks, currentSec, anyVisualSolo);
    const prev = activeCaptionsCacheRef.current;
    if (
      next.length === prev.length &&
      next.every((e, i) => e.trackId === prev[i].trackId && e.clip === prev[i].clip)
    ) {
      return prev;
    }
    activeCaptionsCacheRef.current = next;
    return next;
  }, [project.tracks, anyVisualSolo, boundaryVersion, playheadStore]);

  const activeCaptionEntry = useMemo(
    () => resolvePrimaryCaptionEntry(activeCaptionClips),
    [activeCaptionClips],
  );

  const targetCaptionTrackId = useMemo(
    () => resolveTargetCaptionTrackId(selectedClip, activeCaptionClips),
    [selectedClip, activeCaptionClips],
  );

  const activeCaptionStyleSource = useMemo(() => {
    if (activeCaptionEntry?.clip.payload.kind === "caption") {
      return activeCaptionEntry.clip.payload.caption;
    }
    const track = project.tracks.find((t) => t.id === targetCaptionTrackId);
    const firstCaption = track?.clips.find((c) => c.payload.kind === "caption");
    return firstCaption?.payload.kind === "caption" ? firstCaption.payload.caption : null;
  }, [activeCaptionEntry, project.tracks, targetCaptionTrackId]);

  // Composite V1 (bottom) and V2 (top); memoize by active clip signature so boundary commits keep stable array identity
  const activeVisualLayers = useMemo<StageVisualLayer[]>(() => {
    const currentSec = playheadStore.getTime();
    const layers: StageVisualLayer[] = [];
    const sigParts: string[] = [String(ticketVersion)];
    for (const trackId of ["v1", "v2"] as const) {
      if (!isVisualTrackActive(trackId)) continue;
      const track = project.tracks.find((t) => t.id === trackId);
      const clip = track?.clips.find(
        (c) => currentSec >= c.start_sec && currentSec < c.start_sec + c.duration_sec,
      );
      if (clip && clip.payload.kind === "media") {
        const mediaId = clip.payload.media_id;
        const found = mediaById.get(mediaId);
        if (found) {
          const url = found.path ? mediaStreamUrl(found) : null;
          const tr = clip.transform;
          const rf = tr.smart_reframe;
          const trans = clip.transition_in;
          sigParts.push(
            `${trackId}:${clip.id}:${url ?? ""}:${clip.start_sec}:${clip.duration_sec}:${clip.source_in_sec}:${clip.payload.ken_burns ? 1 : 0}:${tr.x}:${tr.y}:${tr.scale}:${tr.rotation_deg}:${tr.opacity}:${rf ? `${rf.x},${rf.y},${rf.width},${rf.height}` : ""}:${clip.playback_rate ?? 1}:${clip.speed_ramp ?? ""}:${trans ? `${trans.kind},${trans.duration_sec}` : ""}`,
          );
          layers.push({
            trackId,
            clip,
            media: found,
            url,
          });
        }
      }
    }
    const sig = sigParts.join("|");
    if (sig === activeVisualLayersCacheRef.current.sig) {
      return activeVisualLayersCacheRef.current.layers;
    }
    activeVisualLayersCacheRef.current = { sig, layers };
    return layers;
  }, [
    mediaStreamUrl,
    mediaById,
    project.tracks,
    isVisualTrackActive,
    ticketVersion,
    boundaryVersion,
    playheadStore,
  ]);

  const upcomingLayers = useMemo<StageVisualLayer[]>(() => {
    const currentSec = playheadStore.getTime();
    const layers: StageVisualLayer[] = [];
    const sigParts: string[] = [String(ticketVersion)];
    const seenMediaIds = new Set<string>(
      activeVisualLayers.map((layer) => layer.media.id),
    );
    for (const trackId of ["v1", "v2"] as const) {
      if (!isVisualTrackActive(trackId)) continue;
      const track = project.tracks.find((t) => t.id === trackId);
      if (!track) continue;
      for (const clip of track.clips) {
        if (clip.start_sec <= currentSec || clip.start_sec > currentSec + 3.0) continue;
        if (clip.payload.kind !== "media") continue;
        const mediaId = clip.payload.media_id;
        if (seenMediaIds.has(mediaId)) continue;
        const found = mediaById.get(mediaId);
        if (!found || found.kind !== "video" || !found.path) continue;
        seenMediaIds.add(mediaId);
        const url = mediaStreamUrl(found);
        sigParts.push(`${trackId}:${clip.id}:${url}`);
        layers.push({ trackId, clip, media: found, url });
        if (layers.length >= 4) break;
      }
      if (layers.length >= 4) break;
    }
    const sig = sigParts.join("|");
    if (sig === upcomingLayersCacheRef.current.sig) {
      return upcomingLayersCacheRef.current.layers;
    }
    upcomingLayersCacheRef.current = { sig, layers };
    return layers;
  }, [
    activeVisualLayers,
    mediaStreamUrl,
    mediaById,
    project.tracks,
    isVisualTrackActive,
    ticketVersion,
    boundaryVersion,
    playheadStore,
  ]);

  // Identify active FX adjustment clip (selected FX grade clip takes priority, else playhead-active unmuted FX clip)
  const playheadFxClip = useMemo<Clip | null>(() => {
    const currentSec = playheadStore.getTime();
    const fx = project.tracks.find((t) => t.id === "fx" && !t.muted);
    return (
      fx?.clips.find(
        (c) =>
          currentSec >= c.start_sec &&
          currentSec < c.start_sec + c.duration_sec &&
          c.payload.kind === "grade",
      ) ?? null
    );
  }, [project.tracks, boundaryVersion, playheadStore]);

  const activeFxClip = useMemo<Clip | null>(() => {
    if (selectedClip?.trackId === "fx" && selectedClip.clip.payload.kind === "grade") {
      return selectedClip.clip;
    }
    return playheadFxClip;
  }, [selectedClip, playheadFxClip]);

  const targetSourceGrade = useMemo<ColorGrade>(() => {
    if (activeFxClip && activeFxClip.payload.kind === "grade") {
      return activeFxClip.payload.grade;
    }
    return project.active_grade;
  }, [activeFxClip, project.active_grade]);

  const gradeTargetId = activeFxClip?.id ?? "master";
  const [draftGradeState, setDraftGradeState] = useState<{
    targetId: string;
    sourceRef: ColorGrade;
    grade: ColorGrade;
  }>({
    targetId: gradeTargetId,
    sourceRef: targetSourceGrade,
    grade: targetSourceGrade,
  });

  const draftGrade =
    draftGradeState.targetId === gradeTargetId &&
    draftGradeState.sourceRef === targetSourceGrade
      ? draftGradeState.grade
      : targetSourceGrade;

  const setDraftGrade = useCallback(
    (next: ColorGrade) => {
      setDraftGradeState({
        targetId: gradeTargetId,
        sourceRef: targetSourceGrade,
        grade: next,
      });
    },
    [gradeTargetId, targetSourceGrade],
  );

  // Effective stage grade: stable reference across 60fps playback ticks, immediately reflects live draftGrade previews
  const effectiveStageGrade = useMemo<ColorGrade>(() => {
    const composed = activeFxClip
      ? composeEffectiveGrade(project.active_grade, draftGrade)
      : draftGrade;
    if (!composed.lut_path && activeBrand?.default_lut) {
      return { ...composed, lut_path: activeBrand.default_lut };
    }
    return composed;
  }, [activeFxClip, project.active_grade, draftGrade, activeBrand?.default_lut]);

  // Resolve 3D LUT from effectiveStageGrade (supports custom FX clip LUTs + brand default_lut)
  const hasActiveLut = Boolean(effectiveStageGrade.lut_path ?? activeBrand?.default_lut);
  useEffect(() => {
    const brandId = activeBrand?.id;
    if (!brandId || !hasActiveLut) {
      setBrandLut(null);
      return;
    }
    let cancelled = false;
    void client
      .getBrandLut(brandId, activeBrand?.updated_at)
      .then((lut) => {
        if (!cancelled) setBrandLut(lut);
      })
      .catch(() => {
        if (!cancelled) setBrandLut(null);
      });
    return () => {
      cancelled = true;
    };
  }, [client, activeBrand?.id, activeBrand?.default_lut, activeBrand?.updated_at, hasActiveLut]);

  // Memoize average integrated LUFS strictly on project.media_pool so playback never rescans media assets
  const avgLufs = useMemo(() => {
    const lufsValues: number[] = [];
    for (const m of project.media_pool) {
      if (typeof m.intelligence.integrated_lufs === "number") {
        lufsValues.push(m.intelligence.integrated_lufs);
      }
    }
    return lufsValues.length > 0
      ? lufsValues.reduce((acc, v) => acc + v, 0) / lufsValues.length
      : null;
  }, [project.media_pool]);

  // Fallback clip-level meters when paused (live playback meters are pushed imperatively via scopesRef)
  const { voiceLevelPct, musicLevelPct } = useMemo(() => {
    const currentSec = playheadStore.getTime();
    const a1 = project.tracks.find((t) => t.id === "a1");
    const v1 = project.tracks.find((t) => t.id === "v1");
    const v2 = project.tracks.find((t) => t.id === "v2");
    const a2 = project.tracks.find((t) => t.id === "a2");
    const audioSolo = [a1, v1, v2, a2].some((t) => t?.solo);
    const audible = (t: typeof a1) => Boolean(t && !t.muted && (!audioSolo || t.solo));

    const voiceClip = audible(a1)
      ? a1?.clips.find(
          (c) =>
            currentSec >= c.start_sec &&
            currentSec < c.start_sec + c.duration_sec &&
            c.audio.gain_db > -80,
        )
      : undefined;
    const v1Clip = audible(v1)
      ? v1?.clips.find(
          (c) =>
            currentSec >= c.start_sec &&
            currentSec < c.start_sec + c.duration_sec &&
            c.audio.gain_db > -80,
        )
      : undefined;
    const musicClip = audible(a2)
      ? a2?.clips.find(
          (c) =>
            currentSec >= c.start_sec &&
            currentSec < c.start_sec + c.duration_sec &&
            c.audio.gain_db > -80,
        )
      : undefined;

    const dbToPct = (db: number) => Math.max(0, Math.min(100, ((db + 36) / 36) * 100));
    const speechClip = voiceClip ?? v1Clip;
    const vPct = speechClip ? dbToPct(speechClip.audio.gain_db) : 0;
    const mPct = musicClip
      ? dbToPct(
          musicClip.audio.gain_db +
            (speechClip && musicClip.audio.ducking_enabled ? -8 : 0),
        )
      : 0;

    return { voiceLevelPct: vPct, musicLevelPct: mPct };
  }, [project.tracks, boundaryVersion, isPlaying, playheadStore]);

  const handlePixelFrame = useCallback((frame: SampledPixelFrame | null) => {
    if (!scopesRef.current) {
      pendingPixelFrameRef.current = frame;
      return;
    }
    pendingPixelFrameRef.current = null;
    scopesRef.current.drawPixelFrame(frame);
  }, []);

  const handleScopesReady = useCallback(() => {
    const pending = pendingPixelFrameRef.current;
    if (pending && scopesRef.current) {
      pendingPixelFrameRef.current = null;
      scopesRef.current.drawPixelFrame(pending);
    }
  }, []);

  const handleTogglePlay = useCallback(() => {
    audioEngineRef.current?.unlock();
    setViewerMode("program");
    setIsPlaying((prev) => {
      if (!prev && playheadStore.getTime() >= totalDurationSec) {
        playheadStore.setTime(0);
      }
      return !prev;
    });
  }, [playheadStore, totalDurationSec]);

  const handleSeekPlayhead = useCallback(
    (sec: number) => {
      audioEngineRef.current?.unlock();
      setViewerMode("program");
      playheadStore.setTime(Math.max(0, sec));
    },
    [playheadStore],
  );

  const handleUndo = useCallback(async () => {
    try {
      const updated = await client.undo(project.id);
      onProjectUpdate(updated);
      announce(formatUndoAnnouncement(), "polite");
    } catch {
      // Nothing to undo
    }
  }, [client, project.id, onProjectUpdate, announce]);

  const handleRedo = useCallback(async () => {
    try {
      const updated = await client.redo(project.id);
      onProjectUpdate(updated);
      announce(formatRedoAnnouncement(), "polite");
    } catch {
      // Nothing to redo
    }
  }, [client, project.id, onProjectUpdate, announce]);

  const handleCommitGrade = useCallback(
    async (grade: ColorGrade) => {
      setDraftGrade(grade);
      try {
        const res = await client.applyOp(
          project.id,
          activeFxClip
            ? {
                type: "set_color_grade",
                grade,
                track_id: "fx",
                clip_id: activeFxClip.id,
              }
            : { type: "set_color_grade", grade },
          { agent_id: "user", role: "user" },
        );
        onProjectUpdate(res.project);
      } catch (err) {
        showErrorToast(err, "Failed to update color grade (FX track may be locked)");
      }
    },
    [client, project.id, activeFxClip, setDraftGrade, onProjectUpdate, showErrorToast],
  );

  const handleToggleTrackFlag = useCallback(
    async (
      trackId: string,
      field: "muted" | "solo" | "locked",
      value: boolean,
    ) => {
      try {
        const res = await client.applyOp(
          project.id,
          {
            type: "set_track_flags",
            track_id: trackId,
            [field]: value,
          },
          { agent_id: "user", role: "user" },
        );
        onProjectUpdate(res.project);
        const updatedTrack = res.project.tracks.find((t) => t.id === trackId);
        announce(
          formatTrackFlagAnnouncement(
            updatedTrack?.code ?? trackId.toUpperCase(),
            field,
            value,
          ),
          "polite",
        );
      } catch (err) {
        showErrorToast(err, "Failed to toggle track flag");
      }
    },
    [client, project.id, onProjectUpdate, announce, showErrorToast],
  );

  const handleImportMediaFiles = useCallback(
    async (files: File[]) => {
      if (files.length === 0 || mediaImporting) return;
      setMediaImporting(true);
      try {
        const existingIds = new Set(project.media_pool.map((m) => m.id));
        await client.importMediaFiles(project.id, files);
        const updated = await client.getProject(project.id);
        onProjectUpdate(updated);
        const firstNew = updated.media_pool.find((m) => !existingIds.has(m.id));
        if (firstNew && !selectedMediaId) {
          setSelectedMediaId(firstNew.id);
        }
        showStatusToast(`Imported ${files.length} media file(s)`);
      } catch (err) {
        showErrorToast(err, "Failed to import media");
      } finally {
        setMediaImporting(false);
      }
    },
    [
      mediaImporting,
      project.media_pool,
      project.id,
      client,
      onProjectUpdate,
      selectedMediaId,
      showStatusToast,
      showErrorToast,
    ],
  );

  const handleUpdateMediaRole = useCallback(
    async (mediaId: string, roleHint: string) => {
      const mediaName =
        project.media_pool.find((m) => m.id === mediaId)?.name ?? "media";
      try {
        await client.updateMediaRole(project.id, mediaId, roleHint);
        const updated = await client.getProject(project.id);
        onProjectUpdate(updated);
        const roleLabel = roleHint.trim() || "auto";
        showStatusToast(`Updated role for ${mediaName} to ${roleLabel}`);
      } catch (err) {
        showErrorToast(err, "Failed to update media role");
      }
    },
    [client, project.id, project.media_pool, onProjectUpdate, showStatusToast, showErrorToast],
  );

  const handleDeleteMedia = useCallback(
    async (mediaId: string): Promise<boolean> => {
      const mediaName =
        project.media_pool.find((m) => m.id === mediaId)?.name ?? "media";
      try {
        const updated = await client.deleteMedia(project.id, mediaId);
        onProjectUpdate(updated);
        if (selectedMediaId === mediaId) {
          setSelectedMediaId(null);
          setViewerMode("program");
        }
        showStatusToast(`Removed ${mediaName}`);
        return true;
      } catch (err) {
        showErrorToast(err, "Failed to remove media");
        return false;
      }
    },
    [client, project.id, project.media_pool, onProjectUpdate, selectedMediaId, showStatusToast, showErrorToast],
  );

  const handleTranscribeMedia = useCallback(
    async (mediaId: string) => {
      const projectId = project.id;
      addTranscribingMediaId(mediaId);
      try {
        const res = await client.transcribeMedia(projectId, mediaId);
        if (activeProjectIdRef.current !== projectId) return;
        const updated = await client.getProject(projectId);
        if (activeProjectIdRef.current !== projectId) return;
        onProjectUpdate(updated);
        showStatusToast(`Transcribed ${res.word_count} words`);
      } catch (err) {
        if (activeProjectIdRef.current !== projectId) return;
        showErrorToast(err, "Transcription failed");
      } finally {
        removeTranscribingMediaId(mediaId);
      }
    },
    [
      client,
      project.id,
      onProjectUpdate,
      showStatusToast,
      showErrorToast,
      addTranscribingMediaId,
      removeTranscribingMediaId,
    ],
  );

  const handleAutoCaptions = useCallback(
    async (media?: MediaAsset, preset?: CaptionPreset) => {
      if (autoCaptionsBusy) return;
      const projectId = project.id;
      setAutoCaptionsBusy(true);
      try {
        const isSpeechCapable = (m: MediaAsset) =>
          m.kind === "audio" || (m.kind === "video" && m.intelligence.has_audio !== false);

        if (media) {
          if (media.intelligence.transcript.length === 0) {
            addTranscribingMediaId(media.id);
            try {
              const stt = await client.transcribeMedia(projectId, media.id);
              if (activeProjectIdRef.current !== projectId) return;
              if (stt.word_count === 0) {
                showErrorToast(
                  `No spoken words detected in '${media.name}'.`,
                  "Auto Captions",
                );
                return;
              }
            } finally {
              removeTranscribingMediaId(media.id);
            }
          }
          if (activeProjectIdRef.current !== projectId) return;
          const res = await client.generateCaptions(projectId, {
            media_id: media.id,
            preset,
          });
          if (activeProjectIdRef.current !== projectId) return;
          const updated = await client.getProject(projectId);
          if (activeProjectIdRef.current !== projectId) return;
          onProjectUpdate(updated);
          showStatusToast(`Placed ${res.placed_count} caption burst(s) on T1`);
          return;
        }

        const placedIds = new Set<string>();
        for (const tid of ["v1", "a1"]) {
          const tr = project.tracks.find((t) => t.id === tid);
          for (const clip of tr?.clips ?? []) {
            if (clip.payload.kind === "media") placedIds.add(clip.payload.media_id);
          }
        }
        const placedTargets = project.media_pool.filter(
          (m) => placedIds.has(m.id) && isSpeechCapable(m),
        );
        const hasPlacedTargets = placedTargets.length > 0;
        const targets = hasPlacedTargets
          ? placedTargets
          : project.media_pool.filter(isSpeechCapable).slice(0, 1);

        if (targets.length === 0) {
          showErrorToast("No speech-capable video or audio asset found in project.", "Auto Captions");
          return;
        }

        const { hasTranscript } = await transcribeAutoCaptionTargets({
          targets,
          concurrency: AUTO_CAPTIONS_TRANSCRIBE_CONCURRENCY,
          shouldCancel: () => activeProjectIdRef.current !== projectId,
          onStart: (target) => addTranscribingMediaId(target.id),
          onFinish: (target) => removeTranscribingMediaId(target.id),
          transcribe: (target) => client.transcribeMedia(projectId, target.id),
        });
        if (activeProjectIdRef.current !== projectId) {
          return;
        }
        if (!hasTranscript) {
          showErrorToast("No spoken words detected in speech assets.", "Auto Captions");
          return;
        }

        const res = await client.generateCaptions(
          projectId,
          hasPlacedTargets ? { preset } : { media_id: targets[0].id, preset },
        );
        if (activeProjectIdRef.current !== projectId) {
          return;
        }
        const updated = await client.getProject(projectId);
        if (activeProjectIdRef.current !== projectId) {
          return;
        }
        onProjectUpdate(updated);
        showStatusToast(`Placed ${res.placed_count} caption burst(s) on T1`);
      } catch (err) {
        if (activeProjectIdRef.current !== projectId) return;
        showErrorToast(err, "Failed to generate captions");
      } finally {
        setAutoCaptionsBusy(false);
      }
    },
    [
      autoCaptionsBusy,
      client,
      project.id,
      project.tracks,
      project.media_pool,
      onProjectUpdate,
      showStatusToast,
      showErrorToast,
      addTranscribingMediaId,
      removeTranscribingMediaId,
    ],
  );

  const handleAddMediaToTimeline = useCallback(
    async (
      item: MediaAsset,
      targetTrackId?: string,
      atSec?: number,
      customRange?: { sourceIn: number; duration: number },
    ) => {
      const resolved = resolveTargetTrackForMedia(
        item,
        targetTracks,
        project.tracks,
        targetTrackId,
      );
      if (!resolved.trackId) {
        showErrorToast(new Error(resolved.error), "Cannot place media on timeline");
        return;
      }
      const trackId = resolved.trackId;
      const startSec = Number(Math.max(0, atSec ?? playheadStore.getTime()).toFixed(2));
      const sourceIn = customRange ? Math.max(0, customRange.sourceIn) : 0;
      const naturalDur =
        item.intelligence.duration_sec > 0.2
          ? item.intelligence.duration_sec
          : item.kind === "image"
            ? 3.0
            : 5.0;
      const durationSec = Number(
        Math.max(0.25, customRange ? customRange.duration : naturalDur).toFixed(2),
      );
      const clipId = `clip-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 6)}`;

      const isSfx = item.kind === "audio" && item.role_hint === "sfx";
      const projAspect = project.canvas.width / Math.max(1, project.canvas.height);
      const shouldReframe =
        Boolean(item.intelligence.width && item.intelligence.height) &&
        Math.abs(
          (item.intelligence.width ?? 1) /
            Math.max(1, item.intelligence.height ?? 1) /
            projAspect -
            1,
        ) > 0.2;

      try {
        const res = await client.applyOp(
          project.id,
          {
            type: "place_clip",
            track_id: trackId,
            clip: {
              id: clipId,
              label: item.name,
              start_sec: startSec,
              duration_sec: durationSec,
              source_in_sec: Number(sourceIn.toFixed(2)),
              transform: {
                x: 0,
                y: 0,
                scale: 1,
                rotation_deg: 0,
                opacity: 1,
                smart_reframe: shouldReframe
                  ? item.intelligence.default_reframe ?? null
                  : null,
              },
              audio: {
                gain_db: isSfx
                  ? 0
                  : trackId === "a2"
                    ? -14
                    : trackId === "v2"
                      ? -99
                      : 0,
                ducking_enabled: trackId === "a2" && !isSfx,
                duck_target_db: -18,
                fade_in_sec: trackId === "a2" && !isSfx ? 0.25 : 0,
                fade_out_sec: trackId === "a2" && !isSfx ? 0.6 : 0,
              },
              payload: {
                kind: "media",
                media_id: item.id,
                ken_burns: item.kind === "image",
              },
            },
          },
          { agent_id: "user", role: "user", reason: `added ${item.name} to ${trackId}` },
        );
        onProjectUpdate(res.project);
        setSelectedClipIds([clipId]);
        setSelectionAnchorId(clipId);
        const placedTrack = res.project.tracks.find((t) => t.id === trackId);
        announce(
          formatAddMediaAnnouncement(
            item.name,
            placedTrack ? formatTrackLabel(placedTrack) : trackId.toUpperCase(),
            startSec,
          ),
          "polite",
        );
      } catch (err) {
        showErrorToast(err, `Failed to place '${item.name}' on ${trackId.toUpperCase()}`);
      }
    },
    [
      client,
      project.id,
      project.tracks,
      project.canvas.width,
      project.canvas.height,
      targetTracks,
      playheadStore,
      onProjectUpdate,
      announce,
      showErrorToast,
    ],
  );

  const handleReassignClipTrack = useCallback(
    async (fromTrackId: string, clipId: string, toTrackId: string) => {
      const fromTrack = project.tracks.find((t) => t.id === fromTrackId);
      const clip = fromTrack?.clips.find((c) => c.id === clipId);
      if (!clip) return;

      const built = buildReassignClipTrackBatch({
        tracks: project.tracks,
        fromTrackId,
        toTrackId,
        clip,
      });
      if (!built.command) {
        showErrorToast(new Error(built.error), "Cannot move clip to selected track");
        return;
      }

      try {
        const res = await client.applyOp(project.id, built.command, {
          agent_id: "user",
          role: "user",
          reason: built.summary,
        });
        onProjectUpdate(res.project);
        setSelectedClipIds([clipId]);
        setSelectionAnchorId(clipId);
        announce(built.announcement, "polite");
      } catch (err) {
        showErrorToast(err, "Failed to move clip to selected track");
      }
    },
    [
      client,
      project.id,
      project.tracks,
      onProjectUpdate,
      announce,
      showErrorToast,
    ],
  );

  const handleTrimOrMoveClip = useCallback(
    async (
      trackId: string,
      clipId: string,
      patch: {
        new_start_sec?: number;
        new_duration_sec?: number;
        new_source_in_sec?: number;
      },
      options?: { suppressAnnouncement?: boolean },
    ) => {
      try {
        const res = await client.applyOp(
          project.id,
          {
            type: "trim_clip",
            track_id: trackId,
            clip_id: clipId,
            ...patch,
          },
          { agent_id: "user", role: "user" },
        );
        onProjectUpdate(res.project);
        if (!options?.suppressAnnouncement) {
          const updatedClip = res.project.tracks
            .find((t) => t.id === trackId)
            ?.clips.find((c) => c.id === clipId);
          announceDebounced(
            "timeline-edit",
            formatClipTrimOrMoveAnnouncement(updatedClip?.label ?? "Clip", patch),
            { politeness: "polite" },
          );
        }
      } catch (err) {
        showErrorToast(err, "Failed to move/trim clip (track may be locked)");
      }
    },
    [client, project.id, onProjectUpdate, announceDebounced, showErrorToast],
  );

  const handleUpdateClipTransform = useCallback(
    async (
      trackId: string,
      clipId: string,
      transform: Transform2D,
    ) => {
      try {
        const res = await client.applyOp(
          project.id,
          {
            type: "update_clip_transform",
            track_id: trackId,
            clip_id: clipId,
            transform,
          },
          { agent_id: "user", role: "user" },
        );
        onProjectUpdate(res.project);
      } catch (err) {
        showErrorToast(err, "Failed to update clip transform");
      }
    },
    [client, project.id, onProjectUpdate, showErrorToast],
  );

  const handleUpdateClipAudio = useCallback(
    async (
      trackId: string,
      clipId: string,
      audio: AudioSettings,
    ) => {
      try {
        const res = await client.applyOp(
          project.id,
          {
            type: "set_audio_settings",
            track_id: trackId,
            clip_id: clipId,
            audio,
          },
          { agent_id: "user", role: "user" },
        );
        onProjectUpdate(res.project);
      } catch (err) {
        showErrorToast(err, "Failed to update audio settings");
      }
    },
    [client, project.id, onProjectUpdate, showErrorToast],
  );

  const handleUpdateClipTransition = useCallback(
    async (
      trackId: string,
      clipId: string,
      transitionIn: TransitionSpec | null,
    ) => {
      try {
        const res = await client.applyOp(
          project.id,
          {
            type: "set_clip_transition",
            track_id: trackId,
            clip_id: clipId,
            transition_in: transitionIn,
          },
          { agent_id: "user", role: "user" },
        );
        onProjectUpdate(res.project);
      } catch (err) {
        showErrorToast(err, "Failed to update clip transition");
      }
    },
    [client, project.id, onProjectUpdate, showErrorToast],
  );

  const handleUpdateClipSpeed = useCallback(
    async (
      trackId: string,
      clipId: string,
      playbackRate: number | null,
      speedRamp: SpeedRampPreset | null,
    ) => {
      try {
        const res = await client.applyOp(
          project.id,
          {
            type: "set_clip_speed",
            track_id: trackId,
            clip_id: clipId,
            playback_rate: playbackRate,
            speed_ramp: speedRamp,
          },
          { agent_id: "user", role: "user" },
        );
        onProjectUpdate(res.project);
      } catch (err) {
        showErrorToast(err, "Failed to update clip speed");
      }
    },
    [client, project.id, onProjectUpdate, showErrorToast],
  );

  const handleUpdateCaptionClip = useCallback(
    async (
      trackId: string,
      clipId: string,
      caption: CaptionBlock,
    ) => {
      try {
        const res = await client.applyOp(
          project.id,
          {
            type: "update_caption_clip",
            track_id: trackId,
            clip_id: clipId,
            caption,
          },
          { agent_id: "user", role: "user" },
        );
        onProjectUpdate(res.project);
      } catch (err) {
        showErrorToast(err, "Failed to update caption");
      }
    },
    [client, project.id, onProjectUpdate, showErrorToast],
  );

  const handleApplyBatchCommand = useCallback(
    async (
      command: TimelineCommand,
      lockedSkipped = 0,
      options?: { skipLockedToastAnnouncement?: boolean },
    ): Promise<boolean> => {
      try {
        const res = await client.applyOp(project.id, command, {
          agent_id: "user",
          role: "user",
        });
        onProjectUpdate(res.project);
        if (lockedSkipped > 0) {
          showStatusToast(
            `Skipped ${lockedSkipped} locked ${lockedSkipped === 1 ? "clip" : "clips"}.`,
            { announce: !options?.skipLockedToastAnnouncement },
          );
        }
        return true;
      } catch (err) {
        showErrorToast(err, "Failed to apply batch edit (a track may be locked)");
        return false;
      }
    },
    [client, onProjectUpdate, project.id, showErrorToast, showStatusToast],
  );

  const handleGroupMove = useCallback(
    async (deltaSec: number, options?: { suppressAnnouncement?: boolean }) => {
      const cmd = buildGroupMoveBatch(selectedClips, deltaSec);
      const skipped = lockedClipCount(selectedClips);
      if (!cmd) {
        if (skipped > 0) {
          showStatusToast(`Skipped ${skipped} locked ${skipped === 1 ? "clip" : "clips"}.`);
        }
        return;
      }
      const suppressAnnouncement = Boolean(options?.suppressAnnouncement);
      const applied = await handleApplyBatchCommand(cmd, skipped, {
        skipLockedToastAnnouncement: !suppressAnnouncement,
      });
      if (!applied || suppressAnnouncement) return;
      const movedCount = cmd.type === "batch" ? cmd.commands.length : 1;
      const firstUnlocked = selectedClips.find((s) => !s.locked);
      const firstCmd = cmd.type === "batch" ? cmd.commands[0] : cmd;
      const actualDeltaSec =
        firstUnlocked &&
        firstCmd?.type === "trim_clip" &&
        firstCmd.new_start_sec !== undefined
          ? firstCmd.new_start_sec - firstUnlocked.clip.start_sec
          : deltaSec;
      announceDebounced(
        "timeline-edit",
        formatGroupMoveAnnouncement(movedCount, actualDeltaSec, skipped),
        { politeness: "polite" },
      );
    },
    [handleApplyBatchCommand, selectedClips, showStatusToast, announceDebounced],
  );

  const handleSplitSelectedClip = useCallback(async () => {
    if (selectedClips.length === 0) return;
    let seq = 0;
    const stamp = Date.now().toString(36);
    const splitAtSec = playheadStore.getTime();
    const cmd = buildBatchSplitAtPlayhead(
      selectedClips,
      splitAtSec,
      () => `clip_r_${stamp}_${seq++}`,
    );
    const skipped = lockedClipCount(selectedClips);
    if (!cmd) {
      if (skipped > 0) {
        showStatusToast(`Skipped ${skipped} locked ${skipped === 1 ? "clip" : "clips"}.`);
      }
      return;
    }
    const applied = await handleApplyBatchCommand(cmd, skipped, {
      skipLockedToastAnnouncement: true,
    });
    if (!applied) return;
    const splitCount = cmd.type === "batch" ? cmd.commands.length : 1;
    announce(formatSplitAnnouncement(splitCount, splitAtSec, skipped), "polite");
  }, [handleApplyBatchCommand, playheadStore, selectedClips, showStatusToast, announce]);

  const handleDeleteSelectedClip = useCallback(async () => {
    if (selectedClips.length === 0) return;
    const cmd = buildBatchDelete(selectedClips);
    const skipped = lockedClipCount(selectedClips);
    if (!cmd) {
      if (skipped > 0) {
        showStatusToast(`Skipped ${skipped} locked ${skipped === 1 ? "clip" : "clips"}.`);
      }
      return;
    }
    const removedControl =
      document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const deletedIds = new Set(
      selectedClips.filter((s) => !s.locked).map((s) => s.clip.id),
    );
    const focusedClipId =
      removedControl?.closest<HTMLElement>("[data-timeline-clip-id]")?.dataset
        .timelineClipId ?? null;
    const candidateClipIds = computePostDeleteClipOrder(
      project.tracks,
      deletedIds,
      focusedClipId,
    );

    const applied = await handleApplyBatchCommand(cmd, skipped, {
      skipLockedToastAnnouncement: true,
    });
    if (!applied) return;
    announce(formatDeleteAnnouncement(deletedIds.size, skipped), "polite");

    scheduleClipDeleteFocus(
      [
        ...candidateClipIds.map(
          (clipId) => () =>
            timelineContainerRef.current?.querySelector<HTMLElement>(
              `[data-timeline-clip-id="${CSS.escape(clipId)}"]`,
            ) ?? null,
        ),
        () =>
          timelineContainerRef.current?.querySelector<HTMLElement>(
            'button[aria-label="Play"], button[aria-label="Pause"]',
          ) ?? null,
        () => timelineContainerRef.current,
      ],
      { removedControl },
    );

    setSelectedClipIds((prev) =>
      prev.filter((id) => selectedClips.some((s) => s.clip.id === id && s.locked)),
    );
    setSelectionAnchorId(null);
  }, [
    announce,
    handleApplyBatchCommand,
    project.tracks,
    scheduleClipDeleteFocus,
    selectedClips,
    showStatusToast,
  ]);

  // Global keyboard shortcuts (disabled when modals/drawers are open or text/interactive controls are focused)
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (exportModalOpen || logsDrawerOpen || projectManagerOpen || modalsOpen) return;
      const target = e.target as HTMLElement | null;
      if (isTextInputTarget(target)) {
        return;
      }
      if (e.code === "Space") {
        if (e.metaKey || e.ctrlKey || e.altKey || shouldIgnoreSpaceShortcut(target)) {
          return;
        }
        e.preventDefault();
        if (!e.repeat) {
          handleTogglePlay();
        }
      } else if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "z") {
        e.preventDefault();
        if (e.shiftKey) {
          void handleRedo();
        } else {
          void handleUndo();
        }
      } else if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "a") {
        e.preventDefault();
        const allIds = project.tracks.flatMap((t) =>
          [...t.clips].sort((a, b) => a.start_sec - b.start_sec).map((c) => c.id),
        );
        setSelectedClipIds(allIds);
        setSelectionAnchorId(allIds[0] ?? null);
      } else if (
        e.key === "Escape" &&
        selectedClipIds.length > 0 &&
        !opErrorToast &&
        !statusToast
      ) {
        e.preventDefault();
        setSelectedClipIds([]);
        setSelectionAnchorId(null);
      } else if (
        (e.key === "Delete" || e.key === "Backspace") &&
        selectedClipIds.length > 0
      ) {
        e.preventDefault();
        void handleDeleteSelectedClip();
      } else if (
        matchesSplitShortcut(e, singleKeyShortcuts) &&
        selectedClipIds.length > 0
      ) {
        const hasNonPrintableModifier = e.metaKey || e.ctrlKey;
        if (!hasNonPrintableModifier && shouldIgnoreSplitShortcut(target)) {
          return;
        }
        e.preventDefault();
        void handleSplitSelectedClip();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [
    exportModalOpen,
    logsDrawerOpen,
    projectManagerOpen,
    modalsOpen,
    project.tracks,
    selectedClipIds,
    opErrorToast,
    statusToast,
    singleKeyShortcuts,
    handleTogglePlay,
    handleUndo,
    handleRedo,
    handleDeleteSelectedClip,
    handleSplitSelectedClip,
  ]);

  const handleUpdateGfxProps = useCallback(
    async (
      trackId: string,
      clipId: string,
      props: Record<string, unknown>,
    ) => {
      try {
        const res = await client.applyOp(
          project.id,
          {
            type: "update_gfx_props",
            track_id: trackId,
            clip_id: clipId,
            props,
          },
          { agent_id: "user", role: "user" },
        );
        onProjectUpdate(res.project);
      } catch (err) {
        showErrorToast(err, "Failed to update GFX props");
      }
    },
    [client, project.id, onProjectUpdate, showErrorToast],
  );

  const handleUpdateCaptionPreset = useCallback(
    async (preset: CaptionPreset) => {
      const target =
        selectedClip?.clip.payload.kind === "caption"
          ? selectedClip
          : activeCaptionEntry;
      if (!target || target.clip.payload.kind !== "caption") return;
      const nextFont = resolveCaptionFontForPreset(
        target.clip.payload.caption.font_family,
        preset,
      );
      try {
        const res = await client.applyOp(
          project.id,
          {
            type: "update_caption_clip",
            track_id: target.trackId,
            clip_id: target.clip.id,
            caption: {
              ...target.clip.payload.caption,
              preset,
              ...(nextFont !== undefined ? { font_family: nextFont } : {}),
            },
          },
          { agent_id: "user", role: "user" },
        );
        onProjectUpdate(res.project);
      } catch (err) {
        showErrorToast(err, "Failed to update caption preset");
      }
    },
    [selectedClip, activeCaptionEntry, client, project.id, onProjectUpdate, showErrorToast],
  );

  const handleApplyStyleToAllCaptions = useCallback(
    async (style: {
      preset?: CaptionPreset;
      font_family?: string;
      highlight_color?: string;
    }) => {
      const targetTrackId = targetCaptionTrackId;
      const targetTrack = project.tracks.find((t) => t.id === targetTrackId);
      if (!targetTrack) return;
      const commands: TimelineCommand[] = [];
      for (const clip of targetTrack.clips) {
        if (clip.payload.kind !== "caption") continue;
        const presetFont =
          style.preset !== undefined && style.font_family === undefined
            ? resolveCaptionFontForPreset(clip.payload.caption.font_family, style.preset)
            : undefined;
        const nextFont = style.font_family ?? presetFont;
        commands.push({
          type: "update_caption_clip",
          track_id: targetTrackId,
          clip_id: clip.id,
          caption: {
            ...clip.payload.caption,
            ...(style.preset !== undefined ? { preset: style.preset } : {}),
            ...(nextFont !== undefined ? { font_family: nextFont } : {}),
            ...(style.highlight_color !== undefined
              ? { highlight_color: style.highlight_color }
              : {}),
          },
        });
      }
      if (commands.length === 0) return;
      await handleApplyBatchCommand({
        type: "batch",
        commands,
        summary: `Updated caption style on ${targetTrackId.toUpperCase()}`,
      });
    },
    [targetCaptionTrackId, project.tracks, handleApplyBatchCommand],
  );

  const handleAddFxGradeClip = useCallback(async () => {
    const clipId = `fx-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 6)}`;
    const startSec = Number(Math.max(0, playheadStore.getTime()).toFixed(2));
    const durationSec = Number(
      Math.min(4, Math.max(1, totalDurationSec - startSec)).toFixed(2),
    );
    try {
      const res = await client.applyOp(
        project.id,
        {
          type: "place_clip",
          track_id: "fx",
          clip: {
            id: clipId,
            label: "FX Grade",
            start_sec: startSec,
            duration_sec: durationSec,
            source_in_sec: 0,
            transform: {
              x: 0,
              y: 0,
              scale: 1,
              rotation_deg: 0,
              opacity: 1,
              smart_reframe: null,
            },
            audio: {
              gain_db: 0,
              ducking_enabled: false,
              duck_target_db: -18,
              fade_in_sec: 0,
              fade_out_sec: 0,
            },
            payload: {
              kind: "grade",
              grade: {
                lift: { r: 0, g: 0, b: 0 },
                gamma: { r: 0, g: 0, b: 0 },
                gain: { r: 0, g: 0, b: 0 },
                temp: 0,
                tint: 0,
                contrast: 1,
                saturation: 1,
                exposure: 0,
                brightness: 0,
                lut_path: null,
                lut_intensity: 0.85,
                vignette: 0,
                grain: 0,
                look_preset: null,
              },
            },
          },
        },
        { agent_id: "user", role: "user", reason: "added FX grade adjustment clip" },
      );
      onProjectUpdate(res.project);
      setSelectedClipIds([clipId]);
      setSelectionAnchorId(clipId);
      announce(formatAddFxGradeAnnouncement(startSec), "polite");
    } catch (err) {
      showErrorToast(err, "Failed to add FX grade clip (FX track may be locked)");
    }
  }, [client, project.id, playheadStore, totalDurationSec, onProjectUpdate, announce, showErrorToast]);

  const handleStartSwarm = useCallback(
    async (options: StartSwarmOptions) => {
      const pid = project.id;
      onClearSwarmError?.();
      onQaReportChange(null);
      const run = await client.startSwarmRun(pid, {
        prompt: options.prompt,
        mode: options.mode,
        selected_clip_ids: options.selectedClipIds,
        playhead_sec: options.playheadSec,
        conversation_history: options.conversationHistory,
        model_override: selectedModelOverride || undefined,
        allow_local_fallback: !(agentStatus?.openrouter_configured ?? false),
      });
      if (activeProjectIdRef.current !== pid) return;
      onSwarmRunChange(run);
    },
    [
      project.id,
      onClearSwarmError,
      onQaReportChange,
      client,
      selectedModelOverride,
      agentStatus?.openrouter_configured,
      onSwarmRunChange,
    ],
  );

  const handleCancelSwarm = useCallback(async () => {
    if (!activeSwarmRun) return;
    await client.cancelSwarmRun(project.id, activeSwarmRun.run_id);
  }, [activeSwarmRun, client, project.id]);

  const fallbackTokens = useMemo(
    () =>
      activeBrand?.tokens ?? {
        bg: "#080404",
        surface: "#1A0E0E",
        ink: "#F7F5EF",
        accent: "#F05A00",
        accent_secondary: "#F7B733",
        font_display: "Sora",
        font_body: "Sora",
      },
    [activeBrand],
  );

  const aspectBadge =
    project.canvas.aspect_preset === "vertical9x16"
      ? "9:16"
      : project.canvas.aspect_preset === "landscape16x9"
        ? "16:9"
        : "1:1";

  const canvasAspect = project.canvas.width / Math.max(1, project.canvas.height);

  // Adapt the center Program Monitor column width to the project's actual aspect ratio
  // (9:16, 1:1, or 16:9) so the rendered video maximizes height and stays centered.
  const studioGridStyle = useMemo(() => {
    const layout = computeStudioGridLayout({
      width: studioGridSize.w,
      height: studioGridSize.h,
      viewportWidth: studioGridSize.viewportW,
      gapPx: studioGridSize.gapPx,
      canvasAspect,
      scopesOpen,
      viewerMode,
    });
    return layout ? { gridTemplateColumns: layout.gridTemplateColumns } : undefined;
  }, [
    studioGridSize.w,
    studioGridSize.h,
    studioGridSize.viewportW,
    studioGridSize.gapPx,
    viewerMode,
    canvasAspect,
    scopesOpen,
  ]);

  // Show active swarm tracks live as agents work on them so channels appear dynamically.
  const activeSwarmTrackIds = useMemo(() => {
    const roles = activeSwarmRun?.active_roles ?? EMPTY_ROLES;
    const ids = new Set<string>();
    for (const role of roles) {
      if (role === "razor") {
        ids.add("v1");
        ids.add("a1");
      } else if (role === "b_roll") {
        ids.add("v2");
      } else if (role === "grade") {
        ids.add("fx");
      } else if (role === "gfx") {
        ids.add("g1");
        ids.add("t2");
      } else if (role === "caps") {
        ids.add("t1");
      } else if (role === "mix") {
        ids.add("a2");
      }
    }
    return Array.from(ids);
  }, [activeSwarmRun]);

  const reframeBoxWidthPct =
    project.canvas.aspect_preset === "vertical9x16"
      ? 31.6
      : project.canvas.aspect_preset === "square1x1"
        ? 56.25
        : 94;

  const projectFps =
    project.canvas.fps_num / Math.max(1, project.canvas.fps_den);

  const isSwarmActive =
    activeSwarmRun !== null &&
    (activeSwarmRun.state === "queued" ||
      activeSwarmRun.state === "planning" ||
      activeSwarmRun.state === "executing_spine" ||
      activeSwarmRun.state === "executing_specialists" ||
      activeSwarmRun.state === "running_qa");

  const isDirectorBusy = isSwarmActive || qaRunning;

  useEffect(() => {
    if (
      isDirectorBusy &&
      !wasSwarmActiveRef.current &&
      shouldAutoEnableSwarmCursors({
        preference: swarmCursorPreference,
        prefersReducedMotion: isReducedMotionPreferred(),
      })
    ) {
      setSwarmCursorsEnabled(true);
    }
    wasSwarmActiveRef.current = isDirectorBusy;
  }, [isDirectorBusy, swarmCursorPreference]);

  const handleToggleSwarmCursors = useCallback(() => {
    const next = nextSwarmCursorPreference(swarmCursorsEnabled);
    setSwarmCursorsEnabled(next.enabled);
    setSwarmCursorPreference(next.preference);
  }, [swarmCursorsEnabled]);

  const handleRunQa = useCallback(async () => {
    if (qaRunning) return;
    const pid = project.id;
    setQaRunning(true);
    setQaError(null);
    announce(formatQaStartAnnouncement(), "polite");
    try {
      const report = await client.runProjectQa(pid, true);
      if (activeProjectIdRef.current !== pid) return;
      onQaReportChange(report);
      announce(formatQaCompleteAnnouncement(report), "polite");
      const updated = await client.getProject(pid);
      if (activeProjectIdRef.current !== pid) return;
      onProjectUpdate(updated);
    } catch (err) {
      if (activeProjectIdRef.current === pid) {
        setQaError(err instanceof Error ? err.message : "Failed to run QA");
      }
    } finally {
      setQaRunning(false);
    }
  }, [qaRunning, project.id, client, onQaReportChange, onProjectUpdate, announce]);

  const totalClipCount = useMemo(
    () => project.tracks.reduce((acc, t) => acc + t.clips.length, 0),
    [project.tracks],
  );

  const activeTargetGroup = useMemo<TargetMediaGroup>(() => {
    const mediaGroup = getMediaTargetGroup(selectedMedia?.kind);
    if (mediaGroup) return mediaGroup;
    if (selectedClip) {
      const clipTrackGroup = getTrackTargetGroup(selectedClip.trackId);
      if (clipTrackGroup) return clipTrackGroup;
    }
    return "video";
  }, [selectedMedia, selectedClip]);

  const handleInsertSourceRange = useCallback(
    (
      media: MediaAsset,
      sourceIn: number,
      duration: number,
      targetTrackId?: string,
    ) => {
      setViewerMode("program");
      void handleAddMediaToTimeline(media, targetTrackId, playheadStore.getTime(), {
        sourceIn,
        duration,
      });
    },
    [handleAddMediaToTimeline, playheadStore],
  );

  const handleOpenLogsDrawer = useCallback(() => {
    setLogsDrawerOpen(true);
  }, []);

  const handleOpenExportModal = useCallback(() => {
    setExportModalOpen(true);
  }, []);

  const handleRemoveSelectedClip = useCallback((clipId: string) => {
    setSelectedClipIds((prev) => {
      const next = prev.filter((id) => id !== clipId);
      return next.length === prev.length ? prev : next;
    });
  }, []);

  const handleAttachFiles = useCallback(
    (files: File[]) => {
      void handleImportMediaFiles(files);
    },
    [handleImportMediaFiles],
  );

  const handlePreviewInSource = useCallback((id: string) => {
    setSelectedMediaId(id);
    setViewerMode("source");
  }, []);

  const handleAddMediaFromBin = useCallback(
    (media: MediaAsset, targetTrackId?: string) =>
      handleAddMediaToTimeline(media, targetTrackId),
    [handleAddMediaToTimeline],
  );

  const handleAutoCaptionsForMedia = useCallback(
    (media: MediaAsset) => handleAutoCaptions(media),
    [handleAutoCaptions],
  );

  const handleAutoCaptionsForPreset = useCallback(
    (preset?: CaptionPreset) => handleAutoCaptions(undefined, preset),
    [handleAutoCaptions],
  );

  const handleClearSelection = useCallback(() => {
    setSelectedClipIds((prev) => (prev.length === 0 ? prev : []));
    setSelectionAnchorId(null);
  }, []);

  const handleSelectionChange = useCallback(
    (ids: string[], anchorId: string | null) => {
      setSelectedClipIds((prev) => (areClipIdListsEqual(prev, ids) ? prev : ids));
      setSelectionAnchorId((prev) => (prev === anchorId ? prev : anchorId));
    },
    [],
  );

  const handleCycleTimelineHeight = useCallback(() => {
    setTimelineHeight((prev) => nextTimelineHeightPreset(prev).heightPx);
  }, []);

  const handleDropMediaOnTrack = useCallback(
    (trackId: string, mediaId: string, startSec: number) => {
      const found = mediaById.get(mediaId);
      if (found) {
        void handleAddMediaToTimeline(found, trackId, startSec);
      }
    },
    [mediaById, handleAddMediaToTimeline],
  );

  const mediaTabContent = useMemo(
    () => (
      <MediaBinPanel
        mediaPool={project.media_pool}
        tracks={project.tracks}
        targetTracks={targetTracks}
        onTargetTrackChange={handleTargetTrackChange}
        selectedMediaId={selectedMedia?.id ?? null}
        importing={mediaImporting}
        transcribingIds={transcribingMediaIds}
        generatingCaptions={autoCaptionsBusy}
        onImportFiles={handleImportMediaFiles}
        onSelectMedia={setSelectedMediaId}
        onPreviewInSource={handlePreviewInSource}
        onAddToTimeline={handleAddMediaFromBin}
        onUpdateRole={handleUpdateMediaRole}
        onTranscribe={handleTranscribeMedia}
        onAutoCaptions={handleAutoCaptionsForMedia}
        onDeleteMedia={handleDeleteMedia}
      />
    ),
    [
      project.media_pool,
      project.tracks,
      targetTracks,
      handleTargetTrackChange,
      selectedMedia?.id,
      mediaImporting,
      transcribingMediaIds,
      autoCaptionsBusy,
      handleImportMediaFiles,
      handlePreviewInSource,
      handleAddMediaFromBin,
      handleUpdateMediaRole,
      handleTranscribeMedia,
      handleAutoCaptionsForMedia,
      handleDeleteMedia,
    ],
  );

  return (
    <div className="relative flex min-h-dvh flex-col overflow-x-hidden overflow-y-auto bg-void text-areia">
      <SolarSkipLink targetId="studio-main-content" />

      {swarmCursorsEnabled && isSwarmActive && (
        <Suspense
          fallback={
            <SolarSuspenseFallback
              silent={true}
              label="Swarm cursor overlay"
            />
          }
        >
          <SwarmCursorLayer
            enabled={swarmCursorsEnabled}
            swarmActive={isSwarmActive}
            activeRoles={activeSwarmRun?.active_roles ?? EMPTY_ROLES}
            studioEventStore={studioEventStore}
            totalDurationSec={totalDurationSec}
          />
        </Suspense>
      )}

      {shouldMountExportModal && (
        <Suspense
          fallback={
            <SolarSuspenseFallback
              variant="sr-only"
              label="Loading Export dialog"
            />
          }
        >
          <ExportModal
            open={exportModalOpen}
            projectId={project.id}
            projectName={project.name}
            client={client}
            activeJob={exportJob}
            onJobStarted={(job) => {
              if (activeProjectIdRef.current === job.project_id) {
                onExportJobChange(job);
              }
            }}
            onExportDelivered={handleExportDelivered}
            onClose={() => setExportModalOpen(false)}
          />
        </Suspense>
      )}

      {logsDrawerOpen && (
        <Suspense
          fallback={
            <SolarSuspenseFallback
              variant="sr-only"
              label="Loading Diagnostic Logs drawer"
            />
          }
        >
          <LogsDrawer
            open={logsDrawerOpen}
            logStore={logStore}
            onClear={onClearLogs}
            onClose={() => setLogsDrawerOpen(false)}
          />
        </Suspense>
      )}

      <SolarDialog
        open={scopesOverlay}
        onClose={() => setScopesOpen(false)}
        variant="drawer"
        aria-labelledby="broadcast-scopes-drawer-title"
        className="bg-void/70 backdrop-blur-sm"
      >
        <div className="@container flex h-full min-h-0 w-[min(92vw,24rem)] flex-col overflow-hidden border-l border-areia/12 bg-carbono shadow-2xl">
          <SolarDialogHeader className="px-4 py-3">
            <div className="flex min-w-0 items-center gap-2">
              <SolarStatusDot tone="warning" halo />
              <h2
                id="broadcast-scopes-drawer-title"
                className="text-xs font-semibold uppercase tracking-[0.14em] text-areia"
              >
                Scopes · Rec.709
              </h2>
            </div>
            <CompactIconButton
              shape="pill"
              outlined
              onClick={() => setScopesOpen(false)}
              aria-label="Close Broadcast Scopes"
              className="text-areia/75 hover:border-areia/50 hover:bg-accent hover:text-areia"
            >
              <X className="h-3.5 w-3.5" aria-hidden="true" />
            </CompactIconButton>
          </SolarDialogHeader>
          <SolarDialogBody className="flex flex-col p-3.5">
            {scopesOverlay && (
              <Suspense
                fallback={
                  <SolarSuspenseFallback
                    variant="panel"
                    surface="bare"
                    label="Loading Broadcast Scopes"
                  />
                }
              >
                <BroadcastScopes
                  embedded
                  scopesRef={scopesRef}
                  onReady={handleScopesReady}
                  grade={effectiveStageGrade}
                  playheadStore={playheadStore}
                  integratedLufs={avgLufs}
                  voiceLevelPct={voiceLevelPct}
                  musicLevelPct={musicLevelPct}
                />
              </Suspense>
            )}
          </SolarDialogBody>
        </div>
      </SolarDialog>

      {statusToast && !opErrorToast && (
        <SolarToast
          ref={statusToastRef}
          variant="status"
          toastKey={statusToast.id}
          message={statusToast.message}
          onFocus={handleToastFocusIn}
          onDismiss={dismissStatusToast}
        />
      )}

      {opErrorToast && (
        <SolarToast
          ref={errorToastRef}
          variant="error"
          toastKey={opErrorToast.id}
          message={opErrorToast.message}
          onFocus={handleToastFocusIn}
          onDismiss={dismissErrorToast}
        />
      )}

      <StudioHeader
        project={project}
        projects={projects}
        projectManagerOpen={projectManagerOpen}
        onProjectManagerOpenChange={setProjectManagerOpen}
        onSelectProject={onSelectProject}
        onCreateBlankProject={onCreateBlankProject}
        onRenameProject={onRenameProject}
        onDeleteProject={onDeleteProject}
        onBackToChat={onBackToChat}
        onUndo={handleUndo}
        onRedo={handleRedo}
        wsConnected={wsConnected}
        swarmCursorsEnabled={swarmCursorsEnabled}
        onToggleSwarmCursors={handleToggleSwarmCursors}
        isSwarmActive={isSwarmActive}
        activeRoles={activeSwarmRun?.active_roles ?? EMPTY_ROLES}
        logStore={logStore}
        onOpenLogsDrawer={handleOpenLogsDrawer}
        agentStatus={agentStatus}
        onOpenAiSettings={onOpenAiSettings}
        onOpenBrandDrawer={onOpenBrandDrawer}
        exportJob={exportJob}
        onOpenExportModal={handleOpenExportModal}
      />

      <main
        ref={mainContentRef}
        id="studio-main-content"
        tabIndex={-1}
        className="flex min-h-0 flex-1 flex-col focus:outline-none"
      >
        <h1 className="sr-only">
          {project.name.trim()
            ? `${project.name.trim()} — Solaris Studio`
            : "Solaris Studio"}
        </h1>

        {/* Main Studio Grid — Precision Aspect-Aware NLE Layout */}
        <div
        ref={studioGridRef}
        style={studioGridStyle}
        className={`grid min-h-0 flex-1 grid-cols-1 gap-2 px-2 pt-2 lg:h-[max(24rem,calc(100dvh-20.25rem))] lg:flex-none ${
          scopesOpen
            ? "lg:grid-cols-[minmax(18.75rem,21.25rem)_minmax(21.25rem,1fr)_minmax(17.25rem,19.25rem)] xl:grid-cols-[minmax(20rem,23.75rem)_minmax(25rem,1fr)_12.75rem_minmax(17.5rem,20rem)]"
            : "lg:grid-cols-[minmax(20rem,22.5rem)_minmax(26.25rem,1fr)_minmax(18.125rem,20.25rem)] xl:grid-cols-[minmax(21.875rem,24.375rem)_minmax(31.25rem,1fr)_minmax(19.375rem,21.25rem)]"
        }`}
      >
        {/* Left Column: AI Director, Swarm Co-Pilot & GFX Assets Bin */}
        <div className="flex min-h-0 flex-col">
          <SwarmActivityPanel
            projectId={project.id}
            hasTimelineClips={hasTimelineClips}
            selectedClips={selectedClips}
            playheadStore={playheadStore}
            onRemoveSelectedClip={handleRemoveSelectedClip}
            agentStatus={agentStatus}
            activeModelLabel={activeModelLabel}
            activeSwarmRun={activeSwarmRun}
            latestQaReport={latestQaReport}
            qaRunning={qaRunning}
            qaError={qaError}
            swarmError={swarmError}
            studioEventStore={studioEventStore}
            mediaCount={project.media_pool.length}
            mediaTabContent={mediaTabContent}
            onAttachFiles={handleAttachFiles}
            onOpenLogsDrawer={handleOpenLogsDrawer}
            onStartSwarm={handleStartSwarm}
            onCancelSwarm={handleCancelSwarm}
            onRunQa={handleRunQa}
          />
        </div>

        {/* Center Hero Stage: Program Monitor */}
        <SolarPane
          as="section"
          data-cursor-anchor="program.stage"
          className="solaris-panel flex min-h-[320px] flex-col overflow-hidden rounded-xl lg:min-h-0"
        >
          {({ headingId }) => (
            <>
          <FluidBar
            size="panel"
            className="gap-x-1.5 border-b border-areia/[0.08] text-2xs font-semibold uppercase tracking-[0.14em]"
          >
            {viewerMode === "source" ? (
              <div className="flex min-w-0 items-center">
                <h2 id={headingId} className="sr-only">
                  Source Monitor{selectedMedia?.name ? `: ${selectedMedia.name}` : ""}
                </h2>
                <SolarButton
                  onClick={() => setViewerMode("program")}
                  className="solaris-target-24 inline-flex min-h-6 shrink-0 items-center gap-1 rounded-full bg-void/70 px-2 py-0.5 leading-tight text-areia/85 hover:border-laranja-criacao/45 hover:bg-accent hover:text-areia"
                >
                  <span aria-hidden="true">←</span>
                  <span>Preview</span>
                </SolarButton>
              </div>
            ) : (
              <div className="flex min-w-0 items-center gap-1.5 text-areia/80">
                <span
                  aria-hidden="true"
                  className="h-1.5 w-1.5 shrink-0 rounded-full bg-laranja-criacao"
                />
                <h2 id={headingId}>Preview</h2>
              </div>
            )}

            <FluidBarGroup className="gap-1.5">
              <span
                title={
                  viewerMode === "program"
                    ? `${aspectBadge} · ${project.canvas.width}×${project.canvas.height}`
                    : (selectedMedia?.name ?? "No clip")
                }
                className={`rounded-full border border-areia/10 bg-void/70 px-2 py-0.5 leading-tight tabular-nums text-amarelo-ideias ${
                  viewerMode === "source" ? "min-w-0 break-words" : ""
                }`}
              >
                {viewerMode === "program"
                  ? canvasAspect < 0.85
                    ? aspectBadge
                    : `${aspectBadge} · ${project.canvas.width}×${project.canvas.height}`
                  : (selectedMedia?.name ?? "No clip")}
              </span>
              <SolarToggleButton
                active={scopesOpen}
                outlined
                accentTone="gold"
                onClick={() => setScopesOpen((v) => !v)}
                title={scopesOpen ? "Hide Broadcast Scopes" : "Show Broadcast Scopes"}
                className={`solaris-target-24 flex min-h-6 shrink-0 items-center gap-1 rounded-full px-2 py-0.5 text-2xs leading-tight font-medium normal-case tracking-normal transition-colors motion-reduce:transition-none ${
                  scopesOpen
                    ? "bg-amarelo-ideias/12 text-amarelo-ideias"
                    : "bg-void/65 text-areia/65 hover:bg-accent hover:text-areia"
                }`}
              >
                <Activity className="h-3 w-3 shrink-0" aria-hidden="true" />
                <span>Scopes</span>
              </SolarToggleButton>
            </FluidBarGroup>
          </FluidBar>

          <div
            className={`relative m-1.5 min-h-0 flex-1 items-center justify-center overflow-hidden rounded-lg border border-areia/[0.06] bg-void ${
              viewerMode === "program" ? "flex" : "hidden"
            }`}
          >
            <WebGLProgramStage
              client={client}
              ticketVersion={ticketVersion}
              width={project.canvas.width}
              height={project.canvas.height}
              playheadStore={playheadStore}
              isPlaying={isPlaying}
              grade={effectiveStageGrade}
              activeLayers={activeVisualLayers}
              upcomingLayers={upcomingLayers}
              activeGfxClips={activeGfxClips}
              activeCaptionClips={activeCaptionClips}
              brandTokens={fallbackTokens}
              brandFontCss={brandFontCss}
              brandLut={brandLut}
              onPixelFrame={
                scopesVisible && viewerMode === "program"
                  ? handlePixelFrame
                  : undefined
              }
            />
          </div>
          {viewerMode === "source" && project.media_pool.length > 0 && (
            <div
              data-cursor-anchor="source.monitor"
              className="m-1.5 flex min-h-0 flex-1 overflow-hidden rounded-lg border border-areia/[0.06] bg-void"
            >
              <Suspense
                fallback={
                  <SolarSuspenseFallback
                    variant="panel"
                    surface="bare"
                    label="Loading Source Monitor"
                    className="rounded-lg bg-transparent"
                  />
                }
              >
                <SourceMonitor
                  key={selectedMedia?.id ?? "none"}
                  media={selectedMedia}
                  streamUrl={
                    selectedMedia?.path ? mediaStreamUrl(selectedMedia) : null
                  }
                  aspectBadge={aspectBadge}
                  canvasAspect={project.canvas.width / Math.max(1, project.canvas.height)}
                  reframeBoxWidthPct={reframeBoxWidthPct}
                  tracks={project.tracks}
                  targetTracks={targetTracks}
                  onTargetTrackChange={handleTargetTrackChange}
                  onInsertRange={handleInsertSourceRange}
                  onTranscribe={handleTranscribeMedia}
                  isTranscribing={
                    selectedMedia ? transcribingMediaIds.has(selectedMedia.id) : false
                  }
                />
              </Suspense>
            </div>
          )}
            </>
          )}
        </SolarPane>

        {/* Optional Broadcast Scopes Column (mounted only when docked on xl+) */}
        {scopesDocked && (
          <div className="hidden min-h-0 xl:block">
            <Suspense
              fallback={
                <SolarSuspenseFallback
                  variant="panel"
                  label="Loading Broadcast Scopes"
                />
              }
            >
              <BroadcastScopes
                scopesRef={scopesRef}
                onReady={handleScopesReady}
                grade={effectiveStageGrade}
                playheadStore={playheadStore}
                integratedLufs={avgLufs}
                voiceLevelPct={voiceLevelPct}
                musicLevelPct={musicLevelPct}
              />
            </Suspense>
          </div>
        )}

        {/* Right: Inspector */}
        <div className="min-h-0">
          <InspectorPanel
            client={client}
            grade={draftGrade}
            gradeTargetLabel={activeFxClip ? "FX Clip" : "Master Grade"}
            hasBrandLut={Boolean(brandLut)}
            onPreviewGrade={setDraftGrade}
            onCommitGrade={handleCommitGrade}
            selectedClip={selectedClip}
            selectedClips={selectedClips}
            onApplyBatchCommand={handleApplyBatchCommand}
            onClearSelection={handleClearSelection}
            activeCaptionPreset={activeCaptionStyleSource?.preset ?? null}
            activeCaptionFont={activeCaptionStyleSource?.font_family ?? null}
            activeCaptionHighlightColor={activeCaptionStyleSource?.highlight_color ?? null}
            activeCaptionTrackId={targetCaptionTrackId}
            onUpdateGfxProps={handleUpdateGfxProps}
            onUpdateClipTransform={handleUpdateClipTransform}
            onUpdateClipAudio={handleUpdateClipAudio}
            onUpdateClipTransition={handleUpdateClipTransition}
            onUpdateClipSpeed={handleUpdateClipSpeed}
            onTrimOrMoveClip={handleTrimOrMoveClip}
            selectedClipLocked={selectedClipLocked}
            selectedMediaDurationSec={selectedMediaDurationSec}
            tracks={project.tracks}
            onReassignClipTrack={handleReassignClipTrack}
            onUpdateCaptionClip={handleUpdateCaptionClip}
            onUpdateCaptionPreset={handleUpdateCaptionPreset}
            onApplyStyleToAllCaptions={handleApplyStyleToAllCaptions}
            onAutoCaptions={handleAutoCaptionsForPreset}
            autoCaptionsBusy={autoCaptionsBusy}
            onAddFxGradeClip={handleAddFxGradeClip}
            selectedMediaKind={selectedMediaKind}
            studioEventStore={studioEventStore}
          />
        </div>
      </div>

      {/* Resizable Timeline Splitter */}
      <div
        role="separator"
        tabIndex={0}
        aria-orientation="horizontal"
        aria-label="Resize timeline height"
        aria-valuemin={TIMELINE_HEIGHT_MIN}
        aria-valuemax={TIMELINE_HEIGHT_MAX}
        aria-valuenow={timelineHeight}
        aria-valuetext={`${timelineHeight} pixels (${getTimelineHeightPreset(timelineHeight).label})`}
        onPointerDown={(e) => {
          if (e.button !== 0) return;
          e.currentTarget.setPointerCapture(e.pointerId);
          timelineResizeRef.current = { originY: e.clientY, originH: timelineHeight };
        }}
        onPointerMove={(e) => {
          const st = timelineResizeRef.current;
          if (!st) return;
          const dy = st.originY - e.clientY;
          const nextHeight = Math.max(
            TIMELINE_HEIGHT_MIN,
            Math.min(TIMELINE_HEIGHT_MAX, st.originH + dy),
          );
          timelineResizeCoalescerRef.current?.schedule(nextHeight);
        }}
        onPointerUp={(e) => {
          const st = timelineResizeRef.current;
          if (!st) return;
          timelineResizeRef.current = null;
          const dy = st.originY - e.clientY;
          const releaseHeight = Math.max(
            TIMELINE_HEIGHT_MIN,
            Math.min(TIMELINE_HEIGHT_MAX, st.originH + dy),
          );
          timelineResizeCoalescerRef.current?.cancel();
          setTimelineHeight((prev) => (prev === releaseHeight ? prev : releaseHeight));
          if (e.currentTarget.hasPointerCapture(e.pointerId)) {
            e.currentTarget.releasePointerCapture(e.pointerId);
          }
        }}
        onPointerCancel={() => {
          timelineResizeCoalescerRef.current?.cancel();
          timelineResizeRef.current = null;
        }}
        onKeyDown={(e) => {
          const nextHeight = computeSplitterKeyHeight(timelineHeight, e.key, e.shiftKey);
          if (nextHeight !== null) {
            e.preventDefault();
            setTimelineHeight(nextHeight);
          }
        }}
        className="group solaris-target-24 flex h-6 shrink-0 cursor-row-resize items-center justify-center select-none focus-visible:outline-none"
        title="Drag or use Arrow Up/Down to resize timeline"
      >
        <span className="h-1 w-12 rounded-full bg-border-control transition-colors group-hover:bg-laranja-criacao group-focus-visible:bg-laranja-criacao group-focus-visible:ring-2 group-focus-visible:ring-laranja-criacao motion-reduce:transition-none" />
      </div>

      {/* Bottom: Dynamic Timeline */}
      <div className="shrink-0 px-2 pb-2">
        <TimelinePanel
          containerRef={timelineContainerRef}
          tracks={project.tracks}
          activeTrackIds={activeSwarmTrackIds}
          mediaPool={project.media_pool}
          playheadStore={playheadStore}
          totalDurationSec={totalDurationSec}
          fps={projectFps}
          heightPx={timelineHeight}
          heightPresetLabel={getTimelineHeightPreset(timelineHeight).label}
          onCycleHeight={handleCycleTimelineHeight}
          singleKeyShortcuts={singleKeyShortcuts}
          onToggleSingleKeyShortcuts={handleToggleSingleKeyShortcuts}
          isPlaying={isPlaying}
          selectedClipIds={selectedClipIds}
          selectionAnchorId={selectionAnchorId}
          onSelectionChange={handleSelectionChange}
          onTogglePlay={handleTogglePlay}
          onSeek={handleSeekPlayhead}
          onSplitSelected={handleSplitSelectedClip}
          onDeleteSelected={handleDeleteSelectedClip}
          onGroupMove={handleGroupMove}
          onTrimOrMoveClip={handleTrimOrMoveClip}
          onDropMediaOnTrack={handleDropMediaOnTrack}
          onToggleTrackFlag={handleToggleTrackFlag}
          targetTracks={targetTracks}
          activeTargetGroup={activeTargetGroup}
          onTargetTrackChange={handleTargetTrackChange}
        />
      </div>
      </main>

      <StudioStatusBar
        wsConnected={wsConnected}
        revision={project.revision}
        clipCount={totalClipCount}
        totalDurationSec={totalDurationSec}
        aspectBadge={aspectBadge}
        width={project.canvas.width}
        height={project.canvas.height}
        fps={projectFps}
        singleKeyShortcuts={singleKeyShortcuts}
      />
    </div>
  );
}

export default StudioWorkspace;
