import { useEffect, useRef, useState } from "react";
import type { AgentRole } from "@solaris/engine-client";
import type { LightweightStudioEvent } from "../../lib/projectDelta";
import {
  useStudioEvents,
  type StudioEventStore,
} from "../../lib/studioEventStore";
import {
  buildParallelGfxIndex,
  createCursorAnchorCache,
  deduplicateBatchCursorUpdates,
  selectChoreographyActorsToResolve,
  type CursorAnchorCache,
} from "../../lib/cursorAnchorCache";
import { isReducedMotionPreferred } from "../../lib/swarmCursorPreference";

export interface ActiveCursorState {
  agentId: string;
  role: AgentRole;
  anchor: string;
  label: string;
  color: string;
  x: number;
  y: number;
  lastUpdated: number;
  lastRealEventAt: number;
}

const ROLE_COLORS: Record<AgentRole, string> = {
  user: "#F7F5EF",
  director: "#F7B733",
  inspector: "#34D399",
  razor: "#60A5FA",
  b_roll: "#38BDF8",
  grade: "#F05A00",
  caps: "#F7B733",
  gfx: "#FB7185",
  mix: "#34D399",
  mcp_external: "#A78BFA",
};

const PARALLEL_GFX_PALETTE = [
  "#FB7185",
  "#F05A00",
  "#F7B733",
  "#38BDF8",
  "#A78BFA",
  "#34D399",
  "#F472B6",
];

function colorForAgent(agentId: string, role: AgentRole): string {
  if (role === "gfx") {
    const match = /-(\d+)$/.exec(agentId);
    if (match) {
      const idx = Math.max(0, Number.parseInt(match[1], 10) - 1);
      return PARALLEL_GFX_PALETTE[idx % PARALLEL_GFX_PALETTE.length];
    }
  }
  return ROLE_COLORS[role] ?? "#F05A00";
}

const CHOREOGRAPHY_ACTORS: Array<{
  agentId: string;
  role: AgentRole;
  anchors: string[];
  xBias: number;
  label: string;
}> = [
  { agentId: "razor-01", role: "razor", anchors: ["timeline.track.v1"], xBias: 0.22, label: "trimming breath" },
  { agentId: "caps-01", role: "caps", anchors: ["timeline.track.t1", "captions.inspector"], xBias: 0.36, label: "syncing captions" },
  { agentId: "grade-01", role: "grade", anchors: ["color.inspector", "scopes.panel"], xBias: 0.42, label: "balancing grade" },
  { agentId: "gfx-01", role: "gfx", anchors: ["timeline.track.g1", "timeline.track.t2"], xBias: 0.48, label: "crafting motion" },
  { agentId: "inspector-01", role: "inspector", anchors: ["program.stage", "timeline.track.g1"], xBias: 0.56, label: "inspecting QA 80+" },
  { agentId: "broll-01", role: "b_roll", anchors: ["timeline.track.v2", "media.pool"], xBias: 0.62, label: "syncing insert" },
  { agentId: "mix-01", role: "mix", anchors: ["timeline.track.a2", "audio.mixer"], xBias: 0.72, label: "ducking -18 dB" },
];

interface SwarmCursorLayerProps {
  enabled: boolean;
  swarmActive?: boolean;
  activeRoles?: AgentRole[];
  studioEventStore: StudioEventStore;
  totalDurationSec?: number;
}

const CURSOR_IDLE_TTL_MS = 5200;

function usePrefersReducedMotion(): boolean {
  const [prefersReducedMotion, setPrefersReducedMotion] = useState<boolean>(
    () => isReducedMotionPreferred(),
  );

  useEffect(() => {
    if (
      typeof window === "undefined" ||
      typeof window.matchMedia !== "function"
    ) {
      return;
    }
    const mediaQuery = window.matchMedia("(prefers-reduced-motion: reduce)");
    setPrefersReducedMotion(mediaQuery.matches);

    const handleChange = (event: MediaQueryListEvent) => {
      setPrefersReducedMotion(event.matches);
    };

    mediaQuery.addEventListener("change", handleChange);
    return () => mediaQuery.removeEventListener("change", handleChange);
  }, []);

  return prefersReducedMotion;
}

export function SwarmCursorLayer({
  enabled,
  swarmActive = false,
  activeRoles = [],
  studioEventStore,
  totalDurationSec = 24,
}: SwarmCursorLayerProps) {
  if (!enabled) return null;
  return (
    <SwarmCursorLayerActive
      swarmActive={swarmActive}
      activeRoles={activeRoles}
      studioEventStore={studioEventStore}
      totalDurationSec={totalDurationSec}
    />
  );
}

interface SwarmCursorLayerActiveProps {
  swarmActive: boolean;
  activeRoles: AgentRole[];
  studioEventStore: StudioEventStore;
  totalDurationSec: number;
}

function SwarmCursorLayerActive({
  swarmActive,
  activeRoles,
  studioEventStore,
  totalDurationSec,
}: SwarmCursorLayerActiveProps) {
  const prefersReducedMotion = usePrefersReducedMotion();
  const events = useStudioEvents(studioEventStore);
  const [cursors, setCursors] = useState<Record<string, ActiveCursorState>>({});
  const cursorsRef = useRef<Record<string, ActiveCursorState>>(cursors);
  cursorsRef.current = cursors;
  const totalDurationSecRef = useRef(totalDurationSec);
  totalDurationSecRef.current = totalDurationSec;
  const lastProcessedEventRef = useRef<LightweightStudioEvent | null>(null);
  const anchorCacheRef = useRef<CursorAnchorCache | null>(null);

  useEffect(() => {
    const cache = createCursorAnchorCache({
      onGeometryRefresh: () => {
        const snapshot = cursorsRef.current;
        const entries = Object.entries(snapshot);
        if (entries.length === 0) return;

        const duration = totalDurationSecRef.current;
        const realigned: Record<string, { x: number; y: number }> = {};
        let hasUpdates = false;
        for (const [id, cur] of entries) {
          const actorBias =
            CHOREOGRAPHY_ACTORS.find((a) => a.role === cur.role)?.xBias ?? 0.5;
          const coords = cache.resolveAnchorCoordinates(cur.anchor, actorBias, duration, false);
          if (!coords) continue;
          if (Math.round(coords.x) !== Math.round(cur.x) || Math.round(coords.y) !== Math.round(cur.y)) {
            realigned[id] = coords;
            hasUpdates = true;
          }
        }
        if (!hasUpdates) return;

        setCursors((prev) => {
          let changed = false;
          const next = { ...prev };
          for (const [id, coords] of Object.entries(realigned)) {
            const cur = prev[id];
            if (!cur) continue;
            next[id] = { ...cur, x: coords.x, y: coords.y };
            changed = true;
          }
          return changed ? next : prev;
        });
      },
    });
    anchorCacheRef.current = cache;
    return () => {
      cache.dispose();
      if (anchorCacheRef.current === cache) {
        anchorCacheRef.current = null;
      }
    };
  }, []);

  // Drain EVERY newly arrived op_committed & cursor_pulse event in the batch so all
  // parallel micro-agents update simultaneously instead of dropping sibling events.
  useEffect(() => {
    if (events.length === 0) {
      lastProcessedEventRef.current = null;
      setCursors((prev) => (Object.keys(prev).length === 0 ? prev : {}));
      return;
    }

    const lastSeen = lastProcessedEventRef.current;
    let newEvents: LightweightStudioEvent[];
    if (lastSeen === null) {
      newEvents = events.slice(-24);
    } else {
      let foundIdx = -1;
      for (let i = events.length - 1; i >= 0; i--) {
        if (events[i] === lastSeen) {
          foundIdx = i;
          break;
        }
      }
      newEvents = foundIdx >= 0 ? events.slice(foundIdx + 1) : events.slice(-24);
    }
    lastProcessedEventRef.current = events[events.length - 1] ?? null;
    if (newEvents.length === 0) return;

    const now = Date.now();
    const batchUpdates: Array<{
      agentId: string;
      role: AgentRole;
      anchor: string;
      label: string;
      isCommit: boolean;
    }> = [];

    let pendingSeekUpdate: {
      agentId: string;
      role: AgentRole;
      anchor: string;
      label: string;
      isCommit: boolean;
    } | null = null;
    for (let i = 0; i < newEvents.length; i++) {
      const ev = newEvents[i];
      const ts = Date.parse(ev.timestamp);
      if (Number.isFinite(ts) && now - ts > CURSOR_IDLE_TTL_MS) continue;
      if (ev.event === "op_committed" && ev.role !== "user") {
        // Parallel scene micro-agents (gfx-01..07) commit through the shared "gfx-swarm" lock ID
        // and emit their own per-agent cursor_pulse with exact @sec coordinates; skip the lock alias.
        if (ev.agent_id === "gfx-swarm") continue;
        batchUpdates.push({
          agentId: ev.agent_id,
          role: ev.role,
          anchor: ev.ui_anchor,
          label: ev.summary.slice(0, 26),
          isCommit: true,
        });
      } else if (ev.event === "cursor_pulse" && ev.role !== "user") {
        batchUpdates.push({
          agentId: ev.agent_id,
          role: ev.role,
          anchor: ev.ui_anchor,
          label: ev.label.slice(0, 26),
          isCommit: ev.label.startsWith("placed "),
        });
      } else if (ev.event === "playhead_seek" && ev.role !== "user") {
        pendingSeekUpdate = {
          agentId: ev.agent_id,
          role: ev.role,
          anchor: "program.stage",
          label: `inspecting ${ev.time_sec.toFixed(1)}s`,
          isCommit: false,
        };
      }
    }
    if (batchUpdates.length === 0 && pendingSeekUpdate) {
      batchUpdates.push(pendingSeekUpdate);
    }

    if (batchUpdates.length === 0) return;

    const anchorCache = anchorCacheRef.current;
    if (!anchorCache) return;

    const deduplicatedUpdates = deduplicateBatchCursorUpdates(batchUpdates);
    const resolvedUpdates: ActiveCursorState[] = [];
    for (const upd of deduplicatedUpdates) {
      const actorBias =
        CHOREOGRAPHY_ACTORS.find((a) => a.role === upd.role)?.xBias ?? 0.5;
      // Add subtle live work micro-motion on streaming pulses while snapping accurately on commits
      const coords = anchorCache.resolveAnchorCoordinates(
        upd.anchor,
        actorBias,
        totalDurationSec,
        !upd.isCommit && !prefersReducedMotion,
      );
      if (!coords) continue;
      resolvedUpdates.push({
        agentId: upd.agentId,
        role: upd.role,
        anchor: upd.anchor,
        label: upd.label,
        color: colorForAgent(upd.agentId, upd.role),
        x: coords.x,
        y: coords.y,
        lastUpdated: now,
        lastRealEventAt: now,
      });
    }

    if (resolvedUpdates.length === 0) return;

    setCursors((prev) => {
      const next = { ...prev };
      for (const item of resolvedUpdates) {
        next[item.agentId] = item;
      }
      return next;
    });
  }, [events, totalDurationSec, prefersReducedMotion]);

  const activeRolesKey = activeRoles.join(",");

  // High-responsiveness scanning micro-motions during real Swarm LLM streaming gaps
  useEffect(() => {
    if (!swarmActive || prefersReducedMotion) return;

    const roleList = activeRolesKey ? (activeRolesKey.split(",") as AgentRole[]) : [];

    const tick = () => {
      const now = Date.now();
      const matchedActors =
        roleList.length > 0
          ? CHOREOGRAPHY_ACTORS.filter((a) => roleList.includes(a.role))
          : [];
      const targetActors =
        matchedActors.length > 0
          ? matchedActors
          : [
              {
                agentId: "director-01",
                role: "director" as AgentRole,
                anchors: ["media.pool", "timeline"],
                xBias: 0.45,
                label: "orchestrating",
              },
            ];

      // Resolve DOM coordinates outside setCursors so state updaters remain pure in React StrictMode
      const anchorCache = anchorCacheRef.current;
      if (!anchorCache) return;

      const snapshot = cursorsRef.current;
      const driftPatches: Record<string, { x: number; y: number }> = {};
      const driftedAgentIds = new Set<string>();
      for (const [id, cur] of Object.entries(snapshot)) {
        if (now - cur.lastUpdated >= 520 && now - cur.lastRealEventAt < CURSOR_IDLE_TTL_MS) {
          const coords = anchorCache.resolveAnchorCoordinates(cur.anchor, 0.5, totalDurationSec, true);
          if (coords) {
            driftPatches[id] = coords;
            driftedAgentIds.add(id);
          }
        }
      }

      const actorsToResolve = selectChoreographyActorsToResolve(
        targetActors,
        snapshot,
        driftedAgentIds,
        now,
        520,
      );

      const resolvedActors: Array<{
        agentId: string;
        role: AgentRole;
        anchor: string;
        label: string;
        color: string;
        x: number;
        y: number;
      }> = [];
      for (const actor of actorsToResolve) {
        const anchor = actor.anchors[Math.floor(Math.random() * actor.anchors.length)];
        const coords = anchorCache.resolveAnchorCoordinates(anchor, actor.xBias, totalDurationSec, true);
        if (!coords) continue;
        resolvedActors.push({
          agentId: actor.agentId,
          role: actor.role,
          anchor,
          label: actor.label,
          color: colorForAgent(actor.agentId, actor.role),
          x: coords.x,
          y: coords.y,
        });
      }

      if (driftedAgentIds.size === 0 && resolvedActors.length === 0) return;

      setCursors((prev) => {
        const next: Record<string, ActiveCursorState> = { ...prev };
        // Gently drift live parallel micro-agents (e.g. gfx-02..07) without extending lastRealEventAt
        for (const [id, coords] of Object.entries(driftPatches)) {
          const cur = prev[id];
          if (
            cur &&
            now - cur.lastUpdated >= 520 &&
            now - cur.lastRealEventAt < CURSOR_IDLE_TTL_MS
          ) {
            next[id] = {
              ...cur,
              x: coords.x,
              y: coords.y,
              lastUpdated: now,
            };
          }
        }
        const gfxIndex = buildParallelGfxIndex(next);
        for (const actor of resolvedActors) {
          // If parallel scene micro-agents (gfx-02+) are already live, don't duplicate a synthetic gfx-01
          if (actor.role === "gfx" && gfxIndex.hasParallelGfxFor(actor.agentId)) {
            continue;
          }
          const existing = next[actor.agentId];
          if (existing && now - existing.lastUpdated < 520) continue;
          next[actor.agentId] = {
            agentId: actor.agentId,
            role: actor.role,
            anchor: actor.anchor,
            label: existing?.label ?? actor.label,
            color: actor.color,
            x: actor.x,
            y: actor.y,
            lastUpdated: now,
            lastRealEventAt: now,
          };
        }
        return next;
      });
    };

    const initial = setTimeout(tick, 80);
    const interval = setInterval(tick, 450);
    return () => {
      clearTimeout(initial);
      clearInterval(interval);
    };
  }, [swarmActive, activeRolesKey, totalDurationSec, prefersReducedMotion]);

  const hasActiveCursors = Object.keys(cursors).length > 0;

  // Expire idle cursors cleanly after inactivity (tracked via lastRealEventAt)
  useEffect(() => {
    if (!hasActiveCursors) return;
    const timer = setInterval(() => {
      const now = Date.now();
      setCursors((prev) => {
        let changed = false;
        const next: Record<string, ActiveCursorState> = {};
        for (const [id, c] of Object.entries(prev)) {
          if (now - c.lastRealEventAt <= CURSOR_IDLE_TTL_MS) {
            next[id] = c;
          } else {
            changed = true;
          }
        }
        return changed ? next : prev;
      });
    }, 1200);
    return () => clearInterval(timer);
  }, [hasActiveCursors]);

  return (
    <div
      aria-hidden="true"
      className="pointer-events-none fixed inset-0 z-40 overflow-hidden"
    >
      {Object.values(cursors).map((cursor) => (
        <div
          key={cursor.agentId}
          className="swarm-cursor absolute top-0 left-0 flex items-start gap-1.5"
          style={{
            transform: `translate3d(${Math.round(cursor.x)}px, ${Math.round(cursor.y)}px, 0)`,
          }}
        >
          <svg
            width="15"
            height="18"
            viewBox="0 0 15 18"
            fill="none"
            className="drop-shadow-[0_2px_6px_rgba(0,0,0,0.85)]"
          >
            <path
              d="M1.5 1.5L13.5 8.5L7.5 10.2L5.2 16.2L1.5 1.5Z"
              fill={cursor.color}
              stroke="#080404"
              strokeWidth="1.4"
              strokeLinejoin="round"
            />
          </svg>
          <div
            className="mt-2.5 flex items-center gap-1.5 rounded-full border border-void/70 px-2 py-0.5 text-2xs font-semibold tracking-tight text-void shadow-lg"
            style={{ backgroundColor: cursor.color }}
          >
            <span>{cursor.agentId}</span>
            <span className="max-w-[110px] truncate font-normal opacity-80">
              {cursor.label}
            </span>
          </div>
        </div>
      ))}
    </div>
  );
}
