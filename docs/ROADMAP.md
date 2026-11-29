# Solaris Development Roadmap

## Phase 1 — Foundation & Canonical Engine (Complete)
- [x] Project governance & documentation (`README.md`, `ARCHITECTURE.md`, `DESIGN.md`, `AGENTS.md`, `docs/*`)
- [x] `crates/core-ir`: Canonical 7-track Timeline IR, atomic commands, undo/redo, track locks, Brand Playbook & Saved Code Asset schemas
- [x] `crates/media-engine`: `AssetStorage` trait (`LocalFsStorage`), FFmpeg/FFprobe probing, log detection, silence detection, LUFS loudness, waveform peak extraction, proxy generation
- [x] `crates/server`: `axum` 0.8 HTTP + WebSocket daemon, range media streaming, background media analysis, workspace persistence
- [x] `packages/engine-client` + `apps/studio-web`: Solar Horizon Pre-Editor Chat + 6-Panel Live NLE Studio + Hybrid Swarm Cursors + Brand Playbook Drawer

---

## Phase 2 — Tauri v2 Desktop, WebGL2 Scopes, GFX Runtime & Dual-Path Export (Complete)
- [x] Phase 1 review fixes: persistent `activity_log` hydration, spread-out Swarm Cursors, Recent Projects, constant-memory `ReaderStream` media streaming, macOS Homebrew FFmpeg + Chromium auto-discovery
- [x] Brand Playbook Reference Media & Media Kit (`POST/PATCH/DELETE /api/v1/brands/{id}/media`, `.cube` 3D LUT parsing & `/lut` JSON endpoint)
- [x] Thin Tauri v2 desktop wrapper (`apps/desktop/src-tauri`) embedding `solaris_server::spawn_embedded` on `127.0.0.1:0` with session bearer token + `engineBridge.ts`
- [x] Real-time WebGL2 shader canvas (Lift/Gamma/Gain, Exposure, Contrast, Saturation, Temp, Tint, `.cube` 3D LUT) + authentic Rec.709 Luma Waveform & Cb/Cr Vectorscope
- [x] Sandboxed HTML/GSAP GFX preview runtime (`packages/gfx-runtime`) with `--brand-*` CSS token injection, `postMessage` seek, and typed JSON Schema Inspector controls
- [x] Dual-path FFmpeg export filtergraph (`crates/media-engine/src/export.rs`) supporting MP4, ProRes 4444 MOV Alpha, WebM VP9 Alpha, `-14 LUFS` `loudnorm`, and `sidechaincompress` music ducking + `ExportModal`

---

## Phase 3 — OpenRouter Multimodal Swarm, MCP Server & Skills (Complete)
- [x] Native Rust OpenRouter client (`crates/agent-runtime`) with live Model Advisor (`GET /api/v1/models` modality inspection), SSE streaming, and fallback routing
- [x] Director + 6-role parallel Swarm (`razor`, `broll`, `grade`, `caps`, `gfx`, `mix`) executing against `ProjectEngine` track locks
- [x] Local FFmpeg 8 `whisper` filter / OpenRouter STT word-level transcription pipeline (`crates/media-engine/src/transcribe.rs`)
- [x] Built-in `crates/mcp-server` (`stdio` + Streamable HTTP `/mcp`) + `skills/` pack (`include_dir!` + `skill://*` MCP resources + `solaris-mcp install-skills`)

---

## Phase 4 — Multimodal QA Loop, Templates & OSS Release (Complete)
- [x] Automatic Stage-3 Playback QA pass (`run_qa_pass` + `POST /api/v1/projects/{id}/qa` + `project.run_qa` MCP tool: `preview.capture_frame` hook/mid/climax inspection, Log-to-Rec.709 recovery, `-14 LUFS` & `-18 dB` ducking checks, `9:16` safe-zone & GFX overlap fixes, and deterministic HTML lint)
- [x] Starter Talking-Head & Faceless Explainer templates (`GET /api/v1/templates`, `template_id` on project creation, `solaris://templates` MCP resource) + community Code-Asset registry (`solaris.asset-pack/v1` import/export endpoints, `solaris://assets/pack` MCP resource, and Studio UI Import/Export)
- [x] Dockerized `solaris-server` (`Dockerfile`, `.dockerignore`, `docker-compose.yml`, `.env.example`) + AWS SigV4 `S3Storage` backend adapter (`crates/media-engine/src/s3_storage.rs`) for optional Web SaaS / R2 / MinIO deployment

---

## Phase 5 — HyperFrames Craft, QA & Parity Upgrades (M1–M6 Complete)
- [x] **M1 — Static GFX Linter Parity & Skill Continuity**: Synchronized Rust (`crates/agent-runtime/src/lint.rs`) and TypeScript (`packages/gfx-runtime/src/lint.ts`) static linters verified against a shared 30-case parity corpus (`packages/gfx-runtime/test/lint_parity_cases.json`), plus expanded motion craft doctrine (15 kinetic entrances, 8 exits, 14 choreography primitives).
- [x] **M2 — Chromium CDP DOM/Contrast/Craft Audit & Review Sheets**: Headless Chromium CDP DOM/WCAG contrast/overflow/rotation auditing (`audit_project_gfx_via_chromium`), pure-Rust PNG codec + review contact sheets (`preview.capture_review_sheets`: `cut_seams`, `beats`, `phone_360`), and Repair-loop wiring.
- [x] **M3 — 26-Asset Starter Motion Pack & Intent Search**: 26 zero-warning starter GFX components across 8 categories (`crates/core-ir/src/starter_assets.rs`), synonym-aware intent search (`assets.search` & Studio `GfxBinPanel`).
- [x] **M4 — Audio Rhythm Intelligence & Voiceover Spectral Carving / FX**: Pure-Rust FFT BPM/downbeat/energy/SFX-anchor analysis (`crates/media-engine/src/analyze.rs`) and FFmpeg voiceover spectral carving, HPF, 3 kHz presence EQ, and compression (`audio.set_mix` + Inspector controls).
- [x] **M5 — Seam Transitions, Speed Ramps, Color Looks & Static-Hold Dedup**: Native FFmpeg `xfade`/`acrossfade` (`timeline.set_transition`), normalized speed ramps (`timeline.set_speed`), 5 canonical hyphenated look presets (`solar-warm`, `teal-orange`, `noir-contrast`, `clean-editorial`, `vintage-film`) + vignette/grain + `color.compare_looks`, WebGL/Inspector/FX-stacking parity, and Chromium static-hold frame deduplication.
- [x] **M6 — Agent Ergonomics, Elastic G1 Timing & Reference Diff**: `timeline.batch` `dry_run` preflight, `timeline.inspect_clip`, elastic `window.__solarisDuration` proportional seek scaling, `MotionAssertion` schema/exec/CDP evaluation, and SSIM/PSNR `preview.compare_reference`.
- [x] **Opaque-Box E2E Smoke Harness (`tests/e2e/`)**: Zero-dependency Node.js runner (`node tests/e2e/run-e2e.mjs --smoke --build`) validating HTTP/WS, Streamable HTTP & stdio MCP, `@solaris/gfx-runtime`, and FFmpeg export end-to-end.
