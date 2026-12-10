# Solaris Starter GFX Asset Catalog

Always call `assets.search` first to check both these 30 built-in assets and any workspace-saved custom assets before authoring new `inline_html`. `assets.search` supports multi-term queries, intent synonyms (`kpi`/`stat`/`metric`, `chart`/`graph`/`bar`/`donut`, `code`/`terminal`/`diff`, `cta`/`social`/`subscribe`, `bg`/`backdrop`/`texture`/`grid`/`glow`, `editorial`/`serif`/`magazine`/`prompt`/`profile`), category filtering, and `props_schema` key matching. Always pass **concrete, non-empty `props`** matching `props_schema`—never leave literal `{{placeholder}}` tokens visible.

## Built-In Starter Assets (30)

> **Scale & `>= 14px` Floor Rule**: Default `scale` to `1.0` on all starter assets. If you downscale a clip with `timeline.set_transform`, every visible text element must satisfy `authored_font_px * scale >= 14px` CSS (`authored_font_px >= ceil(14 / scale)`).

| `asset_id` | Category | Props Schema & Defaults | Default Dur | Recommended `G1` Placement (`timeline.set_transform`) | Best Use |
| --- | --- | --- | --- | --- | --- |
| `editorial-headline-split` | `titles` | `eyebrow`: `"ISSUE 01 // FIELD NOTES"`<br/>`serif_line`: `"Design that speaks"`<br/>`italic_accent`: `"without noise"`<br/>`sans_punch`: `"BUILT FOR CLARITY"` | `2.6s` | `track_id: "t2"`, `y: -0.24`, `scale: 1.0` | Borderless editorial headline pairing `Instrument Serif` + `<em>` italic + `Inter` + `JetBrains Mono` on `T2`. |
| `magazine-frame-border` | `overlays` | `masthead`: `"SOLARIS JOURNAL"`<br/>`issue_meta`: `"NO. 01 • OCT 2026"`<br/>`accent_color`: `"#F7F5EF"` | `3.4s` | `x: 0.0, y: 0.0` (perimeter `inset: 4vh 4vw`) | Crisp 1px magazine hairline perimeter border with masthead & issue stamp (`pointer-events: none`). |
| `prompt-composer-card` | `cards` | `recipient`: `"CLAUDE // COMPOSER"`<br/>`prompt_text`: `"Cut the dead air, pace the B-roll to the beat, and grade for film contrast."`<br/>`status_label`: `"DONE"` | `3.0s` | `y: -0.22` (headroom) or `y: 0.16` (above captions), `scale: 1.0` | Warm-cream (`#F4F1EA`) AI prompt composer UI card with mono header and semantic green status pill. |
| `editorial-profile-pill` | `social` | `handle`: `"@solarisstudio"`<br/>`status_text`: `"Following"`<br/>`caption`: `"CREATOR NOTES"` | `2.8s` | `y: -0.26` or `y: 0.22` (above captions), `scale: 1.0` | Sleek obsidian/cream creator handle and `Following ✓` pill (anti-dark-box contrast). |
| `chapter-title-solar` | `titles` | `eyebrow`: `"THE LIST"`<br/>`headline`: `"3 AI TOOLS"` | `2.5s` | `track_id: "t2"` (or `g1`), `y: -0.22`, `scale: 1.0` (9:16) or `y: -0.18` (16:9) | Opening 0–2.5s hook title or section chapter divider. |
| `kinetic-hook-title` | `titles` | `kicker`: `"STOP SCROLLING"`<br/>`headline`: `"BUILD FASTER"`<br/>`accent`: `"IN 60 SECONDS"` | `2.4s` | `y: -0.20`, `scale: 1.0` | High-energy kinetic opener with accent pill. |
| `section-divider-banner` | `titles` | `index`: `"PART 02"`<br/>`title`: `"THE WORKFLOW"` | `2.5s` | `y: -0.22`, `scale: 1.0` | Compact horizontal section divider banner. |
| `lower-third-solar` | `titles` | `title`: `"Speaker Name"`<br/>`subtitle`: `"Founder & Host"` | `3.2s` | `y: -0.24` (when `T1` active) or `y: 0.24`, `scale: 1.0` | Speaker attribution, tool name callout, or source citation. |
| `stat-card-solar` | `cards` | `value`: `"10 HRS"`<br/>`label`: `"SAVED EVERY WEEK"` | `3.0s` | `y: -0.22`, `scale: 1.0` | Landing a real sourced statistic or quantified benefit. |
| `kpi-dual-grid` | `cards` | `metric_a`: `"3.4x"`, `label_a`: `"FASTER RENDER"`<br/>`metric_b`: `"99.2%"`, `label_b`: `"SYNC ACCURACY"` | `3.0s` | `y: -0.20`, `scale: 1.0` | Side-by-side two-metric KPI proof grid. |
| `kpi-counter-pill` | `cards` | `badge`: `"LIVE"`, `value`: `"+142%"`, `caption`: `"RETENTION LIFT"` | `2.6s` | `y: -0.26`, `scale: 1.0` | Compact pill for live/real-time KPI callouts. |
| `quote-spotlight-card` | `cards` | `quote`: `"Simplicity is..."`<br/>`author`: `"LEONARDO DA VINCI"` | `3.0s` | `y: -0.20`, `scale: 1.0` | Editorial quote or testimonial spotlight. |
| `comparison-vs-card` | `cards` | `left_label`: `"BEFORE"`, `left_value`: `"4 HRS"`<br/>`right_label`: `"AFTER"`, `right_value`: `"12 MIN"` | `3.0s` | `y: -0.20`, `scale: 1.0` | Before/after or versus comparison with semantic red/green. |
| `bar-chart-vertical` | `charts` | `title`: `"WEEKLY GROWTH"`<br/>`label_1`: `"W1"`, `label_2`: `"W2"`, `label_3`: `"W3"` | `3.0s` | `y: -0.18`, `scale: 1.0` | 3-bar vertical growth chart. |
| `horizontal-bar-race` | `charts` | `title`: `"BENCHMARK SCORE"`<br/>`row_1`: `"Solaris"`, `row_2`: `"Tool B"`, `row_3`: `"Tool C"` | `3.0s` | `y: -0.18`, `scale: 1.0` | Ranked horizontal bar comparison. |
| `donut-progress-ring` | `charts` | `percent`: `84` (`number`)<br/>`label`: `"COMPLETION"` | `2.8s` | `y: -0.20`, `scale: 1.0` | Circular SVG donut percentage ring. |
| `sparkline-trend-card` | `charts` | `title`: `"ENGAGEMENT"`<br/>`delta`: `"+68%"` | `2.8s` | `y: -0.20`, `scale: 1.0` | Animated SVG sparkline trend card. |
| `code-diff-card` | `code` | `filename`: `"pipeline.ts"`<br/>`removed`: `"- const mode = 'manual';"`<br/>`added`: `"+ const mode = 'auto';"` | `3.0s` | `y: -0.18`, `scale: 1.0` | Git-style code diff card (red removed / green added). |
| `terminal-command-card` | `code` | `command`: `"$ solaris render --fast"`<br/>`output`: `"Done in 1.4s"` | `2.8s` | `y: -0.18`, `scale: 1.0` | CLI terminal command and output card. |
| `comment-bubble-solar` | `social` | `author`: `"@creator"`<br/>`comment`: `"the voice clone one is insane"` | `2.8s` | `y: -0.24`, `scale: 1.0` | Social proof, audience question hook, or closing CTA prompt. |
| `toast-notification-pill` | `social` | `app`: `"SOLARIS"`<br/>`message`: `"Render finished in 1.2s"` | `2.6s` | `y: -0.28`, `scale: 1.0` | Top notification toast pill. |
| `cta-subscribe-badge` | `social` | `action`: `"SUBSCRIBE"`<br/>`handle`: `"@solarisstudio"` | `2.6s` | `y: -0.26`, `scale: 1.0` | Closing or mid-roll subscribe/follow CTA badge. |
| `checklist-steps-card` | `callouts` | `step_1`: `"Import footage"`<br/>`step_2`: `"Sync captions"`<br/>`step_3`: `"Export 4K"` | `3.0s` | `y: -0.18`, `scale: 1.0` | 3-step numbered checklist card. |
| `callout-arrow-tag` | `callouts` | `label`: `"LOOK HERE"` | `2.5s` | `y: -0.22`, `scale: 1.0` | Directional arrow callout badge. |
| `progress-bar-solar` | `overlays` | `label`: `"STEP 01 / 03"`<br/>`percent`: `65` (`number`, `0–100`) | `3.0s` | `y: -0.30`, `scale: 1.0` | Multi-step listicles, tutorials, and retention trackers. |
| `spotlight-highlight-box` | `overlays` | `caption`: `"KEY DETAIL"` | `2.8s` | `x`/`y` over target region | Amber highlight frame with corner tag. |
| `timeline-milestone-strip` | `overlays` | `m1`: `"Q1"`, `m2`: `"Q2"`, `m3`: `"Q3"` | `3.0s` | `y: -0.24`, `scale: 1.0` | 3-node horizontal milestone strip. |
| `subtle-grid-backdrop` | `textures` | `opacity`: `0.22` (`number`) | `3.0s` | `x: 0.0, y: 0.0` (full-canvas) | Full-bleed architectural grid backdrop. |
| `ambient-glow-backdrop` | `textures` | `intensity`: `0.35` (`number`) | `3.0s` | `x: 0.0, y: 0.0` (full-canvas) | Full-bleed radial brand glow backdrop. |
| `film-vignette-frame` | `textures` | `strength`: `0.65` (`number`) | `3.0s` | `x: 0.0, y: 0.0` (full-canvas) | Full-bleed subtle edge vignette overlay. |

## Usage Pattern

```json
// Step 1a: Place editorial kinetic title on T2 (renders above T1 captions & G1)
{
  "tool": "gfx.place",
  "arguments": {
    "project_id": "<project_id>",
    "track_id": "t2",
    "clip_id": "t2-hook-1",
    "label": "Editorial Hook",
    "start_sec": 0.0,
    "duration_sec": 2.6,
    "asset_id": "editorial-headline-split",
    "props": {
      "eyebrow": "CREATOR CRAFT // 01",
      "serif_line": "Cut the noise,",
      "italic_accent": "keep the story",
      "sans_punch": "TIGHT 9:16 PACING"
    }
  }
}

// Step 1b: Or place a warm-cream UI card on G1 with concrete non-empty props
{
  "tool": "gfx.place",
  "arguments": {
    "project_id": "<project_id>",
    "track_id": "g1",
    "clip_id": "gfx-prompt-1",
    "label": "Prompt Card",
    "start_sec": 4.2,
    "duration_sec": 3.0,
    "asset_id": "prompt-composer-card",
    "props": {
      "recipient": "SOLARIS // EDITOR",
      "prompt_text": "Trim silences > 0.25s and lock B-roll to the beat.",
      "status_label": "DONE"
    }
  }
}

// Step 2: Offset floating overlay clear of face band and T1 captions (keep scale: 1.0 so >= 14px CSS floor holds)
{
  "tool": "timeline.set_transform",
  "arguments": {
    "project_id": "<project_id>",
    "track_id": "g1",
    "clip_id": "gfx-prompt-1",
    "x": 0.0,
    "y": -0.24,
    "scale": 1.0
  }
}
```
