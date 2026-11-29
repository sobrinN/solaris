/**
 * Connects to `solaris-server`'s `/api/v1/ws` WebSocket endpoint using Node's global `WebSocket`.
 */
export async function connectWs(serverUrl, options = {}) {
  const {
    projectId,
    ticket,
    queryTicket = false,
    authToken,
    sessionCookie,
    origin,
    timeoutMs = 5000,
  } = options;

  const parsed = new URL(serverUrl);
  parsed.protocol = parsed.protocol === "https:" ? "wss:" : "ws:";
  parsed.pathname = "/api/v1/ws";
  parsed.search = "";
  if (projectId) {
    parsed.searchParams.set("project_id", projectId);
  }
  if (ticket && queryTicket) {
    parsed.searchParams.set("ticket", ticket);
  }

  const protocols = ["solaris.v1"];
  if (ticket && !queryTicket) {
    protocols.push(`solaris.ticket.${ticket}`);
  }

  const headers = {};
  if (authToken) {
    headers.Authorization = `Bearer ${authToken}`;
  }
  if (sessionCookie) {
    headers.Cookie = sessionCookie.includes("=")
      ? sessionCookie
      : `solaris_session=${sessionCookie}`;
  }
  if (origin) {
    headers.Origin = origin;
  }

  const hasHeaders = Object.keys(headers).length > 0;
  const ws = hasHeaders
    ? new WebSocket(parsed.toString(), { protocols, headers })
    : new WebSocket(parsed.toString(), protocols);

  const events = [];
  const rawMessages = [];
  const waiters = new Set();
  let closeEvent = null;

  ws.addEventListener("message", (ev) => {
    const raw = typeof ev.data === "string" ? ev.data : String(ev.data);
    rawMessages.push(raw);
    let parsedMsg;
    try {
      parsedMsg = JSON.parse(raw);
    } catch {
      parsedMsg = { raw };
    }
    const index = events.length;
    events.push(parsedMsg);
    for (const waiter of waiters) {
      waiter.check(index, parsedMsg);
    }
  });

  await new Promise((resolve, reject) => {
    let settled = false;
    const timer = setTimeout(() => {
      if (settled) return;
      settled = true;
      try {
        ws.close();
      } catch {
        // ignore
      }
      reject(new Error(`WebSocket connection to ${parsed.toString()} timed out after ${timeoutMs}ms`));
    }, timeoutMs);

    const onOpen = () => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      cleanup();
      resolve();
    };
    const onError = (err) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      cleanup();
      reject(
        new Error(
          `WebSocket connection failed: ${err?.message ?? err?.error?.message ?? "error"}`
        )
      );
    };
    const onClose = (ev) => {
      closeEvent = { code: ev.code, reason: ev.reason, wasClean: ev.wasClean };
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      cleanup();
      reject(
        new Error(
          `WebSocket closed before opening (code=${ev.code}, reason=${ev.reason})`
        )
      );
    };
    function cleanup() {
      ws.removeEventListener("open", onOpen);
      ws.removeEventListener("error", onError);
      ws.removeEventListener("close", onClose);
    }

    ws.addEventListener("open", onOpen);
    ws.addEventListener("error", onError);
    ws.addEventListener("close", onClose);
  });

  ws.addEventListener("close", (ev) => {
    closeEvent = { code: ev.code, reason: ev.reason, wasClean: ev.wasClean };
    for (const waiter of waiters) {
      waiter.onClose(closeEvent);
    }
  });

  function waitFor(predicate, waitTimeoutMs = 5000, waitOpts = {}) {
    const fromIndex = waitOpts.fromIndex ?? 0;
    for (let i = fromIndex; i < events.length; i++) {
      try {
        if (predicate(events[i], i)) {
          return Promise.resolve(events[i]);
        }
      } catch (err) {
        return Promise.reject(err);
      }
    }

    if (
      closeEvent ||
      ws.readyState === WebSocket.CLOSED ||
      ws.readyState === WebSocket.CLOSING
    ) {
      const details = closeEvent
        ? `code=${closeEvent.code}, reason=${closeEvent.reason}`
        : `readyState=${ws.readyState}`;
      return Promise.reject(
        new Error(`WebSocket already closed before waitFor (${details})`)
      );
    }

    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        waiters.delete(entry);
        const seenTypes = events.map((e) => e?.payload?.event ?? "unknown");
        reject(
          new Error(
            `Timed out after ${waitTimeoutMs}ms waiting for WebSocket event (seen ${events.length}: ${JSON.stringify(seenTypes)})`
          )
        );
      }, waitTimeoutMs);

      const entry = {
        check(idx, msg) {
          if (idx < fromIndex) return;
          let matched = false;
          try {
            matched = Boolean(predicate(msg, idx));
          } catch (err) {
            clearTimeout(timer);
            waiters.delete(entry);
            reject(err);
            return;
          }
          if (matched) {
            clearTimeout(timer);
            waiters.delete(entry);
            resolve(msg);
          }
        },
        onClose(ce) {
          clearTimeout(timer);
          waiters.delete(entry);
          reject(
            new Error(
              `WebSocket closed while waiting for event (code=${ce.code}, reason=${ce.reason})`
            )
          );
        },
      };

      waiters.add(entry);
    });
  }

  function waitForEvent(eventName, predicateOrTimeout, timeoutMsOrOpts, maybeOpts) {
    let predicate = null;
    let waitTimeoutMs = 5000;
    let waitOpts = {};

    if (typeof predicateOrTimeout === "function") {
      predicate = predicateOrTimeout;
      if (typeof timeoutMsOrOpts === "number") {
        waitTimeoutMs = timeoutMsOrOpts;
        waitOpts = maybeOpts ?? {};
      } else if (timeoutMsOrOpts && typeof timeoutMsOrOpts === "object") {
        waitOpts = timeoutMsOrOpts;
      }
    } else if (typeof predicateOrTimeout === "number") {
      waitTimeoutMs = predicateOrTimeout;
      if (timeoutMsOrOpts && typeof timeoutMsOrOpts === "object") {
        waitOpts = timeoutMsOrOpts;
      }
    } else if (predicateOrTimeout && typeof predicateOrTimeout === "object") {
      waitOpts = predicateOrTimeout;
    }

    return waitFor(
      (env) =>
        env?.payload?.event === eventName &&
        (!predicate || predicate(env.payload, env)),
      waitTimeoutMs,
      waitOpts
    );
  }

  async function close(code = 1000, reason = "e2e done") {
    if (ws.readyState === WebSocket.CLOSED) {
      return closeEvent;
    }
    return new Promise((resolve) => {
      const timer = setTimeout(() => {
        resolve(closeEvent);
      }, 1500);
      ws.addEventListener(
        "close",
        (ev) => {
          clearTimeout(timer);
          closeEvent = { code: ev.code, reason: ev.reason, wasClean: ev.wasClean };
          resolve(closeEvent);
        },
        { once: true }
      );
      if (ws.readyState === WebSocket.OPEN || ws.readyState === WebSocket.CONNECTING) {
        try {
          ws.close(code, reason);
        } catch {
          clearTimeout(timer);
          resolve(closeEvent);
        }
      }
    });
  }

  return {
    ws,
    protocol: ws.protocol,
    events,
    rawMessages,
    get closeEvent() {
      return closeEvent;
    },
    waitFor,
    waitForEvent,
    close,
  };
}
