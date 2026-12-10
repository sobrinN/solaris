---
name: captions-and-gfx
description: Builds social safe-zone word-synced captions (T1), editorial kinetic HTML/GSAP titles (T2), and studio-grade deterministic motion graphics (G1) in Solaris. Use when generating or styling captions (including editorial_serif), placing T2 titles, choosing from the 30 starter GFX templates, picking spoken-cue visual moves from the 10-category move playbook, designing full-canvas programmatic scenes across 9 visual worlds, or authoring and linting custom GSAP animations. Not for audio mixing or color grading.
---

# Solaris Captions, T2 Titles & Programmable GFX Craft

Solaris composites **`T2` (kinetic titles)** above **`T1` (spoken captions)** above **`G1` (GFX overlays)** in both the Studio sandboxed iframe preview and dual-path headless Chromium export (static PNGs and multi-frame RGBA animated sequences up to 180 frames per clip).

## Deep References (Read Before Custom Authoring)

- **Motion Physics & Kinetic Choreography** (role-based eases, 15 kinetic type entrances + 8 exits, 14 choreography primitives, 3D camera/DOF/SVG): [references/motion-craft.md](references/motion-craft.md)
- **9 Visual Worlds & Surface Recipes** (glass, studio, monochrome, retro-print, editorial-paper, product-ui, logo-build, glass-folder, kinetic-type): [references/visual-worlds.md](references/visual-worlds.md)
- **10-Category Move Playbook & Blueprints** (curated 10-category spoken-cue → visual-move taxonomy + lint-clean Solaris HTML/CSS/GSAP blueprints): [references/move-playbook.md](references/move-playbook.md)
- **Seekable HTML/CSS/GSAP Sandbox Contract** (4 seek hooks, 5 bundled offline fonts + GSAP, `{{prop}}` escaping, hard lint rules & seek gotchas): [references/gfx-contract.md](references/gfx-contract.md)
- **Built-In Starter GFX Catalog** (exact `props_schema` of all 30 built-in assets): [references/starter-assets.md](references/starter-assets.md)

## 1. Word-Synced Captions (`T1`) & Burned-In Subtitle Protocol

1. **With speech media**: Ensure the primary speech asset on `V1` or `A1` has a populated transcript (`media.get_manifest` → `media.transcribe` if empty), then call `captions.generate_from_transcript` (maps timestamps across `V1` and `A1`, splits across `>0.6s` silences, sets safe-zone `y: 0.20`, replaces prior auto-captions).
2. **Burned-In Subtitle Hygiene & Proper-Noun Check**: If `burned_in_subtitles: true`, cross-check proper nouns (people, pets, places, songs) against the visible burned-in captions in video keyframes rather than relying blindly on Whisper STT phonetic guesses. NEVER stack loud yellow karaoke pills awkwardly above raw baked-in subtitles. Choose cleanly: use `editorial_serif` (`"Instrument Serif"` + `#E8C57B`) or a masked replacement pill aligned over `burned_in_subtitle_region`, place concise emphasis bursts clear of raw text, or use `T2` editorial titles and keep `T1` empty.
3. **Silent or Zero-Asset Videos (No Narration Transcript)**: Keep `T1` empty until narration audio exists and is transcribed. Never script phantom `T1` captions without speech (editorial titles without speech belong on `T2`).
4. Keep `words_per_burst` between **`2` and `4`** (hard QA cap is `6` words) and choose `preset` (`editorial_serif`, `minimal`, `karaoke`, `mono_caps`, or `neon_glow`). `editorial_serif` defaults `font_family` to `"Instrument Serif"` (when brand uses `"Sora"`) and warm highlight `#E8C57B` unless overridden or locked.

## 2. `T2` Kinetic Titles, Subject-First Safe Zones & Anti-Collision

Enforced automatically by `project.run_qa`:
- **Track Separation**: Place editorial kinetic typography titles and chapter hooks on **`T2`** (`gfx.place` with `track_id: "t2"`), graphic cards/lower-thirds/frames on **`G1`** (`track_id: "g1"`), and spoken subtitles on **`T1`**.
- **`9:16` Title-Safe Bounds**: Keep `T1`, floating `G1`, and floating `T2` inside **`x ∈ [-0.20, 0.20]`** and **`y ∈ [-0.35, 0.35]`** (avoids the bottom `22%` Reels/TikTok captions and right `15%` action rail). **`16:9` / `1:1` Safe Bounds**: `x ∈ [-0.35, 0.35]`, `y ∈ [-0.35, 0.35]`.
- **Subject-First Spatial Framing, Cut-Aligned Out-Points & Post-Place Transform**: `gfx.place` initializes `Transform2D` to `(0, 0, 1.0)`. Over `V1`/`V2` footage, **immediately follow `gfx.place` with `timeline.set_transform`** (keep default `scale: 1.0` so `authored_font_px * scale >= 14px` CSS) on `g1` or `t2` to place floating cards in **upper headroom (`6vh..22vh`, `y: -0.22..-0.30`)** or **lower-third edge (`72vh..82vh` above captions)**—NEVER dead-center (`y: 0.0`) over faces, eyes, microphones, or hands across any shot (`wide` vs `close-up` `subject_safe_regions`) they span (perimeter hairline frames stay at `(0,0)`). **Cut-aligned out-points**: floating `G1`/`T2` hooks, titles, and callout pills MUST finish exiting before the next `V1`/`V2` cut or `media.intelligence.scene_cuts` timestamp (`start_sec + duration_sec <= next_cut_sec`, completing fade-out before the cut; full-segment editorial borders/corner bugs are the only intentional exception). Keep **`|gfx.y - cap.y| >= 0.08`** and **`>= 4.0s` spacing** between floating cards.
- **Full-Canvas Programmatic `G1` Scenes**: Fill `position:fixed;inset:0;width:100vw;height:100vh` at `(0, 0)` with layered ambient gradients/grids across `100vh`. On `9:16`, keep foreground inside **`6vh..62vh`** when `T1` captions are active; when **no `T1` captions exist**, use a **3-zone CSS Grid (`grid-template-rows: auto 1fr auto; padding: 7vh 5vw 13vh;`)** spanning **`7vh..87vh`** (no bottom pitch-black void). **NEVER** add unsolicited scene counters (`01 / 06`, `ETAPA 02`) or fake bottom loading/progress bars.
- **Palette Cohesion & Anti-Dark-Box Restraint**: Over camera footage, keep `html, body { background: transparent !important; }` with zero full-screen backdrop/grain/vignette. Sample `footage_palette` (warm cream `#F4F1EA`, deep forest slate `#183123`, obsidian `#141915`, `1px` hairlines) instead of stamping dark translucent orange boxes (`rgba(16,9,9,0.9)` + `#F05A00`) on every card, and alternate visual forms across the edit. (For chroma-key exports, use solid opaque fills with `backdrop-filter: none`.)

## 3. Search 30 Starter Assets First, Pass Concrete Props Always

1. **Always call `assets.search` first**. Solaris ships **30** ready-made, brand-tokenized assets across 8 categories (`titles`, `cards`, `charts`, `code`, `social`, `callouts`, `overlays`, `textures`—including 4 editorial templates: `editorial-headline-split`, `magazine-frame-border`, `prompt-composer-card`, `editorial-profile-pill`; see [references/starter-assets.md](references/starter-assets.md)).
2. **Concrete Non-Empty `props` Rule**: Whenever placing a template via `asset_id`, **always pass concrete, non-empty `props`** matching its `props_schema`—never leave literal `{{placeholder}}` braces in visible HTML.
3. **Custom `inline_html`**: Lock **one Visual World** (`references/visual-worlds.md`) and pick **one Move Archetype** per beat (`references/move-playbook.md`). Call **`gfx.place`** directly (1–2 scenes per turn) with inline HTML.

## 4. Non-Negotiable Motion, Bundled Fonts & Sandbox Craft Rules

- **Root & 5 Bundled Offline Fonts**: `<div class="clip" data-start="0" data-duration="<sec>">`. **GSAP 3 (`window.gsap`)**, **5 offline font faces** (`Sora` 100–800, `Instrument Serif` regular 400 + italic 400, `Inter` 100–900, `JetBrains Mono` 100–800), and Brand `@font-face` fonts are **already injected offline**—pair `"Instrument Serif"` (normal + `<em>` italic) with `"Inter"` and `"JetBrains Mono"` freely with **zero** `<script src>`, `<link>`, `@import`, external URLs, `<video>`, `<audio>`, WebGL/Three.js, or non-deterministic JS (`Date.now`, `Math.random`, `setTimeout`, `setInterval`, `requestAnimationFrame`, `fetch`).
- **Role-Based Easing & Living Mid-Scene Motion**: Arrive slow (`expo.out` `0.45–0.9s`), exit 40–50% shorter (`power3.in` `0.25–0.35s` with `immediateRender: false`), cameras `power2.inOut`, springs `back.out(1.25–2.4)` on **transforms ONLY** (NEVER tween `filter: blur()` on `back`/`elastic`!). Scenes `> 3.0s` must run continuous deterministic mid-scene GSAP motion while keeping landed headlines still.
- **SVG, Typography & Palette Hygiene**: Use CSS Flex/Grid HTML for multi-word labels (never `<text>` over dense SVG graphs or `descendant_svg_trap` `.parent svg` selectors); tracking `>= -0.025em`; `0.42em` mask descender floor; `inset(-40% ...)` shadow-safe wipes; zero em/en dashes (`—`/`–`); no layout-reflow tweens (`width`/`top`/`left`/`letterSpacing`); no pre-roll `"$0"` counters. Honor `brand.lock_brand_palette` vs explicit prompt/footage palettes; keep semantic green `#2BD67B` and red `#FF5A5F`; hero fills `40%+`; every visible label keeps `authored_font_px * scale >= 14px` CSS (`>= 14–16px`).

## 5. Visual Verification

Call `preview.capture_frame` at timestamps where **`T2`, `T1`, and `G1` are active**, verify zero face/caption overlap, crisp legibility at 360px phone width, zero literal `{{...}}` braces, and palette cohesion, then run `project.run_qa`.
