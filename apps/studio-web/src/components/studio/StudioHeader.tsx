import { memo } from "react";
import {
  Cpu,
  Download,
  Palette,
  Plus,
  Redo2,
  Terminal,
  Undo2,
  Users,
} from "lucide-react";
import type {
  AgentRole,
  AgentStatusResponse,
  AspectPreset,
  ExportJobStatus,
  Project,
  ProjectSummary,
} from "@solaris/engine-client";
import { useLogErrorCount, type LogStore } from "../../lib/logStore";
import { formatDiagnosticLogsAriaLabel } from "../../lib/studioAccessibility";
import { SolarisWordmark } from "../SolarisBrand";
import { SolarStatusDot } from "../ui/SolarStatusDot";
import { SolarToggleButton } from "../ui/SolarToggleGroup";
import { StudioToolbar, StudioToolbarGroup } from "../ui/StudioToolbar";
import { ProjectManagerPopover } from "./ProjectManagerPopover";

interface StudioHeaderProps {
  project: Project;
  projects: ProjectSummary[];
  projectManagerOpen: boolean;
  onProjectManagerOpenChange: (open: boolean) => void;
  onSelectProject: (projectId: string) => Promise<void>;
  onCreateBlankProject: (name: string, aspect: AspectPreset) => Promise<void>;
  onRenameProject: (name: string) => Promise<void>;
  onDeleteProject: (projectId: string) => Promise<void>;
  onBackToChat: () => void;
  onUndo: () => Promise<void>;
  onRedo: () => Promise<void>;
  wsConnected: boolean;
  swarmCursorsEnabled: boolean;
  onToggleSwarmCursors: () => void;
  isSwarmActive: boolean;
  activeRoles: AgentRole[];
  logStore: LogStore;
  onOpenLogsDrawer: () => void;
  agentStatus: AgentStatusResponse | null;
  onOpenAiSettings: () => void;
  onOpenBrandDrawer: () => void;
  exportJob: ExportJobStatus | null;
  onOpenExportModal: () => void;
}

const PRESENCE_DOTS: Array<{ role: AgentRole; colorClass: string; label: string }> = [
  { role: "director", colorClass: "bg-amarelo-ideias", label: "Director" },
  { role: "inspector", colorClass: "bg-track-a1", label: "Inspector" },
  { role: "gfx", colorClass: "bg-track-g1", label: "GFX" },
  { role: "b_roll", colorClass: "bg-track-v2", label: "B-Roll" },
  { role: "caps", colorClass: "bg-track-t1", label: "Audio/Caps" },
];

const LogsDrawerButton = memo(function LogsDrawerButton({
  logStore,
  onOpenLogsDrawer,
}: {
  logStore: LogStore;
  onOpenLogsDrawer: () => void;
}) {
  const errorCount = useLogErrorCount(logStore);
  return (
    <button
      type="button"
      onClick={onOpenLogsDrawer}
      className="solaris-target-24 flex min-h-7 items-center gap-1.5 rounded-full border border-border-control bg-void/60 px-2.5 py-1 text-caption leading-tight text-areia/85 transition-colors hover:bg-accent motion-reduce:transition-none"
      title="Open Diagnostic Logs (OpenRouter, Swarm, QA & Export)"
      aria-label={formatDiagnosticLogsAriaLabel(errorCount)}
    >
      <Terminal className="h-3 w-3 shrink-0 text-amarelo-ideias" aria-hidden="true" />
      <span className="hidden xl:inline">Logs</span>
      {errorCount > 0 && (
        <>
          {" "}
          <span className="tabular-nums rounded-full bg-vermelho-foco px-1.5 py-0.5 text-3xs leading-none font-semibold text-areia">
            {errorCount}
          </span>
        </>
      )}
    </button>
  );
});

export const StudioHeader = memo(function StudioHeader({
  project,
  projects,
  projectManagerOpen,
  onProjectManagerOpenChange,
  onSelectProject,
  onCreateBlankProject,
  onRenameProject,
  onDeleteProject,
  onBackToChat,
  onUndo,
  onRedo,
  wsConnected,
  swarmCursorsEnabled,
  onToggleSwarmCursors,
  isSwarmActive,
  activeRoles,
  logStore,
  onOpenLogsDrawer,
  agentStatus,
  onOpenAiSettings,
  onOpenBrandDrawer,
  exportJob,
  onOpenExportModal,
}: StudioHeaderProps) {
  const activeRoleSet = new Set(activeRoles);
  const exportInFlight =
    exportJob &&
    (exportJob.state === "queued" ||
      exportJob.state === "rendering_gfx" ||
      exportJob.state === "compositing");

  return (
    <StudioToolbar
      as="header"
      className="relative z-30 min-h-11 shrink-0 gap-x-2.5 gap-y-1.5 border-b border-areia/[0.09] bg-carbono/85 px-3 py-1.5 shadow-[inset_0_1px_0_rgba(247,245,239,0.04)] backdrop-blur-md"
    >
      {/* Left Zone: Brand + Project Manager */}
      <StudioToolbarGroup
        wrap={false}
        className="w-full justify-between gap-x-2 gap-y-1.5 sm:w-auto sm:justify-start"
      >
        <SolarisWordmark />
        <div className="hidden h-3.5 w-px bg-areia/15 sm:block" />
        <ProjectManagerPopover
          currentProject={project}
          projects={projects}
          open={projectManagerOpen}
          onOpenChange={onProjectManagerOpenChange}
          onSelectProject={onSelectProject}
          onCreateBlankProject={onCreateBlankProject}
          onRenameProject={onRenameProject}
          onDeleteProject={onDeleteProject}
          onNewProjectInChat={onBackToChat}
        />
        <button
          type="button"
          onClick={onBackToChat}
          title="Start a new project with fresh media or prompt"
          className="solaris-target-24 hidden min-h-7 shrink-0 items-center gap-1 rounded-full border border-border-control bg-void/70 px-2.5 py-1 text-caption leading-tight text-areia/80 transition-colors hover:border-laranja-criacao/50 hover:bg-accent hover:text-areia md:flex motion-reduce:transition-none"
        >
          <Plus className="h-3 w-3 shrink-0 text-laranja-criacao" />
          <span>New</span>
        </button>
      </StudioToolbarGroup>

      {/* Center Zone: History & Multi-Agent Swarm Presence */}
      <StudioToolbarGroup className="hidden gap-x-2 gap-y-1.5 lg:flex">
        <div className="flex items-center rounded-full border border-border-control bg-void/70 p-0.5">
          <button
            type="button"
            onClick={() => void onUndo()}
            className="solaris-target-24 grid min-h-6 min-w-6 place-items-center rounded-full text-areia/80 transition-colors hover:bg-accent hover:text-areia motion-reduce:transition-none"
            title="Undo (⌘Z)"
            aria-label="Undo"
          >
            <Undo2 className="h-3 w-3" />
          </button>
          <button
            type="button"
            onClick={() => void onRedo()}
            className="solaris-target-24 grid min-h-6 min-w-6 place-items-center rounded-full text-areia/80 transition-colors hover:bg-accent hover:text-areia motion-reduce:transition-none"
            title="Redo (⇧⌘Z)"
            aria-label="Redo"
          >
            <Redo2 className="h-3 w-3" />
          </button>
        </div>

        <SolarToggleButton
          active={swarmCursorsEnabled}
          accentTone="orange"
          onClick={onToggleSwarmCursors}
          title={
            wsConnected
              ? "Swarm WebSocket connected · Toggle agent cursors"
              : "Reconnecting to Solaris Engine"
          }
          className={`solaris-target-24 flex min-h-7 items-center gap-2 rounded-full border px-2.5 py-1 text-caption leading-tight transition-colors motion-reduce:transition-none ${
            swarmCursorsEnabled
              ? "bg-accent text-areia"
              : "border-border-control bg-void/70 text-areia/75 hover:bg-accent hover:text-areia"
          }`}
        >
          <SolarStatusDot
            tone={wsConnected ? "ready" : "error"}
            pulseOnEnter={wsConnected}
            halo={wsConnected}
          />
          {swarmCursorsEnabled ? (
            <span className="flex shrink-0 items-center -space-x-1" aria-hidden="true">
              {PRESENCE_DOTS.map((dot) => {
                const active = isSwarmActive && activeRoleSet.has(dot.role);
                return (
                  <SolarStatusDot
                    key={dot.role}
                    size="md"
                    colorClass={dot.colorClass}
                    pulseOnEnter={active}
                    halo={active}
                    className={`ring-1 ring-void ${active ? "" : "opacity-85"}`}
                  />
                );
              })}
            </span>
          ) : (
            <Users className="h-3 w-3 shrink-0 text-laranja-criacao" aria-hidden="true" />
          )}
          <span className="font-medium">
            {swarmCursorsEnabled ? "Swarm Live" : "Focus Mode"}
          </span>
        </SolarToggleButton>
      </StudioToolbarGroup>

      {/* Right Zone: Studio Utilities + Primary Export CTA */}
      <StudioToolbarGroup className="w-full justify-between gap-x-1.5 gap-y-1.5 sm:w-auto sm:justify-end">
        <StudioToolbarGroup className="gap-1">
          <LogsDrawerButton
            logStore={logStore}
            onOpenLogsDrawer={onOpenLogsDrawer}
          />

          {(() => {
            const aiStatusLabel = agentStatus?.openrouter_configured ? "AI Ready" : "AI Keys";
            return (
              <button
                type="button"
                onClick={onOpenAiSettings}
                className="solaris-target-24 flex min-h-7 items-center gap-1.5 rounded-full border border-border-control bg-void/60 px-2.5 py-1 text-caption leading-tight text-areia/85 transition-colors hover:bg-accent motion-reduce:transition-none"
                title="OpenRouter API Key, Model Advisor & MCP Mode"
                aria-label={`${aiStatusLabel} — AI Settings`}
              >
                <Cpu className="h-3 w-3 shrink-0 text-amarelo-ideias" aria-hidden="true" />
                <span className="hidden xl:inline">{aiStatusLabel}</span>
              </button>
            );
          })()}

          <button
            type="button"
            data-cursor-anchor="brand.playbook"
            onClick={onOpenBrandDrawer}
            className="solaris-target-24 flex min-h-7 items-center gap-1.5 rounded-full border border-border-control bg-void/60 px-2.5 py-1 text-caption leading-tight text-areia/85 transition-colors hover:bg-accent motion-reduce:transition-none"
            title="Open Brand Playbook"
            aria-label="Brand Playbook"
          >
            <Palette className="h-3 w-3 shrink-0 text-laranja-criacao" />
            <span className="hidden md:inline">Brand</span>
          </button>
        </StudioToolbarGroup>

        <div className="mx-0.5 hidden h-3.5 w-px bg-areia/14 sm:block" />

        <button
          type="button"
          onClick={onOpenExportModal}
          className="btn-solar-primary solaris-target-24 flex min-h-7 shrink-0 items-center gap-1.5 px-3.5 py-1 text-caption leading-tight font-semibold text-primary-ink"
        >
          <Download className="h-3 w-3 shrink-0 text-primary-ink" />
          <span className="tabular-nums">
            {exportInFlight
              ? `Export · ${Math.round(exportJob.progress * 100)}%`
              : "Export"}
          </span>
        </button>
      </StudioToolbarGroup>
    </StudioToolbar>
  );
});
