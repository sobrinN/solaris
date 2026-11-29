# Solaris Starter GFX Asset Catalog

Always call `assets.search` first to check both these 26 built-in assets and any workspace-saved custom assets before authoring new `inline_html`. `assets.search` supports multi-term queries, intent synonyms (`kpi`/`stat`/`metric`, `chart`/`graph`/`bar`/`donut`, `code`/`terminal`/`diff`, `cta`/`social`/`subscribe`, `bg`/`backdrop`/`texture`/`grid`/`glow`), category filtering, and `props_schema` key matching.

## Built-In Starter Assets (26)

| `asset_id` | Category | Props Schema & Defaults | Default Dur | Recommended `G1` Placement (`timeline.set_transform`) | Best Use |
| --- | --- | --- | --- | --- | --- |
| `chapter-title-solar` | `titles` | `eyebrow`: `"THE LIST"`<br/>`headline`: `"3 AI TOOLS"` | `2.5s` | `y: -0.22`, `scale: 0.95` (9:16) or `y: -0.18` (16:9) | Opening 0–2.5s hook title or section chapter divider. |
| `kinetic-hook-title` | `titles` | `kicker`: `"STOP SCROLLING"`<br/>`headline`: `"BUILD FASTER"`<br/>`accent`: `"IN 60 SECONDS"` | `2.4s` | `y: -0.20`, `scale: 0.95` | High-energy kinetic opener with accent pill. |
| `section-divider-banner` | `titles` | `index`: `"PART 02"`<br/>`title`: `"THE WORKFLOW"` | `2.5s` | `y: -0.22`, `scale: 0.94` | Compact horizontal section divider banner. |
| `lower-third-solar` | `titles` | `title`: `"Speaker Name"`<br/>`subtitle`: `"Founder & Host"` | `3.2s` | `y: -0.24` (when `T1` active) or `y: 0.24` | Speaker attribution, tool name callout, or source citation. |
| `stat-card-solar` | `cards` | `value`: `"10 HRS"`<br/>`label`: `"SAVED EVERY WEEK"` | `3.0s` | `y: -0.22`, `scale: 0.92` | Landing a real sourced statistic or quantified benefit. |
| `kpi-dual-grid` | `cards` | `metric_a`: `"3.4x"`, `label_a`: `"FASTER RENDER"`<br/>`metric_b`: `"99.2%"`, `label_b`: `"SYNC ACCURACY"` | `3.0s` | `y: -0.20`, `scale: 0.92` | Side-by-side two-metric KPI proof grid. |
| `kpi-counter-pill` | `cards` | `badge`: `"LIVE"`, `value`: `"+142%"`, `caption`: `"RETENTION LIFT"` | `2.6s` | `y: -0.26`, `scale: 0.94` | Compact pill for live/real-time KPI callouts. |
| `quote-spotlight-card` | `cards` | `quote`: `"Simplicity is..."`<br/>`author`: `"LEONARDO DA VINCI"` | `3.0s` | `y: -0.20`, `scale: 0.92` | Editorial quote or testimonial spotlight. |
| `comparison-vs-card` | `cards` | `left_label`: `"BEFORE"`, `left_value`: `"4 HRS"`<br/>`right_label`: `"AFTER"`, `right_value`: `"12 MIN"` | `3.0s` | `y: -0.20`, `scale: 0.92` | Before/after or versus comparison with semantic red/green. |
| `bar-chart-vertical` | `charts` | `title`: `"WEEKLY GROWTH"`<br/>`label_1`: `"W1"`, `label_2`: `"W2"`, `label_3`: `"W3"` | `3.0s` | `y: -0.18`, `scale: 0.94` | 3-bar vertical growth chart. |
| `horizontal-bar-race` | `charts` | `title`: `"BENCHMARK SCORE"`<br/>`row_1`: `"Solaris"`, `row_2`: `"Tool B"`, `row_3`: `"Tool C"` | `3.0s` | `y: -0.18`, `scale: 0.94` | Ranked horizontal bar comparison. |
| `donut-progress-ring` | `charts` | `percent`: `84` (`number`)<br/>`label`: `"COMPLETION"` | `2.8s` | `y: -0.20`, `scale: 0.94` | Circular SVG donut percentage ring. |
| `sparkline-trend-card` | `charts` | `title`: `"ENGAGEMENT"`<br/>`delta`: `"+68%"` | `2.8s` | `y: -0.20`, `scale: 0.94` | Animated SVG sparkline trend card. |
| `code-diff-card` | `code` | `filename`: `"pipeline.ts"`<br/>`removed`: `"- const mode = 'manual';"`<br/>`added`: `"+ const mode = 'auto';"` | `3.0s` | `y: -0.18`, `scale: 0.92` | Git-style code diff card (red removed / green added). |
| `terminal-command-card` | `code` | `command`: `"$ solaris render --fast"`<br/>`output`: `"Done in 1.4s"` | `2.8s` | `y: -0.18`, `scale: 0.92` | CLI terminal command and output card. |
| `comment-bubble-solar` | `social` | `author`: `"@creator"`<br/>`comment`: `"the voice clone one is insane"` | `2.8s` | `y: -0.24`, `scale: 0.92` | Social proof, audience question hook, or closing CTA prompt. |
| `toast-notification-pill` | `social` | `app`: `"SOLARIS"`<br/>`message`: `"Render finished in 1.2s"` | `2.6s` | `y: -0.28`, `scale: 0.94` | Top notification toast pill. |
| `cta-subscribe-badge` | `social` | `action`: `"SUBSCRIBE"`<br/>`handle`: `"@solarisstudio"` | `2.6s` | `y: -0.26`, `scale: 0.94` | Closing or mid-roll subscribe/follow CTA badge. |
| `checklist-steps-card` | `callouts` | `step_1`: `"Import footage"`<br/>`step_2`: `"Sync captions"`<br/>`step_3`: `"Export 4K"` | `3.0s` | `y: -0.18`, `scale: 0.92` | 3-step numbered checklist card. |
| `callout-arrow-tag` | `callouts` | `label`: `"LOOK HERE"` | `2.5s` | `y: -0.22`, `scale: 0.95` | Directional arrow callout badge. |
| `progress-bar-solar` | `overlays` | `label`: `"STEP 01 / 03"`<br/>`percent`: `65` (`number`, `0–100`) | `3.0s` | `y: -0.30`, `scale: 0.90` | Multi-step listicles, tutorials, and retention trackers. |
| `spotlight-highlight-box` | `overlays` | `caption`: `"KEY DETAIL"` | `2.8s` | `x`/`y` over target region | Amber highlight frame with corner tag. |
| `timeline-milestone-strip` | `overlays` | `m1`: `"Q1"`, `m2`: `"Q2"`, `m3`: `"Q3"` | `3.0s` | `y: -0.24`, `scale: 0.92` | 3-node horizontal milestone strip. |
| `subtle-grid-backdrop` | `textures` | `opacity`: `0.22` (`number`) | `3.0s` | `x: 0.0, y: 0.0` (full-canvas) | Full-bleed architectural grid backdrop. |
| `ambient-glow-backdrop` | `textures` | `intensity`: `0.35` (`number`) | `3.0s` | `x: 0.0, y: 0.0` (full-canvas) | Full-bleed radial brand glow backdrop. |
| `film-vignette-frame` | `textures` | `strength`: `0.65` (`number`) | `3.0s` | `x: 0.0, y: 0.0` (full-canvas) | Full-bleed subtle edge vignette overlay. |

## Usage Pattern

```json
// Step 1: Place asset on G1
{
  "tool": "gfx.place",
  "arguments": {
    "project_id": "<project_id>",
    "clip_id": "gfx-stat-1",
    "label": "10 HRS Saved",
    "start_sec": 4.2,
    "duration_sec": 3.0,
    "asset_id": "stat-card-solar",
    "props": { "value": "10 HRS", "label": "SAVED EVERY WEEK" }
  }
}

// Step 2: Offset clear of T1 captions (y: 0.20)
{
  "tool": "timeline.set_transform",
  "arguments": {
    "project_id": "<project_id>",
    "track_id": "g1",
    "clip_id": "gfx-stat-1",
    "x": 0.0,
    "y": -0.22,
    "scale": 0.92
  }
}
```
