# Direction, Pacing & Anti-Slop Rules

**The bar is jaw-dropping, not technically valid.** A cut or programmatic video can pass every automated QA check and still feel flat, slow, or generic. The difference is never last-minute polish—it is making structural, visual, and rhythmic decisions up front as **exact numbers**.

## Table of Contents

1. [Pick a Storyline Device × Camera Form](#1-pick-a-storyline-device--camera-form)
2. [Seam Continuity Law, Film Current & Carriers](#2-seam-continuity-law-film-current--carriers)
3. [Turn Adjectives Into Numbers](#3-turn-adjectives-into-numbers)
4. [Beat-Grid Tempo, Sustained-Motion Routes & Energy Arc Math](#4-beat-grid-tempo-sustained-motion-routes--energy-arc-math)
5. [The 10-Point Jaw-Drop Checklist](#5-the-10-point-jaw-drop-checklist)
6. [Top Visual Moves Quick-Pick & Pre-Edit Shotlist Template](#6-top-visual-moves-quick-pick--pre-edit-shotlist-template)
7. [BANNED Amateur Defaults](#7-banned-amateur-defaults)

---

## 1. Pick a Storyline Device × Camera Form

Before placing a single clip, run the **3-Option `DEVICE × FORM` Discipline**: mentally test **3 structurally distinct `DEVICE × FORM` concepts** (never 3 variations of plain cuts), pick the strongest one, and name a **concrete physical medium rather than a vague mood** (e.g., *"smoked glass panes lit by one amber rim"* instead of *"dark tech vibe"*). A sequence of plain cuts between unrelated cards feels like a slideshow; a deliberate device × form feels directed.

| Storyline Device | What the Viewer Sees |
| --- | --- |
| **Result first** | The finished payoff, output, or boldest claim lands at `t=0.0s`, then the video pulls back to prove how it works. |
| **One object across the system** | A single concrete entity (a prompt, a recording, a dollar, an order) travels continuously through every stage. |
| **A word that opens worlds** | One rotating/slot-machine keyword or pill cycles through values, and each value opens its own visual scene. |
| **Life before and after** | The old broken workflow churns noisily, then cuts/transforms into the calm, sharp new state that takes over the frame. |
| **A number lands** | A real sourced metric is earned by context, counts up smoothly, stops, and stamps physically on the drop. |
| **Type carries the argument** | Giant kinetic typography (`9–21%` of frame height) and bold brand color fields cut cleanly on the beat. |

| Structural / Camera Form | How the Edit Moves |
| --- | --- |
| **One continuous camera** | Rigs push, dive, rack-focus, and travel from one spatial station to the next without jarring slide resets. |
| **Object-to-object chain** | Each shot ends on the exact element that opens the next (e.g., a button click or card expands into the next scene). |
| **Alternating punch-in spine** | Talking-head cuts alternate `1.00× ↔ 1.08–1.12×` with `V2` B-roll cutaways every `3.0–5.0s` and J/L audio bridges. |
| **Flight through stations** | 3–5 visual stations on a shared rail or architectural grid; each beat focuses one station while others sit back blurred. |
| **One frame that rebuilds** | A single persistent stage/composition rearranges its cards, charts, or layers cleanly on every bar. |

> **Solaris Timeline IR Transitions & Speed**: Native `V1`/`V2` tracks support hard cuts, J/L audio bridges, `1.00× ↔ 1.08–1.12×` punch-ins, **native seam transitions** via `timeline.set_transition` (`crossfade`, `wipe_left`, `wipe_right`, `dip_black`, `zoom_in`, compiled to FFmpeg `xfade`/`acrossfade`), and **clip speed ramps** via `timeline.set_speed` (`playback_rate` + `uniform` / `ease_in` / `ease_out` / `pulse`). Use native `xfade` sparingly for intentional chapter transitions or dip-to-black beats; custom carrier handoffs, continuous camera rigs, and multi-beat vector choreography still live *inside* `G1` HTML/GSAP scenes.

---

## 2. Seam Continuity Law, Film Current & Carriers

Across multi-beat `G1` HTML/GSAP scenes and matched adjacent `G1` boundaries, the outgoing exit determines the incoming entry:

- **The Vector Law (4 Axes Must Match Across a Seam)**:
  1. **Axis**: Exit along X, Y, or Z continues on the exact same axis at entry.
  2. **Direction (Signed)**: Exit moving left enters from the right moving left. On **Z**, direction is the sign of `d(scale)/dt` — **push** (`scale: 1 → 1.2` out, `0.75 → 1` in) or **pull** (`scale: 1 → 0.8` out, `1.25 → 1` in). A receding exit (`scale < 1`) into a grow-from-small entry (`scale < 1 → 1`) is a **Z-sign mirror** and is banned inside `cut + 0.5s`.
  3. **Speed**: Mirror an accelerating exit (`power4.in` over `~12%` partial travel, e.g. `±230px` @ `1920`) into a decelerating entry (`power4.out`) that picks up `>= 50%` through the notional path (never restarting from rest at `0px`).
  4. **Phase**: Land the cut **mid-motion** on both sides while opacity overlaps cleanly (`~0.35` entry start over an opaque stage ground `var(--brand-bg, #080404)` so summed wrapper opacity `< 1` never flashes white).
- **Film Current & Reserved Vector Budget**: Lock **one dominant Film Current** (house default `LEFT`) and **at most `2–3` seam types per film**. Never ping-pong opposing directions on consecutive cuts without a visible cause or chapter break:

| Vector / Seam | Reserved Meaning |
| --- | --- |
| **`LEFT`** (House Default) | Forward narrative progression across beats and scenes |
| **`UP`** | Elevation, conclusion, summary, or status climb |
| **`Z` Forward (Push)** | Diving deeper into the same thought (`1 → 1.2` / `0.75 → 1`) |
| **`Z` Backward (Pull)** | Arrival, reveal, or payoff pull-back (`1 → 0.8` / `1.25 → 1`) |
| **`Scale-burst`** | Leaving one world entirely for a new chapter |

- **Carriers & Same-Frame Causal Ignition**: Hand a concrete **carrier** across seams (cursor mid-path, docking container, flying brand mark, waterfall word group, partial-travel hero — never crossfade two unrelated worlds). Chain causal physics (`click → squash → spring → flight → impact → recoil → reveal`) with every reaction starting **ON the exact causing frame `t`** and scaled to implied mass.

---

## 3. Turn Adjectives Into Numbers

Translate every vague creative word into exact Solaris parameters before touching the timeline:

| Vague Adjective | Exact Solaris Translation |
| --- | --- |
| **"Hooky / Retention-first"** | First spoken word or visual payoff at `t=0.0s` (never black); `1.08×` punch-in (`timeline.set_transform`) or frame-0 kinetic slam / `chapter-title-solar` (`y: -0.22`), primary headline landed by `t <= 0.35s`. |
| **"Snappy / Fast-paced"** | Cut all silences `> 0.25s` leaving `0.12s` breath pads; B-roll cutaway every `3.0–4.5s` lasting `1.5–2.5s`; something new every beat (`0.5–0.6s`) in programmatic `G1`; never hold a static visual `> 3.5s`. |
| **"Premium / Glass"** | Layered brand radial silk ground + frosted glass (`rgba(255,255,255,.16→.04)`, `1px` top rim `45%`, `backdrop-filter: blur(22px)`, `perspective: 1600px`, specular `--sheen` sweep on landing, `4.5%` SVG grain, `22%` vignette). |
| **"Cinematic / Filmic"** | Log-to-Rec.709 base (`contrast: 1.16`, `saturation: 1.14`, slight negative shadow `lift`), brand `.cube` LUT at `lut_intensity: 0.72`, `temp: +0.05` warmth, zero blown highlights, DOF `blur(7–9px)` off-focus in `G1`. |
| **"Clean social typography"** | `2–4` words per burst on `T1` (`y: 0.20`, using `editorial_serif` for `Instrument Serif` + `#E8C57B` or `minimal`/`karaoke`/`mono_caps`/`neon_glow`), kinetic editorial titles on `T2` (`gfx.place(..., track_id: "t2")`), tracking `>= -0.025em`, headroom/perimeter `G1` (`>= 0.08` from `T1`), zero em/en dashes. |
| **"Broadcast audio mix"** | Voice normalized to `-14.0 LUFS`, music on `A2` at `-16 dB` base gain with `duck_target_db: -18.0`, `fade_in_sec: 0.15`, `fade_out_sec: 0.8`. |

---

## 4. Beat-Grid Tempo, Sustained-Motion Routes & Energy Arc Math

When `manifest.beats` is populated on `A2` music—or when pacing a programmatic `G1` video—lock scene boundaries and visual reveals to **whole bars and exact beat indices** (`t = offset + n * (60 / bpm)`, never accumulating rounded floats):

| Target Length | 120 BPM (bar `2.0s`) | 128 BPM (bar `1.875s`) | 100 BPM (bar `2.4s`) | 96 BPM (bar `2.5s`) |
| --- | --- | --- | --- | --- |
| **~10s** | 5 bars = `10.0s` | 5 bars = `9.4s` | 4 bars = `9.6s` | 4 bars = `10.0s` |
| **~15s** | 7 bars = `14.0s` | 8 bars = `15.0s` | 6 bars = `14.4s` | 6 bars = `15.0s` |
| **~20s** | 10 bars = `20.0s` | 10 bars = `18.75s` | 8 bars = `19.2s` | 8 bars = `20.0s` |
| **~30s** | 14 bars = `28.0s` | 16 bars = `30.0s` | 12 bars = `28.8s` | 12 bars = `30.0s` |

- **Vibe → BPM**: Launch/driving `118–128`, playful `110–120`, warm/editorial `90–105`, cinematic/minimal `90–110`.
- **4-Stage Energy Arc**:
  1. **Intro / Hook (`0–20%`, energy `0.35`)**: Immediate visual/verbal hook at frame 0.
  2. **Build (`20–45%`, energy `0.60`)**: Staggered proof, mechanism, or rising list beats.
  3. **Drop / Signature Moment (`45–80%`, energy `1.00`)**: Spend your boldness in ONE place—the biggest data reveal, visual transformation, or hero payoff.
  4. **Outro / End Card (`80–100%`, energy `0.45`)**: Mark lands cleanly, wordmark/CTA sweeps, holds `2.0–3.5s`.
- **Cut on the Beat, Change Layout on the Bar**: Snap `V1`/`V2` cuts and `G1` entrances within `±0.10s` of `manifest.beats` or spoken phrase onsets.
- **Motion Personality Lock (90/10 Rule)**: Lock **one** personality (`Playful`, `Premium`, `Corporate`, or `Energetic`) across the entire video so `90%` of cuts and entrances share one consistent physics language, reserving `10%` contrast strictly for the Drop/Signature Moment.
- **3-Layer Motion Energy**: Orchestrate every animated beat across three tiers—**Primary (`100%`)** hero subject move, **Secondary (`30–50%`, `+50–100ms` lag)** follow-through (`--sheen` sweep, shadow lift, badge settle, shockwave ring) on a different ease, and **Ambient (`10–20%`)** subtle field drift.
- **4-Act Micro-Story Split**: Shape key `G1` moves as **Anticipation** (quick wind-up/pre-settle) → **Action** (crisp hero arrival) → **Reaction** (`+50–100ms` secondary response) → **Resolution** (**`100–200ms` deliberate stillness** so the eye registers the landed state before the next beat).
- **5 Sustained-Motion Routes (Ban Idle Sine Wobble)**: Never keep mid-scene frames alive with idle breathing, floating, or wobble loops on titles/UI. Drive every mid-scene span with one named route:
  1. **Staged reveals**: Sequenced claims, metrics, or proof beats stepping in on rhythm.
  2. **Camera with intent**: Deliberate slow rig push/orbit/rack-focus tracking focal depth.
  3. **Sequenced UI life**: Typing prompts, status badges ticking, or progress gauges updating.
  4. **Animated sequences**: SVG `stroke-dashoffset` data packets, live charts, or state machines.
  5. **Cursor-led action**: Drawn cursor traveling to target and triggering same-frame clicks/hovers.
- **Stillness Before Climax & Timing Intents**: Schedule a **`0.30–0.75s` dramatic comma** (brief deliberate stillness) immediately before the Drop/Signature payoff so the impact hits harder. Keep single entries `<= 800ms`, standard exits `~75%` of entry (while **Cut-the-Curve** seams invert to entry `~127%` of exit), total stagger `<= 500ms`, and **ban `bounce.out` / `elastic.out`** (`back.out(1.4–1.7)` is fine on transforms only).

---

## 5. The 10-Point Jaw-Drop Checklist

Verify every full edit or programmatic film against these 10 criteria:
1. **A world, not a page**: Extend layered brand light, subtle grid/grain, and cohesive materials across the full `100vh` canvas—never a flat void or dead black bottom half.
2. **Frame 0 is alive**: Never black, never a slow fade from `0`, never waiting for a logo to appear.
3. **Something new every beat**: Inside programmatic scenes, trigger a visual beat every `0.5–0.8s` (word lands, bar fills, sparkline draws, card lifts, light sweeps). Never leave a static stretch `> 3.5s`.
4. **Hero fills 40%+ of the stage**: Size hero typography (`9–21%` of frame height) and hero cards boldly. Small boxes floating in a huge empty frame read as amateur.
5. **Depth of field & hierarchy**: Push non-active elements back (`blur(7–9px)`, `opacity: 0.45–0.55`, negative `z`) so the viewer's eye locks instantly onto one focal point per beat.
6. **One signature moment on the drop**: Concentrate the boldest visual move on the climax instead of making every second shout at 10/10.
7. **Light moves, landed titles hold still**: Run one specular `--sheen` sweep across a card as it lands; keep landed headlines dead still (no breathing/floating loops).
8. **An instrument, not a sentence**: Show a counter stopping, a bar racing, a diff flipping, or a check stamping instead of a paragraph of text.
9. **Clean zero-ghosting, cut-aligned handoffs**: Floating `G1`/`T2` hooks, titles, and callout pills finish exiting (`opacity: 0`) **before** the next `V1`/`V2` cut or `media.intelligence.scene_cuts` timestamp (`start_sec + duration_sec <= next_cut_sec`), staying strictly clear of faces/eyes across every shot they span (`wide` vs `close-up` `subject_safe_regions`; only full-segment perimeter borders/corner bugs may span cuts). Programmatic scenes stay crisp and contiguous with `0.0s` black gaps.
10. **The end card performs**: Mark/CTA lands with weight, sweeps once, and holds `2.0–3.5s`.

---

## 6. Top Visual Moves Quick-Pick & Pre-Edit Shotlist Template

Name exact archetype IDs from `skill://captions-and-gfx/references/move-playbook.md` inside `scene.visual_brief` so scene builders never fall back to generic slides:

| Script Beat | Exact Archetype ID(s) | Script Beat | Exact Archetype ID(s) |
| --- | --- | --- | --- |
| **Metrics / KPIs** | `kpi-tiles` | **Code / Diff** | `code-diff` |
| **Rankings / Leaderboards** | `bar-race` | **Myth-Busting / Error** | `strike-correct` |
| **Financial / Delta Bridge** | `waterfall-chart` | **Comparison / Judgment** | `verdict-card` |
| **Feature Grid / Overview** | `bento-reveal` | **Editorial Title (`T2`) / Quote** | `editorial-headline-split` / `headline-highlight` |
| **Product / UI Layers** | `exploded-ui` | **Numbered Step / Listicle** | `listicle-number` |
| **Spotlight / Focus Callout** | `spotlight-dim` | **Section / Chapter Opener** | `chapter-tag` |
| **AI Agent / Tool Pipeline** | `tool-call-trace` | **Alerts / Social Proof** | `notify-stack` |
| **CLI / Build / Benchmark** | `terminal-run` | **Live Growth / Follower Counter** | `follower-ticker-chip` |
| **Magazine Hairline Frame (`G1`)** | `magazine-frame-border` | **AI Prompt UI / Creator Pill** | `prompt-composer-card` / `editorial-profile-pill` |

Write this compact numbers-only plan before making timeline mutations (and pause for user confirmation during interactive sessions):

```markdown
### Shotlist Plan — <Project Name> (<Aspect>, <Target Duration>s)
- **Device × Form**: <e.g., Result-first × One continuous camera> | **Visual World**: <e.g., glass>
- **Film Current & Seam Budget**: Current `<LEFT>` | Max `<=3` seam types (`Cut the Curve`, `Zoom-Through`, `Hard Cut`)
- **Brand & Look**: <brand_id> | Log recovery: <yes/no> | LUT: <path @ intensity> | Grade: contrast <x>, sat <y>, temp <z>
- **Audio Target**: Voice `-14.0 LUFS` (`A1`/`V1`) | Music `<media_id>` on `A2` at `-16 dB`, ducked to `-18 dB`
- **Captions (`T1`) & Titles (`T2`)**: preset `<editorial_serif | minimal | karaoke | mono_caps | neon_glow>` (or "None — no narration"), `<2-4>` words/burst, `y: 0.20`, highlight `<hex>`; `T2` titles clear in headroom (`y: -0.25`)

| Time | Track(s) | Shot / Visual Move | Motion Route & Seam Vector | Overlay / Audio Cue |
| --- | --- | --- | --- | --- |
| `0.0–2.4s` | `V1`, `G1` | Hook: "<first words>" (`kinetic-slam`) | `scale: 1.08` punch-in · Entry `LEFT` | `chapter-title-solar` (`y: -0.24`) |
| `2.4–5.8s` | `V1` | Core claim (silences >0.25s trimmed) | `scale: 1.00` reset · Hard cut on beat | `T1` captions (`y: 0.20`) |
| `5.8–8.2s` | `V2`, `G1` | B-roll `<media_id>` + `kpi-tiles` | *Staged reveals* · `LEFT` Cut-the-Curve | `stat-card-solar` (`y: -0.22`) |
| `8.2–12.0s` | `V1`, `G1` | `0.4s` dramatic comma → `verdict-card` | `scale: 1.10` emphasis · `UP` payoff | Music fade out `0.8s` |
```

---

## 7. BANNED Amateur Defaults

Reject and fix any of these before delivering. **Growing BANNED List Discipline**: whenever QA catches one of these defaults, add it to the repair pass's explicit banned list so the fix cannot jump to a cousin default (e.g., swapping a fake progress bar for a `01 / 05` step pill):

- **Empty frame 0 / slow fade-in**: Starting with black frames, dead air, or a `>0.5s` lead gap before the hook lands.
- **Centered text on a plain gradient**: A type-only scene with no kinetic rhythm, lighting, or architectural world.
- **Unsolicited cuts or unrequested trims**: Splitting, trimming, or cutting silences out of `V1`/`A1` footage when the user did NOT ask for cuts (e.g., when they only asked for captions, grading, or graphics). When cuts ARE requested on a talking-head spine, avoid leaving dead pauses `>0.35s` or static holds `>3.5s` on unchanged stills (`ken_burns: false`).
- **Linear spatial motion or opacity-only major state changes**: Moving elements on `linear` / `none` ease (reads robotic) or swapping major cards/states with `opacity` alone without paired transform, clip, or secondary reaction.
- **Everything fading and sliding up on the same ease**: Robotic uniform motion with no role-based easing (`expo.out` vs `power3.in` vs `back.out`).
- **Breathing, floating, or pulsing loops on titles or UI**: Landed text must stay dead still; replace idle sine wobble with one of the 5 Sustained-Motion Routes.
- **Direction ping-pong or Z scale-sign mirroring**: Reversing direction across consecutive seams without a cause/chapter break, or pairing a receding Z pull-out (`1 → 0.8`) with a grow-from-small entry (`0.75 → 1`).
- **Settled/from-rest seam dead beats or crossfading worlds**: Letting outgoing motion come to a dead stop before the cut, starting incoming scenes from `0px` rest, or soft-crossfading unrelated scenes instead of handing a concrete carrier across.
- **Missing dramatic comma or delayed causal reaction**: Slamming straight into the climax without a `0.30–0.75s` pause, or triggering impact/recoil reactions frames after the causing action.
- **Generic stock-icon slop or emoji**: Never use emoji or cheap clip-art where crisp inline SVG geometry or brand marks belong.
- **Caption/GFX collisions, cut-overhang face collisions & dark-box spam**: Placing floating `G1`/`T2` at `y: 0.0` over eyes/faces/mics or `y: 0.20` over `T1`, letting floating `G1`/`T2` hooks or callout pills linger across a `V1`/`V2` or `scene_cuts` cut into a tight close-up face, dropping copy into the bottom `22%` (`y > 0.35`) or right `15%` (`x > 0.20`) on `9:16`, stamping dark translucent orange boxes on every beat instead of alternating palette-cohesive forms (`footage_palette`), awkwardly stacking yellow `T1` pills over raw `burned_in_subtitles`, or trusting Whisper STT proper-noun guesses over visible burned-in captions.
- **Fake `V2` clones & placeholder braces**: Cloning muted `V1` A-roll onto `V2` when no genuine secondary B-roll/still media exists, or leaving literal `{{...}}` template braces in rendered GFX.
- **Tracking tighter than `-0.025em` or clipped descenders/shadows**: Causes letter seams and box-sliced drop shadows.
- **Em dashes (`—`) or en dashes (`–`) in on-screen copy**: Use commas, colons, or short sentences.
- **100% LUT crush / raw Log gray / music drowning voice**: Shipping flat Log footage, slamming `lut_intensity: 1.0`, or leaving `A2` music un-ducked.
- **Invented numbers or placeholder filler**: Putting unsourced stats (`"300% FASTER"`), pre-roll `"$0"`, or internal asset IDs (`"progress-bar-solar"`) on screen.
- **Unsolicited scene counters & fake progress/loading bars**: Never stamp `01 / 06`, `2/5`, or useless bottom loading/progress bars on every scene, and never trap every beat inside the exact same top-pill + dark-box + 3-row checklist slide template unless the user explicitly asks for a step counter or progress bar.
- **Accent text on an accent ground**: Red text on red glow disappears—keep high contrast.
