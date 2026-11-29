#!/usr/bin/env node

import { spawn } from "node:child_process";
import { once } from "node:events";
import { existsSync } from "node:fs";
import { readdir } from "node:fs/promises";
import path from "node:path";
import { run } from "node:test";
import { spec } from "node:test/reporters";
import { parseArgs } from "node:util";

const E2E_ROOT = import.meta.dirname;
const SOLARIS_ROOT = path.resolve(E2E_ROOT, "../..");
const TESTS_ROOT = path.join(E2E_ROOT, "tests");
const MAC_CHROME_PATH =
  "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";

function printHelp() {
  console.log(`Solaris Opaque-Box E2E Test Runner

Usage:
  node tests/e2e/run-e2e.mjs [options]

Options:
  --smoke                Run tests/harness_smoke.test.mjs (standalone if --tier omitted)
  --tier <1|2|3|4|all>   Select optional tiered suite(s) under tests/tier{1..4}/ (default: smoke + any present tiers)
  --feature <F1..F14>    Filter tier1/tier2 test files by feature prefix (e.g. F1, F14)
  --pattern <regex>      Filter tests by name regex
  --build                Build solaris-server and solaris-mcp before running tests
  --json                 Emit structured JSON summary to stdout (build logs go to stderr)
  --keep-tmp             Preserve temporary SOLARIS_DATA_DIR and fixture directories
  -h, --help             Show this help message
`);
}

function resolveBinary(name, envVar) {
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
  const debugPath = path.join(SOLARIS_ROOT, "target", "debug", `${name}${suffix}`);
  if (existsSync(debugPath)) {
    return debugPath;
  }
  const releasePath = path.join(SOLARIS_ROOT, "target", "release", `${name}${suffix}`);
  if (existsSync(releasePath)) {
    return releasePath;
  }
  return null;
}

async function runCargoBuild(jsonMode) {
  const stdio = jsonMode ? ["ignore", "pipe", "pipe"] : "inherit";
  const child = spawn(
    "cargo",
    ["build", "-p", "solaris-server", "-p", "solaris-mcp-server"],
    {
      cwd: SOLARIS_ROOT,
      stdio,
    }
  );

  if (jsonMode) {
    child.stdout?.on("data", (chunk) => process.stderr.write(chunk));
    child.stderr?.on("data", (chunk) => process.stderr.write(chunk));
  }

  const [code, signal] = await once(child, "exit");
  if (code !== 0) {
    throw new Error(
      `cargo build failed with code=${code ?? "null"}, signal=${signal ?? "null"}`
    );
  }
}

function normalizeFeatureTokens(rawValues) {
  const prefixes = [];
  for (const raw of rawValues ?? []) {
    for (const part of String(raw).split(",")) {
      const trimmed = part.trim();
      if (!trimmed) continue;
      const match = trimmed.match(/^f?(\d+)$/i);
      if (!match) {
        throw new Error(
          `Invalid --feature value '${trimmed}'. Expected F1..F14 (e.g. F1, f08).`
        );
      }
      const num = Number(match[1]);
      const padded = String(num).padStart(2, "0");
      prefixes.push({
        label: `F${padded}`,
        prefix: `f${padded}_`,
      });
    }
  }
  return prefixes;
}

function normalizeTiers(rawValues, smokeFlag) {
  const explicitTiers = [];
  for (const raw of rawValues ?? []) {
    for (const part of String(raw).split(",")) {
      const trimmed = part.trim().toLowerCase();
      if (!trimmed) continue;
      if (trimmed === "all") {
        for (const t of ["tier1", "tier2", "tier3", "tier4"]) {
          if (!explicitTiers.includes(t)) explicitTiers.push(t);
        }
      } else if (["1", "2", "3", "4"].includes(trimmed)) {
        const key = `tier${trimmed}`;
        if (!explicitTiers.includes(key)) explicitTiers.push(key);
      } else {
        throw new Error(
          `Invalid --tier value '${trimmed}'. Expected 1, 2, 3, 4, or all.`
        );
      }
    }
  }

  const selected = [];
  if (smokeFlag) {
    selected.push("smoke");
    for (const t of explicitTiers) selected.push(t);
  } else if (explicitTiers.length > 0) {
    for (const t of explicitTiers) selected.push(t);
  } else {
    selected.push("smoke");
    for (const t of ["tier1", "tier2", "tier3", "tier4"]) {
      if (existsSync(path.join(TESTS_ROOT, t))) {
        selected.push(t);
      }
    }
  }
  return selected;
}

async function discoverTierFiles(tierKey, featureFilters) {
  if (tierKey === "smoke") {
    const smokeFile = path.join(TESTS_ROOT, "harness_smoke.test.mjs");
    return existsSync(smokeFile) ? [smokeFile] : [];
  }

  const dir = path.join(TESTS_ROOT, tierKey);
  let entries;
  try {
    entries = await readdir(dir, { withFileTypes: true });
  } catch (err) {
    if (err.code === "ENOENT") {
      return [];
    }
    throw err;
  }

  let files = entries
    .filter((e) => e.isFile() && e.name.endsWith(".test.mjs"))
    .map((e) => e.name)
    .sort((a, b) => a.localeCompare(b));

  if (featureFilters.length > 0) {
    if (tierKey === "tier1" || tierKey === "tier2") {
      files = files.filter((name) =>
        featureFilters.some((f) => name.toLowerCase().startsWith(f.prefix))
      );
    } else {
      // Tier 3/4 do not use fNN_ naming; when --feature is explicitly requested, exclude unmatched tiers unless needed.
      files = [];
    }
  }

  return files.map((name) => path.join(dir, name));
}

function extractFeatureCode(filePath) {
  if (!filePath) return null;
  const base = path.basename(filePath);
  const m = base.match(/^f(\d{2})_/i);
  return m ? `F${m[1]}` : null;
}

function formatError(err) {
  if (!err) return "Unknown error";
  if (typeof err === "string") return err;
  const msg = err.message ?? String(err);
  const causeMsg =
    typeof err.cause === "string"
      ? err.cause
      : err.cause
        ? formatError(err.cause)
        : null;
  if (causeMsg && causeMsg !== msg && !msg.includes(causeMsg)) {
    return `${msg}: ${causeMsg}`;
  }
  return msg;
}

async function executeSuite(files, { jsonMode, testNamePatterns }) {
  if (files.length === 0) {
    return {
      total: 0,
      passed: 0,
      failed: 0,
      cancelled: 0,
      skipped: 0,
      todo: 0,
      success: true,
      durationMs: 0,
      files: [],
      failures: [],
    };
  }

  const stream = run({
    files,
    ...(testNamePatterns ? { testNamePatterns } : {}),
  });

  let reporter = null;
  let reporterDone = null;
  if (!jsonMode) {
    reporter = new spec();
    reporter.pipe(process.stdout, { end: false });
    reporterDone = once(reporter, "finish");
  }

  const fileSummaries = new Map();
  const failures = [];
  let aggregateSummary = null;

  for await (const ev of stream) {
    if (reporter) {
      reporter.write(ev);
    }

    if (
      ev.type === "test:fail" &&
      (ev.data?.details?.type !== "suite" ||
        ev.data?.details?.error?.failureType === "hookFailed" ||
        (ev.data?.details?.error &&
          ev.data?.details?.error?.failureType !== "subtestsFailed"))
    ) {
      failures.push({
        file: ev.data.file ?? null,
        name: ev.data.name ?? "(unknown)",
        error: formatError(ev.data.details?.error),
      });
    } else if (ev.type === "test:summary") {
      if (ev.data?.file) {
        fileSummaries.set(ev.data.file, {
          file: ev.data.file,
          total: ev.data.counts?.tests ?? 0,
          passed: ev.data.counts?.passed ?? 0,
          failed: ev.data.counts?.failed ?? 0,
          cancelled: ev.data.counts?.cancelled ?? 0,
          skipped: ev.data.counts?.skipped ?? 0,
          todo: ev.data.counts?.todo ?? 0,
          success: ev.data.success !== false,
          durationMs: ev.data.duration_ms ?? 0,
        });
      } else {
        aggregateSummary = ev.data;
      }
    }
  }

  if (reporter) {
    reporter.end();
    await reporterDone;
  }

  // Fallback for files that crashed at top-level without emitting a per-file summary.
  for (const f of files) {
    if (!fileSummaries.has(f)) {
      const fileFailures = failures.filter((fail) => fail.file === f);
      if (fileFailures.length > 0) {
        fileSummaries.set(f, {
          file: f,
          total: fileFailures.length,
          passed: 0,
          failed: fileFailures.length,
          cancelled: 0,
          skipped: 0,
          todo: 0,
          success: false,
          durationMs: 0,
        });
      }
    }
  }

  const counts = aggregateSummary?.counts ?? {
    tests: 0,
    passed: 0,
    failed: 0,
    cancelled: 0,
    skipped: 0,
    todo: 0,
  };
  const suiteSuccess =
    (aggregateSummary
      ? aggregateSummary.success !== false
      : failures.length === 0) &&
    Array.from(fileSummaries.values()).every((s) => s.success !== false);

  return {
    total: counts.tests ?? 0,
    passed: counts.passed ?? 0,
    failed: counts.failed ?? 0,
    cancelled: counts.cancelled ?? 0,
    skipped: counts.skipped ?? 0,
    todo: counts.todo ?? 0,
    success: suiteSuccess,
    durationMs: aggregateSummary?.duration_ms ?? 0,
    files: Array.from(fileSummaries.values()),
    failures,
  };
}

async function main() {
  const { values } = parseArgs({
    options: {
      tier: { type: "string", multiple: true },
      feature: { type: "string", multiple: true },
      pattern: { type: "string" },
      json: { type: "boolean", default: false },
      build: { type: "boolean", default: false },
      "keep-tmp": { type: "boolean", default: false },
      smoke: { type: "boolean", default: false },
      help: { type: "boolean", short: "h", default: false },
    },
    allowPositionals: false,
  });

  if (values.help) {
    printHelp();
    process.exit(0);
  }

  const jsonMode = Boolean(values.json);
  const keepTmp = Boolean(values["keep-tmp"]);
  if (keepTmp) {
    process.env.SOLARIS_E2E_KEEP_TMP = "1";
  }

  if (
    process.platform === "darwin" &&
    !process.env.SOLARIS_CHROME_PATH &&
    existsSync(MAC_CHROME_PATH)
  ) {
    process.env.SOLARIS_CHROME_PATH = MAC_CHROME_PATH;
  }

  const featureFilters = normalizeFeatureTokens(values.feature);
  const selectedTiers = normalizeTiers(values.tier, Boolean(values.smoke));
  const testNamePatterns = values.pattern
    ? [new RegExp(values.pattern)]
    : undefined;

  let serverBin = resolveBinary("solaris-server", "SOLARIS_SERVER_BIN");
  let mcpBin = resolveBinary("solaris-mcp", "SOLARIS_MCP_BIN");

  if (values.build || !serverBin || !mcpBin) {
    if (!jsonMode) {
      console.log(
        values.build
          ? "Building solaris-server and solaris-mcp-server (--build)..."
          : "Missing solaris-server or solaris-mcp binary; building automatically..."
      );
    }
    await runCargoBuild(jsonMode);
    serverBin = resolveBinary("solaris-server", "SOLARIS_SERVER_BIN");
    mcpBin = resolveBinary("solaris-mcp", "SOLARIS_MCP_BIN");
    if (!serverBin || !mcpBin) {
      throw new Error(
        `Binaries still missing after cargo build (server=${serverBin}, mcp=${mcpBin})`
      );
    }
  }

  process.env.SOLARIS_SERVER_BIN = serverBin;
  process.env.SOLARIS_MCP_BIN = mcpBin;

  const startTime = Date.now();
  const tiersReport = {};
  const featuresReport = {};
  const allFailures = [];
  let allSuitesOk = true;
  const totals = {
    total: 0,
    passed: 0,
    failed: 0,
    cancelled: 0,
    skipped: 0,
    todo: 0,
  };

  for (const tierKey of selectedTiers) {
    const files = await discoverTierFiles(tierKey, featureFilters);
    if (!jsonMode) {
      console.log(`\n=== Running ${tierKey} (${files.length} file(s)) ===`);
    }

    const res = await executeSuite(files, {
      jsonMode,
      testNamePatterns,
    });

    if (!res.success) {
      allSuitesOk = false;
    }

    tiersReport[tierKey] = {
      files: files.map((f) => path.relative(E2E_ROOT, f)),
      total: res.total,
      passed: res.passed,
      failed: res.failed,
      cancelled: res.cancelled,
      skipped: res.skipped,
      todo: res.todo,
      success: res.success,
      durationMs: Math.round(res.durationMs),
    };

    totals.total += res.total;
    totals.passed += res.passed;
    totals.failed += res.failed;
    totals.cancelled += res.cancelled;
    totals.skipped += res.skipped;
    totals.todo += res.todo;

    for (const fSummary of res.files) {
      const code = extractFeatureCode(fSummary.file);
      if (code) {
        if (!featuresReport[code]) {
          featuresReport[code] = {
            total: 0,
            passed: 0,
            failed: 0,
            cancelled: 0,
            skipped: 0,
            todo: 0,
          };
        }
        featuresReport[code].total += fSummary.total;
        featuresReport[code].passed += fSummary.passed;
        featuresReport[code].failed += fSummary.failed;
        featuresReport[code].cancelled += fSummary.cancelled ?? 0;
        featuresReport[code].skipped += fSummary.skipped;
        featuresReport[code].todo += fSummary.todo;
      }
    }

    for (const fail of res.failures) {
      allFailures.push({
        tier: tierKey,
        file: fail.file ? path.relative(E2E_ROOT, fail.file) : null,
        name: fail.name,
        error: fail.error,
      });
    }

    if (!jsonMode) {
      const extraCounts = [];
      if (res.cancelled > 0) extraCounts.push(`cancelled=${res.cancelled}`);
      if (res.skipped > 0) extraCounts.push(`skipped=${res.skipped}`);
      if (res.todo > 0) extraCounts.push(`todo=${res.todo}`);
      const extraStr =
        extraCounts.length > 0 ? ` ${extraCounts.join(" ")}` : "";
      console.log(
        `[${tierKey}] passed=${res.passed} failed=${res.failed}${extraStr} total=${res.total} (${Math.round(res.durationMs)}ms)`
      );
    }
  }

  const durationMs = Date.now() - startTime;
  const ok =
    allSuitesOk &&
    totals.failed === 0 &&
    totals.cancelled === 0 &&
    totals.total > 0 &&
    totals.passed === totals.total;

  if (jsonMode) {
    const payload = {
      ok,
      durationMs,
      tiers: tiersReport,
      features: featuresReport,
      totals,
      failures: allFailures,
    };
    process.stdout.write(`${JSON.stringify(payload, null, 2)}\n`);
  } else {
    const extraSummary = [];
    if (totals.cancelled > 0) {
      extraSummary.push(`cancelled=${totals.cancelled}`);
    }
    if (totals.skipped > 0) {
      extraSummary.push(`skipped=${totals.skipped}`);
    }
    if (totals.todo > 0) {
      extraSummary.push(`todo=${totals.todo}`);
    }
    const extraStr =
      extraSummary.length > 0 ? ` ${extraSummary.join(" ")}` : "";
    console.log(
      `\n=== E2E Summary: passed=${totals.passed} failed=${totals.failed}${extraStr} total=${totals.total} (${durationMs}ms) ===`
    );
    if (totals.total === 0) {
      console.error("ERROR: 0 tests executed.");
    } else if (!allSuitesOk) {
      console.error("ERROR: One or more test suites failed (hook or suite error).");
    }
  }

  process.exit(ok ? 0 : 1);
}

main().catch((err) => {
  console.error(err?.stack ?? String(err));
  process.exit(1);
});
