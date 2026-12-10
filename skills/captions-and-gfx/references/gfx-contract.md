# Solaris Seekable HTML/CSS/GSAP GFX Contract

## Table of Contents

1. [What Is Bundled in the Sandbox](#1-what-is-bundled-in-the-sandbox)
2. [Brand CSS Variables & Template Props](#2-brand-css-variables--template-props)
3. [4 Deterministic Seek Hooks](#3-4-deterministic-seek-hooks)
4. [Hard Sandbox, Lint & Rendering Gotchas](#4-hard-sandbox-lint--rendering-gotchas)
5. [Good vs Bad Animated GFX Examples](#5-good-vs-bad-animated-gfx-examples)

---

## 1. What Is Bundled in the Sandbox

Both the Studio iframe preview (`/api/v1/gfx/sandbox/{id}`) and headless Chromium export compile every GFX snippet (on `G1` or `T2`/`T1`) with strict offline CSP (`default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; img-src data:; font-src data:`) and automatically inject:

- **GSAP 3 UMD (`window.gsap`)**: Available globally inside inline `<script>` tags—zero CDN `<script src>` needed.
- **5 Bundled Offline Font Faces + Brand Fonts**: Solaris automatically injects offline `data:` `@font-face` rules for:
  1. **`Sora`** (`normal`, weights `100–800`)
  2. **`Instrument Serif`** (`normal`, weight `400`)
  3. **`Instrument Serif`** (`italic`, weight `400` — use `<em>` for editorial italic emphasis)
  4. **`Inter`** (`normal`, weights `100–900`)
  5. **`JetBrains Mono`** (`normal`, weights `100–800`)
  Plus any `.woff2`/`.ttf` custom fonts uploaded to the active **Brand Playbook**. Pair `"Instrument Serif"` + `"Inter"` + `"JetBrains Mono"` freely without `<link>` or `@import`.
- **Transparent floating overlays vs Opaque full-canvas stage**: `html, body` render transparent for floating `G1`/`T2` overlays over `V1`/`V2`; full-canvas programmatic scenes fill `position: fixed; inset: 0; width: 100vw; height: 100vh;` with an **opaque stage ground** (`background: var(--brand-bg, #080404)`) on the root `.clip`/`.world` so summed-opacity `< 1` transitions (`cut-the-curve`, `zoom-through`) never flash white.
- **Canonical Logical Design Viewport & HiDPI DPR**: Export scales Chromium via device scale factor so CSS typography stays crisp at `1080p`: `9:16` (`1080×1920`) renders in **`540×960` CSS px @ `2.0×` DPR**; `16:9` (`1920×1080`) in **`960×540` CSS px @ `2.0×` DPR**; `1:1` (`1080×1080`) in **`720×720` CSS px @ `1.5×` DPR** (`18px` CSS = `36px` physical on 1080p).
- **`--disable-gpu` Chromium Export Reality**: Headless export runs Chromium with `--disable-gpu`, so **NEVER use WebGL or Three.js** inside `G1` HTML. Use HTML/CSS 3D transforms (`perspective` / `preserve-3d`), inline `<svg>`, and `<canvas>` 2D driven by `window.__solarisOnSeek(t, duration)`.

---

## 2. Brand CSS Variables & Template Props

All 7 Brand Playbook design tokens are injected on `:root`:

| CSS Variable | Role | Default Fallback |
| --- | --- | --- |
| `--brand-bg` | Deep obsidian backdrop | `#080404` |
| `--brand-surface` | Elevated glass/card base | `#1A0E0E` |
| `--brand-ink` | Primary crisp text ink | `#F7F5EF` |
| `--brand-accent` | Primary brand energy accent | `#F05A00` |
| `--brand-accent-secondary` | Highlight rim / eyebrow / badge | `#F7B733` |
| `--brand-font-display` | Display headline font family | `Sora` |
| `--brand-font-body` | Secondary/body font family | `Sora` |

**Semantic state tokens**: Keep success/up/paid/check states in semantic green (`#2BD67B`) and error/down/alert states in semantic red (`#FF5A5F`) rather than reusing `--brand-accent`.

**Prompt & footage palette precedence**: Default to `--brand-*` color tokens when the user does not request specific colors. When `brand.lock_brand_palette` is `true`, strictly enforce the Brand Playbook's `--brand-*` palette even if the prompt mentions other colors. Otherwise (`lock_brand_palette: false`), honor explicit prompt hex colors or `footage_palette` colors (e.g., warm cream `#F4F1EA`, deep forest slate `#183123`, obsidian `#141915`, subtle `1px` hairlines) rather than stamping dark translucent orange boxes on every beat, while keeping typography bound to `--brand-font-*` or the 5 bundled offline fonts (`Sora`, `Instrument Serif`, `Inter`, `JetBrains Mono`).

### `{{prop}}` Auto-Escaped Interpolation & Concrete Props Rule
Use `{{key}}` or `{{nested.key}}` anywhere in `html_source` when authoring reusable `SavedCodeAsset`s. Solaris automatically HTML-escapes interpolated values and deep-merges `gfx.place` `props` over `default_props`. **Whenever calling `gfx.place` with an `asset_id`, always pass concrete, non-empty `props` values matching `props_schema`—never leave literal `{{placeholder}}` braces in visible HTML.**

---

## 3. 4 Deterministic Seek Hooks

Solaris renders animations by seeking the document to exact local time `t` (in seconds, `0 <= t <= duration`) via `window.__solarisSeek(t)`—never real wall-clock playback. Use any of these **4 supported seek mechanisms**:

1. **Named GSAP Timeline (recommended)**: Build `const tl = gsap.timeline({ paused: true }); ... window.__timelines = { main: tl };`. Solaris scrubs `tl.time(t, false)` deterministically.
2. **GSAP Global Timeline**: Standard `gsap.fromTo(...)` / `gsap.timeline()`; Solaris scrubs `window.gsap.globalTimeline.time(t, false)`.
3. **Custom Seek Callback**: Define `window.__solarisOnSeek = (t, duration) => { ... };` for pure math-driven counters, canvas/SVG updates, or waveform frames.
4. **Pure CSS `@keyframes`**: Solaris pauses and scrubs every WAAPI animation in `document.getAnimations()` to `currentTime = t * 1000`.

> **Elastic G1 Duration (`window.__solarisDuration`)**: Both preview (`@solaris/gfx-runtime`) and Chromium export inject `window.__solarisDuration` (the live timeline clip's `duration_sec`) and automatically scale seek time proportionally (`t * authored_duration / live_duration`) when a clip is trimmed or stretched on the timeline without re-authoring its HTML.
>
> **Motion Assertions (`motion_assertions`)**: `gfx.place` and `gfx.update_clip` accept optional `motion_assertions: [{ selector, min_opacity?, visible_at_sec?, no_overflow? }]` that are evaluated in headless Chromium during `project.run_qa` to catch invisible, clipped, or off-screen hero elements deterministically.
>
> **Dynamic animation detection & frame budget**: Export triggers multi-frame capture when `html_source` contains `<script`, `@keyframes`, `animation:`, `animation-name`, `gsap.`, `__solarisOnSeek`, or `__timelines`. It captures up to `180` RGBA PNG frames per animated clip (`6.0s` at `30fps`); clips `> 6.0s` downsample smoothly to fit the `180`-frame budget (`SOLARIS_GFX_MAX_FRAMES`). Keep animated GFX durations focused (`1.5–5.5s`). For floating overlays, enter from empty at `t=0` and exit cleanly in the last `0.25–0.38s`; for full-canvas programmatic scenes, complete the primary headline by `t <= 0.35s`, finish entering **ALL core hero, output, and footer/takeaway elements by `<= 45%` of `duration_sec` (max `~1.8s`)** so settled frames never show `opacity: 0` voids, and keep core elements visible to the scene cut.

---

## 4. Hard Sandbox, Lint & Rendering Gotchas

Enforced across `gfx.lint_html`, `assets.save`, `gfx.place`, and `gfx.update_clip`:

- **Root attributes**: Always declare `<div class="clip" data-start="0" data-duration="<sec>">` and use `--brand-*` CSS variables.
- **Max size**: `128 KB` (`131,072` bytes) per HTML snippet (keep programmatic scenes crisp at `2.5–6 KB` so tool payloads never truncate).
- **Asset ID format** (`assets.save`): `^[a-zA-Z0-9_-]{1,64}$`.
- **Allowed**: Inline `<style>`, inline `<script>`, inline `<svg>`, `data:` image URIs (including inline SVG `feTurbulence` grain).
- **Strictly Forbidden** (fails `gfx.lint_html`):
  - External tags/URLs: `<script src=...>`, external `http(s)://` in `<img src/srcset>`, `<link href>`, `<iframe src>`, SVG `<image href/xlink:href>`, CSS `@import`, non-`data:` CSS `url(...)`, `<meta http-equiv="refresh">`.
  - Embedded media/plugins & GPU contexts: `<video>`, `<audio>`, `<source>`, `<object>`, `<embed>`, WebGL (`getContext('webgl')` / `webgl2`), Three.js (blocked by Chromium `--disable-gpu`; use CSS 3D, inline SVG, or Canvas 2D).
  - Non-deterministic / network / nav JS APIs (in `<script>` or `on*=`): `Date.now()`, `performance.now()`, `new Date()`, `Math.random()`, `setTimeout()`, `setInterval()`, `requestAnimationFrame()`, `fetch()`, `XMLHttpRequest`, `import()`, `WebSocket`, `EventSource`, `navigator.sendBeacon`, `window.location`.

### Critical Seek & Render Gotchas (Prevent Subtle Visual Bugs)
1. **Always set `immediateRender: false`** on exit tweens, loop `from()`/`fromTo()` calls, and repeated/post-entrance `fromTo` tweens on the same target+property (`gsap-missing-immediate-render`), and never overlap same-property tweens without `overwrite: "auto"` (`gsap-overlapping-tweens`).
2. **NEVER tween `filter: blur()` on `back` or `elastic` eases** (`gsap-blur-overshoot-ease`): Overshoot dips below `0px`, leaving a frozen blur. Put `back.out` on transforms only and `power2.out` / `expo.out` on `blur` and `opacity`. **Size-Scaled Blur Rule**: cap peak blur at `10px` on text-scale subjects and `18–20px` on full-frame surfaces; blur the wrapper, never children.
3. **NEVER tween layout-reflow props** (`left`, `right`, `top`, `bottom`, `margin*`, `width`, `height`, `letterSpacing`, `wordSpacing`, `fontSize`, `roundProps` — `gsap-layout-reflow-tween`). Tween `x`, `y`, `scale`, `scaleX`, `scaleY`, `rotation`, and `z` instead.
4. **Never conflict CSS `transform` with GSAP `to()`/`set()`** (`gsap-css-transform-conflict`): Declare initial `x`/`y`/`scale` inside `tl.fromTo()` rather than CSS `transform: translate.../scale...` + `tl.to()`, and never use relative `+=`/`-=` writers (`gsap-relative-second-writer`) while another tween on the same element+property is active or with `repeatRefresh: true`.
5. **Cold-seek hidden targets safely**: Never call `gsap.from(el, { opacity: 0 })` when CSS or standalone `gsap.set` already sets `opacity: 0` (`gsap-from-opacity-noop`). On hidden targets, `tl.fromTo(el, { opacity: 1, ... }, ...)` MUST explicitly declare `opacity: 1` (or `autoAlpha: 1`) in destination vars (`gsap-cold-seek-hidden-fromto`). Hide counters/initial elements with CSS `opacity: 0` or standalone `gsap.set(el, { opacity: 0 })` instead of `tl.set(el, { opacity: 0 }, 0)` and reveal via `tl.fromTo(..., { opacity: 0 }, { opacity: 1, ... })`.
6. **Never clip shadowed text at the border box**: A `clip-path: inset(0 100% 0 0)` slices drop shadows and descenders (`g`, `y`) flat. Use shadow-safe negative insets (`inset(-40% 100% -40% -10%)`) for wipes and a `0.42em` bottom pad/negative-margin floor for rise masks.
7. **Tracking floor `-0.025em`, finite repeats & defined CSS vars**: Keep `letter-spacing >= -0.025em` (`css-tight-letter-spacing`), never use `repeat: -1` (`gsap-infinite-repeat`), and define every `--custom-var` or provide a fallback `var(--token, #F7F5EF)` (`undefined-css-var`).
8. **Deterministic randomness & responsive scaling**: Replace `Math.random()` with a 4-line `mulberry32` seeded PRNG (`motion-craft.md`). Use `vw`, `vh`, `vmin`, `clamp(...)`, `<svg viewBox>`, or `u = Math.min(innerWidth, innerHeight) / 1080`, and measure DOM bounds (`getBoundingClientRect()` / `fitText()`) **before** creating tweens.
9. **Clean SVG draw-on state**: Never mix `style.strokeDashoffset` with GSAP `attr: { "stroke-dashoffset" }` (`svg-stroke-dashoffset-attr-conflict`), and never combine multi-component CSS `stroke-dasharray: 10 10` with single-value GSAP `strokeDasharray` (`svg-drawon-css-dasharray-conflict`). Use `style.strokeDashoffset` + GSAP CSS `{ strokeDashoffset: 0 }` exclusively.

### SVG, Diagram & Full-Stage Layout Contract (Zero Overlaps, Zero Bottom Voids)
1. **HTML for text, SVG for geometry**: Render multi-word labels, risk cards, callouts, and pills in CSS Flex/Grid containers — NEVER hand-place `<text x y>` or `position: absolute` labels over dense SVG node graphs (especially in Portuguese/Spanish where phrases run ~25% longer than English).
2. **Strict node, stroke & enclosure clearance**: When a short label (`<= 2` words) accompanies an SVG node, place it strictly outside the circle radius (`cy + r + 20` or `cy - r - 14`, never overlapping the ring border or connecting lines). Never place a cyan/accent dot on top of a text label or central panel title. Inside enclosing shapes (shields, frames, rings), keep `>= 32px` inner padding so labels never cross the outline.
3. **SVG rotation origin & symmetric centering**: NEVER animate `rotation` or `scale` on an SVG `<g>`/`<path>` without explicit `svgOrigin: "<cx> <cy>"` matching the `viewBox` center (or CSS `transform-box: fill-box; transform-origin: center;`) — rotating around SVG `(0,0)` swings globes and orbits off-center into pills and edges. Center hero SVG diagrams symmetrically at `(W/2, H/2)` inside their frame/shield, and keep radial orbit radii compact enough that wide labels (e.g. `Domínio WHOIS`) keep `>= 24px` margin from viewport edges.
4. **No empty placeholder nodes**: Every node circle must contain either a crisp linear SVG icon (`stroke-width: 1.8`) or a solid glowing core dot — never render empty hollow rings with floating orphan labels.
5. **Direct-child / class-scoped background SVGs & flow-positioned badges (`descendant_svg_trap` is hard-rejected)**: `gfx.place`, `gfx.update_clip`, and Visual QA repair **hard-reject** any descendant selector like `.funnel svg { position: absolute; inset: 0; width: 100%; height: 100%; }` when nested icon `<svg>` elements exist inside that container — GSAP transforms make child cards containing blocks and stretch every icon `<svg>` directly over the card text. Always use `.funnel > svg` or an explicit class (`.funnel-bg`). Similarly, NEVER hang circular seals/badges off giant headlines with `position: absolute` and negative `right`/`top` offsets in 9:16 portrait — place badges in normal Flex/Grid flow, and keep decorative SVG rings behind foreground pills subtle (`opacity <= 0.35`, no accent dots touching pill edges).
6. **3-Zone Full-Stage CSS Grid Scaffold & Contrast Floor** (when no `T1` captions are active): Build full-canvas scenes with `display: grid; grid-template-rows: auto 1fr auto; row-gap: 2vh; align-items: center; padding: 7vh 5vw 13vh;` inside `position: fixed; inset: 0; width: 100vw; height: 100vh;` so Header, Hero Diagram (`1fr`), and Bottom Takeaway/Legend automatically balance across `7vh..87vh` (strictly inside `6vh..88vh`) with zero bottom-half void and `>= 18px` vertical clearance from `header`/`.sub`. NEVER force `height: 100%` stretch on tall `.hero` cards or apply `scale > 1.0` to a full-height card into adjacent rows. Keep even secondary footers/disclaimers `>= 14px` CSS rendered size (`authored_font_px * scale >= 14px`) at `>= 0.70` ink opacity so nothing drops below `360px` phone readability.
7. **Continuous living motion (no dead holds `> 2.0s`)**: After the fast entrance (`<= 0.35s` headline, all core + footer elements settled by `<= 45%` of `duration_sec` / `<= 1.8s`), every scene `> 3.0s` MUST include subtle deterministic GSAP mid-scene motion through `data-duration` (e.g., centered `svgOrigin` orbital rotation, animated `stroke-dashoffset` data packets along graph edges, pulsing risk rings, or a `scale: 1.0 -> 1.03` push on compact diagrams) while keeping landed headlines dead still.

---

## 5. Good vs Bad Animated GFX Examples

### Good: Deterministic GSAP Metric Card (Passes Lint & Scrubs Frame-Accurately)

```html
<div class="clip" data-start="0" data-duration="3.0" style="display:grid;place-items:center;">
  <style>
    .card {
      padding: 16px 24px;
      border-radius: 18px;
      background: color-mix(in srgb, var(--brand-surface, #1A0E0E) 90%, transparent);
      box-shadow: inset 0 1px 0 rgba(255,255,255,0.35), inset 0 0 0 1px color-mix(in srgb, var(--brand-accent, #F05A00) 45%, transparent), 0 20px 44px -18px rgba(0,0,0,0.8);
      color: var(--brand-ink, #F7F5EF);
      font-family: var(--brand-font-display, Sora), sans-serif;
      text-align: center;
    }
    .eyebrow {
      font-size: 15px;
      font-weight: 600;
      letter-spacing: 0.16em;
      text-transform: uppercase;
      color: var(--brand-accent-secondary, #F7B733);
    }
    .metric {
      margin-top: 4px;
      font-size: 36px;
      font-weight: 800;
      letter-spacing: -0.025em;
      font-variant-numeric: tabular-nums;
      line-height: 1.1;
    }
  </style>
  <div class="card" id="metric-card">
    <div class="eyebrow">{{label}}</div>
    <div class="metric" id="metric-val">{{value}}</div>
  </div>
  <script>
    const tl = gsap.timeline({ paused: true });
    tl.fromTo("#metric-card", { y: 22, opacity: 0, scale: 0.94 }, { y: 0, opacity: 1, scale: 1, duration: 0.45, ease: "expo.out" }, 0);
    tl.to("#metric-card", { y: -12, opacity: 0, duration: 0.25, ease: "power3.in", immediateRender: false }, 2.75);
    window.__timelines = { main: tl };
  </script>
</div>
```

### Bad: Non-Deterministic & External Dependencies (Fails `gfx.lint_html`)

```html
<!-- FAILS: external CDN script, missing class="clip" & data-start/data-duration, uses requestAnimationFrame & Date.now() -->
<script src="https://cdn.jsdelivr.net/npm/gsap@3/dist/gsap.min.js"></script>
<div id="box">Loading...</div>
<script>
  const start = Date.now();
  function tick() {
    document.getElementById("box").style.opacity = Math.min(1, (Date.now() - start) / 500);
    requestAnimationFrame(tick);
  }
  tick();
</script>
```
