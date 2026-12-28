import { describe, it, mock } from "node:test";
import assert from "node:assert/strict";
import { MAX_BRAND_LUT_CACHE_ENTRIES, SolarisEngineClient } from "./client.ts";
import type { BrandPlaybook, ParsedCubeLut } from "./types.ts";

class FakeWebSocket {
  static instances: FakeWebSocket[] = [];
  readonly url: string;
  readonly protocols?: string | string[];
  onopen: ((ev?: unknown) => void) | null = null;
  onmessage: ((ev: { data: string }) => void) | null = null;
  onclose: ((ev?: unknown) => void) | null = null;
  onerror: ((ev?: unknown) => void) | null = null;
  closed = false;

  constructor(url: string, protocols?: string | string[]) {
    this.url = url;
    this.protocols = protocols;
    FakeWebSocket.instances.push(this);
  }

  close() {
    this.closed = true;
    this.onclose?.();
  }

  emitOpen() {
    this.onopen?.();
  }

  emitMessage(data: unknown) {
    this.onmessage?.({ data: JSON.stringify(data) });
  }

  emitClose() {
    this.onclose?.();
  }
}

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "Content-Type": "application/json" },
  });
}

describe("SolarisEngineClient", () => {
  it("refreshes revoked mediaTicket on WS handshake failure (Bug #1)", async () => {
    const origFetch = globalThis.fetch;
    const origWs = globalThis.WebSocket;
    FakeWebSocket.instances = [];

    let ticketCounter = 0;
    const sessionCalls: number[] = [];
    globalThis.fetch = (async (input: string | URL | Request, init?: RequestInit) => {
      const url = String(input);
      if (url.endsWith("/api/v1/auth/session") && init?.method === "POST") {
        ticketCounter += 1;
        sessionCalls.push(ticketCounter);
        return jsonResponse({
          media_ticket: `ticket-${ticketCounter}`,
          expires_in_sec: 1800,
        });
      }
      return jsonResponse({}, 404);
    }) as typeof fetch;

    globalThis.WebSocket = FakeWebSocket as unknown as typeof WebSocket;

    const scheduledTimers: Array<() => void> = [];
    const origSetTimeout = globalThis.setTimeout;
    const origClearTimeout = globalThis.clearTimeout;
    const flush = () => new Promise<void>((resolve) => origSetTimeout(resolve, 10));
    let nextTimerId = 1;
    const activeTimers = new Map<number, () => void>();
    globalThis.setTimeout = ((fn: (...args: unknown[]) => void) => {
      const id = nextTimerId++;
      const cb = () => {
        if (activeTimers.delete(id)) {
          fn();
        }
      };
      activeTimers.set(id, cb);
      scheduledTimers.push(cb);
      return id as unknown as ReturnType<typeof setTimeout>;
    }) as typeof setTimeout;
    globalThis.clearTimeout = ((id: ReturnType<typeof setTimeout>) => {
      activeTimers.delete(id as unknown as number);
    }) as typeof clearTimeout;

    const client = new SolarisEngineClient({
      baseUrl: "http://127.0.0.1:41731",
      authToken: "secret-token",
    });

    try {
      await client.establishSession(true);
      assert.equal(sessionCalls.length, 1);

      const unsubscribe = client.subscribeEvents("proj-1", () => {});
      await flush();

      // First WS attempt uses ticket-1 and opens cleanly
      assert.equal(FakeWebSocket.instances.length, 1);
      assert.deepEqual(FakeWebSocket.instances[0].protocols, [
        "solaris.v1",
        "solaris.ticket.ticket-1",
      ]);
      FakeWebSocket.instances[0].emitOpen();

      // Server restarts: connection drops
      FakeWebSocket.instances[0].emitClose();

      // Trigger reconnect timer (second WS attempt fails handshake before onopen)
      const reconnect1 = scheduledTimers.pop();
      assert.ok(reconnect1);
      reconnect1();
      await flush();

      assert.equal(FakeWebSocket.instances.length, 2);
      assert.deepEqual(FakeWebSocket.instances[1].protocols, [
        "solaris.v1",
        "solaris.ticket.ticket-1",
      ]);
      // Handshake fails (401) -> onclose without onopen
      FakeWebSocket.instances[1].emitClose();

      // Trigger next reconnect timer -> must force establishSession(true) for ticket-2
      const reconnect2 = scheduledTimers.pop();
      assert.ok(reconnect2);
      reconnect2();
      await flush();

      assert.equal(sessionCalls.length, 2);
      assert.equal(FakeWebSocket.instances.length, 3);
      assert.deepEqual(FakeWebSocket.instances[2].protocols, [
        "solaris.v1",
        "solaris.ticket.ticket-2",
      ]);

      unsubscribe();
    } finally {
      client.dispose();
      globalThis.fetch = origFetch;
      globalThis.WebSocket = origWs;
      globalThis.setTimeout = origSetTimeout;
      globalThis.clearTimeout = origClearTimeout;
    }
  });

  it("does not fire onStatusChange(false) or onEvent after unsubscribe (Bug #5)", async () => {
    const origWs = globalThis.WebSocket;
    FakeWebSocket.instances = [];
    globalThis.WebSocket = FakeWebSocket as unknown as typeof WebSocket;

    const client = new SolarisEngineClient({ baseUrl: "http://127.0.0.1:41731" });
    const statuses: boolean[] = [];
    const events: unknown[] = [];

    try {
      const unsubscribe = client.subscribeEvents(
        "proj-1",
        (ev) => events.push(ev),
        (connected) => statuses.push(connected),
      );
      await Promise.resolve();

      const ws = FakeWebSocket.instances[0];
      assert.ok(ws);
      ws.emitOpen();
      assert.deepEqual(statuses, [true]);

      // Unsubscribe nulls handlers and closes WS; must NOT fire onStatusChange(false)
      unsubscribe();
      assert.equal(ws.closed, true);
      assert.equal(ws.onopen, null);
      assert.equal(ws.onmessage, null);
      assert.equal(ws.onclose, null);
      assert.equal(ws.onerror, null);

      // Even if a late event/close were somehow invoked, callbacks stay silent
      ws.emitMessage({ event_id: "1", project_id: "proj-1", payload: { event: "project_reset" } });
      ws.emitClose();
      assert.deepEqual(statuses, [true]);
      assert.deepEqual(events, []);
    } finally {
      client.dispose();
      globalThis.WebSocket = origWs;
    }
  });

  it("reschedules session refresh with bounded backoff and respects signOut/dispose epoch (Bug #6)", async () => {
    const origFetch = globalThis.fetch;
    const origSetTimeout = globalThis.setTimeout;
    const origClearTimeout = globalThis.clearTimeout;
    const flush = () => new Promise<void>((resolve) => origSetTimeout(resolve, 10));

    const timers: Array<{ id: number; delay: number; fn: () => void }> = [];
    let nextTimerId = 1;
    globalThis.setTimeout = ((fn: () => void, delay?: number) => {
      const id = nextTimerId++;
      timers.push({ id, delay: delay ?? 0, fn });
      return id as unknown as ReturnType<typeof setTimeout>;
    }) as typeof setTimeout;
    globalThis.clearTimeout = ((id: ReturnType<typeof setTimeout>) => {
      const idx = timers.findIndex((t) => t.id === (id as unknown as number));
      if (idx >= 0) timers.splice(idx, 1);
    }) as typeof clearTimeout;

    let callNum = 0;
    let resolveDelayedSession: ((res: Response) => void) | null = null;
    globalThis.fetch = (async (input: string | URL | Request, init?: RequestInit) => {
      const url = String(input);
      if (url.endsWith("/api/v1/auth/session") && init?.method === "POST") {
        callNum += 1;
        if (callNum === 1) {
          return jsonResponse({ media_ticket: "t1", expires_in_sec: 120 });
        }
        if (callNum === 2 || callNum === 3) {
          throw new Error("transient network error");
        }
        if (callNum === 4) {
          return jsonResponse({ media_ticket: "t2", expires_in_sec: 120 });
        }
        return new Promise<Response>((resolve) => {
          resolveDelayedSession = resolve;
        });
      }
      if (url.endsWith("/api/v1/auth/session") && init?.method === "DELETE") {
        return new Response(null, { status: 204 });
      }
      return jsonResponse({}, 404);
    }) as typeof fetch;

    const client = new SolarisEngineClient({
      baseUrl: "http://127.0.0.1:41731",
      authToken: "tok",
    });

    try {
      // Initial session succeeds and schedules refresh at 90_000ms (120s * 0.75)
      await client.establishSession(true);
      assert.equal(timers.length, 1);
      assert.equal(timers[0].delay, 90_000);

      // Scheduled refresh fails -> retries after 5_000ms
      const t1 = timers.shift()!;
      t1.fn();
      await flush();
      assert.equal(timers.length, 1);
      assert.equal(timers[0].delay, 5_000);

      // Second refresh fails -> retries after 10_000ms (exponential backoff)
      const t2 = timers.shift()!;
      t2.fn();
      await flush();
      assert.equal(timers.length, 1);
      assert.equal(timers[0].delay, 10_000);

      // Third refresh succeeds -> schedules normal 90_000ms refresh again
      const t3 = timers.shift()!;
      t3.fn();
      await flush();
      assert.equal(timers.length, 1);
      assert.equal(timers[0].delay, 90_000);
      assert.match(client.getMediaStreamUrl("p1", "m1"), /ticket=t2/);

      // Start an in-flight establishSession, then call dispose() before it resolves
      const inFlight = client.establishSession(true);
      client.dispose();
      assert.equal(timers.length, 0);

      assert.ok(resolveDelayedSession);
      (resolveDelayedSession as (res: Response) => void)(
        jsonResponse({ media_ticket: "stale-ticket", expires_in_sec: 120 }),
      );
      await inFlight;

      // Stale response must NOT schedule a timer or overwrite ticket
      assert.equal(timers.length, 0);
      assert.doesNotMatch(client.getMediaStreamUrl("p1", "m1"), /stale-ticket/);
    } finally {
      client.dispose();
      globalThis.fetch = origFetch;
      globalThis.setTimeout = origSetTimeout;
      globalThis.clearTimeout = origClearTimeout;
    }
  });

  it("sends Authorization header on DELETE /api/v1/auth/session before clearing local state (Bug #7)", async () => {
    const origFetch = globalThis.fetch;
    let capturedAuthHeader: string | undefined;
    let deleteCount = 0;

    globalThis.fetch = (async (input: string | URL | Request, init?: RequestInit) => {
      const url = String(input);
      const headers = (init?.headers ?? {}) as Record<string, string>;
      if (url.endsWith("/api/v1/auth/session") && init?.method === "POST") {
        return jsonResponse({ media_ticket: "ticket-abc", expires_in_sec: 1800 });
      }
      if (url.endsWith("/api/v1/auth/session") && init?.method === "DELETE") {
        deleteCount += 1;
        capturedAuthHeader = headers["Authorization"];
        return new Response(null, { status: 204 });
      }
      return jsonResponse({}, 404);
    }) as typeof fetch;

    const client = new SolarisEngineClient({
      baseUrl: "http://127.0.0.1:41731",
      authToken: "desktop-bearer-token",
    });

    const onTicketChange = mock.fn();
    client.onTicketChange(onTicketChange);

    try {
      await client.establishSession(true);
      assert.match(client.getMediaStreamUrl("p1", "m1"), /ticket=ticket-abc/);

      await client.signOut();
      assert.equal(deleteCount, 1);
      assert.equal(capturedAuthHeader, "Bearer desktop-bearer-token");
      assert.doesNotMatch(client.getMediaStreamUrl("p1", "m1"), /ticket=/);
      assert.equal(onTicketChange.mock.calls.length, 2);
    } finally {
      client.dispose();
      globalThis.fetch = origFetch;
    }
  });

  it("caches registerGfxSandbox by compact cacheKey and falls back to hashGfxHtml when omitted", async () => {
    const origFetch = globalThis.fetch;
    let postCount = 0;

    globalThis.fetch = (async (input: string | URL | Request, init?: RequestInit) => {
      const url = String(input);
      if (url.endsWith("/api/v1/gfx/sandbox") && init?.method === "POST") {
        postCount += 1;
        return jsonResponse({
          id: `sb-${postCount}`,
          token: `tok-${postCount}`,
          expires_in_sec: 300,
        });
      }
      return jsonResponse({}, 404);
    }) as typeof fetch;

    const client = new SolarisEngineClient({ baseUrl: "http://127.0.0.1:41731" });

    try {
      const html1 = `<html><body>${"A".repeat(256_000)}</body></html>`;
      const html2 = `<html><body>${"B".repeat(256_000)}</body></html>`;

      // 1. Register with compact cacheKey -> POST once, then cache hit on repeat
      const url1 = await client.registerGfxSandbox(html1, "compact-key-1");
      assert.equal(postCount, 1);
      assert.equal(url1, "http://127.0.0.1:41731/api/v1/gfx/sandbox/sb-1?token=tok-1");

      const url1Repeat = await client.registerGfxSandbox(html1, "compact-key-1");
      assert.equal(postCount, 1);
      assert.equal(url1Repeat, url1);

      // 2. Different HTML with same cacheKey still detects mismatch and re-registers safely
      const url1Changed = await client.registerGfxSandbox(html2, "compact-key-1");
      assert.equal(postCount, 2);
      assert.equal(url1Changed, "http://127.0.0.1:41731/api/v1/gfx/sandbox/sb-2?token=tok-2");

      // 3. Fallback when cacheKey is omitted still deduplicates via compact hashGfxHtml
      const urlFallback1 = await client.registerGfxSandbox(html1);
      const urlFallback2 = await client.registerGfxSandbox(html1);
      assert.equal(postCount, 3);
      assert.equal(urlFallback1, urlFallback2);

      // 4. Verify internal gfxSandboxCache keys are compact (never raw multi-KB HTML)
      const cacheMap = (client as unknown as { gfxSandboxCache: Map<string, unknown> })
        .gfxSandboxCache;
      assert.ok(cacheMap.size >= 2);
      for (const key of cacheMap.keys()) {
        assert.ok(key.length < 128, `Expected compact cache key, got length ${key.length}`);
        assert.ok(!key.includes("<html>"), "Cache key must not contain raw HTML");
      }
    } finally {
      client.dispose();
      globalThis.fetch = origFetch;
    }
  });

  it("caches getBrandLut across repeated and concurrent calls with stable object identity and does not cache failures", async () => {
    const origFetch = globalThis.fetch;
    let lutFetchCount = 0;
    let shouldFail = true;
    let releaseFirstSuccess: ((res: Response) => void) | null = null;

    const makeLut = (title: string): ParsedCubeLut => ({
      title,
      size: 2,
      domain_min: [0, 0, 0],
      domain_max: [1, 1, 1],
      data: new Array(2 * 2 * 2 * 3).fill(0.5),
    });

    globalThis.fetch = (async (input: string | URL | Request) => {
      const url = String(input);
      if (url.endsWith("/api/v1/brands/brand-1/lut")) {
        lutFetchCount += 1;
        if (shouldFail) {
          shouldFail = false;
          return jsonResponse({ error: "temporary outage" }, 503);
        }
        return new Promise<Response>((resolve) => {
          releaseFirstSuccess = resolve;
        });
      }
      return jsonResponse({}, 404);
    }) as typeof fetch;

    const client = new SolarisEngineClient({ baseUrl: "http://127.0.0.1:41731" });

    try {
      // 1. Transient failure is not cached
      await assert.rejects(() => client.getBrandLut("brand-1"), /503/);
      assert.equal(lutFetchCount, 1);

      // 2. Concurrent calls share one in-flight HTTP request and resolve to the exact same object reference
      const p1 = client.getBrandLut("brand-1");
      const p2 = client.getBrandLut("brand-1");
      assert.equal(lutFetchCount, 2);
      assert.ok(releaseFirstSuccess);
      (releaseFirstSuccess as (res: Response) => void)(jsonResponse(makeLut("Brand One v1")));

      const [lut1, lut2] = await Promise.all([p1, p2]);
      assert.strictEqual(lut1, lut2);
      assert.equal(lut1.title, "Brand One v1");

      // 3. Subsequent repeated calls hit the cache with zero additional fetches and identical reference
      const lut3 = await client.getBrandLut("brand-1");
      const lut4 = await client.getBrandLut("brand-1");
      assert.equal(lutFetchCount, 2);
      assert.strictEqual(lut3, lut1);
      assert.strictEqual(lut4, lut1);
    } finally {
      client.dispose();
      globalThis.fetch = origFetch;
    }
  });

  it("invalidates cached brand LUTs on saveBrand, uploadBrandMedia, updateBrandMedia, deleteBrandMedia, signIn, signOut, and dispose", async () => {
    const origFetch = globalThis.fetch;
    const lutCallsByBrand = new Map<string, number>();

    const makeBrand = (id: string): BrandPlaybook => ({
      id,
      name: `Brand ${id}`,
      brand_md: "",
      tokens: {
        primary_color: "#000000",
        secondary_color: "#ffffff",
        accent_color: "#ff0000",
        font_family: "Sora",
      },
      default_lut: "lut.cube",
      pacing_rules: "",
      reference_media: [],
      updated_at: new Date().toISOString(),
    });

    globalThis.fetch = (async (input: string | URL | Request, init?: RequestInit) => {
      const url = String(input);
      const method = init?.method ?? "GET";

      const lutMatch = url.match(/\/api\/v1\/brands\/([^/]+)\/lut$/);
      if (lutMatch && method === "GET") {
        const brandId = decodeURIComponent(lutMatch[1]);
        const nextCount = (lutCallsByBrand.get(brandId) ?? 0) + 1;
        lutCallsByBrand.set(brandId, nextCount);
        return jsonResponse({
          title: `${brandId}-v${nextCount}`,
          size: 2,
          domain_min: [0, 0, 0],
          domain_max: [1, 1, 1],
          data: new Array(2 * 2 * 2 * 3).fill(0.25),
        } satisfies ParsedCubeLut);
      }

      if (url.endsWith("/api/v1/brands/brand-a") && method === "PUT") {
        return jsonResponse(makeBrand("brand-a"));
      }
      if (url.endsWith("/api/v1/brands/brand-a/media") && method === "POST") {
        return jsonResponse(makeBrand("brand-a"));
      }
      if (url.endsWith("/api/v1/brands/brand-a/media/asset-1") && method === "PATCH") {
        return jsonResponse(makeBrand("brand-a"));
      }
      if (url.endsWith("/api/v1/brands/brand-a/media/asset-1") && method === "DELETE") {
        return jsonResponse(makeBrand("brand-a"));
      }
      if (url.endsWith("/api/v1/auth/session") && method === "POST") {
        return jsonResponse({ media_ticket: "ticket-1", expires_in_sec: 1800 });
      }
      if (url.endsWith("/api/v1/auth/session") && method === "DELETE") {
        return new Response(null, { status: 204 });
      }

      return jsonResponse({}, 404);
    }) as typeof fetch;

    const client = new SolarisEngineClient({ baseUrl: "http://127.0.0.1:41731" });

    try {
      // Prime both brand-a and brand-b
      const a1 = await client.getBrandLut("brand-a");
      const b1 = await client.getBrandLut("brand-b");
      assert.equal(lutCallsByBrand.get("brand-a"), 1);
      assert.equal(lutCallsByBrand.get("brand-b"), 1);

      // 1. saveBrand invalidates only brand-a
      await client.saveBrand(makeBrand("brand-a"));
      const a2 = await client.getBrandLut("brand-a");
      const b1Again = await client.getBrandLut("brand-b");
      assert.equal(lutCallsByBrand.get("brand-a"), 2);
      assert.equal(lutCallsByBrand.get("brand-b"), 1);
      assert.notStrictEqual(a2, a1);
      assert.strictEqual(b1Again, b1);

      // 2. uploadBrandMedia invalidates brand-a
      const cubeFile = new File(["LUT_3D_SIZE 2\n"], "look.cube", { type: "text/plain" });
      await client.uploadBrandMedia("brand-a", [cubeFile]);
      const a3 = await client.getBrandLut("brand-a");
      assert.equal(lutCallsByBrand.get("brand-a"), 3);
      assert.notStrictEqual(a3, a2);

      // 3. updateBrandMedia invalidates brand-a
      await client.updateBrandMedia("brand-a", "asset-1", { notes: "updated" });
      const a4 = await client.getBrandLut("brand-a");
      assert.equal(lutCallsByBrand.get("brand-a"), 4);
      assert.notStrictEqual(a4, a3);

      // 4. deleteBrandMedia invalidates brand-a
      await client.deleteBrandMedia("brand-a", "asset-1");
      const a5 = await client.getBrandLut("brand-a");
      assert.equal(lutCallsByBrand.get("brand-a"), 5);
      assert.notStrictEqual(a5, a4);

      // 5. signIn clears full LUT cache (both brand-a and brand-b)
      await client.signIn("new-token");
      const a6 = await client.getBrandLut("brand-a");
      const b2 = await client.getBrandLut("brand-b");
      assert.equal(lutCallsByBrand.get("brand-a"), 6);
      assert.equal(lutCallsByBrand.get("brand-b"), 2);
      assert.notStrictEqual(a6, a5);
      assert.notStrictEqual(b2, b1);

      // 6. signOut clears full LUT cache
      await client.signOut();
      const a7 = await client.getBrandLut("brand-a");
      assert.equal(lutCallsByBrand.get("brand-a"), 7);
      assert.notStrictEqual(a7, a6);

      // 7. dispose clears full LUT cache
      client.dispose();
      const a8 = await client.getBrandLut("brand-a");
      assert.equal(lutCallsByBrand.get("brand-a"), 8);
      assert.notStrictEqual(a8, a7);
    } finally {
      client.dispose();
      globalThis.fetch = origFetch;
    }
  });

  it("bounds the brand LUT cache to MAX_BRAND_LUT_CACHE_ENTRIES and ignores stale in-flight responses after invalidation", async () => {
    const origFetch = globalThis.fetch;
    let resolveStale: ((res: Response) => void) | null = null;
    let fetchCount = 0;

    globalThis.fetch = (async (input: string | URL | Request, init?: RequestInit) => {
      const url = String(input);
      const method = init?.method ?? "GET";
      if (url.endsWith("/api/v1/brands/race-brand/lut") && method === "GET") {
        fetchCount += 1;
        if (fetchCount === 1) {
          return new Promise<Response>((resolve) => {
            resolveStale = resolve;
          });
        }
        return jsonResponse({
          title: "fresh",
          size: 2,
          domain_min: [0, 0, 0],
          domain_max: [1, 1, 1],
          data: new Array(2 * 2 * 2 * 3).fill(0.9),
        } satisfies ParsedCubeLut);
      }
      if (url.endsWith("/api/v1/brands/race-brand/media/a1") && method === "DELETE") {
        return jsonResponse({
          id: "race-brand",
          name: "Race",
          brand_md: "",
          tokens: {
            primary_color: "#000",
            secondary_color: "#fff",
            accent_color: "#f00",
            font_family: "Sora",
          },
          pacing_rules: "",
          reference_media: [],
          updated_at: new Date().toISOString(),
        });
      }
      if (url.includes("/api/v1/brands/cap-") && url.endsWith("/lut")) {
        return jsonResponse({
          title: url,
          size: 2,
          domain_min: [0, 0, 0],
          domain_max: [1, 1, 1],
          data: new Array(2 * 2 * 2 * 3).fill(0.1),
        } satisfies ParsedCubeLut);
      }
      return jsonResponse({}, 404);
    }) as typeof fetch;

    const client = new SolarisEngineClient({ baseUrl: "http://127.0.0.1:41731" });

    try {
      // 1. In-flight request invalidated mid-flight must not poison cache
      const stalePromise = client.getBrandLut("race-brand");
      await client.deleteBrandMedia("race-brand", "a1");
      assert.ok(resolveStale);
      (resolveStale as (res: Response) => void)(
        jsonResponse({
          title: "stale",
          size: 2,
          domain_min: [0, 0, 0],
          domain_max: [1, 1, 1],
          data: new Array(2 * 2 * 2 * 3).fill(0.1),
        } satisfies ParsedCubeLut),
      );
      const staleResult = await stalePromise;
      assert.equal(staleResult.title, "stale");

      const freshResult = await client.getBrandLut("race-brand");
      assert.equal(freshResult.title, "fresh");
      assert.equal(fetchCount, 2);

      // 2. Bounded cache never exceeds MAX_BRAND_LUT_CACHE_ENTRIES
      for (let i = 0; i < MAX_BRAND_LUT_CACHE_ENTRIES + 10; i += 1) {
        await client.getBrandLut(`cap-${i}`);
      }
      const cacheMap = (client as unknown as { brandLutCache: Map<string, ParsedCubeLut> })
        .brandLutCache;
      assert.equal(cacheMap.size, MAX_BRAND_LUT_CACHE_ENTRIES);
      assert.equal(cacheMap.has("cap-0"), false);
      assert.equal(cacheMap.has(`cap-${MAX_BRAND_LUT_CACHE_ENTRIES + 9}`), true);
    } finally {
      client.dispose();
      globalThis.fetch = origFetch;
    }
  });
});
