# Solaris Opaque-Box E2E Test Suite

Zero-dependency Node.js ESM (`>= 22`) opaque-box end-to-end test harness driving Solaris's public interfaces (`solaris-server` HTTP `/api/v1/*`, WebSocket `/api/v1/ws`, Streamable HTTP `/mcp`, `solaris-mcp serve` stdio JSON-RPC, `@solaris/gfx-runtime` ESM exports, and FFmpeg/FFprobe output verification).

## Prerequisites

- **Node.js** `>= 22` (verified on `v26.13.0`)
- **FFmpeg & FFprobe** on `PATH` (or via `SOLARIS_FFMPEG_PATH` / `SOLARIS_FFPROBE_PATH`)
- **Rust / Cargo toolchain** (to build `solaris-server` and `solaris-mcp` if binaries are not already built)
- **Google Chrome / Chromium** (optional for non-GFX tests; required for Chromium CDP overlay rendering & DOM/contrast QA checks — auto-detected on macOS at `/Applications/Google Chrome.app/Contents/MacOS/Google Chrome` or via `SOLARIS_CHROME_PATH`)
- **Built `@solaris/gfx-runtime`** (`npm run build --workspace=@solaris/gfx-runtime` if `packages/gfx-runtime/dist/index.js` is absent)

## Running Tests

Run all commands from `solaris/`:

```bash
# Run the E2E smoke suite (builds binaries if missing or with --build)
node tests/e2e/run-e2e.mjs --smoke --build

# Run all currently implemented suites (smoke + any optional tier directories present)
node tests/e2e/run-e2e.mjs

# Filter by test name regex and emit structured JSON
node tests/e2e/run-e2e.mjs --smoke --pattern "MCP" --json

# Keep temporary SOLARIS_DATA_DIR and fixture directories for debugging
node tests/e2e/run-e2e.mjs --smoke --keep-tmp

# Run the smoke file directly via node --test
node --test tests/e2e/tests/harness_smoke.test.mjs
```

### CLI Flags

| Flag | Description |
|---|---|
| `--smoke` | Run `tests/harness_smoke.test.mjs` (standalone if `--tier` is omitted). |
| `--tier <1\|2\|3\|4\|all>` | Select optional tiered suite(s) under `tests/tier{1..4}/` when present (default: `smoke` plus any existing tier directories). |
| `--feature <F1..F14>` | Filter optional `tier1`/`tier2` test files by `fNN_` prefix (e.g. `F1`, `f08`). |
| `--pattern <regex>` | Filter test names via `node:test` `testNamePatterns`. |
| `--build` | Run `cargo build -p solaris-server -p solaris-mcp-server` before executing tests. |
| `--json` | Emit structured JSON `{ ok, durationMs, tiers, features, totals, failures }` to stdout (redirecting build output to stderr). |
| `--keep-tmp` | Sets `SOLARIS_E2E_KEEP_TMP=1` to preserve ephemeral `SOLARIS_DATA_DIR` and fixture temp dirs. |
| `-h, --help` | Print CLI usage. |

Exit code is `0` if and only if all suites succeed and `failed === 0 && cancelled === 0 && total > 0 && passed === total`, and `1` otherwise.

### Environment Variables

| Variable | Purpose |
|---|---|
| `SOLARIS_SERVER_BIN` | Override path to `solaris-server` binary (fails fast if explicitly set to a nonexistent path; default: `target/debug/solaris-server`, then `target/release/solaris-server`). |
| `SOLARIS_MCP_BIN` | Override path to `solaris-mcp` binary (fails fast if explicitly set to a nonexistent path; default: `target/debug/solaris-mcp`, then `target/release/solaris-mcp`). |
| `SOLARIS_CHROME_PATH` | Override Chrome/Chromium executable path. |
| `SOLARIS_FFMPEG_PATH` / `SOLARIS_FFPROBE_PATH` | Override FFmpeg / FFprobe binary paths. |
| `SOLARIS_E2E_KEEP_TMP` | Set to `1` to preserve ephemeral temp directories. |

## Directory Layout

```
solaris/tests/e2e/
├── run-e2e.mjs                 # Zero-dep CLI tier runner
├── README.md                   # Suite documentation
├── lib/
│   ├── server.mjs              # Ephemeral solaris-server manager + HTTP/auth/project/export client
│   ├── mcp.mjs                 # Streamable HTTP /mcp + solaris-mcp stdio JSON-RPC clients
│   ├── ws.mjs                  # /api/v1/ws WebSocket subscriber & event waiter
│   ├── fixtures.mjs            # Deterministic FFmpeg video/audio/PNG, .cube LUT, HTML GFX, legacy JSON generators
│   ├── gfx.mjs                 # @solaris/gfx-runtime ESM bridge & SavedCodeAsset builder
│   ├── media.mjs               # ffprobe, ebur128 loudness, alpha stream & PNG pixel inspection
│   └── assertions.mjs          # Opaque-box HTTP/MCP/JSON-RPC/PNG/media/track assertions
└── tests/
    └── harness_smoke.test.mjs  # End-to-end driver, HTTP/WS/MCP, GFX runtime & FFmpeg export smoke suite (5 tests)
```

> **Note:** The runner also supports optional `tests/tier1/`–`tests/tier4/` directories via `--tier` / `--feature` if expanded multi-tier suites are added later; currently `harness_smoke.test.mjs` is the active E2E suite (complemented by Rust unit/integration tests via `cargo test --workspace` and TS unit/parity tests via `npm test`).

## Workspace Isolation & Non-Cheating Policy

- All E2E code lives strictly inside `solaris/tests/e2e/` with zero modifications to `solaris/Cargo.toml` or `solaris/package.json`.
- Every server instance binds `SOLARIS_PORT=0` on `127.0.0.1` with a fresh temporary `SOLARIS_DATA_DIR`, strips inherited developer credentials (`SOLARIS_AUTH_TOKEN`, `OPENROUTER_API_KEY`), and tears down child processes and temp dirs automatically on `stop()` or process exit.
- Tests interact exclusively with Solaris's public runtime contracts and never depend on internal Rust modules or mocked outputs.
