import { execFile } from "node:child_process";
import { randomUUID } from "node:crypto";
import { mkdir, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { promisify } from "node:util";

const execFileAsync = promisify(execFile);

function resolveFfmpegBin() {
  return process.env.SOLARIS_FFMPEG_PATH || "ffmpeg";
}

/**
 * Generates a deterministic synthetic MP4 video via FFmpeg `lavfi`.
 */
export async function createSyntheticVideo(dir, opts = {}) {
  await mkdir(dir, { recursive: true });
  const {
    filename = "video.mp4",
    durationSec = 2,
    width = 320,
    height = 180,
    fps = 30,
    color = null,
    withAudio = true,
    toneHz = 440,
    bpmClick = null,
    isLog = false,
  } = opts;

  const outPath = join(dir, filename);
  const videoInput = color
    ? `color=c=${color}:s=${width}x${height}:r=${fps}:d=${durationSec}`
    : `testsrc2=size=${width}x${height}:rate=${fps}:duration=${durationSec}`;

  const args = ["-y", "-hide_banner", "-v", "error", "-f", "lavfi", "-i", videoInput];

  if (withAudio) {
    let audioInput;
    if (bpmClick && Number.isFinite(bpmClick) && bpmClick > 0) {
      const period = (60 / bpmClick).toFixed(6);
      audioInput = `aevalsrc='0.85*sin(2*PI*880*t)*exp(-40*mod(t,${period}))*lt(mod(t,${period}),0.08)':s=48000:c=mono:d=${durationSec}`;
    } else {
      audioInput = `sine=frequency=${toneHz}:sample_rate=48000:duration=${durationSec}`;
    }
    args.push("-f", "lavfi", "-i", audioInput);
  }

  if (isLog) {
    args.push(
      "-vf",
      "setparams=color_primaries=bt2020:color_trc=arib-std-b67:colorspace=bt2020nc",
      "-color_primaries",
      "bt2020",
      "-color_trc",
      "arib-std-b67",
      "-colorspace",
      "bt2020nc"
    );
  }

  args.push("-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p");
  if (withAudio) {
    args.push("-c:a", "aac", "-b:a", "128k");
  }
  args.push("-movflags", "+faststart", outPath);

  await execFileAsync(resolveFfmpegBin(), args, { maxBuffer: 8 * 1024 * 1024 });

  return {
    path: outPath,
    durationSec,
    width,
    height,
    fps,
    hasAudio: withAudio,
    isLog,
  };
}

/**
 * Generates a deterministic synthetic PCM WAV audio file (`sine`, `bpm` click, `speechBand`, or `silent`).
 */
export async function createSyntheticAudio(dir, opts = {}) {
  await mkdir(dir, { recursive: true });
  const {
    filename = "audio.wav",
    durationSec = 2,
    sampleRate = 48000,
    toneHz = 440,
    bpm = null,
    speechBand = false,
    silent = false,
  } = opts;

  const outPath = join(dir, filename);
  const args = ["-y", "-hide_banner", "-v", "error", "-f", "lavfi"];

  if (silent) {
    args.push("-i", `anullsrc=r=${sampleRate}:cl=mono`, "-t", String(durationSec));
  } else if (bpm && Number.isFinite(bpm) && bpm > 0) {
    const period = (60 / bpm).toFixed(6);
    args.push(
      "-i",
      `aevalsrc='0.85*sin(2*PI*880*t)*exp(-40*mod(t,${period}))*lt(mod(t,${period}),0.08)':s=${sampleRate}:c=mono:d=${durationSec}`
    );
  } else if (speechBand) {
    args.push(
      "-i",
      `aevalsrc='(0.35*sin(2*PI*350*t)+0.30*sin(2*PI*950*t)+0.20*sin(2*PI*2100*t))*(0.5+0.5*sin(2*PI*3*t))':s=${sampleRate}:c=mono:d=${durationSec}`
    );
  } else {
    args.push(
      "-i",
      `sine=frequency=${toneHz}:sample_rate=${sampleRate}:duration=${durationSec}`
    );
  }

  args.push("-c:a", "pcm_s16le", outPath);
  await execFileAsync(resolveFfmpegBin(), args, { maxBuffer: 8 * 1024 * 1024 });

  return {
    path: outPath,
    durationSec,
    sampleRate,
  };
}

/**
 * Generates a deterministic PNG image via FFmpeg `lavfi`.
 */
export async function createSyntheticImage(dir, opts = {}) {
  await mkdir(dir, { recursive: true });
  const {
    filename = "frame.png",
    width = 320,
    height = 180,
    color = null,
    alpha = false,
  } = opts;

  const outPath = join(dir, filename);
  let input = color
    ? `color=c=${color}:s=${width}x${height}:d=1`
    : `testsrc2=size=${width}x${height}:rate=1:duration=1`;
  if (alpha) {
    input += ",format=rgba";
  }

  await execFileAsync(
    resolveFfmpegBin(),
    ["-y", "-hide_banner", "-v", "error", "-f", "lavfi", "-i", input, "-frames:v", "1", outPath],
    { maxBuffer: 8 * 1024 * 1024 }
  );

  return {
    path: outPath,
    width,
    height,
  };
}

/**
 * Creates a valid `.cube` 3D LUT file matching `crates/media-engine/src/lut.rs` expectations.
 */
export async function createTinyCubeLut(dir, name = "warm.cube", opts = {}) {
  await mkdir(dir, { recursive: true });
  const {
    size = 2,
    title = "Solaris Test LUT",
    warmShift = 0.08,
  } = opts;

  const filename = name.endsWith(".cube") ? name : `${name}.cube`;
  const outPath = join(dir, filename);

  const lines = [
    `TITLE "${title}"`,
    `LUT_3D_SIZE ${size}`,
    "DOMAIN_MIN 0.0 0.0 0.0",
    "DOMAIN_MAX 1.0 1.0 1.0",
  ];

  const denom = Math.max(1, size - 1);
  const clamp01 = (v) => Math.min(1, Math.max(0, v));

  for (let b = 0; b < size; b++) {
    for (let g = 0; g < size; g++) {
      for (let r = 0; r < size; r++) {
        const rv = clamp01(r / denom + warmShift).toFixed(6);
        const gv = clamp01(g / denom).toFixed(6);
        const bv = clamp01(b / denom - warmShift * 0.5).toFixed(6);
        lines.push(`${rv} ${gv} ${bv}`);
      }
    }
  }

  await writeFile(outPath, `${lines.join("\n")}\n`, "utf8");
  return outPath;
}

/**
 * Builds deterministic HTML GFX fixture strings for linter, compiler, and CDP tests.
 */
export function createGfxHtmlFixture(kind, opts = {}) {
  const headline = opts.headline ?? "Solaris Motion";
  const durationSec = opts.durationSec ?? 2.0;

  switch (kind) {
    case "valid_static":
      return `<div class="clip" data-start="0" data-duration="${durationSec}" style="position:absolute;left:64px;top:120px;padding:20px 28px;border-radius:16px;background:var(--brand-surface,#1A0E0E);color:var(--brand-ink,#F7F5EF);border:2px solid var(--brand-accent,#F05A00);font-family:var(--brand-font-display,Sora);font-size:36px;font-weight:700;">${headline}</div>`;

    case "valid_animated":
      return `<div class="clip" data-start="0" data-duration="${durationSec}" style="position:absolute;left:64px;top:120px;padding:20px 28px;border-radius:16px;background:var(--brand-surface,#1A0E0E);color:var(--brand-ink,#F7F5EF);border:2px solid var(--brand-accent,#F05A00);font-family:var(--brand-font-display,Sora);font-size:36px;font-weight:700;">${headline}</div>
<script>
(function () {
  if (!window.gsap) return;
  var el = document.querySelector(".clip");
  var tl = gsap.timeline({ paused: true });
  tl.fromTo(el, { opacity: 0, y: 12 }, { opacity: 1, y: 0, duration: 0.4 });
  window.__timelines = window.__timelines || {};
  window.__timelines.main = tl;
})();
</script>`;

    case "broken_fetch":
      return `<div class="clip" data-start="0" data-duration="${durationSec}" style="color:var(--brand-ink,#F7F5EF);">Broken Fetch</div>
<script>fetch("https://example.com/data.json");</script>`;

    case "broken_external_script":
      return `<div class="clip" data-start="0" data-duration="${durationSec}" style="color:var(--brand-ink,#F7F5EF);">Broken Script</div>
<script src="https://example.com/external.js"></script>`;

    case "broken_svg_trap":
      return `<style>.wrap svg { position: absolute; inset: 0; width: 100%; height: 100%; }</style>
<div class="wrap" data-start="0" data-duration="${durationSec}" style="color:var(--brand-ink,#F7F5EF);">
  <svg viewBox="0 0 100 100"><rect width="100" height="100" fill="var(--brand-surface,#1A0E0E)"/></svg>
  <svg viewBox="0 0 24 24"><circle cx="12" cy="12" r="8" fill="var(--brand-accent,#F05A00)"/></svg>
</div>`;

    case "warning_missing_tokens":
      return `<div class="clip" data-start="0" data-duration="${durationSec}" style="color:#FFFFFF;background:#111111;">No Brand Tokens</div>`;

    case "warning_missing_timing":
      return `<div class="clip" style="color:var(--brand-ink,#F7F5EF);background:var(--brand-surface,#1A0E0E);">No Timing Attrs</div>`;

    default:
      throw new Error(`Unknown GFX fixture kind: ${kind}`);
  }
}

/**
 * Builds a legacy `QaReport` JSON omitting M2+ optional `QaCheckItem` fields.
 */
export function createLegacyQaReport(overrides = {}) {
  return {
    passed: true,
    score: 95,
    frames_inspected: 3,
    auto_fixes_applied: 0,
    checks: [
      {
        id: "gfx-lint-clean",
        category: "gfx",
        severity: "pass",
        message: "All GFX clips passed static checks.",
        auto_fixed: false,
      },
    ],
    checked_at: "2026-01-01T00:00:00Z",
    ...overrides,
  };
}

/**
 * Builds a baseline legacy `Project` JSON conforming to `crates/core-ir/src/model.rs`,
 * deliberately omitting all M1–M6 optional `#[serde(default)]` fields to test backward compatibility.
 */
export function createLegacyProjectJson(overrides = {}) {
  const { includeT2 = true, ...projectOverrides } = overrides;
  const projectId = projectOverrides.id ?? `legacy-${randomUUID().slice(0, 8)}`;
  const mediaId = "legacy-media-1";
  const now = "2026-01-01T00:00:00Z";

  const base = {
    id: projectId,
    name: "Legacy Solaris Project",
    created_at: now,
    updated_at: now,
    revision: 1,
    canvas: {
      width: 1080,
      height: 1920,
      fps_num: 30,
      fps_den: 1,
      aspect_preset: "vertical9x16",
    },
    brand_playbook_id: "solaris-default",
    media_pool: [
      {
        id: mediaId,
        name: "legacy-clip.mp4",
        kind: "video",
        role_hint: "a_roll",
        path: "/tmp/legacy-clip.mp4",
        added_at: now,
        intelligence: {
          analyzed: true,
          duration_sec: 2.0,
          is_log_footage: false,
        },
      },
    ],
    tracks: [
      ...(includeT2
        ? [
            {
              id: "t2",
              code: "T2",
              name: "TEXT",
              subtitle: "titles",
              kind: "text",
              muted: false,
              solo: false,
              locked: false,
              clips: [],
            },
          ]
        : []),
      {
        id: "t1",
        code: "T1",
        name: "TEXT",
        subtitle: "captions",
        kind: "text",
        muted: false,
        solo: false,
        locked: false,
        clips: [],
      },
      {
        id: "g1",
        code: "G1",
        name: "GFX",
        subtitle: "overlays",
        kind: "gfx",
        muted: false,
        solo: false,
        locked: false,
        clips: [],
      },
      {
        id: "v2",
        code: "V2",
        name: "B-ROLL",
        subtitle: "inserts",
        kind: "b_roll",
        muted: false,
        solo: false,
        locked: false,
        clips: [],
      },
      {
        id: "v1",
        code: "V1",
        name: "A-ROLL",
        subtitle: "primary",
        kind: "a_roll",
        muted: false,
        solo: false,
        locked: false,
        clips: [
          {
            id: "legacy-v1-clip",
            label: "Legacy A-Roll",
            start_sec: 0.0,
            duration_sec: 2.0,
            source_in_sec: 0.0,
            transform: {
              x: 0.0,
              y: 0.0,
              scale: 1.0,
              rotation_deg: 0.0,
              opacity: 1.0,
            },
            audio: {
              gain_db: 0.0,
              ducking_enabled: false,
              duck_target_db: -18.0,
              fade_in_sec: 0.0,
              fade_out_sec: 0.0,
            },
            payload: {
              kind: "media",
              media_id: mediaId,
            },
          },
        ],
      },
      {
        id: "fx",
        code: "FX",
        name: "GRADE",
        subtitle: "adjustment",
        kind: "grade",
        muted: false,
        solo: false,
        locked: false,
        clips: [],
      },
      {
        id: "a1",
        code: "A1",
        name: "VOICE",
        subtitle: "dialog",
        kind: "voice",
        muted: false,
        solo: false,
        locked: false,
        clips: [],
      },
      {
        id: "a2",
        code: "A2",
        name: "MUSIC",
        subtitle: "beat + sfx",
        kind: "music",
        muted: false,
        solo: false,
        locked: false,
        clips: [],
      },
    ],
    active_grade: {
      lift: { r: 0.0, g: 0.0, b: 0.0 },
      gamma: { r: 0.0, g: 0.0, b: 0.0 },
      gain: { r: 0.0, g: 0.0, b: 0.0 },
      temp: 0.0,
      tint: 0.0,
      contrast: 1.0,
      saturation: 1.0,
      exposure: 0.0,
      lut_intensity: 0.85,
    },
  };

  return {
    ...base,
    ...projectOverrides,
  };
}
