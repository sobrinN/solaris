import { spawn } from "node:child_process";
import readline from "node:readline";
import { resolveSolarisBinary } from "./server.mjs";

const activeStdioClients = new Set();
let stdioTrapsRegistered = false;

function registerStdioCleanupTraps() {
  if (stdioTrapsRegistered) return;
  stdioTrapsRegistered = true;

  const syncKillAll = () => {
    for (const entry of activeStdioClients) {
      entry.forceKillSync();
    }
  };

  process.once("exit", syncKillAll);
  for (const sig of ["SIGINT", "SIGTERM"]) {
    process.once(sig, () => {
      syncKillAll();
      process.exit(sig === "SIGINT" ? 130 : 143);
    });
  }
}

function makeHighLevelMethods(transport) {
  return {
    async initialize(
      protocolVersion = transport.defaultProtocolVersion ?? "2025-06-18",
      clientInfo = { name: "solaris-e2e", version: "1.0.0" }
    ) {
      const result = await transport.request("initialize", {
        protocolVersion,
        capabilities: {},
        clientInfo,
      });
      await transport.notify("notifications/initialized", {});
      return result;
    },
    async ping() {
      return transport.request("ping", {});
    },
    async listTools() {
      const res = await transport.request("tools/list", {});
      return res.tools ?? [];
    },
    async callTool(name, args = {}) {
      return transport.request("tools/call", {
        name,
        arguments: args,
      });
    },
    async callToolRaw(name, args = {}) {
      return transport.rawRequest("tools/call", {
        name,
        arguments: args,
      });
    },
    async listResources() {
      const res = await transport.request("resources/list", {});
      return res.resources ?? [];
    },
    async listResourceTemplates() {
      const res = await transport.request("resources/templates/list", {});
      return res.resourceTemplates ?? [];
    },
    async readResource(uri) {
      return transport.request("resources/read", { uri });
    },
    async listPrompts() {
      const res = await transport.request("prompts/list", {});
      return res.prompts ?? [];
    },
    async getPrompt(name, args = {}) {
      return transport.request("prompts/get", { name, arguments: args });
    },
  };
}

/**
 * Streamable HTTP `/mcp` JSON-RPC client supporting `Mcp-Session-Id`, `202 Accepted` notifications,
 * and `DELETE /mcp` session termination.
 */
export function createMcpHttpClient(serverUrl, options = {}) {
  const {
    authToken,
    protocolVersion = "2025-06-18",
    sessionId: initialSessionId = null,
    origin,
  } = options;

  let sessionId = initialSessionId;
  let nextId = 1;
  const endpoint = `${serverUrl.replace(/\/$/, "")}/mcp`;

  async function rawRequest(method, params, opts = {}) {
    const id = opts.id !== undefined ? opts.id : nextId++;
    const payload = {
      jsonrpc: "2.0",
      id,
      method,
      ...(params !== undefined ? { params } : {}),
    };

    const headers = new Headers(opts.headers ?? {});
    if (!headers.has("content-type")) {
      headers.set("Content-Type", "application/json");
    }
    if (authToken && opts.auth !== false && !headers.has("authorization")) {
      headers.set("Authorization", `Bearer ${authToken}`);
    }
    if (origin && !headers.has("origin")) {
      headers.set("Origin", origin);
    }
    if (sessionId && opts.omitSession !== true && !headers.has("mcp-session-id")) {
      headers.set("Mcp-Session-Id", sessionId);
    }

    const res = await fetch(endpoint, {
      method: "POST",
      headers,
      body: JSON.stringify(payload),
    });

    const returnedSession = res.headers.get("mcp-session-id");
    if (returnedSession) {
      sessionId = returnedSession;
    }

    const rawText = await res.text();
    let parsed = null;
    if (rawText.length > 0) {
      try {
        parsed = JSON.parse(rawText);
      } catch {
        parsed = null;
      }
    }

    return {
      status: res.status,
      headers: res.headers,
      rawText,
      id: parsed?.id ?? id,
      result: parsed?.result,
      error: parsed?.error,
      raw: parsed,
    };
  }

  async function request(method, params, opts = {}) {
    const rpc = await rawRequest(method, params, opts);
    if (rpc.status < 200 || rpc.status >= 300) {
      throw new Error(
        `MCP HTTP ${rpc.status} on ${method}: ${rpc.rawText}`
      );
    }
    if (rpc.error) {
      throw new Error(
        `MCP JSON-RPC error ${rpc.error.code} on ${method}: ${rpc.error.message}`
      );
    }
    return rpc.result;
  }

  async function notify(method, params, opts = {}) {
    const payload = {
      jsonrpc: "2.0",
      method,
      ...(params !== undefined ? { params } : {}),
    };

    const headers = new Headers(opts.headers ?? {});
    if (!headers.has("content-type")) {
      headers.set("Content-Type", "application/json");
    }
    if (authToken && opts.auth !== false && !headers.has("authorization")) {
      headers.set("Authorization", `Bearer ${authToken}`);
    }
    if (origin && !headers.has("origin")) {
      headers.set("Origin", origin);
    }
    if (sessionId && opts.omitSession !== true && !headers.has("mcp-session-id")) {
      headers.set("Mcp-Session-Id", sessionId);
    }

    const res = await fetch(endpoint, {
      method: "POST",
      headers,
      body: JSON.stringify(payload),
    });
    const rawText = await res.text();
    return { status: res.status, rawText };
  }

  async function deleteSession(overrideId) {
    const sid = overrideId !== undefined ? overrideId : sessionId;
    const headers = new Headers();
    if (authToken) {
      headers.set("Authorization", `Bearer ${authToken}`);
    }
    if (origin) {
      headers.set("Origin", origin);
    }
    if (sid !== null && sid !== undefined) {
      headers.set("Mcp-Session-Id", sid);
    }
    const res = await fetch(endpoint, {
      method: "DELETE",
      headers,
    });
    if (res.status === 204 && overrideId === undefined) {
      sessionId = null;
    }
    return res.status;
  }

  async function close() {
    if (!sessionId) return;
    try {
      await deleteSession();
    } catch {
      // ignore teardown errors
    }
    sessionId = null;
  }

  const transport = {
    defaultProtocolVersion: protocolVersion,
    rawRequest,
    request,
    notify,
  };

  return {
    ...transport,
    ...makeHighLevelMethods(transport),
    getSessionId: () => sessionId,
    setSessionId: (sid) => {
      sessionId = sid;
    },
    deleteSession,
    close,
  };
}

/**
 * Spawns `solaris-mcp serve` connected to `serverUrl` over newline-delimited JSON-RPC stdin/stdout.
 */
export async function startMcpStdioClient(serverUrl, options = {}) {
  registerStdioCleanupTraps();

  const {
    authToken,
    protocolVersion = "2025-06-18",
    binPath = resolveSolarisBinary("solaris-mcp", "SOLARIS_MCP_BIN"),
    extraEnv = {},
    requestTimeoutMs = 15000,
  } = options;

  if (!binPath) {
    throw new Error(
      "Could not find solaris-mcp binary (checked SOLARIS_MCP_BIN, target/debug, target/release). Run with --build or `cargo build -p solaris-mcp-server`."
    );
  }

  const env = { ...process.env };
  delete env.SOLARIS_AUTH_TOKEN;
  env.SOLARIS_SERVER_URL = serverUrl;
  env.RUST_LOG = extraEnv.RUST_LOG ?? "warn";
  if (authToken) {
    env.SOLARIS_AUTH_TOKEN = authToken;
  }
  Object.assign(env, extraEnv);

  const child = spawn(binPath, ["serve"], {
    env,
    stdio: ["pipe", "pipe", "pipe"],
  });

  const stderrLogs = [];
  const pending = new Map();
  let nextId = 1;
  let closed = false;
  let spawnError = null;

  const trapEntry = {
    forceKillSync() {
      if (closed) return;
      closed = true;
      try {
        if (child.exitCode === null && child.signalCode === null) {
          child.kill("SIGKILL");
        }
      } catch {
        // ignore
      }
    },
  };
  activeStdioClients.add(trapEntry);

  const formatSpawnError = (err) =>
    new Error(`Failed to spawn solaris-mcp (${binPath}): ${err.message}`, {
      cause: err,
    });

  child.on("error", (err) => {
    spawnError = err;
    for (const [key, waiter] of pending.entries()) {
      clearTimeout(waiter.timer);
      waiter.reject(formatSpawnError(err));
      pending.delete(key);
    }
  });

  // Prevent unhandled stream 'error' events if stdin breaks during ENOENT/EPIPE teardown.
  child.stdin.on("error", () => {});

  const rlOut = readline.createInterface({ input: child.stdout });
  const rlErr = readline.createInterface({ input: child.stderr });

  rlErr.on("line", (line) => {
    stderrLogs.push(line);
  });

  rlOut.on("line", (line) => {
    const trimmed = line.trim();
    if (!trimmed) return;
    let msg;
    try {
      msg = JSON.parse(trimmed);
    } catch {
      return;
    }
    const key = msg.id === null ? "__null__" : msg.id;
    const waiter = pending.get(key);
    if (waiter) {
      pending.delete(key);
      clearTimeout(waiter.timer);
      waiter.resolve(msg);
    }
  });

  child.once("exit", (code, signal) => {
    for (const [key, waiter] of pending.entries()) {
      clearTimeout(waiter.timer);
      waiter.reject(
        spawnError
          ? formatSpawnError(spawnError)
          : new Error(
              `solaris-mcp exited unexpectedly (code=${code}, signal=${signal}); stderr:\n${stderrLogs.join("\n")}`
            )
      );
      pending.delete(key);
    }
  });

  function sendRawLine(rawLine, expectKey = "__null__") {
    return new Promise((resolve, reject) => {
      if (spawnError) {
        reject(formatSpawnError(spawnError));
        return;
      }
      if (child.exitCode !== null || child.signalCode !== null) {
        reject(
          new Error(
            `Cannot write to exited solaris-mcp process; stderr:\n${stderrLogs.join("\n")}`
          )
        );
        return;
      }

      const timer = setTimeout(() => {
        pending.delete(expectKey);
        reject(
          new Error(
            `Timed out waiting ${requestTimeoutMs}ms for solaris-mcp stdio response (id=${String(expectKey)}); stderr:\n${stderrLogs.join("\n")}`
          )
        );
      }, requestTimeoutMs);

      pending.set(expectKey, { resolve, reject, timer });
      child.stdin.write(`${rawLine}\n`, "utf8", (err) => {
        if (err) {
          clearTimeout(timer);
          pending.delete(expectKey);
          reject(spawnError ? formatSpawnError(spawnError) : err);
        }
      });
    });
  }

  async function rawRequest(method, params, opts = {}) {
    const id = opts.id !== undefined ? opts.id : nextId++;
    const payload = {
      jsonrpc: "2.0",
      id,
      method,
      ...(params !== undefined ? { params } : {}),
    };
    const key = id === null ? "__null__" : id;
    const msg = await sendRawLine(JSON.stringify(payload), key);
    return {
      id: msg.id,
      result: msg.result,
      error: msg.error,
      raw: msg,
    };
  }

  async function request(method, params, opts = {}) {
    const rpc = await rawRequest(method, params, opts);
    if (rpc.error) {
      throw new Error(
        `MCP stdio JSON-RPC error ${rpc.error.code} on ${method}: ${rpc.error.message}`
      );
    }
    return rpc.result;
  }

  async function notify(method, params) {
    if (spawnError) {
      throw formatSpawnError(spawnError);
    }
    if (child.exitCode !== null || child.signalCode !== null) {
      throw new Error(
        `Cannot notify exited solaris-mcp process; stderr:\n${stderrLogs.join("\n")}`
      );
    }
    const payload = {
      jsonrpc: "2.0",
      method,
      ...(params !== undefined ? { params } : {}),
    };
    await new Promise((resolve, reject) => {
      const onError = (err) => {
        reject(formatSpawnError(err));
      };
      child.once("error", onError);
      child.stdin.write(`${JSON.stringify(payload)}\n`, "utf8", (err) => {
        child.removeListener("error", onError);
        if (err) {
          reject(spawnError ? formatSpawnError(spawnError) : err);
        } else if (spawnError) {
          reject(formatSpawnError(spawnError));
        } else {
          resolve();
        }
      });
    });
  }

  async function close() {
    if (closed) return;
    closed = true;
    activeStdioClients.delete(trapEntry);

    for (const [key, waiter] of pending.entries()) {
      clearTimeout(waiter.timer);
      waiter.reject(new Error("solaris-mcp stdio client closed"));
      pending.delete(key);
    }

    try {
      child.stdin.end();
    } catch {
      // ignore
    }

    if (child.exitCode === null && child.signalCode === null) {
      await new Promise((resolve) => {
        const timer = setTimeout(() => {
          try {
            child.kill("SIGKILL");
          } catch {
            // ignore
          }
          resolve();
        }, 3000);
        child.once("exit", () => {
          clearTimeout(timer);
          resolve();
        });
        try {
          child.kill("SIGTERM");
        } catch {
          clearTimeout(timer);
          resolve();
        }
      });
    }

    rlOut.close();
    rlErr.close();
  }

  const transport = {
    defaultProtocolVersion: protocolVersion,
    rawRequest,
    request,
    notify,
  };

  return {
    ...transport,
    ...makeHighLevelMethods(transport),
    sendRawLine,
    stderrLogs,
    close,
  };
}
