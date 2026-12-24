import type { MediaAsset, Project } from "@solaris/engine-client";

export const DEFAULT_WS_BARRIER_MS = 1500;
export const DEFAULT_ANALYSIS_DEADLINE_MS = 3500;

export type LaunchReadinessReason =
  | "already_analyzed"
  | "analyzed"
  | "deadline"
  | "aborted";

export interface LaunchReadinessResult {
  ready: boolean;
  reason: LaunchReadinessReason;
  fallbackFetches: number;
  waitedMs: number;
}

export interface WaitForLaunchReadinessOptions {
  projectId: string;
  getProject: () => Project | null;
  fetchProject: (projectId: string) => Promise<Project>;
  onProjectFetched: (project: Project) => void;
  isProjectActive?: () => boolean;
  wsBarrierMs?: number;
  analysisDeadlineMs?: number;
}

export interface LaunchReadinessCoordinator {
  /**
   * Updates the active project ID and immediately aborts any pending launch
   * waiter belonging to a different project.
   */
  setActiveProject: (projectId: string | null) => void;
  /**
   * Records WebSocket connection state for a specific project and wakes any
   * pending WS barrier waiter for that project immediately on connect.
   */
  setWsConnected: (projectId: string, connected: boolean) => void;
  /**
   * Returns true if the WebSocket is currently connected for `projectId`.
   */
  isWsConnected: (projectId: string) => boolean;
  /**
   * Notifies pending launch waiters for `projectId` immediately when
   * `media_analyzed`, `project_reset`, or resync updates `activeProjectRef.current`.
   */
  notifyProjectUpdated: (projectId: string) => void;
  /**
   * Event-driven launch readiness wait:
   * - Awaits WebSocket connection (up to `wsBarrierMs`) without polling.
   * - Resolves immediately when all non-document media items have `intelligence.analyzed`.
   * - Issues at most one fallback `fetchProject` if unanalyzed media remains and the
   *   socket was not already open at launch start (either after WS opens to cover
   *   pre-`onopen` events, or after `wsBarrierMs` if the socket failed to connect).
   * - Aborts immediately if active project changes or `dispose()` is called.
   */
  waitForLaunchReadiness: (
    options: WaitForLaunchReadinessOptions,
  ) => Promise<LaunchReadinessResult>;
  /**
   * Cancels all pending waiters and clears all timers.
   */
  dispose: () => void;
}

interface PendingWaiter {
  projectId: string;
  onWsConnected: () => void;
  onProjectUpdated: () => void;
  abort: () => void;
}

/**
 * Returns true if the project contains any non-document media asset whose
 * Stage-1 intelligence analysis has not yet completed.
 */
export function hasUnanalyzedMedia(
  project: Pick<Project, "media_pool"> | null | undefined,
): boolean {
  if (!project || project.media_pool.length === 0) {
    return false;
  }
  return project.media_pool.some(
    (m: MediaAsset) => !m.intelligence.analyzed && m.kind !== "document",
  );
}

/**
 * Event-driven coordinator replacing the 120ms WS polling loop and 350ms
 * `getProject` polling loop during `handleLaunchStudio`.
 */
export function createLaunchReadinessCoordinator(): LaunchReadinessCoordinator {
  let activeProjectId: string | null = null;
  let connectedProjectId: string | null = null;
  let disposed = false;
  const waiters = new Set<PendingWaiter>();

  const isWsConnected = (projectId: string): boolean =>
    connectedProjectId === projectId;

  const setActiveProject = (projectId: string | null): void => {
    activeProjectId = projectId;
    for (const waiter of [...waiters]) {
      if (waiter.projectId !== projectId) {
        waiter.abort();
      }
    }
  };

  const setWsConnected = (projectId: string, connected: boolean): void => {
    if (connected) {
      connectedProjectId = projectId;
      for (const waiter of [...waiters]) {
        if (waiter.projectId === projectId) {
          waiter.onWsConnected();
        }
      }
    } else if (connectedProjectId === projectId) {
      connectedProjectId = null;
    }
  };

  const notifyProjectUpdated = (projectId: string): void => {
    for (const waiter of [...waiters]) {
      if (waiter.projectId === projectId) {
        waiter.onProjectUpdated();
      }
    }
  };

  const dispose = (): void => {
    disposed = true;
    connectedProjectId = null;
    for (const waiter of [...waiters]) {
      waiter.abort();
    }
    waiters.clear();
  };

  const waitForLaunchReadiness = (
    options: WaitForLaunchReadinessOptions,
  ): Promise<LaunchReadinessResult> => {
    const {
      projectId,
      getProject,
      fetchProject,
      onProjectFetched,
      isProjectActive,
      wsBarrierMs = DEFAULT_WS_BARRIER_MS,
      analysisDeadlineMs = DEFAULT_ANALYSIS_DEADLINE_MS,
    } = options;

    const startedAt = Date.now();
    const isStillActive = (): boolean =>
      !disposed &&
      (activeProjectId === null || activeProjectId === projectId) &&
      (isProjectActive ? isProjectActive() : true);

    if (!isStillActive()) {
      return Promise.resolve({
        ready: false,
        reason: "aborted",
        fallbackFetches: 0,
        waitedMs: 0,
      });
    }

    const wasWsConnectedAtStart = isWsConnected(projectId);
    if (wasWsConnectedAtStart && !hasUnanalyzedMedia(getProject())) {
      return Promise.resolve({
        ready: true,
        reason: "already_analyzed",
        fallbackFetches: 0,
        waitedMs: 0,
      });
    }

    return new Promise<LaunchReadinessResult>((resolve) => {
      let settled = false;
      let fallbackFetches = 0;
      let fallbackTriggered = false;
      let wsBarrierDone = wasWsConnectedAtStart;
      let wsTimer: ReturnType<typeof setTimeout> | null = null;
      let deadlineTimer: ReturnType<typeof setTimeout> | null = null;

      const cleanup = (): void => {
        if (wsTimer !== null) {
          clearTimeout(wsTimer);
          wsTimer = null;
        }
        if (deadlineTimer !== null) {
          clearTimeout(deadlineTimer);
          deadlineTimer = null;
        }
        waiters.delete(waiter);
      };

      const finish = (ready: boolean, reason: LaunchReadinessReason): void => {
        if (settled) return;
        settled = true;
        cleanup();
        resolve({
          ready,
          reason,
          fallbackFetches,
          waitedMs: Math.max(0, Date.now() - startedAt),
        });
      };

      const triggerSingleFallbackFetch = (): void => {
        if (settled || fallbackTriggered) return;
        if (!isStillActive()) {
          finish(false, "aborted");
          return;
        }
        if (!hasUnanalyzedMedia(getProject())) {
          finish(true, "analyzed");
          return;
        }
        fallbackTriggered = true;
        fallbackFetches += 1;
        void fetchProject(projectId)
          .then((fresh) => {
            if (settled) return;
            if (!isStillActive()) {
              finish(false, "aborted");
              return;
            }
            // Guard against regressing state if WS media_analyzed already completed
            // while the single fallback HTTP request was in flight.
            if (hasUnanalyzedMedia(getProject())) {
              onProjectFetched(fresh);
            }
            if (!hasUnanalyzedMedia(getProject())) {
              finish(true, "analyzed");
            }
          })
          .catch(() => {
            // Keep waiting on WebSocket events until the analysis deadline
          });
      };

      const completeWsBarrier = (): void => {
        if (settled || wsBarrierDone) return;
        wsBarrierDone = true;
        if (wsTimer !== null) {
          clearTimeout(wsTimer);
          wsTimer = null;
        }
        if (!isStillActive()) {
          finish(false, "aborted");
          return;
        }
        if (!hasUnanalyzedMedia(getProject())) {
          finish(true, "already_analyzed");
          return;
        }
        // Socket was not open at launch start: issue at most one fallback getProject
        // either after ws.onopen (to cover events broadcast before onopen) or after
        // wsBarrierMs if the socket failed to connect.
        triggerSingleFallbackFetch();
      };

      const checkProjectReady = (): void => {
        if (settled) return;
        if (!isStillActive()) {
          finish(false, "aborted");
          return;
        }
        if (!hasUnanalyzedMedia(getProject())) {
          if (wsBarrierDone) {
            finish(true, "analyzed");
          }
        }
      };

      const waiter: PendingWaiter = {
        projectId,
        onWsConnected: () => {
          if (!wsBarrierDone) {
            completeWsBarrier();
          }
        },
        onProjectUpdated: () => {
          checkProjectReady();
        },
        abort: () => {
          finish(false, "aborted");
        },
      };

      waiters.add(waiter);

      // Total analysis deadline (default 3500ms from launch wait start)
      const effectiveDeadlineMs = Math.max(0, analysisDeadlineMs);
      deadlineTimer = setTimeout(() => {
        if (!isStillActive()) {
          finish(false, "aborted");
          return;
        }
        if (!hasUnanalyzedMedia(getProject())) {
          finish(true, "analyzed");
          return;
        }
        finish(true, "deadline");
      }, effectiveDeadlineMs);

      if (!wsBarrierDone) {
        if (isWsConnected(projectId)) {
          completeWsBarrier();
        } else {
          const effectiveWsBarrierMs = Math.max(
            0,
            Math.min(wsBarrierMs, effectiveDeadlineMs),
          );
          wsTimer = setTimeout(() => {
            completeWsBarrier();
          }, effectiveWsBarrierMs);
        }
      }
    });
  };

  return {
    setActiveProject,
    setWsConnected,
    isWsConnected,
    notifyProjectUpdated,
    waitForLaunchReadiness,
    dispose,
  };
}
