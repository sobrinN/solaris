# Solaris — Active Task Tracker

> Tracks 1–16, the Studio UI Overhaul, Motion Skills Synthesis, and Real-Footage Editing / Whisper STT / Color Parity / Studio Media Bin work are complete and archived in git history.

---

## Active

(No active tasks)

---

## Completed

- [x] **Inspector Role & >= 80/100 QA Contract + Auditor/Repair Fixes**:
  - **Core IR & UI Role Parity**: Added `AgentRole::Inspector` (`"inspector"`) across `core-ir`, `engine-client`, `agent-runtime` (`skills.rs`, `tools/schemas.rs`, `refine.rs`), and `apps/studio-web` (`StudioHeader`, `SwarmActivityPanel`, `SwarmCursorLayer`).
  - **Deterministic GFX Seek & Rotation Fixes (`media-engine`, `gfx-runtime`)**: Auto-tracked `gsap.timeline(...)` in `window.__solarisAutoTimelines`, reported uncaught runtime script errors (`script_runtime_error`), expanded seek change signatures, scoped `svg_hubs` per concentric `<svg>` dial to eliminate `#walkers` false positives, excluded straight-line translation from `rotation_pivot_drift`, and added fast single-clip `audit_single_gfx_clip_via_chromium` for Layer A live preflight.
  - **Live Preflight & QA Fixes (`agent-runtime`)**: Wired `SolarisBackend::audit_gfx_clip_html` into `gfx.place`/`gfx.update_clip` with immediate `inspector-01` cursor pulses + scene-worker Turn-2 self-heal; fixed `qa/mod.rs` duplicate `vision-unresolved` vs `dom-audit` emission; repaired warnings across all rounds; raised `QA_PASS_SCORE = 80`; upgraded `qa/vision.rs` & `qa/repair.rs` for motion/contrast/subtitle visual checks.
  - **Bounded `Inspector` Gatekeeper Loop (`swarm/inspector.rs`, `swarm/mod.rs`, `swarm/refine_run.rs`, `routes/agent.rs`)**: Enforced `score >= 80 && issue_count == 0` across up to 4 bounded rounds (`MAX_INSPECTOR_ROUNDS = 4`) with live `SwarmProgress` `qa_report` streaming, cross-track specialist dispatch (`razor`/`broll`/`grade`/`caps`/`mix` + `G1`), best-revision `undo` rollback on regressions, and plateau breaking.
  - **Entertaining Live UI & Docs**: Streamed `inspector-01` playhead seeks onto `program.stage`, added compositor-only `scaleX` `80+` quality meter bar with `80` marker + pass/target badge in `SwarmActivityPanel.tsx`, auto-enabled swarm cursors during manual `Repair`, and updated `skills/director-core/references/critique-and-qa.md`, `docs/TIMELINE_IR.md`, and `tasks/lessons.md`.

- [x] **HyperFrames Strength Extraction & Solaris Production Upgrades (M1–M6)**:
  - **M1**: Expanded static HTML/CSS/GSAP/SVG linter parity (`lint.rs` ↔ `gfx-runtime/src/lint.ts`, `lint_parity_cases.json`) with actionable `Fix:` hints and `motion-doctrine` / `seam-craft` skills updates.
  - **M2**: Chromium CDP DOM/safe-zone/craft/motion audit (`gfx_render.rs` + `qa/{mod,checks,vision,repair}.rs`), pixel-sampled WCAG 2.1 AA contrast audit (`4.5:1` normal / `3.0:1` large in CSS design-space px) with `suggested_color`, and pure-Rust PNG multi-mode review contact sheets (`frames.rs` + `preview.capture_review_sheets`).
  - **M3**: Curated 26-asset `--brand-*` starter GFX component pack (`core-ir/src/starter_assets.rs` + `GfxBinPanel.tsx` + `starter-assets.md`) and intent/synonym `assets.search` (`tools/asset_search.rs`).
  - **M4**: Pure-Rust multi-band spectral-flux + DP beat/downbeat/BPM, energy sections & SFX anchors (`analyze.rs` + `MediaIntelligenceManifest`), and voiceover frequency carving / speech cleanup FX (`AudioSettings`, `export.rs`, `InspectorPanel.tsx`).
  - **M5**: Native clip seam transitions (`xfade`/`acrossfade`), clip speed ramps (`setpts` + chained `atempo`), static-hold frame dedup (`gfx_render.rs`), and color look presets + vignette/grain + `color.compare_looks` (`export.rs`, `frames.rs`, `WebGLProgramStage.tsx`).
  - **M6**: `timeline.batch` `dry_run` validation, `timeline.inspect_clip` preflight, declarative `MotionAssertion` checks, elastic `G1` `window.__solarisDuration` adaptation (`compile.ts` + `gfx_render.rs`), and pure-Rust SSIM/PSNR `preview.compare_reference` (`frames.rs`).
- [x] **QA Scoring, DOM Safe-Zone & Duration Parser Fixes**:
  - **Duration Parser (`crates/agent-runtime/src/swarm/mod.rs`)**: Trim leading/trailing `.` from tokens in `infer_target_duration_from_prompt` so sentence-ending durations like `"30 segundos."` or `"45s."` parse instead of falling back to `24.0s`.
  - **Safe-Zone & Diacritics Alignment (`llm.rs`, `repair.rs`, `skills/captions-and-gfx/**`)**: Aligned 9:16 no-caption 3-zone CSS Grid scaffold from `padding: 7vh 5vw 9vh` (`7vh..91vh`) to `padding: 7vh 5vw 13vh` (`7vh..87vh`, strictly inside `6vh..88vh`), and added native-language diacritics & headline-count accuracy guidance.
  - **Chromium DOM Auditor (`crates/media-engine/src/gfx_render.rs`)**: Fixed case-sensitive `el.tagName === 'SVG'` check (using `.toUpperCase()`) that caused `first_frame_empty` false positives on inline `<svg>` scenes; deduplicated ancestor/descendant `outside_safe_zone`/`caption_zone_collision` nodes; collapsed sibling `outside_safe_zone` warnings per violated edge per clip; and skipped single-sample transient `dom_overlap` during GSAP entrance tweens.
  - **QA Scoring (`crates/agent-runtime/src/swarm/qa/mod.rs`)**: Capped total `QaSeverity::Warning` deductions at 25 points so issue-free renders with polish warnings pass at `>= 75/100` instead of failing on warning inflation.
- [x] **Reconciliation, Quality Cleanup & Documentation Currency**:
  - **Media Engine (`crates/media-engine`)**: Fixed `export.rs` `.expect` removal, safe transition duration clamping & `xfade`/`acrossfade` timing, normalized `SpeedRampPreset` duration & `Voice`/`Music` pre-trim `playback_rate` scaling, `BRoll` solo parity, `frames.rs` RAII `TempDirGuard` / path validation / `resize_rgba_area_bilinear` export, and `gfx_render.rs` dead-field/attribute cleanup.
  - **Core IR, Agent Runtime & Server (`crates/{core-ir,agent-runtime,server,mcp-server}`)**: Added `brightness` & `motion_assertions` validation and `SplitClip` `playback_rate` scaling; synced `schemas.rs` ↔ `exec.rs` for `audio.set_mix` carving/FX, `motion_assertions`, and `color.place_grade_clip`; tightened `preview.compare_reference` confinement and offloaded review-sheet composition to `spawn_blocking`; propagated `vignette`/`grain`/`look_preset` in server FX stacking; removed unused Cargo deps and dead `set_stt_model`.
  - **Frontend Parity (`apps/studio-web`)**: Unified 5 canonical hyphenated look presets across `colorLooks.ts` / `WebGLProgramStage.tsx` / `InspectorPanel.tsx`; added Inspector controls for look presets, vignette/grain, transitions, and speed ramps; wired `playback_rate` & `v2` solo in audio/preview; added `SYNONYM_GROUPS` parity in `gfxBinFilters.ts`.
  - **E2E & Docs (`tests/e2e/`, `README.md`, `ARCHITECTURE.md`, `DESIGN.md`, `AGENTS.md`, `docs/`, `skills/`, `tasks/`)**: Reconciled `tests/e2e/run-e2e.mjs` & `tests/e2e/README.md` with the active 5-test smoke suite; updated all docs and skills to 44 MCP tools, 26 starter GFX assets, `Repair` naming, and M1–M6 capabilities; removed obsolete `tasks/back and forth.md` planning log with zero broken references.
