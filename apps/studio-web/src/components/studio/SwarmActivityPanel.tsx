import { memo, useEffect, useMemo, useRef, useState } from "react";
import {
  Paperclip,
  Play,
  ShieldCheck,
  Sparkles,
  Square,
  Terminal,
  X,
} from "lucide-react";
import type {
  AgentRole,
  AgentStatusResponse,
  QaReport,
  SwarmChatTurn,
  SwarmRunMode,
  SwarmRunStatus,
} from "@solaris/engine-client";
import {
  appendDirectorTurn,
  conversationHistory,
  loadDirectorHistory,
  saveDirectorHistory,
  type DirectorTurn,
} from "../../lib/directorHistory";
import { REFINEMENT_CHIPS } from "../../lib/refinementChips";
import { resolveSwarmProgress } from "../../lib/swarmProgress";
import type { PlayheadStore } from "../../lib/playheadStore";
import {
  useStudioActivityLog,
  type StudioEventStore,
} from "../../lib/studioEventStore";
import type { SelectedClip } from "../../lib/timelineSelection";
import { useRemovalFocusHandoff } from "../../lib/useRemovalFocusHandoff";
import { CompactIconButton } from "../ui/CompactIconButton";
import { CompactTabButton } from "../ui/CompactTabButton";
import { FluidBar, FluidBarGroup } from "../ui/FluidBar";
import { SolarField } from "../ui/SolarField";
import { SolarLiveRegion, useLiveAnnouncer } from "../ui/SolarLiveRegion";
import { SolarPane } from "../ui/SolarPane";
import { SolarProgressBar } from "../ui/SolarProgressBar";
import { SolarStatusDot } from "../ui/SolarStatusDot";
import { SolarTab, SolarTabList, SolarTabPanel, SolarTabs } from "../ui/SolarTabs";

export interface ActivityEntry {
  id: string;
  agentId: string;
  role: AgentRole;
  summary: string;
  timecode: string;
}

export interface StartSwarmOptions {
  prompt: string;
  mode: SwarmRunMode;
  selectedClipIds: string[];
  playheadSec?: number;
  conversationHistory: SwarmChatTurn[];
}

interface SwarmActivityPanelProps {
  projectId: string;
  hasTimelineClips: boolean;
  selectedClips: SelectedClip[];
  playheadStore: PlayheadStore;
  onRemoveSelectedClip?: (clipId: string) => void;
  agentStatus: AgentStatusResponse | null;
  activeModelLabel?: string;
  activeSwarmRun: SwarmRunStatus | null;
  latestQaReport: QaReport | null;
  qaRunning: boolean;
  qaError?: string | null;
  swarmError?: string | null;
  studioEventStore: StudioEventStore;
  mediaTabContent?: React.ReactNode;
  mediaCount?: number;
  onAttachFiles?: (files: File[]) => void;
  onOpenLogsDrawer: () => void;
  onStartSwarm: (options: StartSwarmOptions) => Promise<void>;
  onCancelSwarm: () => Promise<void>;
  onRunQa: () => Promise<void>;
}

const ROLE_DOT_COLORS: Record<AgentRole, string> = {
  user: "bg-areia",
  director: "bg-amarelo-ideias",
  inspector: "bg-track-a1",
  razor: "bg-track-v1",
  b_roll: "bg-track-v2",
  grade: "bg-track-fx",
  caps: "bg-track-t1",
  gfx: "bg-track-g1",
  mix: "bg-track-a1",
  mcp_external: "bg-track-a2",
};

function getSessionStorage(): Storage | null {
  try {
    return typeof window !== "undefined" ? window.sessionStorage : null;
  } catch {
    return null;
  }
}

function QaScoreBadge({ passed, score }: { passed: boolean; score: number }) {
  const meetsContract = passed && score >= 80;
  return (
    <span
      className={`shrink-0 whitespace-nowrap tabular-nums rounded px-1.5 py-0.5 text-3xs font-semibold uppercase ${
        meetsContract
          ? "bg-amarelo-ideias/20 text-amarelo-ideias"
          : "bg-laranja-criacao/25 text-areia"
      }`}
    >
      {meetsContract ? "80+ pass" : "80+ target"}
    </span>
  );
}

function QaMeterBar({
  score,
  passed,
  hasIssues,
  className = "",
}: {
  score: number;
  passed: boolean;
  hasIssues: boolean;
  className?: string;
}) {
  const meetsContract = passed && score >= 80;
  return (
    <div className={`relative h-1.5 w-full overflow-hidden rounded-full bg-areia/10 ${className}`}>
      <div
        className={`h-full w-full origin-left rounded-full transition-transform duration-300 ease-out motion-reduce:transition-none ${
          meetsContract
            ? "bg-amarelo-ideias"
            : hasIssues
              ? "bg-vermelho-foco"
              : "bg-laranja-criacao"
        }`}
        style={{ transform: `scaleX(${Math.max(0, Math.min(1, score / 100))})` }}
      />
      <span
        aria-hidden="true"
        title="80/100 release threshold"
        className="pointer-events-none absolute top-0 bottom-0 left-[80%] w-0.5 bg-areia/75"
      />
    </div>
  );
}

export const SwarmActivityPanel = memo(function SwarmActivityPanel({
  projectId,
  hasTimelineClips,
  selectedClips,
  playheadStore,
  onRemoveSelectedClip,
  agentStatus,
  activeModelLabel,
  activeSwarmRun,
  latestQaReport,
  qaRunning,
  qaError,
  swarmError,
  studioEventStore,
  mediaTabContent,
  mediaCount,
  onAttachFiles,
  onOpenLogsDrawer,
  onStartSwarm,
  onCancelSwarm,
  onRunQa,
}: SwarmActivityPanelProps) {
  const activityLog = useStudioActivityLog(studioEventStore);
  const [prompt, setPrompt] = useState("");
  const [busy, setBusy] = useState(false);
  const [activeTab, setActiveTab] = useState<"prompt" | "activity" | "media">("prompt");
  const [omittedClipIds, setOmittedClipIds] = useState<string[]>([]);
  const [history, setHistory] = useState<DirectorTurn[]>(() =>
    loadDirectorHistory(getSessionStorage(), projectId),
  );
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const recordedRunIdRef = useRef<string | null>(null);
  const composerRef = useRef<HTMLTextAreaElement | null>(null);
  const contextPillRemoveRefs = useRef<Map<string, HTMLButtonElement>>(new Map());
  const { scheduleFocusHandoff } = useRemovalFocusHandoff();
  const feedEndRef = useRef<HTMLDivElement | null>(null);
  const fileInputRef = useRef<HTMLInputElement | null>(null);

  // Load per-project history and reset context overrides on project switch
  useEffect(() => {
    setHistory(loadDirectorHistory(getSessionStorage(), projectId));
    setOmittedClipIds([]);
    recordedRunIdRef.current = null;
  }, [projectId]);

  // Prune omitted clip ids that are no longer in selection
  useEffect(() => {
    const selectedSet = new Set(selectedClips.map((c) => c.clip.id));
    setOmittedClipIds((prev) => prev.filter((id) => selectedSet.has(id)));
  }, [selectedClips]);

  // Append assistant turn to sessionStorage history when a run completes
  useEffect(() => {
    if (!activeSwarmRun || activeSwarmRun.state !== "completed") return;
    if (recordedRunIdRef.current === activeSwarmRun.run_id) return;
    recordedRunIdRef.current = activeSwarmRun.run_id;
    const summaryText =
      activeSwarmRun.refinement_summary?.trim() ||
      activeSwarmRun.summary?.trim() ||
      activeSwarmRun.phase_label;
    if (!summaryText) return;
    setHistory((prev) => {
      const next = appendDirectorTurn(prev, { role: "assistant", text: summaryText });
      saveDirectorHistory(getSessionStorage(), projectId, next);
      return next;
    });
  }, [activeSwarmRun, projectId]);

  useEffect(() => {
    if (activeTab === "prompt" && history.length > 0) {
      feedEndRef.current?.scrollIntoView({ block: "end" });
    }
  }, [history.length, activeTab]);

  const activeContextClips = useMemo(
    () => selectedClips.filter((entry) => !omittedClipIds.includes(entry.clip.id)),
    [selectedClips, omittedClipIds],
  );

  const qaCounts = useMemo(() => {
    if (!latestQaReport) return null;
    let issues = 0;
    let warnings = 0;
    for (const chk of latestQaReport.checks) {
      if (chk.severity === "issue") issues += 1;
      else if (chk.severity === "warning") warnings += 1;
    }
    return { issues, warnings };
  }, [latestQaReport]);

  const isRunning =
    activeSwarmRun !== null &&
    (activeSwarmRun.state === "queued" ||
      activeSwarmRun.state === "planning" ||
      activeSwarmRun.state === "executing_spine" ||
      activeSwarmRun.state === "executing_specialists" ||
      activeSwarmRun.state === "running_qa");

  const swarmProgress = activeSwarmRun ? resolveSwarmProgress(activeSwarmRun) : null;
  const { announceProgress } = useLiveAnnouncer();

  useEffect(() => {
    if (!activeSwarmRun || !swarmProgress) return;
    const isTerminal =
      activeSwarmRun.state === "completed" ||
      activeSwarmRun.state === "failed" ||
      activeSwarmRun.state === "cancelled";
    const key = `swarm:${activeSwarmRun.run_id}`;
    if (isTerminal) {
      const msg =
        activeSwarmRun.state === "failed"
          ? `Video build failed: ${activeSwarmRun.error ?? activeSwarmRun.phase_label}`
          : activeSwarmRun.state === "cancelled"
            ? "Video build cancelled"
            : `Video build complete: ${activeSwarmRun.phase_label}`;
      announceProgress(key, swarmProgress.percent, msg, {
        terminal: true,
        politeness: activeSwarmRun.state === "failed" ? "assertive" : "polite",
      });
    } else if (isRunning) {
      announceProgress(
        key,
        swarmProgress.percent,
        `Video build ${swarmProgress.percent}%: ${activeSwarmRun.phase_label}`,
      );
    }
  }, [
    activeSwarmRun?.run_id,
    activeSwarmRun?.state,
    activeSwarmRun?.phase_label,
    activeSwarmRun?.error,
    isRunning,
    swarmProgress?.percent,
    announceProgress,
  ]);

  const effectiveMode: SwarmRunMode = hasTimelineClips ? "refine" : "generate";

  const handleRun = async () => {
    const trimmed = prompt.trim();
    if (busy || isRunning || !trimmed) return;
    setBusy(true);
    setErrorMsg(null);
    const historyToSend = conversationHistory(history);
    try {
      await onStartSwarm({
        prompt: trimmed,
        mode: effectiveMode,
        selectedClipIds: activeContextClips.map((entry) => entry.clip.id),
        playheadSec: Number(playheadStore.getTime().toFixed(2)),
        conversationHistory: historyToSend,
      });
      const nextHistory = appendDirectorTurn(history, { role: "user", text: trimmed });
      setHistory(nextHistory);
      saveDirectorHistory(getSessionStorage(), projectId, nextHistory);
      setPrompt("");
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : "Failed to start swarm");
    } finally {
      setBusy(false);
    }
  };

  const tabs = useMemo(() => {
    const base: Array<{ id: "prompt" | "activity" | "media"; label: string; count?: number }> = [
      { id: "prompt", label: "Prompt" },
      { id: "activity", label: "Activity", count: activityLog.length > 0 ? activityLog.length : undefined },
    ];
    if (mediaTabContent) {
      base.push({ id: "media", label: "Media", count: mediaCount });
    }
    return base;
  }, [activityLog.length, mediaTabContent, mediaCount]);

  return (
    <SolarTabs value={activeTab} onValueChange={setActiveTab}>
    <SolarPane
      as="section"
      className="@container solaris-panel flex min-h-0 flex-1 flex-col overflow-hidden rounded-xl"
    >
      {({ headingId }) => (
        <>
      {/* Fluid NLE Panel Header */}
      <FluidBar size="panel" className="gap-x-1.5 border-b border-areia/[0.08]">
        <div className="flex min-w-0 items-center gap-1.5 text-2xs font-semibold uppercase tracking-[0.14em] text-areia/75">
          <Sparkles className="h-3 w-3 shrink-0 text-amarelo-ideias" aria-hidden="true" />
          <h2
            id={headingId}
            className="sr-only @[21.5rem]:not-sr-only @[21.5rem]:inline"
          >
            Director
          </h2>
        </div>

        <FluidBarGroup className="gap-1.5">
          <SolarTabList
            label="Director panel tabs"
            className="flex max-w-full flex-wrap items-center gap-0.5 rounded-2xl border border-border-control bg-void/75 p-0.5 text-2xs"
          >
            {tabs.map((tab) => (
              <SolarTab
                key={tab.id}
                value={tab.id}
                className={`solaris-target-24 inline-flex min-h-6 min-w-6 max-w-full items-center justify-center gap-1 rounded-full px-2 py-0.5 leading-tight font-medium transition-colors focus-visible:outline-offset-0 motion-reduce:transition-none ${
                  activeTab === tab.id
                    ? "bg-laranja-criacao/25 text-areia"
                    : "text-areia/55 hover:text-areia"
                }`}
              >
                <span>{tab.label}</span>
                {tab.count !== undefined && tab.count > 0 && (
                  <span className="tabular-nums text-areia/65">{tab.count}</span>
                )}
              </SolarTab>
            ))}
          </SolarTabList>

          <CompactTabButton
            disabled={qaRunning}
            onClick={() => void onRunQa()}
            title="Run quality control and repair issues (frames, -14 LUFS & safe zones)"
            className="gap-1 border border-border-control bg-void/75 px-2 text-2xs font-medium text-areia/85 hover:border-amarelo-ideias/50 hover:bg-accent"
          >
            <ShieldCheck className="h-2.5 w-2.5 shrink-0 text-amarelo-ideias" />
            <span>{qaRunning ? "Repairing..." : "Repair"}</span>
          </CompactTabButton>
        </FluidBarGroup>
      </FluidBar>

      <div className="flex min-h-0 flex-1 flex-col p-2.5">
      {/* Live Swarm Status Banner */}
      {activeSwarmRun && (
        <div className="mb-2 shrink-0 overflow-hidden rounded-lg border border-laranja-criacao/30 bg-void/80 px-2.5 py-1.5 text-2xs">
          <SolarLiveRegion variant="status" className="flex items-center justify-between gap-2">
            <div className="flex min-w-0 items-center gap-1.5">
              {isRunning && (
                <SolarStatusDot
                  tone="active"
                  pulseOnEnter
                  halo
                />
              )}
              <span
                className="truncate font-medium text-amarelo-ideias"
                title={activeSwarmRun.phase_label}
              >
                {activeSwarmRun.phase_label}
              </span>
            </div>
            <div className="flex shrink-0 items-center gap-1.5 tabular-nums">
              {isRunning && swarmProgress && (
                <span className="font-semibold text-amarelo-ideias">
                  {swarmProgress.percent}%
                </span>
              )}
              <span className="text-areia/60">{activeSwarmRun.ops_committed} ops</span>
            </div>
          </SolarLiveRegion>
          {isRunning && swarmProgress && (
            <div className="mt-1.5 flex items-center gap-1.5">
              <SolarProgressBar
                value={swarmProgress.percent}
                label="Video build progress"
                valueText={`${activeSwarmRun.phase_label} (${swarmProgress.percent}%)`}
                className="h-1.5 flex-1 overflow-hidden rounded-full bg-grafite"
              />
              {activeSwarmRun.active_roles.slice(0, 6).map((role) => (
                <span
                  key={role}
                  className="inline-flex items-center gap-1 rounded bg-grafite px-1.5 py-0.5 text-4xs font-semibold uppercase tracking-wider text-areia/80"
                >
                  <span aria-hidden="true" className={`h-1.5 w-1.5 rounded-full ${ROLE_DOT_COLORS[role]}`} />
                  {role}
                </span>
              ))}
            </div>
          )}
          <SolarLiveRegion
            variant="alert"
            className="mt-1.5 rounded border border-vermelho-foco/40 bg-vermelho-foco/15 px-2 py-1 text-areia"
          >
            {activeSwarmRun.error && (
              <>
                <div className="break-words">{activeSwarmRun.error}</div>
                <button
                  type="button"
                  onClick={onOpenLogsDrawer}
                  className="mt-1 inline-flex items-center gap-1 rounded bg-vermelho-foco/35 px-1.5 py-0.5 text-2xs font-medium text-areia hover:bg-vermelho-foco/55"
                >
                  <Terminal className="h-2.5 w-2.5" aria-hidden="true" />
                  <span>Inspect in Logs</span>
                </button>
              </>
            )}
          </SolarLiveRegion>
        </div>
      )}

      <SolarLiveRegion
        variant="alert"
        className="mb-1.5 shrink-0 rounded-lg border border-vermelho-foco/40 bg-vermelho-foco/15 px-2 py-1 text-2xs text-areia"
      >
        {errorMsg ?? swarmError}
      </SolarLiveRegion>
      <SolarLiveRegion
        variant="alert"
        className="mb-1.5 shrink-0 rounded-lg border border-laranja-criacao/40 bg-laranja-criacao/15 px-2 py-1 text-2xs text-areia"
      >
        {qaError ? `QA: ${qaError}` : null}
      </SolarLiveRegion>

      {/* TAB 1: PROMPT & REFINEMENT CO-PILOT */}
      <SolarTabPanel
        value="prompt"
        className="solaris-scroll flex min-h-0 flex-1 flex-col gap-2 overflow-y-auto pr-0.5"
      >
          {/* Compact QA Health Strip (click to inspect full breakdown in Activity) */}
          {latestQaReport && qaCounts && (
            <button
              type="button"
              onClick={() => setActiveTab("activity")}
              className="flex shrink-0 flex-col gap-1.5 rounded-lg border border-border-control bg-void/65 px-2.5 py-1.5 text-left text-2xs transition-colors hover:border-amarelo-ideias/40 hover:bg-accent motion-reduce:transition-none"
            >
              <div className="flex flex-wrap items-center justify-between gap-x-2 gap-y-1">
                <div className="flex min-w-0 flex-wrap items-center gap-1.5">
                  <span className="shrink-0 font-semibold text-areia/85">QA</span>
                  <span
                    className={`shrink-0 tabular-nums font-semibold ${
                      latestQaReport.passed && latestQaReport.score >= 80
                        ? "text-amarelo-ideias"
                        : "text-laranja-criacao"
                    }`}
                  >
                    {latestQaReport.score}/100
                  </span>
                  <QaScoreBadge passed={latestQaReport.passed} score={latestQaReport.score} />
                  {qaCounts.issues > 0 && (
                    <span className="shrink-0 whitespace-nowrap tabular-nums rounded bg-vermelho-foco px-1.5 py-0.5 text-3xs font-semibold uppercase text-areia">
                      {qaCounts.issues} {qaCounts.issues === 1 ? "issue" : "issues"}
                    </span>
                  )}
                  {qaCounts.warnings > 0 && (
                    <span className="shrink-0 whitespace-nowrap tabular-nums rounded bg-laranja-criacao/25 px-1.5 py-0.5 text-3xs font-medium text-areia/90">
                      {qaCounts.warnings} warn
                    </span>
                  )}
                </div>
                <span className="shrink-0 whitespace-nowrap tabular-nums text-areia/50">
                  {latestQaReport.frames_inspected}f · {latestQaReport.auto_fixes_applied} fixed
                </span>
              </div>
              <QaMeterBar
                score={latestQaReport.score}
                passed={latestQaReport.passed}
                hasIssues={qaCounts.issues > 0}
              />
            </button>
          )}

          {/* Living Director Feed (fills middle height cleanly instead of empty void) */}
          <SolarLiveRegion
            variant="log"
            aria-label="Director conversation feed"
            className="solaris-scroll min-h-0 flex-1 space-y-1.5 overflow-y-auto pr-0.5"
          >
            {history.length > 0 ? (
              <>
                {history.map((turn, idx) => (
                  <div
                    key={`${turn.role}-${idx}`}
                    className={`rounded-lg border px-2.5 py-1.5 text-caption leading-snug ${
                      turn.role === "user"
                        ? "border-areia/10 border-l-2 border-l-laranja-criacao bg-void/65 text-areia/95"
                        : "border-areia/[0.07] border-l-2 border-l-amarelo-ideias/70 bg-void/40 text-areia/75"
                    }`}
                  >
                    <div className="mb-0.5 text-3xs font-semibold uppercase tracking-[0.12em] text-text-muted">
                      {turn.role === "user" ? "You" : "Director"}
                    </div>
                    <p className="break-words">{turn.text}</p>
                  </div>
                ))}
                <div ref={feedEndRef} />
              </>
            ) : activityLog.length > 0 ? (
              <div className="space-y-1">
                <div className="px-0.5 text-3xs font-semibold uppercase tracking-[0.14em] text-text-muted">
                  Recent Swarm Ops
                </div>
                {activityLog.slice(0, 6).map((entry) => (
                  <div
                    key={entry.id}
                    className="flex items-center gap-1.5 rounded-md border border-areia/[0.06] bg-void/45 px-2 py-1 text-2xs"
                  >
                    <span
                      className={`h-1.5 w-1.5 shrink-0 rounded-full ${ROLE_DOT_COLORS[entry.role] ?? "bg-areia/40"}`}
                    />
                    <span className="shrink-0 rounded bg-grafite px-1.5 py-0.5 text-3xs font-semibold text-amarelo-ideias">
                      {entry.agentId}
                    </span>
                    <span className="min-w-0 flex-1 truncate text-areia/80">
                      {entry.summary}
                    </span>
                    <span className="tabular-nums shrink-0 text-3xs text-text-muted">
                      {entry.timecode}
                    </span>
                  </div>
                ))}
              </div>
            ) : (
              <div className="flex min-h-full flex-col">
                <div className="my-auto flex min-h-[72px] flex-col items-center rounded-lg border border-dashed border-areia/[0.08] bg-void/30 px-4 py-3 text-center">
                  <Sparkles className="mb-1.5 h-4 w-4 shrink-0 text-laranja-criacao/80" />
                  <p className="text-caption font-medium text-areia/75">
                    {effectiveMode === "refine"
                      ? "Select clips or type a direction to refine this cut"
                      : "Describe the video to direct the Solaris swarm"}
                  </p>
                  <p className="mt-0.5 text-2xs text-text-muted">
                    {agentStatus?.openrouter_configured
                      ? `Model: ${activeModelLabel ?? "OpenRouter"}`
                      : "Local fallback mode"}
                  </p>
                </div>
              </div>
            )}
          </SolarLiveRegion>

          {/* Bottom-Pinned Co-Pilot Composer */}
          <div className="shrink-0 space-y-1.5 border-t border-areia/[0.08] pt-2">
            {/* Context Pills (selected clips) */}
            {activeContextClips.length > 0 && (
              <div className="flex flex-wrap items-center gap-1">
                {activeContextClips.map(({ clip }, index) => (
                  <span
                    key={clip.id}
                    className="inline-flex max-w-[164px] items-center gap-0.5 rounded-full border border-amarelo-ideias/35 bg-amarelo-ideias/10 py-0 pr-0.5 pl-2 text-2xs text-areia"
                  >
                    <span className="truncate" title={clip.label}>
                      {clip.label}
                    </span>
                    <CompactIconButton
                      ref={(el) => {
                        if (el) {
                          contextPillRemoveRefs.current.set(clip.id, el);
                        } else {
                          contextPillRemoveRefs.current.delete(clip.id);
                        }
                      }}
                      shape="pill"
                      aria-label={`Remove ${clip.label} from prompt context`}
                      onClick={(e) => {
                        const nextClipId = activeContextClips[index + 1]?.clip.id ?? null;
                        const prevClipId = activeContextClips[index - 1]?.clip.id ?? null;
                        scheduleFocusHandoff(
                          [
                            nextClipId
                              ? () => contextPillRemoveRefs.current.get(nextClipId)
                              : null,
                            prevClipId
                              ? () => contextPillRemoveRefs.current.get(prevClipId)
                              : null,
                            () => composerRef.current,
                          ],
                          { removedControl: e.currentTarget },
                        );
                        setOmittedClipIds((prev) => [...prev, clip.id]);
                        onRemoveSelectedClip?.(clip.id);
                      }}
                      className="text-areia/65 hover:bg-areia/10 hover:text-areia"
                    >
                      <X className="h-2.5 w-2.5" />
                    </CompactIconButton>
                  </span>
                ))}
              </div>
            )}

            {/* Multi-line Composer */}
            <div className="solaris-focus-within rounded-lg border border-border-control bg-void/85 p-2">
              <SolarField label="Director prompt" labelVisibility="sr-only">
                {(field) => (
                  <textarea
                    {...field}
                    ref={composerRef}
                    rows={3}
                    disabled={isRunning}
                    value={prompt}
                    onChange={(e) => setPrompt(e.target.value)}
                    onKeyDown={(e) => {
                      if (e.key === "Enter" && (e.metaKey || e.ctrlKey) && !isRunning && !busy) {
                        e.preventDefault();
                        void handleRun();
                      }
                    }}
                    placeholder={
                      effectiveMode === "refine"
                        ? "Describe what to adjust (⌘/Ctrl+Enter)..."
                        : agentStatus?.openrouter_configured
                          ? `Direct swarm (${activeModelLabel ?? "OpenRouter"})...`
                          : "Direct swarm (Local mode)..."
                    }
                    className="w-full resize-none bg-transparent text-caption leading-snug text-areia placeholder:text-text-muted outline-none disabled:opacity-50"
                  />
                )}
              </SolarField>
              <div className="mt-1.5 flex flex-wrap items-center justify-between gap-2">
                <div className="flex min-w-0 flex-wrap items-center gap-2">
                  {onAttachFiles && (
                    <>
                      <input
                        ref={fileInputRef}
                        type="file"
                        multiple
                        accept="video/*,image/*,audio/*,.pdf,.md,.txt"
                        className="hidden"
                        onChange={(e) => {
                          if (e.target.files && e.target.files.length > 0) {
                            onAttachFiles(Array.from(e.target.files));
                          }
                          e.currentTarget.value = "";
                        }}
                      />
                      <button
                        type="button"
                        onClick={() => fileInputRef.current?.click()}
                        className="solaris-target-24 inline-flex min-h-6 cursor-pointer items-center gap-1 rounded-md border border-border-control bg-carbono/80 px-2 py-0.5 text-2xs leading-tight text-areia/80 transition-colors hover:border-laranja-criacao/45 hover:text-areia focus-visible:outline-2 focus-visible:outline-laranja-criacao motion-reduce:transition-none"
                      >
                        <Paperclip className="h-3 w-3 shrink-0 text-laranja-criacao" aria-hidden="true" />
                        <span>Attach</span>
                      </button>
                    </>
                  )}
                  <span className="text-2xs text-text-muted">⌘/Ctrl+Enter</span>
                </div>
                {isRunning ? (
                  <button
                    type="button"
                    onClick={() => void onCancelSwarm()}
                    className="solaris-target-24 flex min-h-6 items-center gap-1 rounded-md border border-vermelho-foco/60 bg-vermelho-foco/25 px-2.5 py-0.5 text-2xs leading-tight font-semibold text-areia hover:bg-vermelho-foco/40"
                  >
                    <Square className="h-2.5 w-2.5 shrink-0 fill-current" />
                    <span>Cancel</span>
                  </button>
                ) : (
                  <button
                    type="button"
                    disabled={busy || !prompt.trim()}
                    onClick={() => void handleRun()}
                    className="solaris-target-24 flex min-h-6 items-center gap-1 rounded-md bg-primary px-2.5 py-0.5 text-2xs leading-tight font-semibold text-primary-ink transition-opacity disabled:opacity-40 motion-reduce:transition-none"
                  >
                    <Play className="h-2.5 w-2.5 shrink-0 fill-current" />
                    <span>{effectiveMode === "refine" ? "Refine" : "Direct"}</span>
                  </button>
                )}
              </div>
            </div>

            {/* Quick Refinement Chips */}
            {hasTimelineClips && (
              <div className="flex flex-wrap gap-1">
                {REFINEMENT_CHIPS.map((chip) => (
                  <CompactTabButton
                    key={chip.id}
                    shape="rounded"
                    disabled={isRunning}
                    onClick={() => {
                      setPrompt(chip.prompt);
                      composerRef.current?.focus();
                    }}
                    className="border border-border-control bg-void/65 px-2 text-2xs text-areia/70 hover:border-laranja-criacao/50 hover:bg-accent hover:text-areia disabled:opacity-40"
                  >
                    {chip.label}
                  </CompactTabButton>
                ))}
              </div>
            )}
          </div>
      </SolarTabPanel>

      {/* TAB 2: ACTIVITY & QA */}
      <SolarTabPanel
        value="activity"
        className="solaris-scroll flex min-h-0 flex-1 flex-col gap-2 overflow-y-auto pr-0.5"
      >
          {latestQaReport && (
            <div className="rounded-lg border border-areia/12 bg-void/75 px-2.5 py-2 text-2xs">
              <div className="flex flex-wrap items-center justify-between gap-x-2 gap-y-1">
                <div className="flex min-w-0 flex-wrap items-center gap-1.5">
                  <span className="shrink-0 font-semibold text-areia">
                    QA Score{" "}
                    <span
                      className={`tabular-nums ${
                        latestQaReport.passed && latestQaReport.score >= 80
                          ? "text-amarelo-ideias"
                          : "text-laranja-criacao"
                      }`}
                    >
                      {latestQaReport.score}/100
                    </span>
                  </span>
                  <QaScoreBadge passed={latestQaReport.passed} score={latestQaReport.score} />
                </div>
                <span className="shrink-0 whitespace-nowrap tabular-nums text-areia/60">
                  {latestQaReport.frames_inspected}f · {latestQaReport.auto_fixes_applied} fixed
                </span>
              </div>
              <QaMeterBar
                className="mt-1.5"
                score={latestQaReport.score}
                passed={latestQaReport.passed}
                hasIssues={(qaCounts?.issues ?? 0) > 0}
              />
              {latestQaReport.multimodal_summary && (
                <p className="mt-1 break-words leading-snug text-2xs text-areia/75">
                  {latestQaReport.multimodal_summary}
                </p>
              )}
              {latestQaReport.checks.length > 0 && (
                <div className="solaris-scroll mt-1.5 max-h-44 space-y-1 overflow-y-auto pr-0.5">
                  {[...latestQaReport.checks]
                    .sort((a, b) => {
                      const rank = { issue: 0, warning: 1, fixed: 2, pass: 3 };
                      return rank[a.severity] - rank[b.severity];
                    })
                    .map((chk) => (
                      <div
                        key={chk.id}
                        className="flex items-start gap-1.5 text-2xs text-areia/85"
                      >
                        <span
                          className={`mt-0.5 shrink-0 rounded px-1 py-0.5 text-3xs font-semibold uppercase leading-none ${
                            chk.severity === "issue"
                              ? "bg-vermelho-foco text-areia"
                              : chk.severity === "warning"
                                ? "bg-laranja-criacao/30 text-areia"
                                : chk.severity === "fixed"
                                  ? "bg-amarelo-ideias/25 text-amarelo-ideias"
                                  : "bg-grafite text-areia/75"
                          }`}
                        >
                          {chk.severity}
                        </span>
                        <span className="min-w-0 flex-1 break-words leading-snug">
                          {chk.message}
                        </span>
                      </div>
                    ))}
                </div>
              )}
            </div>
          )}

          <SolarLiveRegion
            variant="log"
            aria-label="Swarm activity log"
            className="space-y-1 text-caption"
          >
            {activityLog.length === 0 ? (
              <div className="rounded-lg border border-dashed border-areia/[0.08] bg-void/30 px-3 py-4 text-center text-2xs text-text-muted">
                Waiting for agent or user edits...
              </div>
            ) : (
              activityLog.map((entry) => (
                <div
                  key={entry.id}
                  className="flex items-center gap-2 rounded-lg border border-areia/[0.06] bg-void/55 px-2 py-1.5"
                >
                  <span
                    aria-hidden="true"
                    className={`h-1.5 w-1.5 shrink-0 rounded-full ${ROLE_DOT_COLORS[entry.role] ?? "bg-areia/40"}`}
                  />
                  <span className="tabular-nums shrink-0 text-2xs text-text-muted">
                    {entry.timecode}
                  </span>
                  <span className="shrink-0 rounded bg-grafite px-1.5 py-0.5 text-2xs font-semibold text-amarelo-ideias">
                    {entry.agentId}
                  </span>
                  <span className="min-w-0 flex-1 truncate text-areia/85">{entry.summary}</span>
                </div>
              ))
            )}
          </SolarLiveRegion>
      </SolarTabPanel>

      {/* TAB 3: MEDIA BIN */}
      {mediaTabContent && (
        <SolarTabPanel value="media" className="flex min-h-0 flex-1 flex-col overflow-hidden">
          {mediaTabContent}
        </SolarTabPanel>
      )}
      </div>
        </>
      )}
    </SolarPane>
    </SolarTabs>
  );
});
