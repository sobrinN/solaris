# MCP Server & Unified Skills Architecture

Solaris treats **MCP** and **Skills** as two complementary halves of agentic video editing:
- **MCP = The Hands**: Strongly-typed tools + live event bridge so internal swarm workers AND external agents (Codex, Antigravity, Claude Code, Cursor) mutate the exact same Rust Timeline IR.
- **Skills = The Craft**: Procedural directing, pacing, color, captioning, programmable GFX, audio mixing, and closed-loop QA workflows distilled into progressive-disclosure skill packages (`SKILL.md` + `references/*.md` + `agents/openai.yaml`).

---

## 1. Canonical MCP Tool Surface (44 Tools)

Transport: `stdio` (CLI coding agents) + `Streamable HTTP` (`/mcp`) with bearer token auth, `Origin`/`Host` validation, `Content-Type: application/json`, and tracked `Mcp-Session-Id` lifecycle (`POST` / `DELETE`).

| Group | Tools |
| --- | --- |
| `project.*` (8) | `project.list`, `project.create` (supports `template_id`), `project.get`, `project.run_qa`, `project.undo`, `project.redo`, `project.lock_track`, `project.unlock_track` |
| `media.*` (4) | `media.import`, `media.get_manifest` (silences, beats, `bpm`/`bpm_confidence`/`downbeats_sec`, `energy_sections`, `sfx_peak_onset_sec`/`sfx_tail_decay_sec`, scene cuts, peaks, LUFS, transcript), `media.extract_keyframes`, `media.transcribe` |
| `timeline.*` (9) | `timeline.place_clip`, `timeline.split_clip`, `timeline.trim_clip`, `timeline.delete_clip`, `timeline.set_transform`, `timeline.set_transition`, `timeline.set_speed`, `timeline.batch` (atomic multi-command batch with `dry_run` preflight), `timeline.inspect_clip` |
| `color.*` (4) | `color.set_grade` (Lift/Gamma/Gain, temp, tint, contrast, sat, exp, brightness, LUT, `vignette`, `grain`, `look_preset`), `color.compare_looks` (2x2 or 5-look contact sheet), `color.place_grade_clip` (FX adjustment clip with full grade + look/vignette/grain), `color.get_scope_stats` (grade/LUT/log metadata; pair with `preview.capture_frame` for visual verification) |
| `captions.*` (4) | `captions.generate_from_transcript`, `captions.place_script`, `captions.set_style`, `captions.update_clip` |
| `gfx.*` & `assets.*` (5) | `assets.search` (synonym-aware intent search across 30 starter + saved assets), `assets.save` (external MCP only; internal swarm authors bespoke `inline_html` directly), `gfx.place`, `gfx.update_clip` (both accept `html`/`html_source` aliases for `inline_html`, strip hallucinated `asset_id` when `inline_html` is provided, and accept `motion_assertions`), `gfx.lint_html` |
| `audio.*` (3) | `audio.set_mix` (`gain_db`, fades, `carve_against_voice`, `highpass_hz`, `presence_db`, `compress`), `audio.normalize_lufs`, `audio.enable_ducking` |
| `brand.*` (2) | `brand.get_playbook`, `brand.list_playbooks` |
| `preview.*` & `render.*` (5) | `preview.seek`, `preview.capture_frame` (returns composited/graded PNG for multimodal QA), `preview.capture_review_sheets` (`cut_seams`, `beats`, `phone_360` contact sheets), `preview.compare_reference` (SSIM/PSNR + diff heatmap against a reference image), `render.export` |

Every external MCP tool call passes `AgentRole::McpExternal` into `ProjectEngine::apply(...)`, automatically animating the external agent's cursor inside the Studio UI in real time.

### Refinement Mode Request Fields (`POST /api/v1/projects/{id}/swarm/run`)

REST and Studio callers can target existing cuts without regenerating the timeline:
- `mode`: `"auto" | "generate" | "refine"` (default `"auto"`, which resolves to `"refine"` when the project already has timeline clips; `"refine"` on an empty timeline returns HTTP `400`). In the Studio UI, prompts automatically send `"refine"` when clips exist and `"generate"` on blank timelines (users create a new project to start a fresh cut from zero).
- `selected_clip_ids`: optional `string[]` (max 64 safe clip IDs that exist on the project) passed as focused edit context.
- `playhead_sec`: optional finite `number >= 0` indicating the current playhead timestamp.
- `conversation_history`: optional `{ role: "user" | "assistant", text: string }[]` (last 12 turns, `<= 2000` chars each).
- Responses expose `refinement_summary: string | null` on `SwarmRunStatus`.

---

## 2. Progressive-Disclosure `skills/` Pack

Skills live in `solaris/skills/`, are compiled into the Rust binary via `include_dir!` (with `crates/agent-runtime/build.rs` watching `skills/` recursively), exposed via MCP Resources (`skill://<name>` and `skill://<name>/references/<file>.md`) + MCP `initialize` instructions, and recursively installed into external coding agents via `solaris-mcp install-skills --target codex|antigravity|gemini|claude|cursor`:

1. **`director-core`** (`SKILL.md` + 4 references: `tool-reference.md`, `direction-and-pacing.md`, `critique-and-qa.md`, `failure-recovery.md`): Master workflow router, intake & approval gate, Storyline Device × Camera Form direction, beat-grid tempo/bar math, 10-point jaw-drop checklist, 8-track execution order, closed multi-round visual QA rubric (Stranger/360px tests + repeated-notes diagnosis, max 3 rounds; injected into Vision QA via a cached system prompt), rollback via `project.undo`, and honest delivery disclosure.
2. **`talking-head-shorts`**: 0–3s hook framing, breath-safe jump-cut math (`>0.25s` silences with `0.12s` breath pads, contiguous placement), `1.00`↔`1.08–1.14` punch-in zooms, smart `9:16` eye-line framing, `V2` B-roll J/L cutaways every `3–5s`, and spoken-cue transparent `G1` overlay placement (`>= 4.0s` spacing).
3. **`faceless-explainer`**: Under-`3.5s` visual density contract, `A1` voiceover spine, cohesive Visual World selection, mandatory `ken_burns: true` on stills, beat-synced cutting (`±0.10s`), 10-category move-playbook alignment, and caption sync.
4. **`color-and-look`**: Honest `color.get_scope_stats` metadata check paired with `preview.capture_frame` visual verification, Log-to-Rec.709 numerical recovery table, global vs existing `fx` clip rules, brand `.cube` LUT blending (`0.65–0.85`), skin-tone discipline, and `G1`/`T1` overlay-surface contrast hygiene.
5. **`captions-and-gfx`** (`SKILL.md` + 5 references: `motion-craft.md`, `move-playbook.md`, `gfx-contract.md`, `starter-assets.md`, `visual-worlds.md`): Caption-aware social `9:16`/`16:9` safe zones (`8vh..84vh` full stage on `9:16` when no `T1` captions exist), visual hygiene rules (no blurred ghost cards, uniform badges/icons, non-redundant copy), all 5 caption presets (`neon_glow`, `karaoke`, `mono_caps`, `minimal`, `editorial_serif`), 9 Visual Worlds CSS system, role-based GSAP motion physics, 15 kinetic typography entrances + 8 exits, 14 choreography primitives, 10-category 266-move programmatic GFX playbook + scrub-safe Solaris blueprints, searching all 30 starter assets across 8 categories first, mandatory post-place `timeline.set_transform` offset on floating `g1`, `motion_assertions` verification, and the full deterministic offline HTML/CSS/GSAP seekable sandbox contract (`window.gsap`, bundled `Sora` + Brand `@font-face`, elastic `window.__solarisDuration` scaling, 4 seek hooks, `{{prop}}` escaping, 128 KB limit).
6. **`audio-and-mix`**: Voice-first `-14.0 LUFS` normalization (respecting the `±12 dB` safety clamp), `A2` music beds (`-14` to `-18 dB` base gain) with `-18.0 dB` FFmpeg sidechain ducking, click-free `0.05–0.20s` fades, event-locked SFX peak discipline, muted B-roll scratch audio, and honest "measured via LUFS, not listened to" reporting.
