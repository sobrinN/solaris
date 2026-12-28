import {
  lazy,
  Suspense,
  useCallback,
  useEffect,
  useRef,
  useState,
  type SyntheticEvent,
} from "react";
import { Lock, KeyRound } from "lucide-react";
import {
  EngineApiError,
  SolarisEngineClient,
  type AgentStatusResponse,
  type AspectPreset,
  type BrandPlaybook,
  type ExportJobStatus,
  type HealthResponse,
  type ModelAdvisorResponse,
  type Project,
  type ProjectSummary,
  type ProjectTemplateInfo,
  type QaReport,
  type SwarmRunStatus,
} from "@solaris/engine-client";
import { SolarDialog } from "./components/ui/SolarDialog";
import { inferCanvasFromVideo } from "./lib/canvasMatch";
import { directorHistoryKey } from "./lib/directorHistory";
import { PreEditorChat } from "./components/chat/PreEditorChat";
import { SolarisWordmark } from "./components/SolarisBrand";
import { SolarField } from "./components/ui/SolarField";
import { SolarSuspenseFallback } from "./components/ui/SolarLiveRegion";
import { createEngineClient } from "./lib/engineBridge";
import {
  createLaunchReadinessCoordinator,
  type LaunchReadinessCoordinator,
} from "./lib/launchReadiness";
import { createLogStore, type LogStore } from "./lib/logStore";
import {
  applyProjectDelta,
  toLightweightStudioEvent,
} from "./lib/projectDelta";
import {
  createProjectListRefresher,
  type ProjectListRefresher,
} from "./lib/projectListRefresher";
import {
  createStudioEventStore,
  type StudioEventStore,
} from "./lib/studioEventStore";
import {
  formatDocumentTitle,
  useDocumentTitle,
} from "./lib/useDocumentTitle";
import { useViewTransitionFocus } from "./lib/useViewTransitionFocus";

const StudioWorkspace = lazy(() => import("./components/studio/StudioWorkspace"));
const AiSettingsModal = lazy(() =>
  import("./components/AiSettingsModal").then((m) => ({
    default: m.AiSettingsModal,
  })),
);
const BrandPlaybookDrawer = lazy(() =>
  import("./components/BrandPlaybookDrawer").then((m) => ({
    default: m.BrandPlaybookDrawer,
  })),
);

function isUnauthorizedError(err: unknown): boolean {
  return (
    (err instanceof EngineApiError && err.status === 401) ||
    (err instanceof Error && err.message.includes("Solaris Engine 401"))
  );
}

const EXPORT_STATE_RANK: Record<ExportJobStatus["state"], number> = {
  queued: 0,
  rendering_gfx: 1,
  compositing: 2,
  completed: 3,
  failed: 3,
};

const SWARM_STATE_RANK: Record<SwarmRunStatus["state"], number> = {
  queued: 0,
  planning: 1,
  executing_spine: 2,
  executing_specialists: 3,
  running_qa: 4,
  completed: 5,
  failed: 5,
  cancelled: 5,
};

export function App() {
  const [client, setClient] = useState<SolarisEngineClient | null>(null);
  const [authRequired, setAuthRequired] = useState(false);
  const [authTokenInput, setAuthTokenInput] = useState("");
  const [authError, setAuthError] = useState<string | null>(null);
  const [authSubmitting, setAuthSubmitting] = useState(false);
  const [authSeq, setAuthSeq] = useState(0);
  const [ticketVersion, setTicketVersion] = useState(0);
  const [health, setHealth] = useState<HealthResponse | null>(null);
  const [brands, setBrands] = useState<BrandPlaybook[]>([]);
  const [recentProjects, setRecentProjects] = useState<ProjectSummary[]>([]);
  const [selectedBrandId, setSelectedBrandId] = useState("solaris-default");
  const [activeProject, setActiveProject] = useState<Project | null>(null);
  const [draftProject, setDraftProject] = useState<Project | null>(null);
  const [draftUploading, setDraftUploading] = useState(false);
  const studioEventStoreRef = useRef<StudioEventStore | null>(null);
  if (!studioEventStoreRef.current) {
    studioEventStoreRef.current = createStudioEventStore();
  }
  const studioEventStore = studioEventStoreRef.current;
  const logStoreRef = useRef<LogStore | null>(null);
  if (!logStoreRef.current) {
    logStoreRef.current = createLogStore();
  }
  const logStore = logStoreRef.current;
  const projectListRefresherRef = useRef<ProjectListRefresher<ProjectSummary> | null>(null);
  if (!projectListRefresherRef.current) {
    projectListRefresherRef.current = createProjectListRefresher<ProjectSummary>();
  }
  const projectListRefresher = projectListRefresherRef.current;
  const launchCoordinatorRef = useRef<LaunchReadinessCoordinator | null>(null);
  if (!launchCoordinatorRef.current) {
    launchCoordinatorRef.current = createLaunchReadinessCoordinator();
  }
  const launchCoordinator = launchCoordinatorRef.current;
  const [wsConnected, setWsConnected] = useState(false);
  const [brandDrawerOpen, setBrandDrawerOpen] = useState(false);
  const [aiSettingsOpen, setAiSettingsOpen] = useState(false);
  const [exportJob, setExportJob] = useState<ExportJobStatus | null>(null);
  const [agentStatus, setAgentStatus] = useState<AgentStatusResponse | null>(null);
  const [modelAdvisor, setModelAdvisor] = useState<ModelAdvisorResponse | null>(null);
  const [selectedModelOverride, setSelectedModelOverride] = useState<string>("");
  const [templates, setTemplates] = useState<ProjectTemplateInfo[]>([]);
  const [activeSwarmRun, setActiveSwarmRun] = useState<SwarmRunStatus | null>(null);
  const [swarmStartError, setSwarmStartError] = useState<string | null>(null);
  const [qaReport, setQaReport] = useState<QaReport | null>(null);
  const [externalPlayheadSeek, setExternalPlayheadSeek] = useState<{
    timeSec: number;
    seq: number;
  } | null>(null);

  const exportJobRef = useRef<ExportJobStatus | null>(null);
  exportJobRef.current = exportJob;
  const activeSwarmRunRef = useRef<SwarmRunStatus | null>(null);
  activeSwarmRunRef.current = activeSwarmRun;
  const draftProjectRef = useRef<Project | null>(null);
  draftProjectRef.current = draftProject;
  const draftCreatePromiseRef = useRef<Promise<Project> | null>(null);
  const draftUploadCountRef = useRef(0);
  const draftFileMediaMapRef = useRef<Map<File, string>>(new Map());
  const removedDraftFilesRef = useRef<WeakSet<File>>(new WeakSet());
  const activeProjectRef = useRef<Project | null>(null);
  activeProjectRef.current = activeProject;
  const activeProjectIdRef = useRef<string | null>(null);
  activeProjectIdRef.current = activeProject?.id ?? null;
  const projectSwitchSeqRef = useRef(0);
  const authReadyRef = useRef(false);
  const authTokenInputRef = useRef<HTMLInputElement | null>(null);

  const applyExportJobIfNewer = useCallback((next: ExportJobStatus | null) => {
    if (next && activeProjectIdRef.current !== next.project_id) return;
    setExportJob((prev) => {
      if (!next) return null;
      if (activeProjectIdRef.current !== next.project_id) return prev;
      if (!prev || prev.id !== next.id) return next;
      const prevRank = EXPORT_STATE_RANK[prev.state];
      const nextRank = EXPORT_STATE_RANK[next.state];
      if (nextRank < prevRank) return prev;
      if (nextRank === prevRank && next.progress < prev.progress) return prev;
      return next;
    });
  }, []);

  const applySwarmRunIfNewer = useCallback((next: SwarmRunStatus | null) => {
    if (next && activeProjectIdRef.current !== next.project_id) return;
    setActiveSwarmRun((prev) => {
      if (!next) return null;
      if (activeProjectIdRef.current !== next.project_id) return prev;
      if (!prev || prev.run_id !== next.run_id) return next;
      const prevRank = SWARM_STATE_RANK[prev.state];
      const nextRank = SWARM_STATE_RANK[next.state];
      if (nextRank < prevRank) return prev;
      if (nextRank === prevRank) {
        const prevProg = Number.isFinite(prev.progress) ? prev.progress : 0;
        const nextProg = Number.isFinite(next.progress) ? next.progress : 0;
        if (nextProg < prevProg) return prev;
        if (nextProg === prevProg && next.ops_committed < prev.ops_committed) return prev;
      }
      return next;
    });
  }, []);

  useEffect(() => {
    let mounted = true;
    let created: SolarisEngineClient | null = null;
    void createEngineClient().then((c) => {
      if (!mounted) {
        c.dispose();
        return;
      }
      created = c;
      setClient(c);
    });
    return () => {
      mounted = false;
      created?.dispose();
    };
  }, []);

  useEffect(() => {
    if (!client) return;
    return client.onTicketChange(() => setTicketVersion((v) => v + 1));
  }, [client]);

  useEffect(() => {
    return () => {
      launchCoordinator.dispose();
    };
  }, [launchCoordinator]);

  const applyProjectIfNewer = useCallback(
    (next: Project) => {
      if (activeProjectIdRef.current !== next.id) return;
      const current = activeProjectRef.current;
      if (current && current.id === next.id && next.revision >= current.revision) {
        activeProjectRef.current = next;
        studioEventStore.setProjectActivityLog(next.activity_log);
        launchCoordinator.notifyProjectUpdated(next.id);
      }
      setActiveProject((prev) => {
        if (!prev || prev.id !== next.id) {
          return prev;
        }
        if (next.revision < prev.revision) {
          return prev;
        }
        activeProjectRef.current = next;
        return next;
      });
    },
    [launchCoordinator, studioEventStore],
  );

  const refreshRecentProjects = useCallback(
    (options?: { force?: boolean }) => {
      if (!client || !authReadyRef.current) {
        return Promise.resolve<ProjectSummary[] | null>(null);
      }
      return projectListRefresher
        .fetch(() => client.listProjects(), {
          force: options?.force,
          onSuccess: (projects) => setRecentProjects(projects),
        })
        .catch(() => null);
    },
    [client, projectListRefresher],
  );

  const refreshModelAdvisor = useCallback(async () => {
    if (!client) return;
    const adv = await client.getRecommendedModels();
    setModelAdvisor(adv);
  }, [client]);

  useEffect(() => {
    if (!client) return;
    let cancelled = false;
    void client
      .health()
      .then((h) => {
        if (!cancelled) setHealth(h);
      })
      .catch(() => {
        if (!cancelled) setHealth(null);
      });

    const loadAuthed = async () => {
      authReadyRef.current = false;
      projectListRefresher.reset();
      try {
        await client.establishSession(true).catch((err) => {
          if (isUnauthorizedError(err)) throw err;
        });
        if (cancelled) return;
        const [brandList, status, tplList, projectList] =
          await Promise.all([
            client.listBrands(),
            client.getAgentStatus(),
            client.listTemplates(),
            projectListRefresher.fetch(() => client.listProjects()),
          ]);
        if (cancelled) return;
        authReadyRef.current = true;
        setAuthRequired(false);
        setBrands(brandList);
        if (brandList.length > 0) {
          setSelectedBrandId((prev) =>
            brandList.some((b) => b.id === prev) ? prev : brandList[0].id,
          );
        }
        setAgentStatus(status);
        if (status.default_model) {
          setSelectedModelOverride(status.default_model);
        }
        setTemplates(tplList);
        if (projectList !== null) {
          setRecentProjects(projectList);
        }

        void client
          .getRecommendedModels()
          .then((adv) => {
            if (!cancelled) setModelAdvisor(adv);
          })
          .catch(() => {});
      } catch (err) {
        if (cancelled) return;
        if (isUnauthorizedError(err)) {
          authReadyRef.current = false;
          projectListRefresher.reset();
          setAuthRequired(true);
        }
      }
    };

    void loadAuthed();
    return () => {
      cancelled = true;
      projectListRefresher.reset();
    };
  }, [client, authSeq, projectListRefresher]);

  // Subscribe to background media analysis updates while user is still in PreEditorChat
  useEffect(() => {
    if (!client || activeProject || !draftProject?.id) return;
    const draftId = draftProject.id;
    let cancelled = false;
    let resyncInFlight = false;
    const triggerDraftResync = () => {
      if (cancelled || resyncInFlight || draftProjectRef.current?.id !== draftId) return;
      resyncInFlight = true;
      void client
        .getProject(draftId)
        .then((fresh) => {
          if (cancelled || draftProjectRef.current?.id !== draftId) return;
          setDraftProject((prev) => {
            if (!prev || prev.id !== draftId) return prev;
            if (fresh.revision < prev.revision) {
              return prev;
            }
            draftProjectRef.current = fresh;
            return fresh;
          });
        })
        .catch(() => {})
        .finally(() => {
          resyncInFlight = false;
        });
    };
    const unsubscribe = client.subscribeEvents(draftId, (envelope) => {
      if (cancelled || draftProjectRef.current?.id !== draftId) return;
      if (envelope.payload.event === "op_committed") {
        const { project, needsResync } = applyProjectDelta(
          draftProjectRef.current,
          envelope.payload.delta,
        );
        if (needsResync) {
          triggerDraftResync();
        } else if (project && project.id === draftId) {
          draftProjectRef.current = project;
          setDraftProject(project);
        }
      } else if (envelope.payload.event === "project_reset") {
        const proj = envelope.payload.project;
        if (proj.id !== draftId) return;
        setDraftProject((prev) => {
          if (!prev || prev.id !== draftId) return prev;
          if (proj.revision < prev.revision) {
            return prev;
          }
          draftProjectRef.current = proj;
          return proj;
        });
      } else if (envelope.payload.event === "media_analyzed") {
        const { media_id, intelligence } = envelope.payload;
        const base = draftProjectRef.current;
        if (base && base.id === draftId) {
          const updated: Project = {
            ...base,
            media_pool: base.media_pool.map((m) =>
              m.id === media_id ? { ...m, intelligence } : m,
            ),
          };
          draftProjectRef.current = updated;
          setDraftProject(updated);
        }
      }
    });
    return () => {
      cancelled = true;
      unsubscribe();
    };
  }, [client, activeProject, draftProject?.id]);

  useEffect(() => {
    if (authRequired) {
      setAuthError(null);
    }
  }, [authRequired]);

  const handleEngineSignIn = async (e: SyntheticEvent<HTMLFormElement>) => {
    e.preventDefault();
    if (!client || !authTokenInput.trim() || authSubmitting) return;
    setAuthSubmitting(true);
    setAuthError(null);
    try {
      await client.signIn(authTokenInput.trim());
      setAuthTokenInput("");
      setAuthRequired(false);
      setAuthSeq((s) => s + 1);
    } catch (err) {
      setAuthError(
        isUnauthorizedError(err)
          ? "Invalid server token. Check SOLARIS_AUTH_TOKEN and try again."
          : err instanceof Error
            ? err.message
            : "Failed to authenticate with Solaris Engine.",
      );
    } finally {
      setAuthSubmitting(false);
    }
  };

  useEffect(() => {
    if (!client || !activeProject?.id) return;
    const pid = activeProject.id;
    let active = true;
    void client
      .getLogs({ projectId: pid, limit: 250 })
      .then((initialLogs) => {
        if (active) logStore.merge(initialLogs);
      })
      .catch(() => {});

    let resyncInFlight = false;
    const triggerActiveResync = () => {
      if (resyncInFlight) return;
      resyncInFlight = true;
      void client
        .getProject(pid)
        .then((fresh) => {
          if (active) applyProjectIfNewer(fresh);
        })
        .catch(() => {})
        .finally(() => {
          resyncInFlight = false;
        });
    };

    const unsubscribe = client.subscribeEvents(
      pid,
      (envelope) => {
        if (!active || activeProjectIdRef.current !== pid) return;
        const lightEvent = toLightweightStudioEvent(envelope);
        if (lightEvent) {
          studioEventStore.push(lightEvent);
        }
        if (envelope.payload.event === "op_committed") {
          const { project, needsResync } = applyProjectDelta(
            activeProjectRef.current,
            envelope.payload.delta,
          );
          if (needsResync) {
            triggerActiveResync();
          } else if (project && project.id === pid) {
            activeProjectRef.current = project;
            studioEventStore.setProjectActivityLog(project.activity_log);
            setActiveProject(project);
          }
        } else if (envelope.payload.event === "project_reset") {
          applyProjectIfNewer(envelope.payload.project);
        } else if (envelope.payload.event === "media_analyzed") {
          const { media_id, intelligence } = envelope.payload;
          const base = activeProjectRef.current;
          if (base && base.id === pid) {
            const updated: Project = {
              ...base,
              media_pool: base.media_pool.map((m) =>
                m.id === media_id ? { ...m, intelligence } : m,
              ),
            };
            activeProjectRef.current = updated;
            setActiveProject(updated);
            launchCoordinator.notifyProjectUpdated(pid);
          }
        } else if (envelope.payload.event === "export_progress") {
          applyExportJobIfNewer(envelope.payload.job);
        } else if (envelope.payload.event === "swarm_progress") {
          applySwarmRunIfNewer(envelope.payload.run);
          if (envelope.payload.run.qa_report) {
            setQaReport(envelope.payload.run.qa_report);
          }
        } else if (envelope.payload.event === "playhead_seek") {
          const seekTime = envelope.payload.time_sec;
          setExternalPlayheadSeek((prev) => ({
            timeSec: seekTime,
            seq: (prev?.seq ?? 0) + 1,
          }));
        } else if (envelope.payload.event === "log_emitted") {
          logStore.append(envelope.payload.entry);
        }
      },
      (connected) => {
        if (active) {
          setWsConnected(connected);
          launchCoordinator.setWsConnected(pid, connected);
        }
      },
      () => {
        if (!active) return;
        void client
          .getProject(pid)
          .then((fresh) => {
            if (!active) return;
            applyProjectIfNewer(fresh);
          })
          .catch(() => {});
        void client
          .getLogs({ projectId: pid, limit: 250 })
          .then((refreshedLogs) => {
            if (!active) return;
            logStore.merge(refreshedLogs);
          })
          .catch(() => {});
        const curExport = exportJobRef.current;
        if (
          curExport &&
          curExport.project_id === pid &&
          curExport.state !== "completed" &&
          curExport.state !== "failed"
        ) {
          void client
            .getExportJob(curExport.id)
            .then((job) => {
              if (!active) return;
              applyExportJobIfNewer(job);
            })
            .catch(() => {});
        }
        const curSwarm = activeSwarmRunRef.current;
        if (
          curSwarm &&
          curSwarm.project_id === pid &&
          curSwarm.state !== "completed" &&
          curSwarm.state !== "failed" &&
          curSwarm.state !== "cancelled"
        ) {
          void client
            .getSwarmRun(pid, curSwarm.run_id)
            .then((run) => {
              if (!active) return;
              applySwarmRunIfNewer(run);
            })
            .catch(() => {});
        }
      },
    );
    return () => {
      active = false;
      setWsConnected(false);
      launchCoordinator.setWsConnected(pid, false);
      unsubscribe();
    };
  }, [client, activeProject?.id, applyProjectIfNewer, applyExportJobIfNewer, applySwarmRunIfNewer, launchCoordinator, logStore, studioEventStore]);

  const clearDraftState = useCallback(() => {
    setDraftProject(null);
    draftProjectRef.current = null;
    draftCreatePromiseRef.current = null;
    draftFileMediaMapRef.current.clear();
  }, []);

  const resetProjectSessionState = useCallback(() => {
    studioEventStore.clear();
    logStore.clear();
    setExportJob(null);
    setActiveSwarmRun(null);
    setSwarmStartError(null);
    setQaReport(null);
    setExternalPlayheadSeek(null);
  }, [logStore, studioEventStore]);

  const activateProject = useCallback(
    (project: Project, options?: { syncBrandPlaybook?: boolean }) => {
      resetProjectSessionState();
      clearDraftState();
      if (options?.syncBrandPlaybook && project.brand_playbook_id) {
        setSelectedBrandId(project.brand_playbook_id);
      }
      activeProjectIdRef.current = project.id;
      activeProjectRef.current = project;
      studioEventStore.setProjectActivityLog(project.activity_log);
      launchCoordinator.setActiveProject(project.id);
      setActiveProject(project);
    },
    [resetProjectSessionState, clearDraftState, launchCoordinator, studioEventStore],
  );

  const handleOpenExistingProject = useCallback(async (projectId: string) => {
    if (!client) return;
    const seq = ++projectSwitchSeqRef.current;
    const proj = await client.getProject(projectId);
    if (projectSwitchSeqRef.current !== seq) return;
    activateProject(proj, { syncBrandPlaybook: true });
  }, [client, activateProject]);

  const handleCreateBlankProject = useCallback(async (name: string, aspect: AspectPreset) => {
    if (!client) return;
    const seq = ++projectSwitchSeqRef.current;
    const created = await client.createProject(name.trim(), aspect, selectedBrandId);
    if (projectSwitchSeqRef.current !== seq) return;
    activateProject(created);
    void refreshRecentProjects({ force: true });
  }, [client, selectedBrandId, activateProject, refreshRecentProjects]);

  const handleRenameActiveProject = useCallback(async (name: string) => {
    const current = activeProjectRef.current;
    if (!client || !current) return;
    const targetPid = current.id;
    const updated = await client.updateProjectMetadata(targetPid, {
      name: name.trim(),
    });
    if (activeProjectIdRef.current === targetPid) {
      applyProjectIfNewer(updated);
    }
    void refreshRecentProjects({ force: true });
  }, [client, applyProjectIfNewer, refreshRecentProjects]);

  const handleDeleteProject = useCallback(async (projectId: string) => {
    if (!client) return;
    await client.deleteProject(projectId);
    try {
      window.sessionStorage.removeItem(directorHistoryKey(projectId));
    } catch {
      // Ignore storage access errors
    }
    if (draftProjectRef.current?.id === projectId) {
      clearDraftState();
    }
    if (activeProjectIdRef.current === projectId) {
      projectSwitchSeqRef.current += 1;
      activeProjectIdRef.current = null;
      activeProjectRef.current = null;
      launchCoordinator.setActiveProject(null);
      setActiveProject(null);
      resetProjectSessionState();
    }
    setRecentProjects((prev) => prev.filter((p) => p.id !== projectId));
    void refreshRecentProjects({ force: true });
  }, [client, clearDraftState, resetProjectSessionState, launchCoordinator, refreshRecentProjects]);

  const handleClearLogs = useCallback(async () => {
    const pid = activeProjectIdRef.current;
    if (!client || !pid) return;
    await client.clearLogs(pid);
    logStore.clearProject(pid);
  }, [client, logStore]);

  const handleClearSwarmError = useCallback(() => {
    setSwarmStartError(null);
  }, []);

  const handleBackToChat = useCallback(() => {
    projectSwitchSeqRef.current += 1;
    activeProjectIdRef.current = null;
    activeProjectRef.current = null;
    launchCoordinator.setActiveProject(null);
    studioEventStore.clear();
    setActiveProject(null);
    setExportJob(null);
    setActiveSwarmRun(null);
    setQaReport(null);
    setSwarmStartError(null);
    void refreshRecentProjects();
  }, [launchCoordinator, studioEventStore, refreshRecentProjects]);

  const handleOpenBrandDrawer = useCallback(() => {
    setBrandDrawerOpen(true);
  }, []);

  const handleOpenAiSettings = useCallback(() => {
    setAiSettingsOpen(true);
  }, []);

  useViewTransitionFocus(
    activeProject ? "studio" : "chat",
    activeProject ? "studio-main-content" : "pre-editor-main-content",
    { disabled: !client || authRequired || brandDrawerOpen || aiSettingsOpen },
  );

  useDocumentTitle(
    formatDocumentTitle({
      authRequired,
      hasClient: Boolean(client),
      hasActiveProject: Boolean(activeProject),
      activeProjectName: activeProject?.name,
    }),
  );

  if (!client) {
    return (
      <SolarSuspenseFallback
        variant="screen"
        label="Initializing Solaris Engine..."
      />
    );
  }

  const activeBrand =
    brands.find((b) => b.id === selectedBrandId) ?? brands[0] ?? null;

  const activeModelLabel =
    selectedModelOverride ||
    agentStatus?.default_model ||
    modelAdvisor?.director.primary ||
    undefined;

  const handleSaveBrand = async (updated: BrandPlaybook) => {
    const saved = await client.saveBrand(updated);
    setBrands((prev) => prev.map((b) => (b.id === saved.id ? saved : b)));
  };

  const handleCreateBrand = async (created: BrandPlaybook) => {
    const saved = await client.createBrand(created);
    setBrands((prev) => [...prev, saved]);
  };

  const handleBrandRefreshed = (updated: BrandPlaybook) => {
    setBrands((prev) => prev.map((b) => (b.id === updated.id ? updated : b)));
  };

  const handleSelectBrand = async (brandId: string) => {
    setSelectedBrandId(brandId);
    if (activeProject && activeProject.brand_playbook_id !== brandId) {
      const targetPid = activeProject.id;
      try {
        const res = await client.applyOp(
          targetPid,
          { type: "set_brand_playbook", brand_playbook_id: brandId },
          { agent_id: "user", role: "user" },
        );
        if (activeProjectIdRef.current === targetPid) {
          applyProjectIfNewer(res.project);
        }
      } catch {
        // Ignore if project closed concurrently
      }
    }
  };

  // Start uploading & indexing media immediately upon drop in PreEditorChat (serialized single-flight draft creation)
  const handlePreEditorFilesDrop = async (incoming: File[], aspect: AspectPreset) => {
    if (incoming.length === 0) return;
    draftUploadCountRef.current += 1;
    setDraftUploading(true);
    try {
      let draft = draftProjectRef.current;
      if (!draft) {
        if (!draftCreatePromiseRef.current) {
          const createPromise = client
            .createProject("solaris_draft", aspect, selectedBrandId)
            .then((created) => {
              if (
                draftCreatePromiseRef.current === createPromise &&
                activeProjectIdRef.current === null
              ) {
                draftProjectRef.current = created;
                setDraftProject(created);
              }
              return created;
            })
            .catch((err) => {
              if (draftCreatePromiseRef.current === createPromise) {
                draftCreatePromiseRef.current = null;
              }
              throw err;
            });
          draftCreatePromiseRef.current = createPromise;
        }
        const pendingPromise = draftCreatePromiseRef.current;
        draft = await pendingPromise;
        if (
          draftCreatePromiseRef.current !== pendingPromise ||
          activeProjectIdRef.current !== null ||
          draftProjectRef.current?.id !== draft.id
        ) {
          return;
        }
      }

      const imported = await client.importMediaFiles(draft.id, incoming);
      const toDeleteNow: string[] = [];
      for (let i = 0; i < incoming.length; i++) {
        const file = incoming[i];
        const media = imported[i];
        if (!media) continue;
        if (removedDraftFilesRef.current.has(file)) {
          toDeleteNow.push(media.id);
        } else {
          draftFileMediaMapRef.current.set(file, media.id);
        }
      }

      let refreshed: Project | null = null;
      for (const mediaId of toDeleteNow) {
        try {
          refreshed = await client.deleteMedia(draft.id, mediaId);
        } catch {
          // Ignore if already removed
        }
      }
      if (!refreshed) {
        refreshed = await client.getProject(draft.id);
      }
      if (
        activeProjectIdRef.current === null &&
        draftProjectRef.current?.id === draft.id
      ) {
        draftProjectRef.current = refreshed;
        setDraftProject(refreshed);
      }
    } finally {
      draftUploadCountRef.current = Math.max(0, draftUploadCountRef.current - 1);
      setDraftUploading(draftUploadCountRef.current > 0);
    }
  };

  const handleRemovePreEditorFile = async (file: File) => {
    removedDraftFilesRef.current.add(file);
    const draft = draftProjectRef.current;
    if (!draft) return;

    let mediaId = draftFileMediaMapRef.current.get(file);
    if (!mediaId) {
      const matched = draft.media_pool.find((m) => m.name === file.name);
      mediaId = matched?.id;
    }
    if (!mediaId) return;

    draftFileMediaMapRef.current.delete(file);
    const updated = await client.deleteMedia(draft.id, mediaId);
    if (draftProjectRef.current?.id === draft.id) {
      draftProjectRef.current = updated;
      setDraftProject(updated);
    }
  };

  const handleLaunchStudio = async ({
    prompt,
    aspect,
    files,
    agentMode,
    templateId,
    templateName,
  }: {
    prompt: string;
    aspect: AspectPreset;
    files: File[];
    agentMode?: "openrouter" | "mcp";
    templateId?: string;
    templateName?: string;
  }) => {
    const userPrompt = prompt.trim();
    const rawDisplayName =
      templateName ||
      (userPrompt ? userPrompt.slice(0, 42) : "Untitled Solaris Edit");
    const cleanName =
      rawDisplayName
        .toLowerCase()
        .replace(/[^a-z0-9]+/g, "_")
        .replace(/^_+|_+$/g, "")
        .slice(0, 40) || "solaris_edit";

    const seq = ++projectSwitchSeqRef.current;
    let project: Project;
    if (!draftProjectRef.current && draftCreatePromiseRef.current) {
      try {
        await draftCreatePromiseRef.current;
      } catch {
        // Proceed with fresh project creation below
      }
    }
    const existingDraft = draftProjectRef.current;
    if (
      !templateId &&
      existingDraft &&
      files.length > 0 &&
      existingDraft.media_pool.length > 0
    ) {
      // Reuse already-indexed background draft project and apply real project name, prompt & canvas
      project = await client.updateProjectMetadata(existingDraft.id, {
        name: cleanName,
        prompt: userPrompt || undefined,
      });
      if (project.canvas.aspect_preset !== aspect) {
        const firstVideo = project.media_pool.find((m) => m.kind === "video");
        const matched = firstVideo ? inferCanvasFromVideo(firstVideo) : null;
        const nextCanvas =
          matched && matched.aspect_preset === aspect
            ? matched
            : {
                width: aspect === "landscape16x9" ? 1920 : 1080,
                height: aspect === "vertical9x16" ? 1920 : 1080,
                fps_num: matched?.fps_num ?? project.canvas.fps_num,
                fps_den: 1,
                aspect_preset: aspect,
              };
        const res = await client.applyOp(
          project.id,
          { type: "set_canvas", canvas: nextCanvas },
          { agent_id: "user", role: "user" },
        );
        project = res.project;
      }
      if (project.brand_playbook_id !== selectedBrandId) {
        const res = await client.applyOp(
          project.id,
          { type: "set_brand_playbook", brand_playbook_id: selectedBrandId },
          { agent_id: "user", role: "user" },
        );
        project = res.project;
      }
    } else {
      if (existingDraft && existingDraft.id) {
        void client.deleteProject(existingDraft.id).catch(() => {});
      }
      project = await client.createProject(
        cleanName,
        templateId ? undefined : aspect,
        selectedBrandId,
        userPrompt || undefined,
        templateId,
      );
      if (files.length > 0) {
        await client.importMediaFiles(project.id, files);
        project = await client.getProject(project.id);
      }
    }

    if (projectSwitchSeqRef.current !== seq) return;
    activateProject(project);
    void refreshRecentProjects({ force: true });

    // Auto-start Swarm whenever the user provided a directing prompt (including zero-asset programmatic videos!)
    const shouldAutoRunSwarm =
      agentMode === "openrouter" && Boolean(userPrompt);

    if (shouldAutoRunSwarm) {
      const targetPid = project.id;
      void (async () => {
        const readiness = await launchCoordinator.waitForLaunchReadiness({
          projectId: targetPid,
          getProject: () => activeProjectRef.current,
          fetchProject: (id) => client.getProject(id),
          onProjectFetched: applyProjectIfNewer,
          isProjectActive: () => activeProjectIdRef.current === targetPid,
        });
        if (!readiness.ready || activeProjectIdRef.current !== targetPid) return;

        try {
          const run = await client.startSwarmRun(targetPid, {
            prompt: userPrompt,
            model_override: selectedModelOverride || undefined,
            allow_local_fallback: !(agentStatus?.openrouter_configured ?? false),
          });
          if (activeProjectIdRef.current !== targetPid) return;
          applySwarmRunIfNewer(run);
        } catch (err) {
          if (activeProjectIdRef.current !== targetPid) return;
          setSwarmStartError(
            err instanceof Error ? err.message : "Failed to start Swarm run",
          );
        }
      })();
    }
  };

  return (
    <>
      {activeProject ? (
        <Suspense
          fallback={
            <SolarSuspenseFallback
              variant="screen"
              label="Loading Solaris Studio..."
            />
          }
        >
          <StudioWorkspace
            client={client}
            ticketVersion={ticketVersion}
            project={activeProject}
            projects={recentProjects}
            activeBrand={activeBrand}
            studioEventStore={studioEventStore}
            logStore={logStore}
            onClearLogs={handleClearLogs}
            wsConnected={wsConnected}
            exportJob={exportJob}
            agentStatus={agentStatus}
            activeModelLabel={activeModelLabel}
            selectedModelOverride={selectedModelOverride}
            activeSwarmRun={activeSwarmRun}
            swarmError={swarmStartError}
            latestQaReport={qaReport}
            externalPlayheadSeek={externalPlayheadSeek}
            modalsOpen={brandDrawerOpen || aiSettingsOpen || authRequired}
            onSwarmRunChange={applySwarmRunIfNewer}
            onClearSwarmError={handleClearSwarmError}
            onQaReportChange={setQaReport}
            onExportJobChange={applyExportJobIfNewer}
            onProjectUpdate={applyProjectIfNewer}
            onSelectProject={handleOpenExistingProject}
            onCreateBlankProject={handleCreateBlankProject}
            onRenameProject={handleRenameActiveProject}
            onDeleteProject={handleDeleteProject}
            onBackToChat={handleBackToChat}
            onOpenBrandDrawer={handleOpenBrandDrawer}
            onOpenAiSettings={handleOpenAiSettings}
          />
        </Suspense>
      ) : (
        <PreEditorChat
          health={health}
          agentStatus={agentStatus}
          modelAdvisor={modelAdvisor}
          selectedModelOverride={selectedModelOverride}
          onSelectModelOverride={(m) => {
            setSelectedModelOverride(m);
            void client
              .setAgentCredentials(
                m ? { default_model: m } : { clear_default_model: true },
              )
              .then(setAgentStatus)
              .catch(() => {});
          }}
          brands={brands}
          templates={templates}
          recentProjects={recentProjects}
          draftProject={draftProject}
          draftUploading={draftUploading}
          selectedBrandId={selectedBrandId}
          onSelectBrand={setSelectedBrandId}
          onOpenBrandDrawer={() => setBrandDrawerOpen(true)}
          onOpenAiSettings={() => setAiSettingsOpen(true)}
          onFilesDropped={handlePreEditorFilesDrop}
          onRemoveFile={handleRemovePreEditorFile}
          onOpenExistingProject={handleOpenExistingProject}
          onDeleteProject={handleDeleteProject}
          onLaunchStudio={handleLaunchStudio}
        />
      )}

      {brandDrawerOpen && (
        <Suspense
          fallback={
            <SolarSuspenseFallback
              variant="sr-only"
              label="Loading Brand Playbook drawer"
            />
          }
        >
          <BrandPlaybookDrawer
            open={brandDrawerOpen}
            client={client}
            brands={brands}
            selectedBrandId={selectedBrandId}
            onSelectBrand={(id) => void handleSelectBrand(id)}
            onClose={() => setBrandDrawerOpen(false)}
            onSave={handleSaveBrand}
            onCreateBrand={handleCreateBrand}
            onBrandRefreshed={handleBrandRefreshed}
          />
        </Suspense>
      )}

      {aiSettingsOpen && (
        <Suspense
          fallback={
            <SolarSuspenseFallback
              variant="sr-only"
              label="Loading AI Settings dialog"
            />
          }
        >
          <AiSettingsModal
            open={aiSettingsOpen}
            client={client}
            agentStatus={agentStatus}
            modelAdvisor={modelAdvisor}
            selectedModelOverride={selectedModelOverride}
            onSelectModelOverride={setSelectedModelOverride}
            onAgentStatusChange={setAgentStatus}
            onRefreshModels={refreshModelAdvisor}
            onClose={() => setAiSettingsOpen(false)}
          />
        </Suspense>
      )}

      <SolarDialog
        open={authRequired}
        dismissible={false}
        variant="modal"
        aria-labelledby="solaris-auth-title"
        initialFocusRef={authTokenInputRef}
        className="bg-void/85 p-4 backdrop-blur-xl"
      >
        <form
          onSubmit={(e) => void handleEngineSignIn(e)}
          className="w-full max-w-md rounded-2xl border border-areia/15 bg-carbono/95 p-6 shadow-2xl"
        >
          <div className="mb-4 flex items-center justify-between">
            <SolarisWordmark />
            <span className="inline-flex items-center gap-1.5 rounded-full border border-laranja-criacao/35 bg-laranja-criacao/10 px-2.5 py-0.5 text-2xs font-semibold uppercase tracking-widest text-amarelo-ideias">
              <Lock className="h-3 w-3" />
              Protected Engine
            </span>
          </div>
          <h2
            id="solaris-auth-title"
            className="text-base font-medium tracking-tight text-areia"
          >
            Sign in to Solaris Engine
          </h2>
          <p className="mt-1.5 text-xs leading-relaxed text-areia/65">
            This server requires an access token (<span className="text-areia/85">SOLARIS_AUTH_TOKEN</span>).
            Your token is exchanged for an HttpOnly session cookie and is never stored in localStorage.
          </p>
          <SolarField
            id="solaris-auth-token-input"
            label="Engine Access Token"
            error={authError}
            className="mt-4"
            labelClassName="mb-1.5 text-caption tracking-wider"
          >
            {(field) => (
              <div className="relative">
                <KeyRound className="pointer-events-none absolute top-1/2 left-3 h-4 w-4 -translate-y-1/2 text-icon-muted" />
                <input
                  {...field}
                  ref={authTokenInputRef}
                  type="password"
                  autoFocus
                  autoComplete="current-password"
                  value={authTokenInput}
                  onChange={(e) => {
                    setAuthTokenInput(e.target.value);
                    if (authError) setAuthError(null);
                  }}
                  placeholder="Enter SOLARIS_AUTH_TOKEN"
                  className={`solaris-focus-ring w-full rounded-xl border bg-grafite/80 py-2.5 pr-3 pl-9 text-sm text-areia placeholder:text-text-muted ${
                    authError ? "border-vermelho-foco" : "border-border-control"
                  }`}
                />
              </div>
            )}
          </SolarField>
          <div className="mt-5 flex justify-end">
            <button
              type="submit"
              disabled={authSubmitting || !authTokenInput.trim()}
              className="btn-solar-outline rounded-full px-5 py-2 text-xs font-medium text-areia transition-opacity hover:opacity-95 disabled:opacity-40 motion-reduce:transition-none"
            >
              {authSubmitting ? "Authenticating..." : "Unlock Studio"}
            </button>
          </div>
        </form>
      </SolarDialog>
    </>
  );
}

export default App;
