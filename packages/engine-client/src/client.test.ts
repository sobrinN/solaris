import { describe, it, mock } from "node:test";
import assert from "node:assert/strict";
import { SolarisEngineClient } from "./client.ts";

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
});
