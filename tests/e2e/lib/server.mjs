import { spawn, spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, rmSync } from "node:fs";
import { rm } from "node:fs/promises";
import os from "node:os";
import path from "node:path";

const SOLARIS_ROOT = path.resolve(import.meta.dirname, "../../..");

const activeServers = new Set();
let trapsRegistered = false;

function registerCleanupTraps() {
  if (trapsRegistered) return;
  trapsRegistered = true;

  const syncCleanup = () => {
    for (const entry of activeServers) {
      entry.forceCleanupSync();
    }
  };

  process.once("exit", syncCleanup);
  for (const sig of ["SIGINT", "SIGTERM"]) {
    process.once(sig, () => {
      syncCleanup();
      process.exit(sig === "SIGINT" ? 130 : 143);
    });
  }
}

/**
 * Resolves a Solaris binary (`solaris-server` or `solaris-mcp`) checking:
 * 1. Explicit env var (e.g. `SOLARIS_SERVER_BIN`)
 * 2. `solaris/target/debug/<name>`
 * 3. `solaris/target/release/<name>`
 */
export function resolveSolarisBinary(name, envVar) {
  const rawEnv = envVar ? process.env[envVar] : undefined;
  const fromEnv = rawEnv?.trim();
  if (fromEnv) {
    const resolved = path.resolve(fromEnv);
    if (!existsSync(resolved)) {
      throw new Error(
        `Explicit ${envVar} path does not exist: ${resolved}`
      );
    }
    return resolved;
  }
  const suffix = process.platform === "win32" ? ".exe" : "";
  const debugBin = path.join(SOLARIS_ROOT, "target", "debug", `${name}${suffix}`);
  if (existsSync(debugBin)) {
    return debugBin;
  }
  const releaseBin = path.join(SOLARIS_ROOT, "target", "release", `${name}${suffix}`);
  if (existsSync(releaseBin)) {
    return releaseBin;
  }
  return null;
}

function normalizeRustLog(rustLog) {
  const raw = String(rustLog ?? "").trim();
  if (!raw) {
    return "info";
  }
  const directives = raw
    .split(",")
    .map((d) => d.trim())
    .filter(Boolean);
  let bareLevel = null;
  let serverLevel = null;
  for (const d of directives) {
    const eqIdx = d.indexOf("=");
    if (eqIdx === -1) {
      bareLevel = d.toLowerCase();
    } else {
      const target = d.slice(0, eqIdx).trim();
      const level = d.slice(eqIdx + 1).trim().toLowerCase();
      if (target === "solaris_server") {
        serverLevel = level;
      }
    }
  }
  const infoOrMore = new Set(["info", "debug", "trace"]);
  if (serverLevel !== null) {
    return infoOrMore.has(serverLevel) ? raw : `${raw},solaris_server=info`;
  }
  if (bareLevel !== null && infoOrMore.has(bareLevel)) {
    return raw;
  }
  return `${raw},solaris_server=info`;
}

/**
 * Auto-detects Chrome/Chromium path if `SOLARIS_CHROME_PATH` is unset.
 */
export function detectChromePath() {
  const existing = process.env.SOLARIS_CHROME_PATH?.trim();
  if (existing && existsSync(existing)) {
    return existing;
  }
  if (process.platform === "darwin") {
    const candidates = [
      "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
      "/Applications/Chromium.app/Contents/MacOS/Chromium",
      "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
    ];
    for (const c of candidates) {
      if (existsSync(c)) return c;
    }
  } else {
    for (const cmd of ["google-chrome", "chromium", "chromium-browser"]) {
      const res = spawnSync("which", [cmd], { encoding: "utf8" });
      if (res.status === 0 && res.stdout.trim()) {
        return res.stdout.trim().split(/\r?\n/)[0];
      }
    }
  }
  return null;
}

/**
 * Starts an isolated ephemeral `solaris-server` instance on `SOLARIS_PORT=0` with a fresh temp `SOLARIS_DATA_DIR`.
 */
export async function startSolarisServer(options = {}) {
  registerCleanupTraps();

  const {
    port = 0,
    host = "127.0.0.1",
    authToken,
    openrouterApiKey,
    allowExternalReads,
    staticDir,
    corsOrigins,
    maxConcurrentExports,
    dataDir: providedDataDir,
    keepTmp = process.env.SOLARIS_E2E_KEEP_TMP === "1",
    rustLog = "info",
    extraEnv = {},
    startupTimeoutMs = 15000,
  } = options;

  const binPath = resolveSolarisBinary("solaris-server", "SOLARIS_SERVER_BIN");
  if (!binPath) {
    throw new Error(
      "Could not find solaris-server binary (checked SOLARIS_SERVER_BIN, target/debug, target/release). Run with --build or `cargo build -p solaris-server`."
    );
  }

  const ownsDataDir = !providedDataDir;
  const dataDir =
    providedDataDir ?? mkdtempSync(path.join(os.tmpdir(), "solaris-e2e-"));

  const childEnv = { ...process.env };
  delete childEnv.SOLARIS_AUTH_TOKEN;
  delete childEnv.OPENROUTER_API_KEY;

  childEnv.SOLARIS_HOST = host;
  childEnv.SOLARIS_PORT = String(port);
  childEnv.SOLARIS_DATA_DIR = dataDir;
  childEnv.RUST_LOG = normalizeRustLog(rustLog);

  if (authToken) {
    childEnv.SOLARIS_AUTH_TOKEN = authToken;
  }
  if (openrouterApiKey) {
    childEnv.OPENROUTER_API_KEY = openrouterApiKey;
  }
  if (allowExternalReads !== undefined) {
    childEnv.SOLARIS_ALLOW_EXTERNAL_READS = allowExternalReads ? "1" : "0";
  }
  if (staticDir) {
    childEnv.SOLARIS_STATIC_DIR = staticDir;
  }
  if (corsOrigins) {
    childEnv.SOLARIS_CORS_ORIGINS = Array.isArray(corsOrigins)
      ? corsOrigins.join(",")
      : corsOrigins;
  }
  if (maxConcurrentExports !== undefined) {
    childEnv.SOLARIS_MAX_CONCURRENT_EXPORTS = String(maxConcurrentExports);
  }

  const chromePath = detectChromePath();
  if (chromePath && !childEnv.SOLARIS_CHROME_PATH) {
    childEnv.SOLARIS_CHROME_PATH = chromePath;
  }

  Object.assign(childEnv, extraEnv);

  const logs = { stdout: [], stderr: [] };
  const child = spawn(binPath, [], {
    cwd: SOLARIS_ROOT,
    env: childEnv,
    stdio: ["ignore", "pipe", "pipe"],
  });

  let stopped = false;
  const trapEntry = {
    forceCleanupSync() {
      if (stopped) return;
      stopped = true;
      try {
        if (child.exitCode === null && child.signalCode === null) {
          child.kill("SIGKILL");
        }
      } catch {
        // ignore
      }
      if (ownsDataDir && !keepTmp) {
        try {
          rmSync(dataDir, { recursive: true, force: true });
        } catch {
          // ignore
        }
      }
    },
  };
  activeServers.add(trapEntry);

  const listenUrl = await new Promise((resolve, reject) => {
    let settled = false;
    let outBuf = "";
    let errBuf = "";

    const timer = setTimeout(() => {
      if (settled) return;
      settled = true;
      reject(
        new Error(
          `Timed out waiting ${startupTimeoutMs}ms for solaris-server ready line.\nstdout:\n${logs.stdout.join("\n")}\nstderr:\n${logs.stderr.join("\n")}`
        )
      );
    }, startupTimeoutMs);

    const handleChunk = (isStderr, chunk) => {
      const text = chunk.toString("utf8");
      if (isStderr) {
        errBuf += text;
        const lines = errBuf.split(/\r?\n/);
        errBuf = lines.pop() ?? "";
        for (const line of lines) {
          logs.stderr.push(line);
          const m = line.match(/solaris-server listening on (https?:\/\/[^\s]+)/);
          if (m && !settled) {
            settled = true;
            clearTimeout(timer);
            resolve(m[1]);
          }
        }
      } else {
        outBuf += text;
        const lines = outBuf.split(/\r?\n/);
        outBuf = lines.pop() ?? "";
        for (const line of lines) {
          logs.stdout.push(line);
          const m = line.match(/solaris-server listening on (https?:\/\/[^\s]+)/);
          if (m && !settled) {
            settled = true;
            clearTimeout(timer);
            resolve(m[1]);
          }
        }
      }
    };

    child.stdout.on("data", (c) => handleChunk(false, c));
    child.stderr.on("data", (c) => handleChunk(true, c));

    child.once("error", (err) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      reject(err);
    });

    child.once("exit", (code, signal) => {
      if (outBuf) logs.stdout.push(outBuf);
      if (errBuf) logs.stderr.push(errBuf);
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      reject(
        new Error(
          `solaris-server exited prematurely (code=${code}, signal=${signal}).\nstdout:\n${logs.stdout.join("\n")}\nstderr:\n${logs.stderr.join("\n")}`
        )
      );
    });
  }).catch(async (err) => {
    await stop();
    throw err;
  });

  const parsedUrl = new URL(listenUrl);
  const actualPort = Number(parsedUrl.port);
  const baseUrl = `${parsedUrl.protocol}//${parsedUrl.host}`;
  const wsUrl = `${parsedUrl.protocol === "https:" ? "wss:" : "ws:"}//${parsedUrl.host}/api/v1/ws`;

  // Confirm /api/v1/health responds 200 OK
  let health = null;
  const deadline = Date.now() + startupTimeoutMs;
  while (Date.now() < deadline) {
    try {
      const res = await fetch(`${baseUrl}/api/v1/health`);
      if (res.ok) {
        health = await res.json();
        break;
      }
    } catch {
      // retry until deadline
    }
    await new Promise((r) => setTimeout(r, 50));
  }
  if (!health) {
    await stop();
    throw new Error(`solaris-server health check failed at ${baseUrl}/api/v1/health`);
  }

  async function request(reqPath, init = {}) {
    const targetUrl = reqPath.startsWith("http")
      ? reqPath
      : `${baseUrl}${reqPath.startsWith("/") ? "" : "/"}${reqPath}`;

    const headers = new Headers(init.headers ?? {});
    if (
      authToken &&
      init.auth !== false &&
      !headers.has("authorization") &&
      !headers.has("cookie")
    ) {
      headers.set("Authorization", `Bearer ${authToken}`);
    }

    let body = init.body;
    if (init.json !== undefined) {
      if (!headers.has("content-type")) {
        headers.set("Content-Type", "application/json");
      }
      body = JSON.stringify(init.json);
    }

    const fetchInit = {
      method: init.method ?? "GET",
      headers,
      body,
    };

    const response = await fetch(targetUrl, fetchInit);
    const rawText = await response.text();
    const contentType = response.headers.get("content-type") ?? "";
    let parsedJson = null;
    if (contentType.includes("application/json") && rawText.length > 0) {
      try {
        parsedJson = JSON.parse(rawText);
      } catch {
        parsedJson = null;
      }
    }

    return {
      status: response.status,
      ok: response.ok,
      headers: response.headers,
      rawText,
      json: parsedJson,
      response,
      text: async () => rawText,
    };
  }

  async function json(reqPath, init = {}) {
    const res = await request(reqPath, init);
    if (!res.ok) {
      throw new Error(
        `HTTP ${res.status} on ${init.method ?? "GET"} ${reqPath}: ${res.rawText}\nRecent server logs:\n${logs.stdout.slice(-10).join("\n")}`
      );
    }
    return res.json;
  }

  async function createSession(opts = {}) {
    const res = await request("/api/v1/auth/session", {
      method: "POST",
      ...opts,
    });
    if (!res.ok) {
      throw new Error(`POST /api/v1/auth/session failed (${res.status}): ${res.rawText}`);
    }
    const setCookies =
      typeof res.headers.getSetCookie === "function"
        ? res.headers.getSetCookie()
        : [];
    const sessionLine = setCookies.find((c) => c.startsWith("solaris_session="));
    const cookieHeader = sessionLine ? sessionLine.split(";")[0] : null;
    const sessionCookie = cookieHeader
      ? cookieHeader.slice("solaris_session=".length)
      : null;

    return {
      mediaTicket: res.json.media_ticket,
      expiresInSec: res.json.expires_in_sec,
      sessionCookie,
      cookieHeader,
    };
  }

  async function deleteSession(cookieHeader) {
    const headers = {};
    if (cookieHeader) {
      headers.Cookie = cookieHeader.includes("=")
        ? cookieHeader
        : `solaris_session=${cookieHeader}`;
    }
    return request("/api/v1/auth/session", {
      method: "DELETE",
      headers,
    });
  }

  async function listProjects() {
    return json("/api/v1/projects");
  }

  async function createProject(opts = {}) {
    const payload = {
      name: opts.name ?? `E2E Project ${Date.now()}`,
      aspect_preset: opts.aspect_preset ?? "vertical9x16",
      ...(opts.brand_playbook_id !== undefined
        ? { brand_playbook_id: opts.brand_playbook_id }
        : {}),
      ...(opts.prompt !== undefined ? { prompt: opts.prompt } : {}),
      ...(opts.template_id !== undefined ? { template_id: opts.template_id } : {}),
    };
    return json("/api/v1/projects", {
      method: "POST",
      json: payload,
    });
  }

  async function getProject(id) {
    return json(`/api/v1/projects/${encodeURIComponent(id)}`);
  }

  async function updateProject(id, patch) {
    return json(`/api/v1/projects/${encodeURIComponent(id)}`, {
      method: "PATCH",
      json: patch,
    });
  }

  async function deleteProject(id) {
    const res = await request(`/api/v1/projects/${encodeURIComponent(id)}`, {
      method: "DELETE",
    });
    if (!res.ok) {
      throw new Error(`DELETE /api/v1/projects/${id} failed (${res.status}): ${res.rawText}`);
    }
  }

  async function applyOp(projectId, command, meta) {
    const body = meta ? { command, meta } : { command };
    return json(`/api/v1/projects/${encodeURIComponent(projectId)}/ops`, {
      method: "POST",
      json: body,
    });
  }

  async function undo(projectId) {
    return json(`/api/v1/projects/${encodeURIComponent(projectId)}/undo`, {
      method: "POST",
    });
  }

  async function redo(projectId) {
    return json(`/api/v1/projects/${encodeURIComponent(projectId)}/redo`, {
      method: "POST",
    });
  }

  async function importMediaPaths(projectId, paths) {
    const normalized = paths.map((p) =>
      typeof p === "string" ? { path: p } : p
    );
    return json(`/api/v1/projects/${encodeURIComponent(projectId)}/media/import`, {
      method: "POST",
      json: { paths: normalized },
    });
  }

  async function importMediaMultipart(projectId, files, roleHint) {
    const form = new FormData();
    // Server reads `role_hint` sequentially before subsequent file parts.
    if (roleHint) {
      form.append("role_hint", roleHint);
    }
    for (const file of files) {
      const blob = new Blob([file.bytes], {
        type: file.mimeType ?? "application/octet-stream",
      });
      form.append("file", blob, file.filename);
    }
    return json(`/api/v1/projects/${encodeURIComponent(projectId)}/media/import`, {
      method: "POST",
      body: form,
    });
  }

  async function runQa(projectId, opts = { auto_fix: true }) {
    return json(`/api/v1/projects/${encodeURIComponent(projectId)}/qa`, {
      method: "POST",
      json: opts,
    });
  }

  async function startExport(projectId, req) {
    return json(`/api/v1/projects/${encodeURIComponent(projectId)}/export`, {
      method: "POST",
      json: req,
    });
  }

  async function waitForExport(
    jobId,
    { timeoutMs = 60000, intervalMs = 200 } = {}
  ) {
    const waitDeadline = Date.now() + timeoutMs;
    while (Date.now() < waitDeadline) {
      const status = await json(`/api/v1/exports/${encodeURIComponent(jobId)}`);
      if (status.state === "completed") {
        return status;
      }
      if (status.state === "failed") {
        throw new Error(
          `Export job ${jobId} failed: ${status.error ?? status.stage_label}`
        );
      }
      await new Promise((r) => setTimeout(r, intervalMs));
    }
    throw new Error(`Export job ${jobId} timed out after ${timeoutMs}ms`);
  }

  async function downloadExport(jobId, { range, ticket, auth } = {}) {
    const qs = ticket ? `?ticket=${encodeURIComponent(ticket)}` : "";
    const targetUrl = `${baseUrl}/api/v1/exports/${encodeURIComponent(jobId)}/download${qs}`;
    const headers = new Headers();
    if (range) {
      headers.set("Range", range);
    }
    if (authToken && auth !== false && !ticket) {
      headers.set("Authorization", `Bearer ${authToken}`);
    }
    const response = await fetch(targetUrl, { headers });
    const buffer = Buffer.from(await response.arrayBuffer());
    return {
      status: response.status,
      ok: response.ok,
      headers: response.headers,
      buffer,
    };
  }

  async function stop() {
    if (stopped) return;
    stopped = true;
    activeServers.delete(trapEntry);

    if (child.exitCode === null && child.signalCode === null) {
      await new Promise((resolve) => {
        const killTimer = setTimeout(() => {
          try {
            child.kill("SIGKILL");
          } catch {
            // ignore
          }
          resolve();
        }, 3000);

        child.once("exit", () => {
          clearTimeout(killTimer);
          resolve();
        });

        try {
          child.kill("SIGTERM");
        } catch {
          clearTimeout(killTimer);
          resolve();
        }
      });
    }

    if (ownsDataDir && !keepTmp) {
      await rm(dataDir, { recursive: true, force: true });
    }
  }

  return {
    url: baseUrl,
    wsUrl,
    port: actualPort,
    host,
    dataDir,
    authToken: authToken ?? null,
    logs,
    health,
    request,
    json,
    createSession,
    deleteSession,
    listProjects,
    createProject,
    getProject,
    updateProject,
    deleteProject,
    applyOp,
    undo,
    redo,
    importMediaPaths,
    importMediaMultipart,
    runQa,
    startExport,
    waitForExport,
    downloadExport,
    stop,
  };
}
