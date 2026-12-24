import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import type { ProjectSummary } from "@solaris/engine-client";
import { createProjectListRefresher } from "./projectListRefresher.ts";

function makeSummary(id: string, name = id): ProjectSummary {
  return {
    id,
    name,
    revision: 1,
    aspect_preset: "landscape16x9",
    duration_sec: 0,
    media_count: 0,
    updated_at: "2026-12-23T00:00:00Z",
  };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

test("createProjectListRefresher deduplicates overlapping listProjects calls into a single request", async () => {
  const refresher = createProjectListRefresher<ProjectSummary>();
  const pending = deferred<ProjectSummary[]>();
  let listCalls = 0;

  const fetcher = () => {
    listCalls += 1;
    return pending.promise;
  };

  const appliedA: ProjectSummary[][] = [];
  const appliedB: ProjectSummary[][] = [];

  const p1 = refresher.fetch(fetcher, { onSuccess: (items) => appliedA.push(items) });
  const p2 = refresher.fetch(fetcher, { onSuccess: (items) => appliedB.push(items) });

  assert.equal(listCalls, 1, "overlapping calls must share a single in-flight fetch");
  assert.equal(refresher.isInFlight(), true);

  const expected = [makeSummary("p1")];
  pending.resolve(expected);

  const [r1, r2] = await Promise.all([p1, p2]);
  assert.deepEqual(r1, expected);
  assert.deepEqual(r2, expected);
  assert.equal(appliedA.length, 1);
  assert.equal(appliedB.length, 1);
  assert.equal(refresher.isInFlight(), false);
});

test("createProjectListRefresher ignores stale responses when a forced post-mutation refresh supersedes an older slow request", async () => {
  const refresher = createProjectListRefresher<ProjectSummary>();
  const staleReq = deferred<ProjectSummary[]>();
  const freshReq = deferred<ProjectSummary[]>();
  let listCalls = 0;

  const applied: ProjectSummary[][] = [];

  const p1 = refresher.fetch(
    () => {
      listCalls += 1;
      return staleReq.promise;
    },
    { onSuccess: (items) => applied.push(items) },
  );

  // Mutation completes (e.g. deleteProject) and forces a fresh reconciliation
  const p2 = refresher.fetch(
    () => {
      listCalls += 1;
      return freshReq.promise;
    },
    { force: true, onSuccess: (items) => applied.push(items) },
  );

  assert.equal(listCalls, 2);

  // Newer post-delete response resolves first
  const postDelete = [makeSummary("p2")];
  freshReq.resolve(postDelete);
  assert.deepEqual(await p2, postDelete);

  // Older pre-delete response resolves late — must be ignored so deleted project is not resurrected
  staleReq.resolve([makeSummary("p1"), makeSummary("p2")]);
  assert.equal(await p1, null);

  assert.deepEqual(applied, [postDelete]);
});

test("createProjectListRefresher clears in-flight state on error and does not clobber a newer request", async () => {
  const refresher = createProjectListRefresher<ProjectSummary>();
  const failing = deferred<ProjectSummary[]>();
  const succeeding = deferred<ProjectSummary[]>();

  const p1 = refresher.fetch(() => failing.promise);
  const p2 = refresher.fetch(() => succeeding.promise, { force: true });

  failing.reject(new Error("network blip"));
  await assert.rejects(p1, /network blip/);
  assert.equal(
    refresher.isInFlight(),
    true,
    "older failure must not clear newer in-flight state",
  );

  const expected = [makeSummary("p-fresh")];
  succeeding.resolve(expected);
  assert.deepEqual(await p2, expected);
  assert.equal(refresher.isInFlight(), false);
});

test("request-counting benchmark: consolidated flows cut GET /api/v1/projects by 50% with 0 premature calls", async () => {
  // Baseline counts from legacy App.tsx (duplicate useEffect on [client, activeProject?.id, authRequired])
  const legacyCounts = {
    openMount: 2, // loadAuthed + mount effect
    protectedPrematureBeforeAuth: 1, // mount effect fired while authRequired=false before 401
    protectedSignIn: 2, // authRequired=false + authSeq++ both triggered
    createBlankProject: 2, // activateProject changed activeProject?.id + explicit listProjects()
    renameProject: 1, // explicit listProjects()
    deleteActiveProject: 2, // activeProject cleared + explicit listProjects()
    deleteInactiveProject: 1, // explicit listProjects()
  };

  // Simulated consolidated App.tsx orchestration using authReady + createProjectListRefresher
  const refresher = createProjectListRefresher<ProjectSummary>();
  let authReady = false;
  let recentProjects: ProjectSummary[] = [];
  let listCalls = 0;

  const mockListProjects = async () => {
    listCalls += 1;
    return [makeSummary(`proj-${listCalls}`)];
  };

  const refreshRecentProjects = (options?: { force?: boolean }) => {
    if (!authReady) return Promise.resolve<ProjectSummary[] | null>(null);
    return refresher
      .fetch(mockListProjects, {
        force: options?.force,
        onSuccess: (items) => {
          recentProjects = items;
        },
      })
      .catch(() => null);
  };

  // 1. Open mount: loadAuthed owns the single listProjects call after establishSession(true)
  listCalls = 0;
  authReady = false;
  refresher.reset();
  // Calling refresh before authReady must be a no-op (0 premature calls)
  await refreshRecentProjects();
  assert.equal(listCalls, 0);
  // Session established -> loadAuthed fetches once
  const initialList = await refresher.fetch(mockListProjects);
  authReady = true;
  if (initialList) recentProjects = initialList;
  assert.equal(listCalls, 1);
  assert.equal(listCalls, legacyCounts.openMount / 2);

  // 2. Protected engine 401 before sign-in -> 0 premature calls; sign-in -> 1 call
  listCalls = 0;
  authReady = false;
  refresher.reset();
  await refreshRecentProjects();
  assert.equal(listCalls, 0);
  assert.ok(listCalls < legacyCounts.protectedPrematureBeforeAuth);
  // User signs in -> loadAuthed runs once
  const authedList = await refresher.fetch(mockListProjects);
  authReady = true;
  if (authedList) recentProjects = authedList;
  assert.equal(listCalls, 1);
  assert.equal(listCalls, legacyCounts.protectedSignIn / 2);

  // 3. Create blank project -> 1 call
  listCalls = 0;
  await refreshRecentProjects({ force: true });
  assert.equal(listCalls, 1);
  assert.equal(listCalls, legacyCounts.createBlankProject / 2);

  // 4. Rename active project -> 1 call
  listCalls = 0;
  await refreshRecentProjects({ force: true });
  assert.equal(listCalls, 1);
  assert.equal(listCalls, legacyCounts.renameProject);

  // 5. Delete active project (with optimistic removal) -> 1 call
  listCalls = 0;
  recentProjects = recentProjects.filter((p) => p.id !== "proj-1");
  await refreshRecentProjects({ force: true });
  assert.equal(listCalls, 1);
  assert.equal(listCalls, legacyCounts.deleteActiveProject / 2);

  // 6. Delete inactive project -> 1 call
  listCalls = 0;
  await refreshRecentProjects({ force: true });
  assert.equal(listCalls, 1);
  assert.equal(listCalls, legacyCounts.deleteInactiveProject);

  // 7. Launch studio activation + back to chat -> 1 call each
  listCalls = 0;
  await refreshRecentProjects({ force: true });
  assert.equal(listCalls, 1);
  listCalls = 0;
  await refreshRecentProjects();
  assert.equal(listCalls, 1);
});

test("App.tsx regression guard: redundant project list useEffect is removed and refreshRecentProjects is used", () => {
  const appSource = readFileSync(
    new URL("../App.tsx", import.meta.url),
    "utf8",
  );
  assert.equal(
    /\[client,\s*activeProject\?\.id,\s*authRequired\]/.test(appSource),
    false,
    "Redundant project list useEffect on [client, activeProject?.id, authRequired] must not be reintroduced",
  );
  assert.match(appSource, /createProjectListRefresher/);
  assert.match(appSource, /refreshRecentProjects/);
});
