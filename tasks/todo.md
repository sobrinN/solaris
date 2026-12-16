# Solaris — Active Task Tracker

> Previous tracks (Tracks 1–16, Studio UI Overhaul, Motion Skills Synthesis, HyperFrames M1–M6, Inspector QA Contract, T2 Text Channel, Bundled Offline Fonts, and Editorial Starter Upgrades) are complete and archived in git history.

---

## Completed

### 6. Global Space Play/Pause, Caption Font Sync, Opt-In AI Cuts, `meta/muse-ember-1.1` Default & Health Audit
- [x] **Global `Space` play/pause hotkey (`apps/studio-web/`)**: Relaxed `shouldIgnoreSpaceShortcut` so `Space` toggles playback after clicking timeline clips, ruler, splitter, tabs, range/color inputs, and buttons (preserving text inputs, selects, checkboxes/radios, modals, and Source Monitor media); moved timeline clip keyboard selection to `Enter`.
- [x] **Captions Inspector font & highlight sync (`apps/studio-web/`)**: Passed `activeCaptionFont` / `activeCaptionHighlightColor` from the active caption track to `InspectorPanel`, resolved `editorial_serif` default font (`Instrument Serif`), reset drafts on caption-free projects, and debounced/validated Captions tab color edits.
- [x] **Opt-in AI cutting discipline (`crates/agent-runtime/`, `skills/`)**: Added negation-aware `prompt_requests_cuts()` gating deterministic spine cuts/punch-ins, and updated Director/Razor/Refinement prompts and embedded skills so A-roll stays intact from `0.0s` at `scale: 1.0` unless the user explicitly asks for cuts/trims/silence removal.
- [x] **Default OpenRouter model (`crates/agent-runtime/src/advisor.rs`, `stt.rs`, `AiSettingsModal.tsx`)**: Promoted `meta/muse-ember-1.1` (and removed unavailable `:free` slug) to #1 in Director/Worker curated rosters, offline fallbacks, STT audio fallback, and UI auto-recommendation label.
- [x] **Health-check cleanup & docs sync**: Removed unused `canvasLabel` prop and `ShortcutTargetLike.getAttribute`, and synced stale asset/track/preset counts in `ARCHITECTURE.md`, `docs/MCP_AND_SKILLS.md`, `docs/ROADMAP.md`, and `tasks/lessons.md`.

### 1. Fix QA Black-Frame & "Opaque Backdrop" False Positives (`crates/media-engine`, `crates/server`, `crates/agent-runtime`)
- [x] **Normalize `[0:v]` PTS in QA composited frame capture (`crates/media-engine/src/frames.rs`)**:
  - Prepended `setpts=PTS-STARTPTS` on `[0:v]` and every overlay PNG input in `build_composite_frame_filter_complex`, bypassed `color=c=black[base]` for full-frame opaque transforms (`format=rgb24` directly), used `format=rgb24` + `:format=rgb` when `base` is needed, and validated non-empty PNG output in `capture_composited_frame_png` / `capture_overlay_only_frame_png`.
- [x] **Fix image/rate/EOF seeking in preview frame capture (`crates/server/src/backend.rs`)**:
  - Added `resolve_preview_frame_target` forcing `src_t = 0.0` for `MediaKind::Image`, scaling video seek offset by `playback_rate`, and clamping right-boundary seeks inside `duration_sec - 0.04`.
- [x] **Reconcile Pass-0 vs Pass-1 frame-count reporting (`crates/agent-runtime/src/swarm/qa/mod.rs`, `qa/vision.rs`)**:
  - Emitted `visual-frame-reverify` on targeted post-repair passes and merged cumulative counts into `visual-frame-capture` (`"Captured N timeline frame(s) in initial audit and re-verified M repaired clip frame(s)."`).
- [x] **Add regression tests**:
  - Added filtergraph unit tests, live FFmpeg mid-frame seek + EOF test in `frames.rs`, `resolve_preview_frame_target` test in `backend.rs`, and `merge_post_repair_checks` test in `qa/mod.rs`.

### 2. Fix `13.1px CSS` / `14px` Floor Contradictions Across Renderer, Starters, Repair & Skills
- [x] **Align starter assets & templates with effective post-scale `>= 14px` CSS (`crates/core-ir/src/starter_assets.rs`, `crates/core-ir/src/templates.rs`)**:
  - Raised all `< 14px` text across all 30 starter assets and templates to `>= 14px–15px` CSS (and bumped editorial/floating kickers & labels to `15px–16px`) with zero lint warnings.
- [x] **Align `skills/` and Repair prompt rules (`skills/captions-and-gfx/**`, `crates/agent-runtime/src/swarm/qa/repair.rs`)**:
  - Standardized `starter-assets.md` to `scale: 1.0` with the `authored_font_px * scale >= 14px` rule; updated `gfx-contract.md`, `move-playbook.md`, `visual-worlds.md`, and `repair.rs` from `11px–13px` to `>= 14px–15px` CSS.
- [x] **Account for `clip.transform.scale` in live preflight & repair (`crates/agent-runtime/src/tools/exec.rs`, `crates/agent-runtime/src/swarm/qa/repair.rs`)**:
  - Added `transform_scale` + `min_authored_font_px` to per-clip repair user JSON (keeping `system_prompt` static for prompt caching) and added `scale_font_floor_warning` in `timeline.set_transform` when scaling GFX clips below `0.99`.

### 3. Fix Real Video Polish Issues Found in Original vs. Edited Comparison
- [x] **Eliminate trailing black frame at export end (`crates/media-engine/src/export.rs`)**:
  - Added `compute_export_duration_sec` ignoring muted-track overhangs, over-read seeked inputs by `+0.15s`, and ran `setpts=PTS-STARTPTS,tpad=stop_duration=0.100:stop_mode=clone` before `trim=duration=...` (verified with live FFmpeg trailing-frame test).
- [x] **Snap floating `G1`/`T2` overlay out-points to shot cuts & protect faces across cuts (`crates/agent-runtime/src/swarm/qa/`, `crates/agent-runtime/src/swarm/llm.rs`, `skills/`)**:
  - Added `collect_footage_shot_cuts`, deterministic `overlay-cut-overhang` warning in `qa/checks.rs`, cut-seam sampling in `qa/vision.rs`, and per-shot `subject_safe_regions` + cut-aligned out-points + burned-in proper-noun verification in `llm.rs` and `skills/`.

### 4. Remove "Assets" Tab from Studio UI & Stop Auto-Saving GFX (`apps/studio-web`, `crates/agent-runtime`, docs)
- [x] **Simplify Studio sidebar tabs to `Prompt | Activity | Media` & delete dead Assets UI (`apps/studio-web/`)**:
  - Removed the `Assets` tab from `SwarmActivityPanel.tsx`, the `"Save"` button from `InspectorPanel.tsx`, `GFX_ASSET_DRAG_MIME` drop handling from `TimelinePanel.tsx`, `assets` state / `listAssets()` from `App.tsx`, and `"effects.library"` from `SwarmCursorLayer.tsx`.
  - Deleted `GfxBinPanel.tsx`, `GfxAssetCard.tsx`, `GfxAssetMenu.tsx`, `useGfxAssetSync.ts`, `gfxBinFilters.{ts,test.ts}`, `gfxAssetActions.{ts,test.ts}`, `dragPayloads.ts`, and `defaultTrackForGfxAsset`.
- [x] **Stop auto-saving generated GFX to Assets during swarm runs (`crates/agent-runtime/`)**:
  - Removed `save_asset` / `save_reusable_asset` / `build_reusable_asset_id` from `swarm/mod.rs` and `swarm/llm.rs`, and removed `"assets.save"` from `AgentRole::Gfx` in `tools/schemas.rs` (keeping backend `starter_code_assets` / `assets.search` / `/api/v1/assets` intact).
- [x] **Update documentation**:
  - Synced `DESIGN.md`, `ARCHITECTURE.md`, `README.md`, `docs/TIMELINE_IR.md`, `docs/MCP_AND_SKILLS.md`, and `tasks/lessons.md`.

### 5. Verification Gate
- [x] `cargo fmt --all -- --check` — passed
- [x] `cargo clippy --workspace --all-targets -- -D warnings` — passed (0 warnings)
- [x] `cargo test --workspace` — passed (`agent-runtime` 156, `core-ir` 25, `media-engine` 89, `server` 30, `mcp-server` all green)
- [x] `npm run typecheck` — passed
- [x] `npm test` — passed (`@solaris/gfx-runtime` 11/11, `@solaris/studio-web` 96/96)
- [x] `npm run build` — passed
- [x] `node tests/e2e/run-e2e.mjs --smoke --build` — passed (5/5)
