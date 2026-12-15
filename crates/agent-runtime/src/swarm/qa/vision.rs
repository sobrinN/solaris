use std::collections::{HashMap, HashSet};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use chrono::Utc;
use serde::Deserialize;
use serde_json::json;
use solaris_core_ir::{
    AgentRole, Clip, ClipKind, LogEntry, LogLevel, Project, QaCheckItem, QaSeverity, TrackKind,
};
use solaris_media_engine::{
    ReviewSheetConfig, ReviewSheetMode, ReviewSheetTile, compose_review_sheet_png, decode_png_rgba,
};
use tokio_util::sync::CancellationToken;

use crate::backend::SolarisBackend;
use crate::openrouter::{
    ChatMessage, ChatRequest, ContentPart, MediaUrlRef, OpenRouterClient, ProviderPreferences,
    ReasoningConfig,
};
use crate::skills::get_skill_resource;
use crate::swarm::llm::{route_models, strip_json_fence};

const MAX_VISION_FRAMES: usize = 7;
const MAX_FOOTAGE_GFX_FRAMES: usize = 5;

const FOOTAGE_EDIT_QA_RUBRIC: &str = "\n\n## FOOTAGE EDIT QA RUBRIC (REAL CAMERA FOOTAGE)\n\
This timeline is a **real camera footage edit** (`V1`/`V2` video/images with optional `T1` spoken captions and compact transparent `G1`/`T2` overlays).\n\
EVALUATION RULES:\n\
1. **No Mandatory Overlays on Clean Shots**: Talking-head, performance, and B-roll shots intentionally breathe without overlays on every beat. NEVER report \"missing scene graphics\", \"empty dark screen\", or \"lacks 40% hero graphic\" on clean footage frames.\n\
2. **Respect Original Source Camera Framing**: NEVER penalize raw source camera edge framing (e.g. a speaker's arm, elbow, shoulder, instrument, or leg near the border of the original footage) as an `Issue`. Only flag framing if an added overlay or aggressive scale crop cuts off eyes/faces.\n\
3. **Compact Transparent Overlays Only**: NEVER demand `100vw`/`100vh` full-canvas stretch, full-screen glow/grid backdrops, or opaque full-frame backgrounds on floating `G1`/`T2` overlays over footage. Floating overlays MUST keep transparent backgrounds and stay clear of eyes, faces, hands, microphones, and captions.\n\
4. **Distinguish Burned-In Subtitles vs `T1` Captions vs `G1`/`T2` Overlays**: Check `frame.track_clips` (`v1`, `v2`, `g1`, `t1`, `t2`). If raw baked-in subtitles exist in the source video AND `T1` captions awkwardly double-stack or collide right above them, report that defect with `target_role: \"caps\"`.\n\
5. **Unresolved Template Placeholders (`{{...}}`)**: If ANY visible text shows literal `{{...}}` template tokens (e.g. `{{title}}`, `{{headline}}`, `{{value}}`), flag it as a critical `Issue` with `target_role: \"gfx\"` and the active `clip_id`.\n\
6. **Color & Skin Tones**: Flag flat unrecovered Log footage, harsh exposure clipping, or jarring `V1`/`V2` color mismatches with `target_role: \"grade\"`.\n\
7. **Timeline Gaps & Anti-Chrome**: Flag genuine blank/pitch-black `V1` gaps (`target_role: \"razor\"`) and unsolicited `01/06`/`ETAPA 02` step counters or fake bottom progress bars on `G1`/`T2` overlays (`target_role: \"gfx\"`).";

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
pub(super) struct VisionClipFix {
    #[serde(default)]
    pub clip_id: String,
    #[serde(default)]
    pub severity: String,
    #[serde(default)]
    pub defect: String,
    #[serde(default)]
    pub fix_instruction: String,
    #[serde(default)]
    pub selector: Option<String>,
    #[serde(default)]
    pub fix_hint: Option<String>,
    #[serde(default)]
    pub suggested_color: Option<String>,
    #[serde(default)]
    pub measured_ratio: Option<f64>,
    #[serde(skip)]
    pub from_dom_audit: bool,
}

#[derive(Debug, Clone)]
pub(super) struct CapturedClipFrame {
    pub png_base64: String,
    pub local_time_sec: f64,
}

#[derive(Debug, Default)]
pub(super) struct VisionQaInspection {
    pub frames_inspected: usize,
    pub multimodal_summary: Option<String>,
    pub clip_fixes: Vec<VisionClipFix>,
    pub captured_by_clip: HashMap<String, CapturedClipFrame>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum VisionQaIssueItem {
    Text(String),
    Structured {
        #[serde(
            default,
            alias = "text",
            alias = "defect",
            alias = "description",
            alias = "issue",
            alias = "warning"
        )]
        message: String,
        #[serde(default)]
        clip_id: Option<String>,
        #[serde(default, alias = "role")]
        target_role: Option<String>,
        #[serde(default)]
        fix_hint: Option<String>,
    },
}

#[derive(Debug, Deserialize)]
struct VisionQaResponse {
    #[serde(default)]
    summary: String,
    #[serde(default)]
    issues: Vec<VisionQaIssueItem>,
    #[serde(default)]
    warnings: Vec<VisionQaIssueItem>,
    #[serde(default)]
    clip_fixes: Vec<VisionClipFix>,
}

pub(super) fn scrub_secrets(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let bytes = raw.as_bytes();
    let lower = raw.to_ascii_lowercase();
    let lower_bytes = lower.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if lower_bytes[i..].starts_with(b"bearer ") {
            out.push_str("Bearer <redacted>");
            i += 7;
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            continue;
        }
        if lower_bytes[i..].starts_with(b"sk-or-") {
            out.push_str("<redacted>");
            i += 6;
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-' || bytes[i] == b'_')
            {
                i += 1;
            }
            continue;
        }
        let ch = raw[i..].chars().next().unwrap_or_default();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn active_span_for_tracks(project: &Project, track_ids: &[&str]) -> Option<(f64, f64)> {
    let mut min_t = f64::INFINITY;
    let mut max_t = 0.0_f64;
    for clip in project
        .tracks
        .iter()
        .filter(|t| !t.muted && (track_ids.is_empty() || track_ids.contains(&t.id.as_str())))
        .flat_map(|t| t.clips.iter())
        .filter(|c| c.start_sec.is_finite() && c.duration_sec.is_finite() && c.duration_sec > 0.0)
    {
        min_t = min_t.min(clip.start_sec.max(0.0));
        max_t = max_t.max(clip.start_sec + clip.duration_sec);
    }
    if min_t.is_finite() && max_t > min_t + 0.05 {
        Some((min_t, max_t))
    } else {
        None
    }
}

pub(super) fn compute_sample_timestamps(span_start: f64, span_end: f64) -> Vec<f64> {
    let span_dur = span_end - span_start;
    if !span_start.is_finite() || !span_end.is_finite() || span_dur <= 0.05 {
        return Vec::new();
    }
    let eps = (span_dur * 0.05).min(0.05);
    let max_t = (span_end - eps).max(span_start);
    let raw_times = [
        (span_start + (span_dur * 0.2).min(0.4)).clamp(span_start, max_t),
        (span_start + span_dur * 0.5).clamp(span_start, max_t),
        (span_start + span_dur * 0.85).clamp(span_start, max_t),
    ];
    let mut sample_times: Vec<f64> = Vec::with_capacity(3);
    for t in raw_times {
        if sample_times.last().is_none_or(|prev| t > *prev + 0.02) {
            sample_times.push(t);
        }
    }
    if sample_times.is_empty() {
        sample_times.push(span_start);
    }
    sample_times
}

fn settled_scene_offset(dur: f64) -> f64 {
    if dur >= 1.8 {
        (dur * 0.68).clamp(1.2, dur - 0.45)
    } else if dur >= 1.0 {
        (dur * 0.65).clamp(0.65, dur - 0.25)
    } else {
        dur * 0.60
    }
}

fn compute_footage_anchor_timestamps(span_start: f64, span_end: f64) -> Vec<f64> {
    let span_dur = span_end - span_start;
    if !span_start.is_finite() || !span_end.is_finite() || span_dur <= 0.05 {
        return Vec::new();
    }
    let eps = (span_dur * 0.05).min(0.05);
    let max_t = (span_end - eps).max(span_start);
    let raw_times = [
        (span_start + (span_dur * 0.2).min(0.5)).clamp(span_start, max_t),
        (span_start + span_dur * 0.5).clamp(span_start, max_t),
        (span_start + span_dur * 0.85).clamp(span_start, max_t),
    ];
    let mut sample_times: Vec<f64> = Vec::with_capacity(3);
    for t in raw_times {
        if sample_times.last().is_none_or(|prev| t > *prev + 0.02) {
            sample_times.push(t);
        }
    }
    if sample_times.is_empty() {
        sample_times.push(span_start);
    }
    sample_times
}

fn evenly_sample_indices(len: usize, max_count: usize) -> Vec<usize> {
    if len <= max_count {
        return (0..len).collect();
    }
    if max_count <= 1 {
        return vec![0];
    }
    let last = len - 1;
    let mut picked = Vec::with_capacity(max_count);
    for slot in 0..max_count {
        let idx = (slot * last) / (max_count - 1);
        if picked.last().copied() != Some(idx) {
            picked.push(idx);
        }
    }
    picked
}

pub(super) fn compute_project_sample_timestamps(
    project: &Project,
    span_start: f64,
    span_end: f64,
) -> Vec<f64> {
    let has_video_clips = project
        .tracks
        .iter()
        .filter(|t| (t.id == "v1" || t.id == "v2") && !t.muted)
        .any(|t| t.clips.iter().any(|c| c.duration_sec > 0.0));

    if !has_video_clips {
        let mut scenes: Vec<(f64, f64)> = project
            .tracks
            .iter()
            .filter(|t| t.id == "g1" && !t.muted)
            .flat_map(|t| t.clips.iter())
            .filter(|c| {
                c.start_sec.is_finite() && c.duration_sec.is_finite() && c.duration_sec > 0.05
            })
            .map(|c| (c.start_sec.max(0.0), c.duration_sec))
            .collect();
        if scenes.is_empty() {
            scenes = project
                .tracks
                .iter()
                .filter(|t| t.kind == TrackKind::Text && !t.muted)
                .flat_map(|t| t.clips.iter())
                .filter(|c| {
                    matches!(c.payload, ClipKind::Gfx { .. })
                        && c.start_sec.is_finite()
                        && c.duration_sec.is_finite()
                        && c.duration_sec > 0.05
                })
                .map(|c| (c.start_sec.max(0.0), c.duration_sec))
                .collect();
        }
        scenes.sort_by(|a, b| a.0.total_cmp(&b.0));

        if !scenes.is_empty() {
            // Sample settled mid-scene hero moments across ALL scenes (up to 7) so defects
            // in intermediate scenes (clipped labels, overlapping badges, slide chrome) are never missed.
            let indices = evenly_sample_indices(scenes.len(), MAX_VISION_FRAMES);
            let mut sample_times = Vec::with_capacity(indices.len());
            for idx in indices {
                let (s, dur) = scenes[idx];
                let settled_offset = settled_scene_offset(dur);
                let t = (s + settled_offset).clamp(s, (s + dur - 0.02).max(s));
                if sample_times.last().is_none_or(|prev| t > *prev + 0.02) {
                    sample_times.push(t);
                }
            }
            if !sample_times.is_empty() {
                return sample_times;
            }
        }
        return compute_sample_timestamps(span_start, span_end);
    }

    // Footage edit mode: inspect active G1 + T2 GFX/title overlays (up to 5 settled midpoints),
    // prioritize cut-seam samples where short floating overlays cross shot cuts,
    // and merge/dedup with key footage anchor timestamps (0.5s, mid, ~85%), capped at MAX_VISION_FRAMES = 7.
    let mut gfx_overlays: Vec<&Clip> = project
        .tracks
        .iter()
        .filter(|t| (t.id == "g1" || t.id == "t2") && !t.muted)
        .flat_map(|t| t.clips.iter())
        .filter(|c| {
            matches!(c.payload, ClipKind::Gfx { .. })
                && c.start_sec.is_finite()
                && c.duration_sec.is_finite()
                && c.duration_sec > 0.05
        })
        .collect();
    gfx_overlays.sort_by(|a, b| a.start_sec.total_cmp(&b.start_sec));

    let mut merged: Vec<f64> = Vec::with_capacity(MAX_VISION_FRAMES);
    for idx in evenly_sample_indices(gfx_overlays.len(), MAX_FOOTAGE_GFX_FRAMES) {
        let clip = gfx_overlays[idx];
        let s = clip.start_sec.max(0.0);
        let dur = clip.duration_sec;
        let t = (s + settled_scene_offset(dur)).clamp(s, (s + dur - 0.02).max(s));
        if merged.iter().all(|&existing| (existing - t).abs() > 0.05) {
            merged.push(t);
        }
    }

    let shot_cuts = super::checks::collect_footage_shot_cuts(project);
    if !shot_cuts.is_empty() {
        for clip in &gfx_overlays {
            if merged.len() >= MAX_VISION_FRAMES {
                break;
            }
            if clip.duration_sec >= 6.0 || super::checks::is_full_canvas_gfx(clip, &[]) {
                continue;
            }
            let s = clip.start_sec.max(0.0);
            let clip_end = s + clip.duration_sec;
            for &cut_t in &shot_cuts {
                if merged.len() >= MAX_VISION_FRAMES {
                    break;
                }
                if s + 0.20 < cut_t && cut_t < clip_end - 0.12 {
                    let seam_t = (cut_t + 0.15).min(clip_end - 0.05).max(s);
                    if merged
                        .iter()
                        .all(|&existing| (existing - seam_t).abs() > 0.20)
                    {
                        merged.push(seam_t);
                    }
                }
            }
        }
    }

    for anchor in compute_footage_anchor_timestamps(span_start, span_end) {
        if merged.len() >= MAX_VISION_FRAMES {
            break;
        }
        if merged
            .iter()
            .all(|&existing| (existing - anchor).abs() > 0.20)
        {
            merged.push(anchor);
        }
    }

    if merged.is_empty() {
        return compute_sample_timestamps(span_start, span_end);
    }
    merged.sort_by(f64::total_cmp);
    merged
}

pub(super) fn compute_clip_sample_timestamps(
    project: &Project,
    clip_ids: &HashSet<String>,
) -> Vec<f64> {
    if clip_ids.is_empty() {
        return Vec::new();
    }
    let mut scenes: Vec<(f64, f64)> = project
        .tracks
        .iter()
        .filter(|t| matches!(t.kind, TrackKind::Gfx | TrackKind::Text) && !t.muted)
        .flat_map(|t| t.clips.iter())
        .filter(|c| {
            matches!(c.payload, ClipKind::Gfx { .. })
                && clip_ids.contains(&c.id)
                && c.start_sec.is_finite()
                && c.duration_sec.is_finite()
                && c.duration_sec > 0.05
        })
        .map(|c| (c.start_sec.max(0.0), c.duration_sec))
        .collect();
    scenes.sort_by(|a, b| a.0.total_cmp(&b.0));

    let mut sample_times = Vec::with_capacity(scenes.len());
    for (s, dur) in scenes {
        let settled_offset = settled_scene_offset(dur);
        let t = (s + settled_offset).clamp(s, (s + dur - 0.02).max(s));
        if sample_times.last().is_none_or(|prev| t > *prev + 0.02) {
            sample_times.push(t);
        }
    }
    sample_times
}

fn active_gfx_clips_at(project: &Project, ts: f64) -> Vec<(String, String, f64, f64)> {
    let mut overlay_tracks: Vec<_> = project
        .tracks
        .iter()
        .filter(|t| matches!(t.kind, TrackKind::Gfx | TrackKind::Text) && !t.muted)
        .collect();
    overlay_tracks.sort_by_key(|t| match t.id.as_str() {
        "g1" => 0,
        "t2" => 1,
        "t1" => 2,
        _ => 3,
    });
    let mut out = Vec::new();
    for track in overlay_tracks {
        for c in &track.clips {
            if matches!(c.payload, ClipKind::Gfx { .. })
                && ts >= c.start_sec - 0.01
                && ts <= c.start_sec + c.duration_sec + 0.01
            {
                out.push((c.id.clone(), c.label.clone(), c.start_sec, c.duration_sec));
            }
        }
    }
    out
}

fn active_clip_ids_on_track<'a>(project: &'a Project, track_id: &str, ts: f64) -> Vec<&'a str> {
    project
        .tracks
        .iter()
        .find(|t| t.id == track_id && !t.muted)
        .map(|t| {
            t.clips
                .iter()
                .filter(|c| {
                    c.duration_sec > 0.0
                        && ts >= c.start_sec - 0.01
                        && ts <= c.start_sec + c.duration_sec + 0.01
                })
                .map(|c| c.id.as_str())
                .collect()
        })
        .unwrap_or_default()
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn inspect_playback_frames(
    backend: &dyn SolarisBackend,
    openrouter: Option<&OpenRouterClient>,
    vision_model: Option<(&str, &[String])>,
    director_supports_reasoning: bool,
    project: &Project,
    only_clip_ids: Option<&HashSet<String>>,
    cancel: &CancellationToken,
    checks: &mut Vec<QaCheckItem>,
) -> VisionQaInspection {
    if cancel.is_cancelled() {
        return VisionQaInspection::default();
    }

    let sample_times = if let Some(clip_ids) = only_clip_ids {
        compute_clip_sample_timestamps(project, clip_ids)
    } else {
        let Some((span_start, span_end)) = active_span_for_tracks(project, &["v1", "v2"])
            .or_else(|| active_span_for_tracks(project, &["g1"]))
            .or_else(|| active_span_for_tracks(project, &["t1", "t2"]))
            .or_else(|| active_span_for_tracks(project, &[]))
        else {
            return VisionQaInspection::default();
        };
        compute_project_sample_timestamps(project, span_start, span_end)
    };
    if sample_times.is_empty() {
        return VisionQaInspection::default();
    }

    let mut captured = Vec::new();
    let mut captured_by_clip: HashMap<String, CapturedClipFrame> = HashMap::new();
    let mut frame_manifest = Vec::new();

    if !cancel.is_cancelled() {
        let batch_results = backend
            .capture_preview_frames(&project.id, sample_times.clone())
            .await
            .unwrap_or_default();

        for (ts, frame_res) in sample_times.into_iter().zip(batch_results) {
            if cancel.is_cancelled() {
                break;
            }
            let active_gfx = active_gfx_clips_at(project, ts);
            let g1_meta = active_gfx.first();
            let inspect_anchor = g1_meta
                .map(|(cid, _, _, _)| format!("timeline.clip.{cid}"))
                .unwrap_or_else(|| "program.stage".to_string());
            let inspect_label = g1_meta
                .map(|(_, lbl, _, _)| {
                    format!("inspect {}", lbl.chars().take(16).collect::<String>())
                })
                .unwrap_or_else(|| format!("inspect @ {ts:.1}s"));
            let _ = backend
                .emit_cursor_pulse(
                    &project.id,
                    "inspector-01",
                    AgentRole::Inspector,
                    &inspect_anchor,
                    &inspect_label,
                )
                .await;
            let _ = backend
                .emit_playhead_seek(&project.id, ts, "inspector-01", AgentRole::Inspector)
                .await;
            if let Ok(frame) = frame_res {
                let timeline_time_sec = (ts * 100.0).round() / 100.0;
                for (cid, _, start_sec, duration_sec) in &active_gfx {
                    let local_t =
                        ((ts - *start_sec).clamp(0.0, *duration_sec) * 100.0).round() / 100.0;
                    captured_by_clip
                        .entry(cid.clone())
                        .or_insert_with(|| CapturedClipFrame {
                            png_base64: frame.png_base64.clone(),
                            local_time_sec: local_t,
                        });
                }
                let (local_time_sec, clip_duration_sec) =
                    if let Some((_, _, start_sec, duration_sec)) = g1_meta {
                        let local_t =
                            ((ts - *start_sec).clamp(0.0, *duration_sec) * 100.0).round() / 100.0;
                        let dur_rounded = (*duration_sec * 100.0).round() / 100.0;
                        (Some(local_t), Some(dur_rounded))
                    } else {
                        (None, None)
                    };
                frame_manifest.push(json!({
                    "frame_index": captured.len() + 1,
                    "time_sec": timeline_time_sec,
                    "local_time_sec": local_time_sec,
                    "clip_duration_sec": clip_duration_sec,
                    "clip_id": g1_meta.map(|(id, _, _, _)| id.as_str()),
                    "label": g1_meta.map(|(_, lbl, _, _)| lbl.as_str()),
                    "track_clips": {
                        "v1": active_clip_ids_on_track(project, "v1", ts),
                        "v2": active_clip_ids_on_track(project, "v2", ts),
                        "g1": active_clip_ids_on_track(project, "g1", ts),
                        "t1": active_clip_ids_on_track(project, "t1", ts),
                        "t2": active_clip_ids_on_track(project, "t2", ts),
                    },
                }));
                captured.push(frame);
            }
        }
    }

    let frames_inspected = captured.len();
    if frames_inspected == 0 {
        checks.push(QaCheckItem {
            id: "visual-frame-skip".to_string(),
            category: "visual".to_string(),
            severity: QaSeverity::Warning,
            message: "Skipped frame capture QA (FFmpeg or playable video frame unavailable at sample timestamps)."
                .to_string(),
            time_sec: None,
            auto_fixed: false,
            ..Default::default()
        });
        return VisionQaInspection::default();
    }

    if only_clip_ids.is_none() {
        checks.push(QaCheckItem {
            id: "visual-frame-capture".to_string(),
            category: "visual".to_string(),
            severity: QaSeverity::Pass,
            message: format!(
                "Captured and inspected {frames_inspected} playback frame(s) across timeline scenes."
            ),
            time_sec: None,
            auto_fixed: false,
            ..Default::default()
        });
    } else {
        checks.push(QaCheckItem {
            id: "visual-frame-reverify".to_string(),
            category: "visual".to_string(),
            severity: QaSeverity::Pass,
            message: format!("Re-verified {frames_inspected} repaired clip frame(s)."),
            time_sec: None,
            auto_fixed: false,
            ..Default::default()
        });
    }

    let mut multimodal_summary = None;
    let mut clip_fixes = Vec::new();

    if let (Some(client), Some((model, fallbacks))) = (openrouter, vision_model)
        && client.is_configured()
        && !cancel.is_cancelled()
    {
        let video_clips: usize = project
            .tracks
            .iter()
            .filter(|t| (t.id == "v1" || t.id == "v2") && !t.muted)
            .map(|t| t.clips.len())
            .sum();
        let gfx_clips: usize = project
            .tracks
            .iter()
            .filter(|t| matches!(t.kind, TrackKind::Gfx | TrackKind::Text) && !t.muted)
            .flat_map(|t| t.clips.iter())
            .filter(|c| matches!(c.payload, ClipKind::Gfx { .. }))
            .count();
        let caption_clips: usize = project
            .tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Text && !t.muted)
            .flat_map(|t| t.clips.iter())
            .filter(|c| matches!(c.payload, ClipKind::Caption { .. }))
            .count();

        let is_programmatic_zero_asset = video_clips == 0 && gfx_clips > 0;
        let clip_fixes_schema = if is_programmatic_zero_asset {
            "Also populate \"clip_fixes\": [{\"clip_id\": string (exact clip_id from frames), \"severity\": \"issue\" | \"warning\", \"defect\": string, \"fix_instruction\": string}] for EVERY G1 frame that has a visual defect, missing action named in its label, low-contrast non-text shape against backdrop, clipping/overlap, cropped bottom figures, empty lower void, repetitive identical cards, empty placeholder node rings, unsolicited scene/step counter (`01/06`, `ETAPA 02`, `STEP 2`), or useless bottom progress/loading bar so Solaris Inspector can auto-repair that clip's HTML."
        } else {
            "Also populate \"clip_fixes\": [{\"clip_id\": string (exact G1/T2 GFX clip_id from frame.track_clips.g1 or frame.track_clips.t2), \"severity\": \"issue\" | \"warning\", \"defect\": string, \"fix_instruction\": string}] ONLY for G1/T2 GFX overlays that overlap faces/eyes/captions, clip text, paint an opaque full-canvas backdrop over footage, display literal `{{...}}` placeholders, or show unsolicited `01/06` counters / progress bars."
        };
        let task_prompt = if is_programmatic_zero_asset {
            if caption_clips > 0 {
                format!(
                    "Review these Solaris programmatic motion-graphics playback frames (each listed with its `clip_id` and `label` in `frames`). \
                     IMPORTANT: `programmatic_zero_asset` is TRUE — this project intentionally has 0 imported video_clips and is a pure HTML/CSS/SVG/GSAP motion-graphics video on G1 + captions on T1 (`caption_clips > 0`). \
                     Do NOT report '0 video clips' or 'no camera footage' as an issue, and do NOT penalize intentional vertical clearance in the `64vh..76vh` band reserved for T1 captions as long as the ambient backdrop extends across 100vh. \
                     Check EVERY frame against its `label` (verify all visual actions/transformations named in `label` actually appear), verify foreground shapes/illustrations have crisp contrast against the backdrop at 360px phone width, and evaluate as a harsh supervising motion director: put critical defects (blank/unrendered frame, unreadable/clipped text or labels, badge or dot overlapping text, labels colliding with SVG strokes/shield outlines, broken layout, cropped hero figures, heavily blurred ghost cards, or unsolicited `01/06`/`ETAPA 02` counters / useless bottom loading/progress bars) in \"issues\", and minor polish notes (spacing, font sizing, low-contrast non-text illustration shapes, unvisualized label beat, empty hollow node rings without icons, copy redundancy, repetitive identical slide boxes) in \"warnings\". \
                     {clip_fixes_schema} \
                     Reply ONLY with JSON: {{\"summary\": string, \"issues\": [string], \"warnings\": [string], \"clip_fixes\": [...]}}."
                )
            } else {
                format!(
                    "Review these Solaris programmatic motion-graphics playback frames (each listed with its `clip_id` and `label` in `frames`). \
                     IMPORTANT: `programmatic_zero_asset` is TRUE and `caption_clips` is 0 — this project intentionally has 0 imported video_clips and NO T1 captions, so G1 scenes should use the full balanced vertical stage (`8vh..84vh` in 9:16) with rich 100vh atmosphere. \
                     Do NOT report '0 video clips' or 'no camera footage' as an issue or defect! \
                     Check EVERY frame against its `label` (verify all visual actions/transformations named in `label` actually appear), verify foreground shapes/illustrations have crisp contrast against the backdrop at 360px phone width, and evaluate as a harsh supervising motion director: put critical defects (blank/unrendered frame, severe bottom-half empty void, unreadable/clipped text or labels, badge or dot overlapping text, labels colliding with SVG strokes/shield outlines, broken layout, cropped hero figures, heavily blurred ghost cards, or unsolicited `01/06`/`ETAPA 02` counters / useless bottom loading/progress bars) in \"issues\", and minor polish notes (spacing, font sizing, low-contrast non-text illustration shapes, unvisualized label beat, empty hollow node rings without icons, icon consistency, copy redundancy, repetitive identical slide boxes) in \"warnings\". \
                     {clip_fixes_schema} \
                     Reply ONLY with JSON: {{\"summary\": string, \"issues\": [string], \"warnings\": [string], \"clip_fixes\": [...]}}."
                )
            }
        } else {
            format!(
                "Review these Solaris footage-edit playback frames (`frame.track_clips` lists active `v1`, `v2`, `g1`, `t1`, `t2` clip IDs on every frame). \
                 IMPORTANT: Real camera footage is playing on `V1`/`V2` — talking-head and performance shots intentionally breathe without overlays everywhere, so NEVER demand overlays on clean shots, NEVER demand `100vw/100vh` stretch on floating overlays, and do NOT penalize raw source camera edge framing (arms/legs near the original border) as an `Issue`. \
                 Check: (1) genuine pitch-black gaps (`razor`), (2) unrecovered Log/skin-tone/exposure defects (`grade`), (3) raw burned-in source subtitles vs `T1` caption stacking/collisions (`caps`), (4) `G1`/`T2` overlay legibility, face/caption clearance, opaque backdrops blocking footage, literal `{{...}}` template placeholders, and unsolicited `01/06` counters/progress bars (`gfx`). \
                 {clip_fixes_schema} \
                 Reply ONLY with JSON: {{\"summary\": string, \"issues\": [{{\"message\": string, \"clip_id\": string | null, \"target_role\": \"gfx\" | \"caps\" | \"grade\" | \"b_roll\" | \"razor\"}}], \"warnings\": [{{\"message\": string, \"clip_id\": string | null, \"target_role\": \"gfx\" | \"caps\" | \"grade\" | \"b_roll\" | \"razor\"}}], \"clip_fixes\": [...]}}."
            )
        };
        let qa_rubric = if is_programmatic_zero_asset {
            get_skill_resource("skill://director-core/references/critique-and-qa.md")
                .map(|r| format!("\n\n## {}/{}\n{}", r.skill_name, r.relative_path, r.content))
                .unwrap_or_default()
        } else {
            FOOTAGE_EDIT_QA_RUBRIC.to_string()
        };
        let base_system_prompt = if is_programmatic_zero_asset {
            "You are Solaris Multimodal QA Director reviewing a programmatic motion-graphics video (G1 HTML/SVG/GSAP + optional T1 captions, intentionally 0 camera clips). Never penalize the absence of camera footage; judge graphic craft, legibility, safe-zone separation, anti-chrome hygiene (no unsolicited 01/06 counters or useless bottom loading bars), and composition honestly using the rubric below. Reply ONLY with valid JSON."
        } else {
            "You are Solaris Multimodal QA Director reviewing a real camera footage edit (V1/V2 + optional T1 captions + compact transparent G1/T2 overlays). Do not penalize clean footage without overlays or raw camera edge framing; focus on blank gaps, color/skin-tone fidelity, burned-in subtitle vs T1 collision, overlay transparency/clearance, and literal `{{...}}` placeholders using the rubric below. Reply ONLY with valid JSON."
        };
        let system_prompt = format!("{base_system_prompt}{qa_rubric}");

        let mut parts = vec![ContentPart::text(
            json!({
                "task": task_prompt,
                "canvas": project.canvas,
                "active_grade": project.active_grade,
                "frames": frame_manifest,
                "timeline_context": {
                    "video_clips": video_clips,
                    "gfx_clips": gfx_clips,
                    "caption_clips": caption_clips,
                    "programmatic_zero_asset": is_programmatic_zero_asset,
                },
            })
            .to_string(),
        )];
        for frame in &captured {
            parts.push(ContentPart::ImageUrl {
                image_url: MediaUrlRef {
                    url: format!("data:image/png;base64,{}", frame.png_base64),
                },
            });
        }
        // Attach a 360px phone-legibility contact sheet when decodable PNGs exist (skipping mock stubs)
        if only_clip_ids.is_none() && captured.len() >= 2 {
            let sheet_frames: Vec<(f64, String)> = captured
                .iter()
                .map(|frame| (frame.time_sec, frame.png_base64.clone()))
                .collect();
            let canvas_width = project.canvas.width;
            let canvas_height = project.canvas.height;
            if let Ok(Some(sheet_b64)) = tokio::task::spawn_blocking(move || {
                let tiles: Vec<ReviewSheetTile> = sheet_frames
                    .into_iter()
                    .filter_map(|(time_sec, png_base64)| {
                        let bytes = BASE64_STANDARD.decode(png_base64.trim()).ok()?;
                        decode_png_rgba(&bytes).ok()?;
                        Some(ReviewSheetTile {
                            label: format!("{time_sec:.2}s"),
                            time_sec,
                            png_bytes: Some(bytes),
                        })
                    })
                    .collect();
                if tiles.len() < 2 {
                    return None;
                }
                let cfg = ReviewSheetConfig::for_mode(
                    ReviewSheetMode::Phone360,
                    tiles.len(),
                    canvas_width,
                    canvas_height,
                );
                let (sheet_png, _, _) = compose_review_sheet_png(&tiles, &cfg).ok()?;
                Some(BASE64_STANDARD.encode(&sheet_png))
            })
            .await
            {
                parts.push(ContentPart::ImageUrl {
                    image_url: MediaUrlRef {
                        url: format!("data:image/png;base64,{sheet_b64}"),
                    },
                });
            }
        }

        let (req_model, req_models) = route_models(model, fallbacks);
        let req = ChatRequest {
            model: req_model,
            models: req_models,
            messages: vec![
                ChatMessage::system_cached(system_prompt),
                ChatMessage::user_parts(parts),
            ],
            session_id: Some(format!("solaris-qa-{}", project.id)),
            provider: Some(ProviderPreferences {
                allow_fallbacks: Some(true),
                ..ProviderPreferences::default()
            }),
            reasoning: director_supports_reasoning.then(|| ReasoningConfig {
                effort: Some("low".to_string()),
                ..ReasoningConfig::default()
            }),
            max_tokens: Some(4096),
            temperature: Some(0.1),
            ..ChatRequest::default()
        };

        match client.chat_stream(&req, Some(cancel), |_| {}).await {
            Ok(resp) => {
                let text = resp
                    .choices
                    .first()
                    .and_then(|c| c.message.content.as_ref())
                    .map(|c| c.as_text())
                    .unwrap_or_default();
                let (summary_opt, parsed_checks, parsed_fixes) = parse_vision_qa_detailed(&text);
                let issue_count = parsed_checks
                    .iter()
                    .filter(|c| c.severity == QaSeverity::Issue)
                    .count();
                let warn_count = parsed_checks
                    .iter()
                    .filter(|c| c.severity == QaSeverity::Warning)
                    .count();
                let log_level = if issue_count > 0 {
                    LogLevel::Warn
                } else if warn_count > 0 {
                    LogLevel::Info
                } else {
                    LogLevel::Debug
                };
                backend.emit_log(LogEntry {
                    id: uuid::Uuid::new_v4().to_string(),
                    timestamp: Utc::now(),
                    level: log_level,
                    source: "qa".to_string(),
                    project_id: Some(project.id.clone()),
                    run_id: None,
                    agent_id: Some("director-qa".to_string()),
                    message: format!(
                        "Vision QA completed ({}, finish={:?}, {}, issues={issue_count}, warnings={warn_count}, clip_fixes={})",
                        resp.model.as_deref().unwrap_or(model),
                        resp.finish_reason(),
                        resp.usage_summary(),
                        parsed_fixes.len()
                    ),
                    details: summary_opt.clone(),
                });
                if summary_opt.is_some() {
                    multimodal_summary = summary_opt;
                }
                clip_fixes = parsed_fixes;
                checks.extend(parsed_checks);
            }
            Err(crate::error::AgentError::Cancelled) => {}
            Err(err) => {
                let safe_err = scrub_secrets(&err.to_string());
                backend.emit_log(LogEntry {
                    id: uuid::Uuid::new_v4().to_string(),
                    timestamp: Utc::now(),
                    level: LogLevel::Warn,
                    source: "qa".to_string(),
                    project_id: Some(project.id.clone()),
                    run_id: None,
                    agent_id: Some("director-qa".to_string()),
                    message: format!("Multimodal vision QA call failed: {safe_err}"),
                    details: Some(format!("model={model}")),
                });
                checks.push(QaCheckItem {
                    id: "vision-qa-error".to_string(),
                    category: "visual".to_string(),
                    severity: QaSeverity::Warning,
                    message: format!("Multimodal vision QA call failed: {safe_err}"),
                    time_sec: None,
                    auto_fixed: false,
                    ..Default::default()
                });
            }
        }
    }

    VisionQaInspection {
        frames_inspected,
        multimodal_summary,
        clip_fixes,
        captured_by_clip,
    }
}

#[cfg(test)]
pub(super) fn parse_vision_qa_output(text: &str) -> (Option<String>, Vec<QaCheckItem>) {
    let (summary, checks, _) = parse_vision_qa_detailed(text);
    (summary, checks)
}

fn normalize_target_role(raw: Option<&str>) -> Option<&'static str> {
    let trimmed = raw?.trim().to_ascii_lowercase();
    match trimmed.as_str() {
        "gfx" | "g1" | "t2" => Some("gfx"),
        "caps" | "cap" | "caption" | "captions" | "t1" => Some("caps"),
        "grade" | "color" | "fx" => Some("grade"),
        "b_roll" | "broll" | "b-roll" | "v2" => Some("b_roll"),
        "razor" | "spine" | "v1" => Some("razor"),
        _ => None,
    }
}

fn build_vision_check_item(
    id: String,
    severity: QaSeverity,
    item: VisionQaIssueItem,
) -> Option<QaCheckItem> {
    let (message, clip_id, target_role, fix_hint) = match item {
        VisionQaIssueItem::Text(msg) => (msg, None, None, None),
        VisionQaIssueItem::Structured {
            message,
            clip_id,
            target_role,
            fix_hint,
        } => (message, clip_id, target_role, fix_hint),
    };
    if message.trim().is_empty() {
        return None;
    }
    let norm_role = normalize_target_role(target_role.as_deref());
    let category = match norm_role {
        Some("caps") => "captions",
        Some("grade") => "color",
        Some("razor" | "b_roll") => "timeline",
        _ => "visual",
    };
    Some(QaCheckItem {
        id,
        category: category.to_string(),
        severity,
        message,
        time_sec: None,
        auto_fixed: false,
        code: norm_role.map(|r| format!("vision_role_{r}")),
        clip_id: clip_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        fix_hint: fix_hint
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        ..Default::default()
    })
}

pub(super) fn parse_vision_qa_detailed(
    text: &str,
) -> (Option<String>, Vec<QaCheckItem>, Vec<VisionClipFix>) {
    let mut out = Vec::new();
    if text.trim().is_empty() {
        out.push(QaCheckItem {
            id: "vision-qa-empty".to_string(),
            category: "visual".to_string(),
            severity: QaSeverity::Warning,
            message: "Multimodal vision QA returned an empty response.".to_string(),
            time_sec: None,
            auto_fixed: false,
            ..Default::default()
        });
        return (None, out, Vec::new());
    }

    let cleaned = strip_json_fence(text);
    if let Ok(parsed) = serde_json::from_str::<VisionQaResponse>(cleaned) {
        let summary = if parsed.summary.trim().is_empty() {
            None
        } else {
            Some(parsed.summary)
        };
        let mut issue_idx = 0usize;
        for item in parsed.issues {
            if issue_idx >= 4 {
                break;
            }
            if let Some(chk) = build_vision_check_item(
                format!("vision-issue-{issue_idx}"),
                QaSeverity::Issue,
                item,
            ) {
                out.push(chk);
                issue_idx += 1;
            }
        }
        let mut warn_idx = 0usize;
        for item in parsed.warnings {
            if warn_idx >= 4 {
                break;
            }
            if let Some(chk) = build_vision_check_item(
                format!("vision-warn-{warn_idx}"),
                QaSeverity::Warning,
                item,
            ) {
                out.push(chk);
                warn_idx += 1;
            }
        }
        let fixes: Vec<VisionClipFix> = parsed
            .clip_fixes
            .into_iter()
            .filter(|f| {
                !f.clip_id.trim().is_empty()
                    && (!f.defect.trim().is_empty() || !f.fix_instruction.trim().is_empty())
            })
            .take(12)
            .collect();
        (summary, out, fixes)
    } else {
        let snippet: String = text.trim().chars().take(180).collect();
        out.push(QaCheckItem {
            id: "vision-qa-parse-error".to_string(),
            category: "visual".to_string(),
            severity: QaSeverity::Warning,
            message: format!("Multimodal vision QA returned non-JSON output: {snippet}"),
            time_sec: None,
            auto_fixed: false,
            ..Default::default()
        });
        (Some(snippet), out, Vec::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use solaris_core_ir::{AspectPreset, AudioSettings, Clip, ClipKind, GfxInstance, Transform2D};

    #[test]
    fn compute_clip_sample_timestamps_samples_only_requested_clips_in_order() {
        let mut proj = Project::new_default("targeted_sample", AspectPreset::Vertical9x16);
        let g1 = proj.tracks.iter_mut().find(|t| t.id == "g1").unwrap();
        for (id, start) in [("c3", 8.0), ("c1", 0.0), ("c2", 4.0)] {
            g1.clips.push(Clip {
                id: id.into(),
                label: id.into(),
                start_sec: start,
                duration_sec: 4.0,
                source_in_sec: 0.0,
                transform: Transform2D::default(),
                audio: AudioSettings::default(),
                payload: ClipKind::Gfx {
                    gfx: GfxInstance {
                        asset_id: None,
                        props: json!({}),
                        inline_html: Some("<div/>".into()),
                        motion_assertions: Vec::new(),
                    },
                },
                transition_in: None,
                playback_rate: None,
                speed_ramp: None,
            });
        }

        let target: HashSet<String> = ["c3".to_string(), "c1".to_string()].into_iter().collect();
        let times = compute_clip_sample_timestamps(&proj, &target);
        assert_eq!(times.len(), 2);
        assert!((times[0] - 2.72).abs() < 1e-6, "got {}", times[0]);
        assert!((times[1] - 10.72).abs() < 1e-6, "got {}", times[1]);

        let t2 = proj.tracks.iter_mut().find(|t| t.id == "t2").unwrap();
        t2.clips.push(Clip {
            id: "t2-title".into(),
            label: "t2-title".into(),
            start_sec: 12.0,
            duration_sec: 4.0,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Gfx {
                gfx: GfxInstance {
                    asset_id: None,
                    props: json!({}),
                    inline_html: Some("<div/>".into()),
                    motion_assertions: Vec::new(),
                },
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        });
        let target_t2: HashSet<String> = ["t2-title".to_string()].into_iter().collect();
        let t2_times = compute_clip_sample_timestamps(&proj, &target_t2);
        assert_eq!(t2_times.len(), 1);
        assert!((t2_times[0] - 14.72).abs() < 1e-6, "got {}", t2_times[0]);
    }

    #[test]
    fn settled_scene_offset_samples_past_entrance_across_durations() {
        assert!((settled_scene_offset(0.5) - 0.30).abs() < 1e-6);
        assert!((settled_scene_offset(1.2) - 0.78).abs() < 1e-6);
        assert!((settled_scene_offset(3.5) - 2.38).abs() < 1e-6);
        assert!((settled_scene_offset(4.0) - 2.72).abs() < 1e-6);
        assert!((settled_scene_offset(6.0) - 4.08).abs() < 1e-6);
    }

    #[test]
    fn footage_project_sample_timestamps_merge_g1_t2_overlays_with_footage_anchors() {
        use solaris_core_ir::{MediaAsset, MediaIntelligenceManifest, MediaKind};

        let mut proj = Project::new_default("footage_qa_samples", AspectPreset::Vertical9x16);
        proj.media_pool.push(MediaAsset {
            id: "v1-m".into(),
            name: "talk.mp4".into(),
            kind: MediaKind::Video,
            role_hint: "a_roll".into(),
            path: "/tmp/talk.mp4".into(),
            added_at: Utc::now(),
            intelligence: MediaIntelligenceManifest {
                analyzed: true,
                duration_sec: 20.0,
                ..MediaIntelligenceManifest::default()
            },
        });
        proj.tracks
            .iter_mut()
            .find(|t| t.id == "v1")
            .unwrap()
            .clips
            .push(Clip {
                id: "v1-c1".into(),
                label: "Main".into(),
                start_sec: 0.0,
                duration_sec: 20.0,
                source_in_sec: 0.0,
                transform: Transform2D::default(),
                audio: AudioSettings::default(),
                payload: ClipKind::Media {
                    media_id: "v1-m".into(),
                    ken_burns: false,
                },
                transition_in: None,
                playback_rate: None,
                speed_ramp: None,
            });
        proj.tracks
            .iter_mut()
            .find(|t| t.id == "g1")
            .unwrap()
            .clips
            .push(Clip {
                id: "g1-card".into(),
                label: "Card".into(),
                start_sec: 2.0,
                duration_sec: 3.0,
                source_in_sec: 0.0,
                transform: Transform2D::default(),
                audio: AudioSettings::default(),
                payload: ClipKind::Gfx {
                    gfx: GfxInstance {
                        asset_id: None,
                        props: json!({}),
                        inline_html: Some("<div/>".into()),
                        motion_assertions: Vec::new(),
                    },
                },
                transition_in: None,
                playback_rate: None,
                speed_ramp: None,
            });
        proj.tracks
            .iter_mut()
            .find(|t| t.id == "t2")
            .unwrap()
            .clips
            .push(Clip {
                id: "t2-title".into(),
                label: "Title".into(),
                start_sec: 12.0,
                duration_sec: 3.0,
                source_in_sec: 0.0,
                transform: Transform2D::default(),
                audio: AudioSettings::default(),
                payload: ClipKind::Gfx {
                    gfx: GfxInstance {
                        asset_id: None,
                        props: json!({}),
                        inline_html: Some("<div/>".into()),
                        motion_assertions: Vec::new(),
                    },
                },
                transition_in: None,
                playback_rate: None,
                speed_ramp: None,
            });

        let times = compute_project_sample_timestamps(&proj, 0.0, 20.0);
        // 2 settled overlays (~4.04s, ~14.04s) + 3 footage anchors (0.5s, 10.0s, 17.0s) = 5 timestamps
        assert_eq!(times.len(), 5, "got {times:?}");
        assert!(times.iter().any(|t| (*t - 0.5).abs() < 1e-6));
        assert!(times.iter().any(|t| (*t - 4.04).abs() < 1e-2));
        assert!(times.iter().any(|t| (*t - 10.0).abs() < 1e-6));
        assert!(times.iter().any(|t| (*t - 14.04).abs() < 1e-2));
        assert!(times.iter().any(|t| (*t - 17.0).abs() < 1e-6));
    }

    #[test]
    fn parse_vision_qa_detailed_supports_structured_target_role_and_clip_id() {
        let raw = r#"{
            "summary": "Caption stacks over burned-in subs; literal template token visible",
            "issues": [
                {"message": "Duplicate T1 pill collides with raw subtitles", "clip_id": "cap-1", "target_role": "caps"},
                {"message": "Literal {{title}} rendered", "clip_id": "g1-badge", "target_role": "gfx"}
            ],
            "warnings": [
                {"message": "Slightly flat skin tones", "target_role": "grade"}
            ],
            "clip_fixes": []
        }"#;
        let (_, checks, _) = parse_vision_qa_detailed(raw);
        assert_eq!(checks.len(), 3);
        assert_eq!(checks[0].category, "captions");
        assert_eq!(checks[0].clip_id.as_deref(), Some("cap-1"));
        assert_eq!(checks[0].code.as_deref(), Some("vision_role_caps"));
        assert_eq!(checks[1].category, "visual");
        assert_eq!(checks[1].clip_id.as_deref(), Some("g1-badge"));
        assert_eq!(checks[2].category, "color");
        assert_eq!(checks[2].clip_id, None);
    }

    #[test]
    fn footage_project_sample_timestamps_include_cut_seam_when_floating_overlay_spans_shot_cut() {
        use solaris_core_ir::{MediaAsset, MediaIntelligenceManifest, MediaKind};

        let mut proj = Project::new_default("cut_seam_samples", AspectPreset::Vertical9x16);
        proj.media_pool.push(MediaAsset {
            id: "m1".into(),
            name: "clip.mp4".into(),
            kind: MediaKind::Video,
            role_hint: "a_roll".into(),
            path: "/tmp/clip.mp4".into(),
            added_at: Utc::now(),
            intelligence: MediaIntelligenceManifest {
                analyzed: true,
                duration_sec: 24.0,
                // Source cut at 11.0s; with source_in=2.0s & rate=1.5 -> timeline cut at 6.0s inside v1-a
                scene_cuts: vec![11.0],
                ..MediaIntelligenceManifest::default()
            },
        });
        let v1 = proj.tracks.iter_mut().find(|t| t.id == "v1").unwrap();
        v1.clips.push(Clip {
            id: "v1-a".into(),
            label: "A1".into(),
            start_sec: 0.0,
            duration_sec: 10.0,
            source_in_sec: 2.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Media {
                media_id: "m1".into(),
                ken_burns: false,
            },
            transition_in: None,
            playback_rate: Some(1.5),
            speed_ramp: None,
        });
        v1.clips.push(Clip {
            id: "v1-b".into(),
            label: "A2".into(),
            start_sec: 10.0,
            duration_sec: 10.0,
            source_in_sec: 17.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Media {
                media_id: "m1".into(),
                ken_burns: false,
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        });

        let g1 = proj.tracks.iter_mut().find(|t| t.id == "g1").unwrap();
        // Floating pill (duration 3.0s < 6.0s) spanning mapped scene cut at 6.0s -> expects seam sample at ~6.15s
        g1.clips.push(Clip {
            id: "g1-pill".into(),
            label: "Pill".into(),
            start_sec: 4.5,
            duration_sec: 3.0,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Gfx {
                gfx: GfxInstance {
                    asset_id: None,
                    props: json!({}),
                    inline_html: Some("<div class=\"clip\">Pill</div>".into()),
                    motion_assertions: Vec::new(),
                },
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        });

        // Full-canvas or long (>= 6.0s) overlay must NOT trigger extra cut-seam samples
        g1.clips.push(Clip {
            id: "g1-long".into(),
            label: "Border".into(),
            start_sec: 1.0,
            duration_sec: 12.0,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Gfx {
                gfx: GfxInstance {
                    asset_id: None,
                    props: json!({}),
                    inline_html: Some("<div class=\"clip\">Border</div>".into()),
                    motion_assertions: Vec::new(),
                },
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        });

        let t2 = proj.tracks.iter_mut().find(|t| t.id == "t2").unwrap();
        // Floating title spanning V1 boundary at 10.0s, ending at 10.4s -> seam sample clamped inside 10.35s
        t2.clips.push(Clip {
            id: "t2-title".into(),
            label: "Title".into(),
            start_sec: 8.8,
            duration_sec: 1.6,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Gfx {
                gfx: GfxInstance {
                    asset_id: None,
                    props: json!({}),
                    inline_html: Some("<div class=\"clip\">Title</div>".into()),
                    motion_assertions: Vec::new(),
                },
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        });

        let times = compute_project_sample_timestamps(&proj, 0.0, 20.0);
        assert!(times.len() <= MAX_VISION_FRAMES, "got {times:?}");
        assert!(
            times.iter().any(|t| (*t - 6.15).abs() < 1e-6),
            "expected cut-seam sample at 6.15s in {times:?}"
        );
        assert!(
            times.iter().any(|t| (*t - 10.15).abs() < 1e-6),
            "expected cut-seam sample at 10.15s in {times:?}"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn inspect_playback_frames_offloads_contact_sheet_on_single_worker_runtime() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::{Duration, Instant};

        use solaris_core_ir::{
            AspectPreset, BrandPlaybook, CommandMeta, ExportJobStatus, ExportRequest, MediaAsset,
            OpResult, SavedCodeAsset, TimelineCommand, TranscriptWord,
        };

        use crate::backend::{BoxFuture, CapturedFrame, KeyframeResult};
        use crate::error::AgentError;
        use crate::swarm::test_support::{chat_reply, spawn_openrouter_stub, stub_client};

        struct VisionFrameMockBackend {
            width: u32,
            height: u32,
            png_base64: String,
        }

        impl SolarisBackend for VisionFrameMockBackend {
            fn list_projects(&self) -> BoxFuture<'_, Result<Vec<serde_json::Value>, AgentError>> {
                Box::pin(async { Ok(vec![]) })
            }
            fn create_project(
                &self,
                _name: String,
                _aspect: Option<AspectPreset>,
                _brand: Option<String>,
                _prompt: Option<String>,
                _template: Option<String>,
            ) -> BoxFuture<'_, Result<Project, AgentError>> {
                Box::pin(async { Err(AgentError::Backend("unused".into())) })
            }
            fn get_project(&self, _id: &str) -> BoxFuture<'_, Result<Project, AgentError>> {
                Box::pin(async { Err(AgentError::Backend("unused".into())) })
            }
            fn apply_op(
                &self,
                _id: &str,
                _cmd: TimelineCommand,
                _meta: CommandMeta,
            ) -> BoxFuture<'_, Result<(OpResult, Project), AgentError>> {
                Box::pin(async { Err(AgentError::Backend("unused".into())) })
            }
            fn undo(&self, _id: &str) -> BoxFuture<'_, Result<Project, AgentError>> {
                Box::pin(async { Err(AgentError::Backend("unused".into())) })
            }
            fn redo(&self, _id: &str) -> BoxFuture<'_, Result<Project, AgentError>> {
                Box::pin(async { Err(AgentError::Backend("unused".into())) })
            }
            fn acquire_track_lock(
                &self,
                _pid: &str,
                _tid: &str,
                _aid: &str,
                _role: AgentRole,
            ) -> BoxFuture<'_, Result<(), AgentError>> {
                Box::pin(async { Ok(()) })
            }
            fn release_track_lock(
                &self,
                _pid: &str,
                _tid: &str,
                _aid: &str,
            ) -> BoxFuture<'_, Result<(), AgentError>> {
                Box::pin(async { Ok(()) })
            }
            fn import_media_paths(
                &self,
                _pid: &str,
                _paths: Vec<(String, Option<String>)>,
            ) -> BoxFuture<'_, Result<Vec<MediaAsset>, AgentError>> {
                Box::pin(async { Ok(vec![]) })
            }
            fn transcribe_media(
                &self,
                _pid: &str,
                _mid: &str,
                _lang: Option<String>,
            ) -> BoxFuture<'_, Result<Vec<TranscriptWord>, AgentError>> {
                Box::pin(async { Ok(vec![]) })
            }
            fn extract_keyframes(
                &self,
                _pid: &str,
                _mid: &str,
                _ts: Vec<f64>,
            ) -> BoxFuture<'_, Result<Vec<KeyframeResult>, AgentError>> {
                Box::pin(async { Ok(vec![]) })
            }
            fn capture_preview_frame(
                &self,
                _pid: &str,
                ts: f64,
            ) -> BoxFuture<'_, Result<CapturedFrame, AgentError>> {
                let width = self.width;
                let height = self.height;
                let png_base64 = self.png_base64.clone();
                Box::pin(async move {
                    Ok(CapturedFrame {
                        time_sec: ts,
                        width,
                        height,
                        png_base64,
                        note: "vision-mock".to_string(),
                    })
                })
            }
            fn list_brands(&self) -> BoxFuture<'_, Result<Vec<BrandPlaybook>, AgentError>> {
                Box::pin(async { Ok(vec![]) })
            }
            fn get_brand(&self, _bid: &str) -> BoxFuture<'_, Result<BrandPlaybook, AgentError>> {
                Box::pin(async { Ok(BrandPlaybook::solaris_default()) })
            }
            fn list_assets(&self) -> BoxFuture<'_, Result<Vec<SavedCodeAsset>, AgentError>> {
                Box::pin(async { Ok(vec![]) })
            }
            fn save_asset(
                &self,
                a: SavedCodeAsset,
            ) -> BoxFuture<'_, Result<SavedCodeAsset, AgentError>> {
                Box::pin(async { Ok(a) })
            }
            fn start_export(
                &self,
                _pid: &str,
                _req: ExportRequest,
            ) -> BoxFuture<'_, Result<ExportJobStatus, AgentError>> {
                Box::pin(async { Err(AgentError::Backend("unused".into())) })
            }
            fn emit_cursor_pulse(
                &self,
                _pid: &str,
                _aid: &str,
                _role: AgentRole,
                _anchor: &str,
                _label: &str,
            ) -> BoxFuture<'_, Result<(), AgentError>> {
                Box::pin(async { Ok(()) })
            }
            fn emit_playhead_seek(
                &self,
                _pid: &str,
                _ts: f64,
                _aid: &str,
                _role: AgentRole,
            ) -> BoxFuture<'_, Result<(), AgentError>> {
                Box::pin(async { Ok(()) })
            }
        }

        let (width, height) = (1080u32, 1920u32);
        let mut rgba = vec![0u8; (width * height * 4) as usize];
        for (i, px) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            px[0] = (i % 251) as u8;
            px[1] = ((i / 11) % 251) as u8;
            px[2] = ((i / 29) % 251) as u8;
            px[3] = 255;
        }
        let png = solaris_media_engine::encode_png_rgba(width, height, &rgba).unwrap();
        let png_base64 = BASE64_STANDARD.encode(&png);

        let mut proj = Project::new_default("vision_nonblocking", AspectPreset::Vertical9x16);
        let g1 = proj.tracks.iter_mut().find(|t| t.id == "g1").unwrap();
        for idx in 0..4 {
            g1.clips.push(Clip {
                id: format!("g1-c{idx}"),
                label: format!("Scene {idx}"),
                start_sec: (idx as f64) * 3.0,
                duration_sec: 3.0,
                source_in_sec: 0.0,
                transform: Transform2D::default(),
                audio: AudioSettings::default(),
                payload: ClipKind::Gfx {
                    gfx: GfxInstance {
                        asset_id: None,
                        props: json!({}),
                        inline_html: Some("<div>Scene</div>".into()),
                        motion_assertions: Vec::new(),
                    },
                },
                transition_in: None,
                playback_rate: None,
                speed_ramp: None,
            });
        }

        let base_url = spawn_openrouter_stub(vec![chat_reply(
            r#"{"summary":"Looks sharp.","issues":[],"warnings":[],"clip_fixes":[]}"#,
        )])
        .await;
        let client = stub_client(base_url);
        let backend = VisionFrameMockBackend {
            width,
            height,
            png_base64,
        };
        let cancel = CancellationToken::new();
        let mut checks = Vec::new();
        let fallbacks: Vec<String> = Vec::new();

        let stop = Arc::new(AtomicBool::new(false));
        let stop_timer = Arc::clone(&stop);
        let tick = Duration::from_millis(5);
        let timer_handle = tokio::spawn(async move {
            let mut max_jitter = Duration::ZERO;
            let mut ticks = 0usize;
            while !stop_timer.load(Ordering::Relaxed) {
                let start = Instant::now();
                tokio::time::sleep(tick).await;
                let jitter = start.elapsed().saturating_sub(tick);
                if jitter > max_jitter {
                    max_jitter = jitter;
                }
                ticks += 1;
            }
            (max_jitter, ticks)
        });

        tokio::task::yield_now().await;

        let res = inspect_playback_frames(
            &backend,
            Some(&client),
            Some(("stub/vision-model", fallbacks.as_slice())),
            false,
            &proj,
            None,
            &cancel,
            &mut checks,
        )
        .await;

        stop.store(true, Ordering::Relaxed);
        let (max_jitter, ticks) = timer_handle.await.unwrap();

        eprintln!(
            "inspect_playback_frames single-worker max timer jitter: {:?} across {ticks} ticks",
            max_jitter
        );

        assert_eq!(res.frames_inspected, 4);
        assert_eq!(res.multimodal_summary.as_deref(), Some("Looks sharp."));
        assert!(
            max_jitter < Duration::from_millis(40),
            "inspect_playback_frames stalled single-worker Tokio runtime by {:?} (expected < 40ms)",
            max_jitter
        );
    }
}
