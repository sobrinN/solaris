---
name: talking-head-shorts
description: Cuts and paces vertical 9:16 talking-head shorts, Reels, and TikToks in Solaris using breath-safe jump cuts, 0–3s retention hooks, alternating punch-in zooms, subject-first headroom/perimeter GFX (G1) & editorial T2 titles, palette-cohesive styling, burned-in subtitle hygiene, and B-roll restraint. Use when editing speaker-led footage, podcast clips, creator reels, or removing silences on V1/V2. Not for faceless slideshows or non-Solaris editors.
---

# Solaris Talking-Head Shorts Craft

Use this skill whenever the primary spine is a human speaker on `V1` (typically `vertical9x16`, `1080×1920`, 30fps).

## 1. Pre-Cut Inspection & Visual Scouting

1. Call `media.get_manifest` for the A-roll asset. Read `silences`, `transcript`, `duration_sec`, and `integrated_lufs`.
2. If `has_audio: true` and `transcript` is empty, call `media.transcribe` before planning cuts.
3. Call `media.extract_keyframes` at `[0.5, mid, near_end]` (or review attached video proxies) to scout:
   - **`subject_safe_regions`**: exact positions of eyes, face, hands, and microphones vs. clear headroom (`6vh..22vh`), perimeter, and lower-third bands—explicitly noting **per-shot framing shifts** (e.g., wide/medium headroom band vs. tight close-up eye/glasses band) so `T2`/`G1` titles stay strictly clear of faces and eyes in **every** shot they span.
   - **`burned_in_subtitles` & `burned_in_subtitle_region`**: whether raw subtitles are already baked into the footage. When `burned_in_subtitles == true`, **cross-check proper nouns** (people, pets, places, songs) against the visible burned-in captions in keyframes rather than trusting Whisper STT phonetic guesses.
   - **`footage_palette`**: 3–5 harmonious `#RRGGBB` colors sampled from wardrobe, lighting, and environment (unless `brand.lock_brand_palette` is `true`).

## 2. 0–3s Retention Hook

- **Frame 0 starts cleanly**: Place the opening `V1` clip at `start_sec: 0.0`. **ONLY trim leading dead air (`source_in_sec`) or apply a `1.08–1.12` punch-in when the user explicitly requests cuts, trimming, silence removal, or tighter pacing**; otherwise preserve the full source footage intact from `source_in_sec: 0.0` at `scale: 1.0`.
- **Visual emphasis**: Pair the opening `0.0–2.6s` hook with either:
  - A **`1.08–1.12` punch-in** via `timeline.set_transform` on `v1` (only when cuts/punch-ins are requested), OR
  - An editorial borderless headline (`editorial-headline-split` on **`t2`** via `gfx.place(..., track_id: "t2")` offset to upper headroom `y: -0.25`) or `magazine-frame-border` / `chapter-title-solar` on `g1`.

## 3. Breath-Safe Jump-Cut Math (`V1` — Opt-In Only)

**ONLY cut, split, trim, or remove silences when the user's prompt explicitly asks for cuts, trimming, silence/pause removal, jump cuts, shortening, or faster pacing.** When the user does NOT ask for cuts (e.g., they only asked for captions, color grading, titles, or audio mix), place the full `V1`/`A1` clip intact from `source_in_sec: 0.0` at `scale: 1.0` with ZERO splits or silence cuts.

When cuts ARE requested, remove dead pauses while keeping delivery natural—never chop consonants or leave `> 0.40s` gaps on `V1`:

1. Read `silences` (`[{ start_sec, end_sec }]`) from `media.get_manifest`.
2. **Cut threshold**: Remove any silence with `duration_sec > 0.25`.
3. **Breath-safe pad**: Keep **`0.12s`** before speech resumes and **`0.12s`** after a phrase ends (`0.24s` total around trimmed cuts) so cuts breathe cleanly without robotic clicks.
4. **Contiguous timeline placement**: Place kept speech segments sequentially with `0.0s` `V1` gaps (or `split_clip` → `delete_clip` → `trim_clip` when refining).
5. **Disguise jump cuts with alternating punch-ins**: Alternate `scale` across consecutive `V1` clips (`1.00` → `1.08` → `1.00` → `1.12`, capped at `1.15`) and apply `0.05s` `fade_in_sec`/`fade_out_sec` via `audio.set_mix` to prevent audio clicks.

## 4. Smart `9:16` Reframing

- When `canvas.aspect_preset` is `vertical9x16` and raw A-roll is `16:9` landscape, adjust `x` in `[-0.18, +0.18]` to keep eyes centered horizontally and positioned in the **upper third** so `T1` captions sit over torso/chest, never across mouth or eyes.
- Verify framing with `preview.capture_frame` at `0.5s` and after the first punch-in cut.

## 5. Single-Video B-Roll Restraint (`V2`) & Editorial Typography (`T2` + `G1`)

- **B-Roll Cutaways (`V2`)**: Insert genuine secondary `b_roll`/still cutaways (`ken_burns: true` on images, `gain_db: -99`) every **`3.0–5.0s`** for **`1.5–3.0s`** while `V1` dialog continues underneath. **Single-Video B-Roll Restraint**: when no separate B-roll/still media exists in `media_pool`, **leave `V2` empty**—NEVER fabricate muted `V2` duplicate clones of `V1` A-roll.
- **Typography & `T2` Title Channel**: All 5 font faces (`Sora`, `Instrument Serif` normal & italic, `Inter`, `JetBrains Mono`) are bundled offline. Pair `"Instrument Serif"` (normal + `<em>` italic) with bold `"Inter"` and `"JetBrains Mono"` micro-metadata, placing editorial kinetic headlines/callouts on **`T2`** (`gfx.place(..., track_id: "t2")`) cleanly above `T1` and `G1`.
- **Palette Cohesion & Anti-Dark-Box Restraint**: Sample colors from `footage_palette` (warm cream `#F4F1EA`, deep forest slate `#183123`, obsidian `#141915`, subtle `1px` hairlines) instead of stamping dark translucent orange boxes (`rgba(16,9,9,0.9)` + `#F05A00`) on every moment. Alternate visual forms across the cut: cream UI `prompt-composer-card` → perimeter `magazine-frame-border` hairline → borderless `T2` `editorial-headline-split` → sleek `editorial-profile-pill` / `lower-third-solar`. Always pass concrete non-empty `props` (never `{{placeholder}}` braces).
- **Subject-First Spatial Framing & Cut-Aligned Out-Points**: Place overlays strictly in **upper headroom (`6vh..22vh`, `y: -0.22..-0.30`)**, **compact lower-third edge (`72vh..82vh` clear above captions)**, or **perimeter hairline frames (`inset: 4vh 4vw`)**—NEVER dead-center (`y: 0.0`) over eyes, faces, microphones, or hands in any shot they span. **Cut-aligned out-points**: floating `G1`/`T2` hooks, titles, and callout pills MUST finish exiting before the next `V1`/`V2` cut or `media.intelligence.scene_cuts` timestamp (`start_sec + duration_sec <= next_cut_sec`, completing fade-out before the cut) so callouts never linger into the next shot and opening hooks never bleed across a cut into a tight close-up face (full-segment editorial borders/corner bugs are the only intentional exception). Keep `>= 4.0s` breathing room between floating cards, `html, body { background: transparent !important; }`, zero full-screen vignette/grain on `G1` over footage, and enter/exit cleanly in the last `0.30–0.40s`.

## 6. Burned-In Subtitle Protocol (`T1`)

- **If `burned_in_subtitles: true`**: Cross-check all proper nouns (people, pets, places, songs) against the visible burned-in captions in keyframes instead of relying blindly on Whisper STT guesses. Never awkwardly stack loud yellow karaoke pills right above raw burned-in subtitles. Either use **`editorial_serif`** (harmonized serif pill defaulting to `"Instrument Serif"` + `#E8C57B`) / a crisp replacement pill aligned over `burned_in_subtitle_region`, place concise emphasis captions clear of the raw text, or rely on `T2` editorial titles and keep `T1` empty when replacement subtitles aren't needed.
- **If `burned_in_subtitles: false`**: Call `captions.generate_from_transcript` (`2–4` words/burst); prefer `editorial_serif` for refined editorial/creator reels or `minimal`/`karaoke`/`mono_caps`/`neon_glow` to match the world.

## 7. BANNED Talking-Head Defaults

- Leaving `> 0.40s` black gaps between `V1` clips, or making unsolicited cuts/trims/silence removals when the user did not ask for cuts.
- Fabricating muted `V2` duplicate clones of `V1` A-roll when no separate B-roll/still media exists.
- Stamping repetitive dark-orange translucent boxes on every beat instead of alternating palette-cohesive visual forms.
- Placing `G1`/`T2` cards dead-center (`y: 0.0`) over faces, eyes, microphones, or hands, letting floating `G1`/`T2` hooks or callout pills bleed past a `V1`/`V2` or `scene_cuts` boundary into a tight close-up, or stacking two cards within `4.0s`.
- Awkwardly stacking loud yellow `T1` karaoke pills directly above raw `burned_in_subtitles`, copying Whisper STT proper-noun guesses without checking burned-in captions, or leaving literal `{{...}}` placeholder braces in rendered GFX.
