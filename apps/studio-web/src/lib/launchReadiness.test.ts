import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import type { MediaAsset, MediaKind, Project } from "@solaris/engine-client";
import {
  createLaunchReadinessCoordinator,
  hasUnanalyzedMedia,
} from "./launchReadiness.ts";

function makeMedia(
  id: string,
  analyzed: boolean,
  kind: MediaKind = "video",
): MediaAsset {
  return {
    id,
    name: `${id}.mp4`,
    kind,
    role_hint: "a_roll",
    path: `/tmp/${id}.mp4`,
    added_at: "2026-12-23T00:00:00Z",
    intelligence: {
      analyzed,
      duration_sec: analyzed ? 10 : 0,
      is_log_footage: false,
      waveform_peaks: [],
      silences: [],
      beats: [],
      scene_cuts: [],
      transcript: [],
      has_audio: analyzed,
    },
  };
}

function makeProject(id: string, mediaPool: MediaAsset[], revision = 1): Project {
  return {
    id,
    name: `Project ${id}`,
    prompt: "Edit this",
    created_at: "2026-12-23T00:00:00Z",
    updated_at: "2026-12-23T00:00:00Z",
    revision,
    canvas: {
      aspect_preset: "landscape16x9",
      width: 1920,
      height: 1080,
      fps_num: 30,
      fps_den: 1,
    },
    brand_playbook_id: "solaris-default",
    media_pool: mediaPool,
    tracks: [],
    active_grade: {
      lift: { r: 0, g: 0, b: 0 },
      gamma: { r: 1, g: 1, b: 1 },
      gain: { r: 1, g: 1, b: 1 },
      temp: 0,
      tint: 0,
      contrast: 1,
      saturation: 1,
      exposure: 0,
      brightness: 0,
      lut_intensity: 0,
      vignette: 0,
      grain: 0,
    },
    activity_log: [],
  };
}

test("hasUnanalyzedMedia ignores documents and detects unanalyzed video/audio/image items", () => {
  assert.equal(hasUnanalyzedMedia(null), false);
  assert.equal(hasUnanalyzedMedia(makeProject("p1", [])), false);
  assert.equal(
    hasUnanalyzedMedia(makeProject("p1", [makeMedia("doc-1", false, "document")])),
    false,
  );
  assert.equal(
    hasUnanalyzedMedia(
      makeProject("p1", [
        makeMedia("doc-1", false, "document"),
        makeMedia("v1", true, "video"),
      ]),
    ),
    false,
  );
  assert.equal(
    hasUnanalyzedMedia(
      makeProject("p1", [
        makeMedia("v1", true, "video"),
        makeMedia("v2", false, "video"),
      ]),
    ),
    true,
  );
});

test("resolves immediately with 0 getProject calls when WS is connected and all non-document media is already analyzed", async () => {
  const coordinator = createLaunchReadinessCoordinator();
  let activeProject: Project | null = makeProject("p1", [
    makeMedia("v1", true, "video"),
    makeMedia("doc", false, "document"),
  ]);
  coordinator.setActiveProject("p1");
  coordinator.setWsConnected("p1", true);

  let getProjectCalls = 0;
  const result = await coordinator.waitForLaunchReadiness({
    projectId: "p1",
    getProject: () => activeProject,
    fetchProject: async () => {
      getProjectCalls += 1;
      return activeProject!;
    },
    onProjectFetched: (p) => {
      activeProject = p;
    },
  });

  assert.equal(result.ready, true);
  assert.equal(result.reason, "already_analyzed");
  assert.equal(result.fallbackFetches, 0);
  assert.equal(getProjectCalls, 0);
});

test("active WebSocket + unanalyzed media issues 0 getProject calls and invokes startSwarmRun within <10ms of final media_analyzed event", async () => {
  const coordinator = createLaunchReadinessCoordinator();
  let activeProject: Project = makeProject("p1", [
    makeMedia("m1", false),
    makeMedia("m2", false),
  ]);
  coordinator.setActiveProject("p1");
  coordinator.setWsConnected("p1", true);

  let getProjectCalls = 0;
  let swarmStartedFor: string | null = null;
  let finalEventAt = 0;
  let swarmStartedAt = 0;

  const launchPromise = (async () => {
    const result = await coordinator.waitForLaunchReadiness({
      projectId: "p1",
      getProject: () => activeProject,
      fetchProject: async () => {
        getProjectCalls += 1;
        return activeProject;
      },
      onProjectFetched: (p) => {
        activeProject = p;
      },
      wsBarrierMs: 1500,
      analysisDeadlineMs: 3500,
    });
    if (result.ready) {
      swarmStartedAt = performance.now();
      swarmStartedFor = "p1";
    }
    return result;
  })();

  // First media_analyzed event arrives: m1 analyzed, m2 still pending
  await new Promise((r) => setTimeout(r, 15));
  activeProject = {
    ...activeProject,
    media_pool: activeProject.media_pool.map((m) =>
      m.id === "m1" ? { ...m, intelligence: { ...m.intelligence, analyzed: true } } : m,
    ),
  };
  coordinator.notifyProjectUpdated("p1");
  assert.equal(swarmStartedFor, null, "must keep waiting while m2 is unanalyzed");

  // Second (final) media_analyzed event arrives
  await new Promise((r) => setTimeout(r, 15));
  activeProject = {
    ...activeProject,
    media_pool: activeProject.media_pool.map((m) =>
      m.id === "m2" ? { ...m, intelligence: { ...m.intelligence, analyzed: true } } : m,
    ),
  };
  finalEventAt = performance.now();
  coordinator.notifyProjectUpdated("p1");

  const result = await launchPromise;
  const tailLatencyMs = swarmStartedAt - finalEventAt;

  assert.equal(result.ready, true);
  assert.equal(result.reason, "analyzed");
  assert.equal(result.fallbackFetches, 0);
  assert.equal(getProjectCalls, 0, "must issue 0 polling getProject requests");
  assert.equal(swarmStartedFor, "p1");
  assert.ok(
    tailLatencyMs < 10,
    `expected <10ms tail latency after final media_analyzed, got ${tailLatencyMs.toFixed(2)}ms`,
  );
});

test("project_reset event wakes the waiter immediately with 0 getProject calls", async () => {
  const coordinator = createLaunchReadinessCoordinator();
  let activeProject: Project = makeProject("p1", [makeMedia("m1", false)], 1);
  coordinator.setActiveProject("p1");
  coordinator.setWsConnected("p1", true);

  let getProjectCalls = 0;
  const waitPromise = coordinator.waitForLaunchReadiness({
    projectId: "p1",
    getProject: () => activeProject,
    fetchProject: async () => {
      getProjectCalls += 1;
      return activeProject;
    },
    onProjectFetched: (p) => {
      activeProject = p;
    },
  });

  await new Promise((r) => setTimeout(r, 10));
  activeProject = makeProject("p1", [makeMedia("m1", true)], 2);
  const resetAt = performance.now();
  coordinator.notifyProjectUpdated("p1");

  const result = await waitPromise;
  const elapsedMs = performance.now() - resetAt;

  assert.equal(result.ready, true);
  assert.equal(result.reason, "analyzed");
  assert.equal(getProjectCalls, 0);
  assert.ok(elapsedMs < 10, `expected <10ms wakeup on project_reset, got ${elapsedMs.toFixed(2)}ms`);
});

test("WS unavailable within wsBarrierMs performs at most 1 fallback getProject request and proceeds at or before analysisDeadlineMs", async () => {
  const coordinator = createLaunchReadinessCoordinator();
  let activeProject: Project = makeProject("p1", [makeMedia("m1", false)]);
  coordinator.setActiveProject("p1");
  // WS never connects

  let getProjectCalls = 0;
  const startedAt = performance.now();

  const result = await coordinator.waitForLaunchReadiness({
    projectId: "p1",
    getProject: () => activeProject,
    fetchProject: async () => {
      getProjectCalls += 1;
      // Still unanalyzed on fallback check
      return makeProject("p1", [makeMedia("m1", false)]);
    },
    onProjectFetched: (p) => {
      activeProject = p;
    },
    wsBarrierMs: 40,
    analysisDeadlineMs: 110,
  });

  const elapsedMs = performance.now() - startedAt;

  assert.equal(result.ready, true);
  assert.equal(result.reason, "deadline");
  assert.equal(result.fallbackFetches, 1);
  assert.equal(getProjectCalls, 1, "must perform at most 1 fallback getProject request");
  assert.ok(elapsedMs >= 95, `expected wait until deadline, got ${elapsedMs.toFixed(1)}ms`);
  assert.ok(elapsedMs < 250, `expected completion near deadline, got ${elapsedMs.toFixed(1)}ms`);
});

test("WS opening after launch start performs at most 1 fallback getProject to cover pre-onopen events and ignores stale fallback if WS finishes first", async () => {
  const coordinator = createLaunchReadinessCoordinator();
  let activeProject: Project = makeProject("p1", [makeMedia("m1", false)]);
  coordinator.setActiveProject("p1");

  let getProjectCalls = 0;
  let resolveFallback!: (project: Project) => void;

  const waitPromise = coordinator.waitForLaunchReadiness({
    projectId: "p1",
    getProject: () => activeProject,
    fetchProject: () => {
      getProjectCalls += 1;
      return new Promise<Project>((resolve) => {
        resolveFallback = resolve;
      });
    },
    onProjectFetched: (p) => {
      activeProject = p;
    },
    wsBarrierMs: 100,
    analysisDeadlineMs: 300,
  });

  // WS connects 15ms after launch start -> triggers 1 fallback getProject check
  await new Promise((r) => setTimeout(r, 15));
  coordinator.setWsConnected("p1", true);
  assert.equal(getProjectCalls, 1);

  // While fallback HTTP is still in flight, WS delivers media_analyzed
  activeProject = makeProject("p1", [makeMedia("m1", true)]);
  coordinator.notifyProjectUpdated("p1");

  const result = await waitPromise;
  assert.equal(result.ready, true);
  assert.equal(result.reason, "analyzed");
  assert.equal(getProjectCalls, 1);

  // Stale fallback HTTP resolves later with analyzed:false — must not overwrite activeProject
  resolveFallback(makeProject("p1", [makeMedia("m1", false)]));
  await Promise.resolve();
  assert.equal(activeProject.media_pool[0].intelligence.analyzed, true);
});

test("switching projects or returning to chat aborts the waiter immediately and never invokes startSwarmRun for the previous project", async () => {
  const coordinator = createLaunchReadinessCoordinator();
  let activeProjectId: string | null = "p1";
  let activeProject: Project | null = makeProject("p1", [makeMedia("m1", false)]);
  coordinator.setActiveProject("p1");
  coordinator.setWsConnected("p1", true);

  let swarmStartedFor: string | null = null;

  const launchPromise = (async () => {
    const result = await coordinator.waitForLaunchReadiness({
      projectId: "p1",
      getProject: () => activeProject,
      fetchProject: async () => activeProject!,
      onProjectFetched: (p) => {
        activeProject = p;
      },
      isProjectActive: () => activeProjectId === "p1",
      wsBarrierMs: 1500,
      analysisDeadlineMs: 3500,
    });
    if (result.ready && activeProjectId === "p1") {
      swarmStartedFor = "p1";
    }
    return result;
  })();

  await new Promise((r) => setTimeout(r, 15));
  const abortAt = performance.now();
  // User returns to chat (or switches to p2)
  activeProjectId = null;
  activeProject = null;
  coordinator.setActiveProject(null);

  const result = await launchPromise;
  const abortLatencyMs = performance.now() - abortAt;

  assert.equal(result.ready, false);
  assert.equal(result.reason, "aborted");
  assert.equal(swarmStartedFor, null, "must never invoke startSwarmRun after abort");
  assert.ok(abortLatencyMs < 15, `expected immediate abort, got ${abortLatencyMs.toFixed(2)}ms`);
});

test("benchmark: eliminates up to 10 getProject polls and cuts post-analysis tail latency by >95%", async () => {
  // Legacy polling loop baseline (350ms interval across 3500ms = 10 polls; event at 10ms waits 340ms)
  const legacyMaxPolls = Math.floor(3500 / 350);
  const legacyTailLatencyMs = 350;

  const coordinator = createLaunchReadinessCoordinator();
  let activeProject: Project = makeProject("bench-proj", [makeMedia("m1", false)]);
  coordinator.setActiveProject("bench-proj");
  coordinator.setWsConnected("bench-proj", true);

  let getProjectCalls = 0;
  let eventSentAt = 0;

  const waitPromise = coordinator.waitForLaunchReadiness({
    projectId: "bench-proj",
    getProject: () => activeProject,
    fetchProject: async () => {
      getProjectCalls += 1;
      return activeProject;
    },
    onProjectFetched: (p) => {
      activeProject = p;
    },
  });

  await new Promise((r) => setTimeout(r, 20));
  activeProject = makeProject("bench-proj", [makeMedia("m1", true)]);
  eventSentAt = performance.now();
  coordinator.notifyProjectUpdated("bench-proj");

  const result = await waitPromise;
  const actualTailLatencyMs = performance.now() - eventSentAt;

  assert.equal(result.ready, true);
  assert.equal(legacyMaxPolls, 10);
  assert.equal(getProjectCalls, 0);
  assert.ok(
    actualTailLatencyMs < 10 && actualTailLatencyMs < legacyTailLatencyMs * 0.05,
    `expected <10ms tail latency (vs ${legacyTailLatencyMs}ms legacy), got ${actualTailLatencyMs.toFixed(2)}ms`,
  );
});

test("App.tsx regression guard: legacy 120ms WS and 350ms getProject polling loops are replaced by launchReadiness coordinator", () => {
  const appSource = readFileSync(
    new URL("../App.tsx", import.meta.url),
    "utf8",
  );
  assert.equal(
    /setTimeout\(r,\s*350\)/.test(appSource),
    false,
    "Legacy 350ms getProject polling loop must not be reintroduced in App.tsx",
  );
  assert.equal(
    /setTimeout\(r,\s*120\)/.test(appSource),
    false,
    "Legacy 120ms WebSocket polling loop must not be reintroduced in App.tsx",
  );
  assert.match(appSource, /createLaunchReadinessCoordinator/);
  assert.match(appSource, /waitForLaunchReadiness/);
});
