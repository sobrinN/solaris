import {
  lazy,
  Suspense,
  useRef,
  type KeyboardEvent as ReactKeyboardEvent,
} from "react";
import { ChevronDown, FolderKanban } from "lucide-react";
import type { AspectPreset, Project, ProjectSummary } from "@solaris/engine-client";
import { usePopoverFocus } from "../../lib/usePopoverFocus";
import { SolarSuspenseFallback } from "../ui/SolarLiveRegion";
import { SolarToggleButton } from "../ui/SolarToggleGroup";

const PROJECT_MANAGER_PANEL_ID = "solaris-project-manager-popover";

const ProjectManagerPopoverPanel = lazy(() =>
  import("./ProjectManagerPopoverPanel").then((m) => ({
    default: m.ProjectManagerPopoverPanel,
  })),
);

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

  usePopoverFocus({
    open,
    onClose: () => onOpenChange(false),
    containerRef,
    panelRef,
    triggerRef,
  });

  const handleContainerKeyDown = (e: ReactKeyboardEvent<HTMLDivElement>) => {
    if (!open || e.key !== "Escape") return;
    e.preventDefault();
    e.stopPropagation();
    onOpenChange(false);
  };

  const currentAspectLabel = ASPECT_LABELS[currentProject.canvas.aspect_preset];

  return (
    <div
      ref={containerRef}
      onKeyDown={handleContainerKeyDown}
      className="relative min-w-0 max-w-full"
    >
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
        <Suspense
          fallback={
            <SolarSuspenseFallback
              variant="sr-only"
              label="Loading Project Manager"
            />
          }
        >
          <ProjectManagerPopoverPanel
            panelId={PROJECT_MANAGER_PANEL_ID}
            panelRef={panelRef}
            currentProject={currentProject}
            projects={projects}
            onOpenChange={onOpenChange}
            onSelectProject={onSelectProject}
            onCreateBlankProject={onCreateBlankProject}
            onRenameProject={onRenameProject}
            onDeleteProject={onDeleteProject}
            onNewProjectInChat={onNewProjectInChat}
          />
        </Suspense>
      )}
    </div>
  );
}
