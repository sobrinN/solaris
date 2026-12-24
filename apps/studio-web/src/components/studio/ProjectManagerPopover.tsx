import {
  useEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
  type SyntheticEvent,
} from "react";
import {
  Check,
  ChevronDown,
  FolderKanban,
  Pencil,
  Plus,
  Search,
  Sparkles,
  Trash2,
  X,
} from "lucide-react";
import type { AspectPreset, Project, ProjectSummary } from "@solaris/engine-client";
import { usePopoverFocus } from "../../lib/usePopoverFocus";
import { useRemovalFocusHandoff } from "../../lib/useRemovalFocusHandoff";
import { CompactIconButton } from "../ui/CompactIconButton";
import { CompactTabButton } from "../ui/CompactTabButton";
import { SolarField } from "../ui/SolarField";
import {
  SolarLiveRegion,
  useFilterResultsAnnouncement,
  useLiveAnnouncer,
} from "../ui/SolarLiveRegion";
import { SolarSection } from "../ui/SolarPane";
import { SolarToggleButton, SolarToggleGroup } from "../ui/SolarToggleGroup";

const PROJECT_MANAGER_PANEL_ID = "solaris-project-manager-popover";

interface ProjectManagerPopoverProps {
  currentProject: Project;
  projects: ProjectSummary[];
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onSelectProject: (projectId: string) => Promise<void>;
  onCreateBlankProject: (name: string, aspect: AspectPreset) => Promise<void>;
  onRenameProject: (name: string) => Promise<void>;
  onDeleteProject: (projectId: string) => Promise<void>;
  onNewProjectInChat: () => void;
}

const ASPECT_LABELS: Record<AspectPreset, string> = {
  vertical9x16: "9:16",
  landscape16x9: "16:9",
  square1x1: "1:1",
};

const ASPECT_OPTIONS: Array<{ value: AspectPreset; label: string }> = [
  { value: "vertical9x16", label: "9:16" },
  { value: "landscape16x9", label: "16:9" },
  { value: "square1x1", label: "1:1" },
];

function formatRelativeTime(iso: string): string {
  const ts = Date.parse(iso);
  if (!Number.isFinite(ts)) return "";
  const diffSec = Math.max(0, Math.floor((Date.now() - ts) / 1000));
  if (diffSec < 60) return "Just now";
  const diffMin = Math.floor(diffSec / 60);
  if (diffMin < 60) return `${diffMin}m ago`;
  const diffHr = Math.floor(diffMin / 60);
  if (diffHr < 24) return `${diffHr}h ago`;
  const diffDays = Math.floor(diffHr / 24);
  if (diffDays < 7) return `${diffDays}d ago`;
  return new Date(ts).toLocaleDateString(undefined, { month: "short", day: "numeric" });
}

function formatDuration(sec: number): string {
  if (!Number.isFinite(sec) || sec <= 0) return "0s";
  if (sec < 60) return `${Math.round(sec)}s`;
  const mins = Math.floor(sec / 60);
  const rem = Math.round(sec % 60);
  return rem > 0 ? `${mins}m ${rem}s` : `${mins}m`;
}

export function ProjectManagerPopover({
  currentProject,
  projects,
  open,
  onOpenChange,
  onSelectProject,
  onCreateBlankProject,
  onRenameProject,
  onDeleteProject,
  onNewProjectInChat,
}: ProjectManagerPopoverProps) {
  const containerRef = useRef<HTMLDivElement | null>(null);
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const panelRef = useRef<HTMLDivElement | null>(null);
  const renameTriggerRef = useRef<HTMLButtonElement | null>(null);
  const headerDeleteTriggerRef = useRef<HTMLButtonElement | null>(null);
  const headerCancelDeleteRef = useRef<HTMLButtonElement | null>(null);
  const blankTriggerRef = useRef<HTMLButtonElement | null>(null);
  const rowCancelDeleteRef = useRef<HTMLButtonElement | null>(null);
  const rowDeleteTriggerRefs = useRef<Map<string, HTMLButtonElement>>(new Map());
  const rowSelectButtonRefs = useRef<Map<string, HTMLButtonElement>>(new Map());
  const { scheduleFocusHandoff, cancelFocusHandoff } = useRemovalFocusHandoff();
  const [search, setSearch] = useState("");
  const [renaming, setRenaming] = useState(false);
  const [renameDraft, setRenameDraft] = useState(currentProject.name);
  const [creatingBlank, setCreatingBlank] = useState(false);
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null);
  const [newName, setNewName] = useState("");
  const [newAspect, setNewAspect] = useState<AspectPreset>("vertical9x16");
  const [busyId, setBusyId] = useState<string | null>(null);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const { announce } = useLiveAnnouncer();

  useEffect(() => {
    setRenameDraft(currentProject.name);
    setRenaming(false);
  }, [currentProject.id, currentProject.name]);

  usePopoverFocus({
    open,
    onClose: () => onOpenChange(false),
    containerRef,
    panelRef,
    triggerRef,
  });

  useEffect(() => {
    if (!open) {
      cancelFocusHandoff();
      setSearch("");
      setRenaming(false);
      setCreatingBlank(false);
      setConfirmDeleteId(null);
      setErrorMsg(null);
    }
  }, [open, cancelFocusHandoff]);

  const handleContainerKeyDown = (e: ReactKeyboardEvent<HTMLDivElement>) => {
    if (!open || e.key !== "Escape") return;
    e.preventDefault();
    e.stopPropagation();
    if (confirmDeleteId) {
      const isHeaderConfirm = confirmDeleteId.startsWith("header:");
      const rowId = isHeaderConfirm ? null : confirmDeleteId;
      scheduleFocusHandoff(
        isHeaderConfirm
          ? [
              () => headerDeleteTriggerRef.current,
              () => renameTriggerRef.current,
              () => panelRef.current,
            ]
          : [
              () => (rowId ? rowDeleteTriggerRefs.current.get(rowId) : null),
              () => (rowId ? rowSelectButtonRefs.current.get(rowId) : null),
              () => panelRef.current,
            ],
      );
      setConfirmDeleteId(null);
    } else if (renaming) {
      scheduleFocusHandoff([
        () => renameTriggerRef.current,
        () => panelRef.current,
      ]);
      setRenaming(false);
      setRenameDraft(currentProject.name);
    } else if (creatingBlank) {
      scheduleFocusHandoff([
        () => blankTriggerRef.current,
        () => panelRef.current,
      ]);
      setCreatingBlank(false);
    } else {
      onOpenChange(false);
    }
  };

  const sortedProjects = useMemo(() => {
    const q = search.trim().toLowerCase();
    const list = [...projects].sort((a, b) => b.updated_at.localeCompare(a.updated_at));
    if (!q) return list;
    return list.filter(
      (p) =>
        p.name.toLowerCase().includes(q) ||
        ASPECT_LABELS[p.aspect_preset].toLowerCase().includes(q),
    );
  }, [projects, search]);

  useFilterResultsAnnouncement({
    key: "project-manager-filter",
    active: open,
    query: search,
    count: sortedProjects.length,
    singularLabel: "project",
    pluralLabel: "projects",
    emptyMessage: "No matching projects.",
  });

  const handleRenameSubmit = async (e: SyntheticEvent<HTMLFormElement>) => {
    e.preventDefault();
    const removedControl =
      document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const trimmed = renameDraft.trim();
    if (!trimmed || trimmed === currentProject.name) {
      scheduleFocusHandoff(
        [() => renameTriggerRef.current, () => panelRef.current],
        { removedControl },
      );
      setRenaming(false);
      return;
    }
    setBusyId("rename");
    setErrorMsg(null);
    try {
      await onRenameProject(trimmed);
      announce(`Renamed project to "${trimmed}"`, "polite");
      scheduleFocusHandoff(
        [() => renameTriggerRef.current, () => panelRef.current],
        { removedControl },
      );
      setRenaming(false);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : "Failed to rename project");
    } finally {
      setBusyId(null);
    }
  };

  const handleCreateBlankSubmit = async (e: SyntheticEvent<HTMLFormElement>) => {
    e.preventDefault();
    const trimmed = newName.trim() || `project_${projects.length + 1}`;
    setBusyId("create");
    setErrorMsg(null);
    try {
      await onCreateBlankProject(trimmed, newAspect);
      announce(`Created blank project "${trimmed}"`, "polite");
      setNewName("");
      setCreatingBlank(false);
      onOpenChange(false);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : "Failed to create project");
    } finally {
      setBusyId(null);
    }
  };

  const handleSwitchProject = async (projectId: string) => {
    if (projectId === currentProject.id) {
      onOpenChange(false);
      return;
    }
    setBusyId(projectId);
    setErrorMsg(null);
    try {
      await onSelectProject(projectId);
      onOpenChange(false);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : "Failed to switch project");
    } finally {
      setBusyId(null);
    }
  };

  const handleDeleteProject = async (projectId: string) => {
    const removedControl =
      document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const isCurrentDelete = projectId === currentProject.id;
    const projectName =
      projects.find((p) => p.id === projectId)?.name ??
      (isCurrentDelete ? currentProject.name : "project");
    const deleteIndex = sortedProjects.findIndex((p) => p.id === projectId);
    const nextProjectId =
      deleteIndex >= 0 ? (sortedProjects[deleteIndex + 1]?.id ?? null) : null;
    const prevProjectId =
      deleteIndex > 0 ? (sortedProjects[deleteIndex - 1]?.id ?? null) : null;

    setBusyId(`delete:${projectId}`);
    setErrorMsg(null);
    try {
      await onDeleteProject(projectId);
      announce(`Deleted project "${projectName}"`, "polite");
      setConfirmDeleteId(null);
      if (isCurrentDelete) {
        cancelFocusHandoff();
        onOpenChange(false);
      } else {
        scheduleFocusHandoff(
          [
            nextProjectId ? () => rowSelectButtonRefs.current.get(nextProjectId) : null,
            prevProjectId ? () => rowSelectButtonRefs.current.get(prevProjectId) : null,
            () => renameTriggerRef.current,
            () => panelRef.current,
          ],
          { removedControl },
        );
      }
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : "Failed to delete project");
    } finally {
      setBusyId(null);
    }
  };

  const currentAspectLabel = ASPECT_LABELS[currentProject.canvas.aspect_preset];

  return (
    <div ref={containerRef} onKeyDown={handleContainerKeyDown} className="relative min-w-0 max-w-full">
      <SolarToggleButton
        ref={triggerRef}
        mode="expanded"
        active={open}
        controlsId={PROJECT_MANAGER_PANEL_ID}
        onClick={() => onOpenChange(!open)}
        aria-haspopup="dialog"
        title={`Switch or manage projects (${currentProject.name})`}
        className={`solaris-target-24 flex min-h-7 min-w-0 max-w-full items-center gap-1.5 rounded-full border px-2.5 py-1 text-caption leading-tight transition-colors sm:max-w-[18rem] motion-reduce:transition-none ${
          open
            ? "border-laranja-criacao/65 bg-accent text-areia"
            : "border-border-control bg-void/70 text-areia/90 hover:border-areia/50 hover:bg-accent"
        }`}
      >
        <FolderKanban className="h-3 w-3 shrink-0 text-laranja-criacao" />
        <span className="truncate font-medium">{currentProject.name}</span>
        <span className="hidden shrink-0 rounded bg-grafite/90 px-1.5 py-0.5 text-2xs font-medium tabular-nums text-amarelo-ideias sm:inline">
          {currentAspectLabel}
        </span>
        <span className="hidden shrink-0 tabular-nums text-2xs text-areia/50 md:inline">
          r{currentProject.revision}
        </span>
        <ChevronDown
          className={`h-3 w-3 shrink-0 text-icon-muted transition-transform duration-150 motion-reduce:transition-none ${
            open ? "rotate-180 text-areia" : ""
          }`}
        />
      </SolarToggleButton>

      {open && (
        <div
          ref={panelRef}
          id={PROJECT_MANAGER_PANEL_ID}
          role="dialog"
          aria-label="Project Manager"
          tabIndex={-1}
          className="fixed inset-x-3 z-50 mt-2 max-w-[calc(100vw-1.5rem)] max-h-[calc(100dvh-4rem)] overflow-y-auto rounded-2xl border border-areia/14 bg-carbono/96 p-3 shadow-[0_24px_64px_-16px_rgba(0,0,0,0.92)] backdrop-blur-xl sm:absolute sm:inset-x-auto sm:left-0 sm:w-[340px] md:w-[376px]"
        >
          {/* Active Project Header & Inline Rename */}
          <SolarSection
            headingLevel="h2"
            title="Current Project"
            headerClassName="mb-1.5 flex items-center justify-between text-2xs font-semibold uppercase tracking-[0.14em] text-areia/50"
            actions={
              <span className="tabular-nums text-amarelo-ideias">
                {currentAspectLabel} · rev {currentProject.revision}
              </span>
            }
            className="rounded-xl border border-areia/10 bg-void/75 p-2.5"
          >

            {renaming ? (
              <form onSubmit={(e) => void handleRenameSubmit(e)} className="flex items-center gap-1.5">
                <SolarField
                  label="Project name"
                  labelVisibility="sr-only"
                  className="min-w-0 flex-1"
                >
                  {(field) => (
                    <input
                      {...field}
                      type="text"
                      autoFocus
                      value={renameDraft}
                      onChange={(e) => setRenameDraft(e.target.value)}
                      disabled={busyId === "rename"}
                      className="solaris-focus-ring w-full rounded-lg border border-laranja-criacao/60 bg-carbono px-2.5 py-1 text-xs text-areia"
                      placeholder="Project name"
                    />
                  )}
                </SolarField>
                <button
                  type="submit"
                  disabled={busyId === "rename" || !renameDraft.trim()}
                  className="grid h-7 w-7 shrink-0 place-items-center rounded-lg bg-primary text-primary-ink disabled:opacity-40"
                  aria-label="Save project name"
                >
                  <Check className="h-3.5 w-3.5" />
                </button>
                <button
                  type="button"
                  onClick={() => {
                    scheduleFocusHandoff([
                      () => renameTriggerRef.current,
                      () => panelRef.current,
                    ]);
                    setRenaming(false);
                    setRenameDraft(currentProject.name);
                  }}
                  className="grid h-7 w-7 shrink-0 place-items-center rounded-lg border border-border-control text-areia/65 hover:text-areia"
                  aria-label="Cancel rename"
                >
                  <X className="h-3.5 w-3.5" />
                </button>
              </form>
            ) : (
              <div className="flex items-center justify-between gap-2">
                <span className="truncate text-xs font-medium text-areia" title={currentProject.name}>
                  {currentProject.name}
                </span>
                <div className="flex shrink-0 items-center gap-1">
                  <CompactTabButton
                    ref={renameTriggerRef}
                    onClick={() => {
                      setConfirmDeleteId(null);
                      setRenameDraft(currentProject.name);
                      setRenaming(true);
                    }}
                    className="gap-1 border border-border-control px-2 text-2xs text-areia/75 hover:border-laranja-criacao/50 hover:bg-accent hover:text-areia"
                  >
                    <Pencil className="h-2.5 w-2.5 text-amarelo-ideias" />
                    <span>Rename</span>
                  </CompactTabButton>
                  {confirmDeleteId === `header:${currentProject.id}` ? (
                    <div className="flex items-center gap-1">
                      <CompactTabButton
                        disabled={busyId !== null}
                        onClick={() => void handleDeleteProject(currentProject.id)}
                        className="bg-vermelho-foco px-2 text-2xs font-semibold text-areia hover:brightness-110"
                      >
                        {busyId === `delete:${currentProject.id}` ? "..." : "Delete"}
                      </CompactTabButton>
                      <CompactIconButton
                        ref={headerCancelDeleteRef}
                        shape="pill"
                        disabled={busyId !== null}
                        onClick={() => {
                          scheduleFocusHandoff([
                            () => headerDeleteTriggerRef.current,
                            () => renameTriggerRef.current,
                            () => panelRef.current,
                          ]);
                          setConfirmDeleteId(null);
                        }}
                        aria-label="Cancel delete"
                        className="border border-border-control text-areia/65 hover:text-areia"
                      >
                        <X className="h-2.5 w-2.5" />
                      </CompactIconButton>
                    </div>
                  ) : (
                    <CompactIconButton
                      ref={headerDeleteTriggerRef}
                      shape="pill"
                      disabled={busyId !== null}
                      onClick={() => {
                        scheduleFocusHandoff([
                          () => headerCancelDeleteRef.current,
                          () => panelRef.current,
                        ]);
                        setConfirmDeleteId(`header:${currentProject.id}`);
                      }}
                      title="Delete current project"
                      aria-label="Delete current project"
                      className="border border-border-control text-icon-muted hover:border-vermelho-foco/60 hover:bg-vermelho-foco/15 hover:text-vermelho-foco"
                    >
                      <Trash2 className="h-2.5 w-2.5" />
                    </CompactIconButton>
                  )}
                </div>
              </div>
            )}
          </SolarSection>

          {/* Primary Actions: New Project with Media/Prompt or Quick Blank */}
          <div className="mt-2.5 flex items-center gap-2">
            <button
              type="button"
              onClick={() => {
                onOpenChange(false);
                onNewProjectInChat();
              }}
              className="btn-solar-outline flex h-8 flex-1 items-center justify-center gap-1.5 px-3 text-xs font-medium text-areia"
            >
              <Sparkles className="h-3.5 w-3.5 text-amarelo-ideias" />
              <span>New Project</span>
            </button>
            <SolarToggleButton
              ref={blankTriggerRef}
              mode="expanded"
              active={creatingBlank}
              onClick={() => setCreatingBlank((v) => !v)}
              className={`flex h-8 items-center gap-1 rounded-full border px-3 text-xs transition-colors motion-reduce:transition-none ${
                creatingBlank
                  ? "border-laranja-criacao/60 bg-accent text-areia"
                  : "border-border-control bg-void/65 text-areia/80 hover:bg-accent hover:text-areia"
              }`}
            >
              <Plus className="h-3.5 w-3.5 text-laranja-criacao" aria-hidden="true" />
              <span>Blank</span>
            </SolarToggleButton>
          </div>

          {/* Inline Quick Blank Project Creator */}
          {creatingBlank && (
            <form
              onSubmit={(e) => void handleCreateBlankSubmit(e)}
              className="mt-2.5 space-y-2 rounded-xl border border-laranja-criacao/30 bg-void/80 p-2.5"
            >
              <SolarField
                label="Project Name"
                labelClassName="mb-1 text-2xs tracking-[0.14em]"
              >
                {(field) => (
                  <input
                    {...field}
                    type="text"
                    autoFocus
                    value={newName}
                    onChange={(e) => setNewName(e.target.value)}
                    placeholder="Untitled project name..."
                    className="solaris-focus-ring w-full rounded-lg border border-border-control bg-carbono px-2.5 py-1.5 text-xs text-areia placeholder:text-text-muted"
                  />
                )}
              </SolarField>
              <div className="flex items-center justify-between gap-2">
                <SolarToggleGroup label="Aspect ratio" className="flex items-center gap-1">
                  {ASPECT_OPTIONS.map((opt) => (
                    <SolarToggleButton
                      key={opt.value}
                      active={newAspect === opt.value}
                      onClick={() => setNewAspect(opt.value)}
                      className={`solaris-target-24 inline-flex min-h-6 min-w-6 shrink-0 items-center justify-center rounded-full px-2 text-2xs font-medium tabular-nums transition-colors focus-visible:outline-offset-0 motion-reduce:transition-none ${
                        newAspect === opt.value
                          ? "bg-laranja-criacao/25 text-areia ring-1 ring-laranja-criacao/50"
                          : "bg-carbono text-areia/60 hover:text-areia"
                      }`}
                    >
                      {opt.label}
                    </SolarToggleButton>
                  ))}
                </SolarToggleGroup>
                <button
                  type="submit"
                  disabled={busyId === "create"}
                  className="rounded-full bg-primary px-3 py-1 text-caption font-semibold text-primary-ink hover:brightness-110 disabled:opacity-45"
                >
                  {busyId === "create" ? "Creating..." : "Create"}
                </button>
              </div>
            </form>
          )}

          <SolarLiveRegion
            variant="alert"
            className="mt-2 rounded-lg border border-vermelho-foco/45 bg-vermelho-foco/15 px-2.5 py-1.5 text-caption text-areia"
          >
            {errorMsg}
          </SolarLiveRegion>

          {/* Project List Header & Search */}
          <SolarSection
            headingLevel="h2"
            title="All Projects"
            headerClassName="mb-2 flex items-center justify-between text-2xs font-semibold uppercase tracking-[0.14em] text-areia/50"
            actions={
              <span className="tabular-nums text-text-muted">{projects.length}</span>
            }
            className="mt-3 border-t border-areia/10 pt-2.5"
          >

            {projects.length > 4 && (
              <SolarField
                label="Filter projects"
                labelVisibility="sr-only"
                className="relative mb-2"
              >
                {(field) => (
                  <>
                    <Search
                      aria-hidden="true"
                      className="pointer-events-none absolute top-1/2 left-2.5 h-3.5 w-3.5 -translate-y-1/2 text-icon-muted"
                    />
                    <input
                      {...field}
                      type="text"
                      value={search}
                      onChange={(e) => setSearch(e.target.value)}
                      placeholder="Filter projects..."
                      className="solaris-focus-ring w-full rounded-xl border border-border-control bg-void/75 py-1.5 pr-3 pl-8 text-xs text-areia placeholder:text-text-muted"
                    />
                  </>
                )}
              </SolarField>
            )}

            <div className="max-h-64 space-y-1 overflow-y-auto pr-0.5">
              {sortedProjects.length === 0 ? (
                <div className="rounded-xl border border-dashed border-areia/10 py-5 text-center text-caption text-text-muted">
                  No matching projects.
                </div>
              ) : (
                sortedProjects.map((proj) => {
                  const isCurrent = proj.id === currentProject.id;
                  const isBusy = busyId === proj.id || busyId === `delete:${proj.id}`;
                  const isConfirming = confirmDeleteId === proj.id;
                  return (
                    <div
                      key={proj.id}
                      className={`group flex w-full items-center justify-between gap-2 rounded-xl border px-2.5 py-2 transition-colors motion-reduce:transition-none ${
                        isCurrent
                          ? "border-laranja-criacao/45 bg-accent text-areia"
                          : "border-transparent bg-void/45 text-areia/85 hover:border-areia/12 hover:bg-accent"
                      }`}
                    >
                      <SolarToggleButton
                        ref={(el) => {
                          if (el) {
                            rowSelectButtonRefs.current.set(proj.id, el);
                          } else {
                            rowSelectButtonRefs.current.delete(proj.id);
                          }
                        }}
                        mode="current"
                        active={isCurrent}
                        disabled={busyId !== null}
                        onClick={() => void handleSwitchProject(proj.id)}
                        className="flex min-w-0 flex-1 items-center gap-2 text-left"
                      >
                        <span
                          aria-hidden="true"
                          className={`h-1.5 w-1.5 shrink-0 rounded-full ${
                            isCurrent ? "bg-laranja-criacao" : "bg-areia/20"
                          }`}
                        />
                        <div className="min-w-0">
                          <div className="truncate text-xs font-medium">{proj.name}</div>
                          <div className="mt-0.5 flex items-center gap-1.5 text-2xs tabular-nums text-areia/50">
                            <span className="text-amarelo-ideias/80">
                              {ASPECT_LABELS[proj.aspect_preset]}
                            </span>
                            <span>·</span>
                            <span>{formatDuration(proj.duration_sec)}</span>
                            <span>·</span>
                            <span>rev {proj.revision}</span>
                            {proj.updated_at && (
                              <>
                                <span>·</span>
                                <span>{formatRelativeTime(proj.updated_at)}</span>
                              </>
                            )}
                          </div>
                        </div>
                      </SolarToggleButton>

                      <div className="flex shrink-0 items-center gap-1">
                        {isConfirming ? (
                          <>
                            <CompactTabButton
                              disabled={busyId !== null}
                              onClick={() => void handleDeleteProject(proj.id)}
                              className="bg-vermelho-foco px-2 text-2xs font-semibold text-areia hover:brightness-110"
                            >
                              {busyId === `delete:${proj.id}` ? "..." : "Delete"}
                            </CompactTabButton>
                            <button
                              key="cancel-delete"
                              ref={rowCancelDeleteRef}
                              type="button"
                              disabled={busyId !== null}
                              onClick={() => {
                                scheduleFocusHandoff([
                                  () => rowDeleteTriggerRefs.current.get(proj.id),
                                  () => rowSelectButtonRefs.current.get(proj.id),
                                  () => panelRef.current,
                                ]);
                                setConfirmDeleteId(null);
                              }}
                              aria-label="Cancel delete"
                              className="grid h-6 w-6 place-items-center rounded-lg border border-border-control text-areia/65 hover:text-areia"
                            >
                              <X className="h-3 w-3" />
                            </button>
                          </>
                        ) : (
                          <>
                            {isBusy ? (
                              <span className="text-2xs text-amarelo-ideias">...</span>
                            ) : isCurrent ? (
                              <Check className="h-3.5 w-3.5 text-amarelo-ideias" />
                            ) : null}
                            <button
                              key="delete-trigger"
                              ref={(el) => {
                                if (el) {
                                  rowDeleteTriggerRefs.current.set(proj.id, el);
                                } else {
                                  rowDeleteTriggerRefs.current.delete(proj.id);
                                }
                              }}
                              type="button"
                              disabled={busyId !== null}
                              onClick={(e) => {
                                e.stopPropagation();
                                scheduleFocusHandoff([
                                  () => rowCancelDeleteRef.current,
                                  () => panelRef.current,
                                ]);
                                setConfirmDeleteId(proj.id);
                              }}
                              title={`Delete ${proj.name}`}
                              aria-label={`Delete ${proj.name}`}
                              className="grid h-6 w-6 place-items-center rounded-lg text-icon-muted transition-colors hover:bg-vermelho-foco/15 hover:text-vermelho-foco disabled:opacity-30 motion-reduce:transition-none"
                            >
                              <Trash2 className="h-3 w-3" />
                            </button>
                          </>
                        )}
                      </div>
                    </div>
                  );
                })
              )}
            </div>
          </SolarSection>
        </div>
      )}
    </div>
  );
}
