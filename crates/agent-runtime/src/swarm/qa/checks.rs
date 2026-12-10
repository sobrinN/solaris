use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::AtomicU32;

use base64::Engine as _;
use solaris_core_ir::{
    AspectPreset, BrandPlaybook, BrandReferenceKind, Clip, ClipKind, ColorGrade, Project,
    QaCheckItem, QaSeverity, SavedCodeAsset, TimelineCommand, TrackKind,
};
use solaris_media_engine::{
    BrandFontData, MediaError, MediaToolchain, audit_project_gfx_via_chromium,
};
use tokio_util::sync::CancellationToken;

use crate::backend::SolarisBackend;
use crate::lint::lint_gfx_html;

use super::apply_locked_op;
use super::vision::VisionClipFix;

fn is_interval_covered_by_track(project: &Project, track_id: &str, start: f64, end: f64) -> bool {
    let Some(track) = project.tracks.iter().find(|t| t.id == track_id && !t.muted) else {
        return false;
    };
    let mut intervals: Vec<(f64, f64)> = track
        .clips
        .iter()
        .map(|c| (c.start_sec, c.start_sec + c.duration_sec))
        .filter(|(s, e)| *e > start && *s < end)
        .collect();
    intervals.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut covered_until = start;
    for (s, e) in intervals {
        if s > covered_until + 0.05 {
            return false;
        }
        covered_until = covered_until.max(e);
        if covered_until >= end - 0.05 {
            return true;
        }
    }
    covered_until >= end - 0.05
}

pub(super) fn check_timeline_pacing(project: &Project, checks: &mut Vec<QaCheckItem>) {
    let has_v_clips = project
        .tracks
        .iter()
        .filter(|t| matches!(t.kind, TrackKind::ARoll | TrackKind::BRoll) && !t.muted)
        .any(|t| t.clips.iter().any(|c| c.duration_sec > 0.0));

    let has_g1_clips = project
        .tracks
        .iter()
        .find(|t| t.id == "g1" && !t.muted)
        .is_some_and(|t| t.clips.iter().any(|c| c.duration_sec > 0.0));

    if !has_v_clips && !has_g1_clips {
        checks.push(QaCheckItem {
            id: "visuals-empty".to_string(),
            category: "timeline".to_string(),
            severity: QaSeverity::Issue,
            message:
                "No visual clips on V1, V2, or G1 — program canvas is blank behind captions/audio."
                    .to_string(),
            time_sec: Some(0.0),
            auto_fixed: false,
            ..Default::default()
        });
        return;
    }

    let earliest_visual = project
        .tracks
        .iter()
        .filter(|t| {
            !t.muted
                && if has_v_clips {
                    matches!(t.kind, TrackKind::ARoll | TrackKind::BRoll)
                } else {
                    t.kind == TrackKind::Gfx
                }
        })
        .flat_map(|t| t.clips.iter())
        .filter(|c| c.duration_sec > 0.0)
        .map(|c| c.start_sec)
        .fold(f64::INFINITY, f64::min);

    if earliest_visual.is_finite() && earliest_visual > 0.5 {
        checks.push(QaCheckItem {
            id: "hook-lead-gap".to_string(),
            category: "timeline".to_string(),
            severity: QaSeverity::Warning,
            message: format!(
                "First visual clip starts at {earliest_visual:.2}s; hook should begin <= 0.50s."
            ),
            time_sec: Some(0.0),
            auto_fixed: false,
            ..Default::default()
        });
    }

    let primary_track_id = if has_v_clips { "v1" } else { "g1" };
    if let Some(primary) = project
        .tracks
        .iter()
        .find(|t| t.id == primary_track_id && !t.muted)
    {
        let mut sorted: Vec<&Clip> = primary
            .clips
            .iter()
            .filter(|c| c.duration_sec > 0.0)
            .collect();
        sorted.sort_by(|a, b| a.start_sec.total_cmp(&b.start_sec));
        let mut max_end: Option<f64> = None;
        let mut covered_sec = 0.0_f64;
        let mut cur_s = 0.0_f64;
        let mut cur_e = 0.0_f64;
        let mut gap_reported = false;
        for clip in sorted {
            if let Some(prev_end) = max_end {
                let gap = clip.start_sec - prev_end;
                let covered = has_v_clips
                    && is_interval_covered_by_track(project, "v2", prev_end, clip.start_sec);
                if !gap_reported && gap > 0.4 && !covered {
                    checks.push(QaCheckItem {
                        id: format!("{primary_track_id}-gap-{prev_end:.2}"),
                        category: "timeline".to_string(),
                        severity: QaSeverity::Warning,
                        message: format!(
                            "{} has an uncovered {gap:.2}s dead gap at {prev_end:.2}s between clips.",
                            primary_track_id.to_uppercase()
                        ),
                        time_sec: Some(prev_end),
                        auto_fixed: false,
                        ..Default::default()
                    });
                    gap_reported = true;
                }
            }
            let s = clip.start_sec.max(0.0);
            let clip_end = (clip.start_sec + clip.duration_sec).max(s);
            if s > cur_e {
                covered_sec += cur_e - cur_s;
                cur_s = s;
                cur_e = clip_end;
            } else {
                cur_e = cur_e.max(clip_end);
            }
            max_end = Some(max_end.map_or(clip_end, |m| m.max(clip_end)));
        }
        covered_sec += cur_e - cur_s;

        if !has_v_clips {
            let total_dur = project
                .tracks
                .iter()
                .filter(|t| !t.muted)
                .flat_map(|t| t.clips.iter())
                .filter(|c| c.duration_sec > 0.0)
                .map(|c| c.start_sec + c.duration_sec)
                .fold(0.0_f64, f64::max);
            if total_dur >= 2.0 && covered_sec < total_dur * 0.70 {
                checks.push(QaCheckItem {
                    id: "g1-coverage-low".to_string(),
                    category: "timeline".to_string(),
                    severity: QaSeverity::Issue,
                    message: format!(
                        "Programmatic G1 visuals cover only {covered_sec:.1}s of {total_dur:.1}s — large blank gaps remain."
                    ),
                    time_sec: Some(0.0),
                    auto_fixed: false,
                    ..Default::default()
                });
            }
        }
    }
}

fn is_neutral_grade(g: &ColorGrade) -> bool {
    (g.contrast - 1.0).abs() <= 0.01
        && (g.saturation - 1.0).abs() <= 0.01
        && g.exposure.abs() <= 0.01
        && g.temp.abs() <= 0.01
        && g.tint.abs() <= 0.01
        && g.lut_path.is_none()
}

pub(super) async fn check_and_fix_log_grade(
    backend: &dyn SolarisBackend,
    project: &mut Project,
    brand_lut: Option<&str>,
    auto_fix: bool,
    ops_counter: Option<&AtomicU32>,
    auto_fixes_applied: &mut u32,
    checks: &mut Vec<QaCheckItem>,
) -> bool {
    let has_placed_log = project
        .tracks
        .iter()
        .flat_map(|t| t.clips.iter())
        .any(|clip| match &clip.payload {
            ClipKind::Media { media_id, .. } => project
                .media_pool
                .iter()
                .find(|m| m.id == *media_id)
                .is_some_and(|m| m.intelligence.is_log_footage),
            _ => false,
        });

    if !has_placed_log {
        return false;
    }

    let has_fx_grade_clip = project
        .tracks
        .iter()
        .find(|t| t.id == "fx" && !t.muted)
        .is_some_and(|fx| {
            fx.clips.iter().any(|c| match &c.payload {
                ClipKind::Grade { grade } => !is_neutral_grade(grade),
                _ => false,
            })
        });

    let g = &project.active_grade;
    let untouched = is_neutral_grade(g) && !has_fx_grade_clip;

    if !untouched {
        checks.push(QaCheckItem {
            id: "log-recovery".to_string(),
            category: "color".to_string(),
            severity: QaSeverity::Pass,
            message: "Log footage has an active Rec.709 recovery grade applied.".to_string(),
            time_sec: None,
            auto_fixed: false,
            ..Default::default()
        });
        return false;
    }

    if !auto_fix {
        checks.push(QaCheckItem {
            id: "log-recovery".to_string(),
            category: "color".to_string(),
            severity: QaSeverity::Warning,
            message: "Log footage detected on timeline with neutral color grade.".to_string(),
            time_sec: None,
            auto_fixed: false,
            ..Default::default()
        });
        return false;
    }

    let recovered = ColorGrade {
        contrast: 1.14,
        saturation: 1.12,
        temp: 0.04,
        lut_path: brand_lut.map(str::to_string),
        ..g.clone()
    };
    let fixed = apply_locked_op(
        backend,
        &project.id,
        "fx",
        TimelineCommand::SetColorGrade {
            grade: recovered,
            track_id: None,
            clip_id: None,
        },
        "Auto-recover Log footage to Rec.709",
        ops_counter,
    )
    .await;
    if fixed {
        *auto_fixes_applied += 1;
    }

    checks.push(QaCheckItem {
        id: "log-recovery".to_string(),
        category: "color".to_string(),
        severity: if fixed {
            QaSeverity::Fixed
        } else {
            QaSeverity::Warning
        },
        message: if fixed {
            "Applied Rec.709 Log recovery grade on FX.".to_string()
        } else {
            "Log footage detected with neutral grade (FX track locked).".to_string()
        },
        time_sec: None,
        auto_fixed: fixed,
        ..Default::default()
    });
    fixed
}

pub(super) async fn check_and_fix_audio(
    backend: &dyn SolarisBackend,
    project: &Project,
    auto_fix: bool,
    cancel: &CancellationToken,
    ops_counter: Option<&AtomicU32>,
    auto_fixes_applied: &mut u32,
    checks: &mut Vec<QaCheckItem>,
) -> bool {
    let mut any_mutated = false;
    let mut speech_present = false;
    let mut lufs_checked = false;

    for track_id in ["a1", "v1"] {
        if cancel.is_cancelled() {
            return any_mutated;
        }
        let Some(track) = project.tracks.iter().find(|t| t.id == track_id) else {
            continue;
        };
        if track.muted {
            continue;
        }
        for clip in &track.clips {
            if cancel.is_cancelled() {
                return any_mutated;
            }
            // Skip intentionally muted/silent clips (e.g., B-roll / silent A-roll at -99 dB)
            if clip.audio.gain_db <= -90.0 {
                continue;
            }
            let ClipKind::Media { media_id, .. } = &clip.payload else {
                continue;
            };
            let Some(asset) = project.media_pool.iter().find(|m| m.id == *media_id) else {
                continue;
            };
            if asset.intelligence.has_audio || track_id == "a1" {
                speech_present = true;
            }
            if let Some(lufs) = asset.intelligence.integrated_lufs {
                lufs_checked = true;
                let effective = lufs + clip.audio.gain_db;
                if (effective - (-14.0)).abs() > 2.5 {
                    let target_gain = ((-14.0 - lufs).clamp(-12.0, 12.0) * 100.0).round() / 100.0;
                    // Avoid infinite QA auto-fix loops when gain is already at the +/-12 dB clamp
                    if auto_fix && (clip.audio.gain_db - target_gain).abs() >= 0.05 {
                        let mut next_audio = clip.audio.clone();
                        next_audio.gain_db = target_gain;
                        let fixed = apply_locked_op(
                            backend,
                            &project.id,
                            track_id,
                            TimelineCommand::SetAudioSettings {
                                track_id: track_id.to_string(),
                                clip_id: clip.id.clone(),
                                audio: next_audio.clone(),
                            },
                            &format!("Normalize clip '{}' to -14 LUFS", clip.id),
                            ops_counter,
                        )
                        .await;
                        if fixed {
                            any_mutated = true;
                            *auto_fixes_applied += 1;
                        }
                        checks.push(QaCheckItem {
                            id: format!("lufs-{}", clip.id),
                            category: "audio".to_string(),
                            severity: if fixed {
                                QaSeverity::Fixed
                            } else {
                                QaSeverity::Warning
                            },
                            message: if fixed {
                                format!(
                                    "Adjusted '{}' gain to {:.1} dB toward -14 LUFS (source {lufs:.1} LUFS).",
                                    clip.label, next_audio.gain_db
                                )
                            } else {
                                format!(
                                    "Clip '{}' effective loudness {effective:.1} LUFS deviates from -14 LUFS.",
                                    clip.label
                                )
                            },
                            time_sec: Some(clip.start_sec),
                            auto_fixed: fixed,
                            ..Default::default()
                        });
                    } else {
                        checks.push(QaCheckItem {
                            id: format!("lufs-{}", clip.id),
                            category: "audio".to_string(),
                            severity: QaSeverity::Warning,
                            message: format!(
                                "Clip '{}' effective loudness {effective:.1} LUFS deviates from -14 LUFS target (gain clamped at {:.1} dB).",
                                clip.label, clip.audio.gain_db
                            ),
                            time_sec: Some(clip.start_sec),
                            auto_fixed: false,
                            ..Default::default()
                        });
                    }
                }
            }
        }
    }

    if lufs_checked && !checks.iter().any(|c| c.id.starts_with("lufs-")) {
        checks.push(QaCheckItem {
            id: "lufs-target".to_string(),
            category: "audio".to_string(),
            severity: QaSeverity::Pass,
            message: "Dialogue/A-Roll levels are within -14 LUFS broadcast tolerance.".to_string(),
            time_sec: None,
            auto_fixed: false,
            ..Default::default()
        });
    }

    if speech_present && let Some(a2) = project.tracks.iter().find(|t| t.id == "a2" && !t.muted) {
        for music in &a2.clips {
            if cancel.is_cancelled() {
                return any_mutated;
            }
            if music.audio.gain_db <= -90.0 {
                continue;
            }
            let is_unducked_sfx = !music.audio.ducking_enabled
                && (music.duration_sec < 4.0
                    || matches!(&music.payload, ClipKind::Media { media_id, .. } if project.media_pool.iter().any(|m| m.id == *media_id && m.role_hint.to_ascii_lowercase().contains("sfx"))));
            if is_unducked_sfx {
                continue;
            }
            let needs_duck = !music.audio.ducking_enabled
                || music.audio.duck_target_db > -12.0
                || music.audio.gain_db > -8.0;
            if needs_duck {
                if auto_fix {
                    let mut next_audio = music.audio.clone();
                    next_audio.ducking_enabled = true;
                    next_audio.duck_target_db = -18.0;
                    next_audio.gain_db = next_audio.gain_db.min(-12.0);
                    let fixed = apply_locked_op(
                        backend,
                        &project.id,
                        "a2",
                        TimelineCommand::SetAudioSettings {
                            track_id: "a2".to_string(),
                            clip_id: music.id.clone(),
                            audio: next_audio,
                        },
                        "Enable -18 dB music ducking under speech",
                        ops_counter,
                    )
                    .await;
                    if fixed {
                        any_mutated = true;
                        *auto_fixes_applied += 1;
                    }
                    checks.push(QaCheckItem {
                        id: format!("ducking-{}", music.id),
                        category: "audio".to_string(),
                        severity: if fixed {
                            QaSeverity::Fixed
                        } else {
                            QaSeverity::Warning
                        },
                        message: if fixed {
                            format!(
                                "Enabled -18 dB sidechain ducking on music '{}'.",
                                music.label
                            )
                        } else {
                            format!("Music '{}' lacks -18 dB ducking under speech.", music.label)
                        },
                        time_sec: Some(music.start_sec),
                        auto_fixed: fixed,
                        ..Default::default()
                    });
                } else {
                    checks.push(QaCheckItem {
                        id: format!("ducking-{}", music.id),
                        category: "audio".to_string(),
                        severity: QaSeverity::Warning,
                        message: format!(
                            "Music '{}' lacks -18 dB ducking under speech.",
                            music.label
                        ),
                        time_sec: Some(music.start_sec),
                        auto_fixed: false,
                        ..Default::default()
                    });
                }
            }
        }
    }

    any_mutated
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn check_and_fix_safe_zones(
    backend: &dyn SolarisBackend,
    project: &mut Project,
    assets: &[SavedCodeAsset],
    auto_fix: bool,
    cancel: &CancellationToken,
    ops_counter: Option<&AtomicU32>,
    auto_fixes_applied: &mut u32,
    checks: &mut Vec<QaCheckItem>,
) -> bool {
    let mut any_mutated = false;
    let x_limit = if project.canvas.aspect_preset == AspectPreset::Vertical9x16 {
        0.2
    } else {
        0.35
    };

    for text_track in project
        .tracks
        .iter()
        .filter(|t| t.kind == TrackKind::Text && !t.muted)
    {
        for cap in &text_track.clips {
            if cancel.is_cancelled() {
                return any_mutated;
            }
            let ClipKind::Caption { caption } = &cap.payload else {
                continue;
            };
            if caption.words.len() > 6 {
                checks.push(QaCheckItem {
                    id: format!("cap-density-{}", cap.id),
                    category: "safe_zone".to_string(),
                    severity: QaSeverity::Warning,
                    message: format!(
                        "Caption '{}' has {} words; keep bursts to 2-4 words for readability.",
                        cap.label,
                        caption.words.len()
                    ),
                    time_sec: Some(cap.start_sec),
                    auto_fixed: false,
                    ..Default::default()
                });
            }

            let out_of_bounds = cap.transform.y < -0.35
                || cap.transform.y > 0.35
                || cap.transform.x.abs() > x_limit
                || cap.transform.scale < 0.75
                || cap.transform.scale > 1.35
                || cap.transform.opacity < 0.85;

            if out_of_bounds {
                if auto_fix {
                    let mut next = cap.transform.clone();
                    next.y = next.y.clamp(-0.32, 0.32);
                    next.x = next.x.clamp(-x_limit, x_limit);
                    next.scale = next.scale.clamp(0.85, 1.25);
                    next.opacity = next.opacity.max(0.95);
                    let fixed = apply_locked_op(
                        backend,
                        &project.id,
                        &text_track.id,
                        TimelineCommand::UpdateClipTransform {
                            track_id: text_track.id.clone(),
                            clip_id: cap.id.clone(),
                            transform: next,
                        },
                        "Clamp caption into social safe-zone",
                        ops_counter,
                    )
                    .await;
                    if fixed {
                        any_mutated = true;
                        *auto_fixes_applied += 1;
                    }
                    checks.push(QaCheckItem {
                        id: format!("safezone-{}", cap.id),
                        category: "safe_zone".to_string(),
                        severity: if fixed {
                            QaSeverity::Fixed
                        } else {
                            QaSeverity::Warning
                        },
                        message: if fixed {
                            format!("Moved caption '{}' inside 80% social safe zone.", cap.label)
                        } else {
                            format!("Caption '{}' sits outside 80% social safe zone.", cap.label)
                        },
                        time_sec: Some(cap.start_sec),
                        auto_fixed: fixed,
                        ..Default::default()
                    });
                } else {
                    checks.push(QaCheckItem {
                        id: format!("safezone-{}", cap.id),
                        category: "safe_zone".to_string(),
                        severity: QaSeverity::Warning,
                        message: format!(
                            "Caption '{}' sits outside 80% social safe zone.",
                            cap.label
                        ),
                        time_sec: Some(cap.start_sec),
                        auto_fixed: false,
                        ..Default::default()
                    });
                }
            }
        }
    }

    // Check GFX safe-zone bounds across G1 and kinetic title tracks (T2/T1)
    for overlay_track in project
        .tracks
        .iter()
        .filter(|t| matches!(t.kind, TrackKind::Gfx | TrackKind::Text) && !t.muted)
    {
        for gfx in &overlay_track.clips {
            if cancel.is_cancelled() {
                return any_mutated;
            }
            if !matches!(gfx.payload, ClipKind::Gfx { .. }) {
                continue;
            }
            let out_of_bounds = gfx.transform.y < -0.35
                || gfx.transform.y > 0.35
                || gfx.transform.x.abs() > x_limit
                || gfx.transform.scale < 0.5
                || gfx.transform.scale > 1.5;
            if out_of_bounds {
                if auto_fix {
                    let mut next = gfx.transform.clone();
                    next.y = next.y.clamp(-0.32, 0.32);
                    next.x = next.x.clamp(-x_limit, x_limit);
                    next.scale = next.scale.clamp(0.6, 1.35);
                    let fixed = apply_locked_op(
                        backend,
                        &project.id,
                        &overlay_track.id,
                        TimelineCommand::UpdateClipTransform {
                            track_id: overlay_track.id.clone(),
                            clip_id: gfx.id.clone(),
                            transform: next,
                        },
                        "Clamp GFX overlay into social safe-zone",
                        ops_counter,
                    )
                    .await;
                    if fixed {
                        any_mutated = true;
                        *auto_fixes_applied += 1;
                    }
                    checks.push(QaCheckItem {
                        id: format!("safezone-gfx-{}", gfx.id),
                        category: "safe_zone".to_string(),
                        severity: if fixed {
                            QaSeverity::Fixed
                        } else {
                            QaSeverity::Warning
                        },
                        message: if fixed {
                            format!("Moved GFX '{}' inside 80% social safe zone.", gfx.label)
                        } else {
                            format!("GFX '{}' sits outside 80% social safe zone.", gfx.label)
                        },
                        time_sec: Some(gfx.start_sec),
                        auto_fixed: fixed,
                        ..Default::default()
                    });
                } else {
                    checks.push(QaCheckItem {
                        id: format!("safezone-gfx-{}", gfx.id),
                        category: "safe_zone".to_string(),
                        severity: QaSeverity::Warning,
                        message: format!("GFX '{}' sits outside 80% social safe zone.", gfx.label),
                        time_sec: Some(gfx.start_sec),
                        auto_fixed: false,
                        ..Default::default()
                    });
                }
            }
        }
    }

    // Refresh project snapshot before overlap detection so we check against updated coordinates.
    if any_mutated && let Ok(refreshed) = backend.get_project(&project.id).await {
        *project = refreshed;
    }

    let caption_clips: Vec<&Clip> = project
        .tracks
        .iter()
        .filter(|t| t.kind == TrackKind::Text && !t.muted)
        .flat_map(|t| t.clips.iter())
        .filter(|c| matches!(c.payload, ClipKind::Caption { .. }))
        .collect();

    if !caption_clips.is_empty() {
        for overlay_track in project
            .tracks
            .iter()
            .filter(|t| matches!(t.kind, TrackKind::Gfx | TrackKind::Text) && !t.muted)
        {
            for gfx in &overlay_track.clips {
                if cancel.is_cancelled() {
                    return any_mutated;
                }
                if !matches!(gfx.payload, ClipKind::Gfx { .. }) {
                    continue;
                }
                // Full-canvas programmatic scenes sit at (0,0) and reserve bottom safe space internally;
                // never shift a full-bleed 100vw/100vh background off-screen to dodge captions.
                if is_full_canvas_gfx(gfx, assets) {
                    continue;
                }
                let gfx_end = gfx.start_sec + gfx.duration_sec;
                let overlapping_caps: Vec<&Clip> = caption_clips
                    .iter()
                    .copied()
                    .filter(|cap| {
                        let cap_end = cap.start_sec + cap.duration_sec;
                        gfx.start_sec < cap_end && cap.start_sec < gfx_end
                    })
                    .collect();
                let colliding_cap = overlapping_caps
                    .iter()
                    .copied()
                    .find(|cap| (gfx.transform.y - cap.transform.y).abs() < 0.08);
                if let Some(cap) = colliding_cap {
                    let primary_candidate = if cap.transform.y >= 0.0 { -0.22 } else { 0.22 };
                    let candidates = [primary_candidate, -primary_candidate, 0.0, -0.30, 0.30];
                    // Pick the first vertical band that does not collide with ANY overlapping caption
                    let target_y = candidates.into_iter().find(|&cand| {
                        overlapping_caps
                            .iter()
                            .all(|other| (cand - other.transform.y).abs() >= 0.08)
                    });
                    if auto_fix
                        && let Some(target_y) = target_y
                        && (gfx.transform.y - target_y).abs() >= 1e-4
                    {
                        let mut next = gfx.transform.clone();
                        next.y = target_y;
                        let fixed = apply_locked_op(
                            backend,
                            &project.id,
                            &overlay_track.id,
                            TimelineCommand::UpdateClipTransform {
                                track_id: overlay_track.id.clone(),
                                clip_id: gfx.id.clone(),
                                transform: next,
                            },
                            "Offset GFX to non-colliding vertical band from captions",
                            ops_counter,
                        )
                        .await;
                        if fixed {
                            any_mutated = true;
                            *auto_fixes_applied += 1;
                        }
                        checks.push(QaCheckItem {
                            id: format!("overlap-{}", gfx.id),
                            category: "safe_zone".to_string(),
                            severity: if fixed {
                                QaSeverity::Fixed
                            } else {
                                QaSeverity::Warning
                            },
                            message: if fixed {
                                format!(
                                    "Repositioned GFX '{}' to band ({target_y:.2}) to avoid caption collision.",
                                    gfx.label
                                )
                            } else {
                                format!(
                                    "GFX '{}' overlaps caption band at {:.2}s.",
                                    gfx.label, gfx.start_sec
                                )
                            },
                            time_sec: Some(gfx.start_sec),
                            auto_fixed: fixed,
                            ..Default::default()
                        });
                    } else {
                        checks.push(QaCheckItem {
                            id: format!("overlap-{}", gfx.id),
                            category: "safe_zone".to_string(),
                            severity: QaSeverity::Warning,
                            message: if auto_fix && target_y.is_none() {
                                format!(
                                    "GFX '{}' overlaps caption band at {:.2}s (no collision-free vertical band available).",
                                    gfx.label, gfx.start_sec
                                )
                            } else {
                                format!(
                                    "GFX '{}' overlaps caption band at {:.2}s.",
                                    gfx.label, gfx.start_sec
                                )
                            },
                            time_sec: Some(gfx.start_sec),
                            auto_fixed: false,
                            ..Default::default()
                        });
                    }
                }
            }
        }
    }

    if !checks.iter().any(|c| c.category == "safe_zone") {
        checks.push(QaCheckItem {
            id: "safezone-clean".to_string(),
            category: "safe_zone".to_string(),
            severity: QaSeverity::Pass,
            message: "Captions and GFX overlays respect social safe-zones without collision."
                .to_string(),
            time_sec: None,
            auto_fixed: false,
            ..Default::default()
        });
    }

    any_mutated
}

fn merge_json_props(
    defaults: &serde_json::Value,
    overrides: &serde_json::Value,
) -> serde_json::Value {
    match (defaults, overrides) {
        (serde_json::Value::Object(def_map), serde_json::Value::Object(ov_map)) => {
            let mut merged = def_map.clone();
            for (k, v) in ov_map {
                let next = match merged.get(k) {
                    Some(existing) if existing.is_object() && v.is_object() => {
                        merge_json_props(existing, v)
                    }
                    _ => v.clone(),
                };
                merged.insert(k.clone(), next);
            }
            serde_json::Value::Object(merged)
        }
        (_, serde_json::Value::Null) => defaults.clone(),
        (_, ov) => ov.clone(),
    }
}

fn resolve_prop_value<'a>(
    props: &'a serde_json::Value,
    key: &str,
) -> Option<&'a serde_json::Value> {
    if let Some(v) = props.get(key) {
        return Some(v);
    }
    if !key.contains('.') {
        return None;
    }
    let mut cur = props;
    for part in key.split('.') {
        cur = cur.get(part)?;
    }
    Some(cur)
}

fn is_valid_prop_key(key: &str) -> bool {
    !key.is_empty()
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

fn resolve_template_preserving_missing(html_source: &str, props: &serde_json::Value) -> String {
    let mut out = String::with_capacity(html_source.len());
    let mut rest = html_source;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        if let Some(end) = after.find("}}") {
            let key = after[..end].trim();
            let resolved = is_valid_prop_key(key)
                .then(|| resolve_prop_value(props, key))
                .flatten()
                .and_then(|v| match v {
                    serde_json::Value::String(s) => Some(s.clone()),
                    serde_json::Value::Number(n) => Some(n.to_string()),
                    serde_json::Value::Bool(b) => Some(b.to_string()),
                    _ => None,
                });
            if let Some(s) = resolved {
                out.push_str(&s);
                rest = &after[end + 2..];
            } else {
                out.push_str("{{");
                out.push_str(&after[..end]);
                out.push_str("}}");
                rest = &after[end + 2..];
            }
        } else {
            out.push_str("{{");
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

fn extract_visible_html_text(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let bytes = html.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut i = 0usize;

    while i < len {
        if bytes[i] == b'<' {
            if lower[i..].starts_with("<!--") {
                if let Some(end_rel) = lower[i + 4..].find("-->") {
                    i += 4 + end_rel + 3;
                    continue;
                }
                break;
            }
            if lower[i..].starts_with("<script") {
                if let Some(end_rel) = lower[i..].find("</script>") {
                    i += end_rel + "</script>".len();
                    continue;
                }
                break;
            }
            if lower[i..].starts_with("<style") {
                if let Some(end_rel) = lower[i..].find("</style>") {
                    i += end_rel + "</style>".len();
                    continue;
                }
                break;
            }
            if let Some(close_rel) = html[i..].find('>') {
                out.push(' ');
                i += close_rel + 1;
                continue;
            }
            break;
        }
        let ch = html[i..].chars().next().unwrap_or_default();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

pub(super) fn find_unresolved_template_tokens(
    html_source: &str,
    props: &serde_json::Value,
) -> Vec<String> {
    let resolved = resolve_template_preserving_missing(html_source, props);
    let visible = extract_visible_html_text(&resolved);
    let mut tokens = Vec::new();
    let mut rest = visible.as_str();
    while let Some(start) = rest.find("{{") {
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            break;
        };
        let inner = after[..end].trim();
        if !inner.is_empty() && !inner.contains('\n') && inner.len() <= 64 {
            tokens.push(format!("{{{{{inner}}}}}"));
        }
        rest = &after[end + 2..];
    }
    tokens
}

pub(super) fn check_gfx_lint(
    project: &Project,
    assets: &[SavedCodeAsset],
    checks: &mut Vec<QaCheckItem>,
) {
    let mut gfx_count = 0usize;
    let mut error_count = 0usize;

    for clip in project
        .tracks
        .iter()
        .filter(|t| matches!(t.kind, TrackKind::Gfx | TrackKind::Text))
        .flat_map(|t| t.clips.iter())
    {
        let ClipKind::Gfx { gfx } = &clip.payload else {
            continue;
        };
        gfx_count += 1;
        let saved_asset = gfx
            .asset_id
            .as_deref()
            .and_then(|aid| assets.iter().find(|a| a.id == aid));
        let html = gfx
            .inline_html
            .as_deref()
            .or_else(|| saved_asset.map(|a| a.html_source.as_str()));
        if let Some(source) = html {
            let report = lint_gfx_html(source);
            if !report.valid {
                error_count += 1;
                checks.push(QaCheckItem {
                    id: format!("gfx-lint-{}", clip.id),
                    category: "gfx".to_string(),
                    severity: QaSeverity::Issue,
                    message: format!(
                        "GFX '{}' failed deterministic HTML lint: {}",
                        clip.label,
                        report.errors.join("; ")
                    ),
                    time_sec: Some(clip.start_sec),
                    auto_fixed: false,
                    clip_id: Some(clip.id.clone()),
                    ..Default::default()
                });
            } else if report.descendant_svg_trap {
                error_count += 1;
                checks.push(QaCheckItem {
                    id: format!("gfx-lint-svg-trap-{}", clip.id),
                    category: "gfx".to_string(),
                    severity: QaSeverity::Issue,
                    message: format!(
                        "GFX '{}' has a descendant CSS 'svg' absolute/fixed selector that captures nested icons; use a direct-child selector (e.g. '.funnel > svg') or an explicit class.",
                        clip.label
                    ),
                    time_sec: Some(clip.start_sec),
                    auto_fixed: false,
                    code: Some("descendant_svg_trap".to_string()),
                    clip_id: Some(clip.id.clone()),
                    ..Default::default()
                });
            }

            let effective_props = match saved_asset {
                Some(asset) => merge_json_props(&asset.default_props, &gfx.props),
                None => gfx.props.clone(),
            };
            let unresolved = find_unresolved_template_tokens(source, &effective_props);
            if !unresolved.is_empty() {
                error_count += 1;
                let sample = unresolved
                    .iter()
                    .take(4)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ");
                checks.push(QaCheckItem {
                    id: format!("gfx-unresolved-props-{}", clip.id),
                    category: "gfx".to_string(),
                    severity: QaSeverity::Issue,
                    message: format!(
                        "GFX '{}' has unresolved template placeholder token(s) ({sample}) in visible HTML.",
                        clip.label
                    ),
                    time_sec: Some(clip.start_sec),
                    auto_fixed: false,
                    code: Some("unresolved_template_props".to_string()),
                    clip_id: Some(clip.id.clone()),
                    fix_hint: Some(
                        "Supply concrete non-empty props matching the template schema or replace {{...}} placeholders in inline_html.".to_string(),
                    ),
                    ..Default::default()
                });
            }
        }
    }

    if gfx_count > 0 && error_count == 0 {
        checks.push(QaCheckItem {
            id: "gfx-lint-clean".to_string(),
            category: "gfx".to_string(),
            severity: QaSeverity::Pass,
            message: format!("All {gfx_count} GFX overlay(s) pass deterministic HTML/GSAP lint."),
            time_sec: None,
            auto_fixed: false,
            ..Default::default()
        });
    }
}

async fn load_brand_fonts_for_audit(brand: Option<&BrandPlaybook>) -> Vec<BrandFontData> {
    let Some(brand) = brand else {
        return Vec::new();
    };
    let mut fonts = Vec::new();
    for asset in brand
        .reference_media
        .iter()
        .filter(|r| r.kind == BrandReferenceKind::Font)
    {
        let path = Path::new(&asset.path);
        if let Ok(meta) = tokio::fs::metadata(path).await
            && meta.is_file()
            && meta.len() <= 8 * 1024 * 1024
            && let Ok(bytes) = tokio::fs::read(path).await
        {
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let mime = match ext.as_str() {
                "woff2" => "font/woff2",
                "woff" => "font/woff",
                "otf" => "font/otf",
                _ => "font/ttf",
            };
            let stem = Path::new(&asset.name)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or(&asset.name)
                .to_string();
            fonts.push(BrandFontData {
                family: stem,
                mime: mime.to_string(),
                data_base64: base64::engine::general_purpose::STANDARD.encode(&bytes),
            });
        }
    }
    fonts
}

pub(super) async fn check_gfx_dom_and_contrast(
    project: &Project,
    brand: Option<&BrandPlaybook>,
    assets: &[SavedCodeAsset],
    only_clip_ids: Option<&HashSet<String>>,
    checks: &mut Vec<QaCheckItem>,
) -> Vec<VisionClipFix> {
    let has_gfx = project
        .tracks
        .iter()
        .filter(|t| matches!(t.kind, TrackKind::Gfx | TrackKind::Text) && !t.muted)
        .flat_map(|t| t.clips.iter())
        .any(|c| {
            matches!(c.payload, ClipKind::Gfx { .. })
                && c.duration_sec.is_finite()
                && c.duration_sec > 0.05
                && only_clip_ids.is_none_or(|ids| ids.contains(&c.id))
        });
    if !has_gfx {
        return Vec::new();
    }

    let proj_clone = project.clone();
    let brand_tokens = brand
        .map(|b| b.tokens.clone())
        .unwrap_or_else(|| BrandPlaybook::solaris_default().tokens);
    let brand_fonts = load_brand_fonts_for_audit(brand).await;
    let assets_clone = assets.to_vec();
    let only_ids_clone = only_clip_ids.cloned();

    let audit_res = tokio::task::spawn_blocking(move || {
        let toolchain = MediaToolchain::from_env();
        audit_project_gfx_via_chromium(
            &toolchain,
            &proj_clone,
            &brand_tokens,
            &assets_clone,
            &brand_fonts,
            only_ids_clone.as_ref(),
        )
    })
    .await;

    let audits = match audit_res {
        Ok(Ok(list)) => list,
        Ok(Err(MediaError::ToolchainUnavailable(_))) => {
            if only_clip_ids.is_none() {
                checks.push(QaCheckItem {
                    id: "dom-audit-skipped".to_string(),
                    category: "gfx".to_string(),
                    severity: QaSeverity::Warning,
                    message:
                        "Skipped Chromium CDP DOM/contrast audit (headless Chromium unavailable)."
                            .to_string(),
                    time_sec: None,
                    auto_fixed: false,
                    ..Default::default()
                });
            }
            return Vec::new();
        }
        Ok(Err(err)) => {
            if only_clip_ids.is_none() {
                checks.push(QaCheckItem {
                    id: "dom-audit-error".to_string(),
                    category: "gfx".to_string(),
                    severity: QaSeverity::Warning,
                    message: format!("Chromium CDP DOM/contrast audit skipped due to error: {err}"),
                    time_sec: None,
                    auto_fixed: false,
                    ..Default::default()
                });
            }
            return Vec::new();
        }
        Err(join_err) => {
            if only_clip_ids.is_none() {
                checks.push(QaCheckItem {
                    id: "dom-audit-error".to_string(),
                    category: "gfx".to_string(),
                    severity: QaSeverity::Warning,
                    message: format!("Chromium CDP DOM/contrast audit task panicked: {join_err}"),
                    time_sec: None,
                    auto_fixed: false,
                    ..Default::default()
                });
            }
            return Vec::new();
        }
    };

    let mut clip_fixes = Vec::new();
    let mut issue_or_warn_count = 0usize;

    for audit in &audits {
        for (idx, f) in audit.report.findings.iter().enumerate() {
            if matches!(f.severity, QaSeverity::Issue | QaSeverity::Warning) {
                issue_or_warn_count += 1;
                clip_fixes.push(VisionClipFix {
                    clip_id: audit.clip_id.clone(),
                    severity: if f.severity == QaSeverity::Issue {
                        "issue".to_string()
                    } else {
                        "warning".to_string()
                    },
                    defect: format!("[{}] {}", f.code, f.message),
                    fix_instruction: f.fix_hint.clone(),
                    selector: Some(f.selector.clone()),
                    fix_hint: Some(f.fix_hint.clone()),
                    suggested_color: f.suggested_color.clone(),
                    measured_ratio: f.measured_ratio,
                    from_dom_audit: true,
                });
            }
            checks.push(QaCheckItem {
                id: format!("dom-audit-{}-{}-{idx}", audit.clip_id, f.code),
                category: "gfx".to_string(),
                severity: f.severity,
                message: format!("GFX '{}': {}", audit.clip_label, f.message),
                time_sec: Some(audit.clip_start_sec + f.timestamp_sec),
                auto_fixed: false,
                code: Some(f.code.clone()),
                clip_id: Some(audit.clip_id.clone()),
                selector: Some(f.selector.clone()),
                fix_hint: Some(f.fix_hint.clone()),
                suggested_color: f.suggested_color.clone(),
                measured_ratio: f.measured_ratio,
            });
        }
    }

    if only_clip_ids.is_none() && !audits.is_empty() && issue_or_warn_count == 0 {
        checks.push(QaCheckItem {
            id: "dom-audit-clean".to_string(),
            category: "gfx".to_string(),
            severity: QaSeverity::Pass,
            message: format!(
                "All {} GFX clip(s) passed deterministic Chromium CDP DOM, safe-zone, motion, and WCAG contrast audit.",
                audits.len()
            ),
            time_sec: None,
            auto_fixed: false,
            ..Default::default()
        });
    }

    clip_fixes
}

fn declaration_block_is_fixed_full_viewport(block: &str) -> bool {
    let compact: String = block
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if !compact.contains("position:fixed") {
        return false;
    }
    compact.contains("inset:0")
        || (compact.contains("top:0")
            && compact.contains("left:0")
            && compact.contains("right:0")
            && compact.contains("bottom:0"))
        || (compact.contains("width:100%") && compact.contains("height:100%"))
}

pub(super) fn is_full_canvas_gfx(clip: &Clip, assets: &[SavedCodeAsset]) -> bool {
    let ClipKind::Gfx { gfx } = &clip.payload else {
        return false;
    };
    let Some(html) = gfx.inline_html.as_deref().or_else(|| {
        gfx.asset_id
            .as_deref()
            .and_then(|aid| assets.iter().find(|a| a.id == aid))
            .map(|a| a.html_source.as_str())
    }) else {
        return false;
    };
    let lower = html.to_ascii_lowercase();
    if lower.contains("100vw") && (lower.contains("100vh") || lower.contains("100dvh")) {
        return true;
    }
    // Check CSS declaration blocks `{ ... }` independently so a child `.card::before { inset: 0 }`
    // never false-matches as a full-viewport fixed canvas.
    let mut rest = lower.as_str();
    while let Some(open) = rest.find('{') {
        let after_open = &rest[open + 1..];
        if let Some(close) = after_open.find('}') {
            let block = &after_open[..close];
            if declaration_block_is_fixed_full_viewport(block) {
                return true;
            }
            rest = &after_open[close + 1..];
        } else {
            break;
        }
    }
    // Check inline `style="..."` and `style='...'` attribute values independently.
    for quote in ['"', '\''] {
        let needle = format!("style={quote}");
        let mut s = lower.as_str();
        while let Some(pos) = s.find(&needle) {
            let after = &s[pos + needle.len()..];
            if let Some(end) = after.find(quote) {
                if declaration_block_is_fixed_full_viewport(&after[..end]) {
                    return true;
                }
                s = &after[end + 1..];
            } else {
                break;
            }
        }
    }
    false
}

pub(super) fn collect_footage_shot_cuts(project: &Project) -> Vec<f64> {
    let v_tracks: Vec<_> = project
        .tracks
        .iter()
        .filter(|t| (t.id == "v1" || t.id == "v2") && !t.muted)
        .collect();
    if v_tracks.is_empty() {
        return Vec::new();
    }

    let max_v_end = v_tracks
        .iter()
        .flat_map(|t| t.clips.iter())
        .filter(|c| c.start_sec.is_finite() && c.duration_sec.is_finite() && c.duration_sec > 0.0)
        .map(|c| c.start_sec + c.duration_sec)
        .fold(0.0_f64, f64::max);

    let mut cuts: Vec<f64> = Vec::new();
    for track in &v_tracks {
        for clip in &track.clips {
            if !clip.start_sec.is_finite()
                || !clip.duration_sec.is_finite()
                || clip.duration_sec <= 0.0
            {
                continue;
            }
            if clip.start_sec > 0.1 {
                cuts.push(clip.start_sec);
            }
            let clip_end = clip.start_sec + clip.duration_sec;
            if track.id == "v2" && clip_end > 0.1 && clip_end < max_v_end - 0.1 {
                cuts.push(clip_end);
            }
            if track.id == "v1"
                && let ClipKind::Media { media_id, .. } = &clip.payload
                && let Some(media) = project.media_pool.iter().find(|m| m.id == *media_id)
            {
                let rate = clip
                    .playback_rate
                    .filter(|r| r.is_finite() && *r > 0.0)
                    .unwrap_or(1.0);
                for &src_cut in &media.intelligence.scene_cuts {
                    if !src_cut.is_finite() {
                        continue;
                    }
                    let timeline_cut = clip.start_sec + (src_cut - clip.source_in_sec) / rate;
                    if timeline_cut > 0.1
                        && timeline_cut > clip.start_sec + 0.05
                        && timeline_cut < clip_end - 0.05
                    {
                        cuts.push(timeline_cut);
                    }
                }
            }
        }
    }

    cuts.sort_by(f64::total_cmp);
    let mut deduped: Vec<f64> = Vec::with_capacity(cuts.len());
    for c in cuts {
        if deduped.last().is_none_or(|prev| (c - *prev).abs() > 0.05) {
            deduped.push(c);
        }
    }
    deduped
}

pub(super) fn check_overlay_cut_overhangs(
    project: &Project,
    assets: &[SavedCodeAsset],
    checks: &mut Vec<QaCheckItem>,
) {
    let shot_cuts = collect_footage_shot_cuts(project);
    if shot_cuts.is_empty() {
        return;
    }

    for track in project
        .tracks
        .iter()
        .filter(|t| (t.id == "g1" || t.id == "t2") && !t.muted)
    {
        for clip in &track.clips {
            if !matches!(clip.payload, ClipKind::Gfx { .. })
                || !clip.start_sec.is_finite()
                || !clip.duration_sec.is_finite()
                || clip.duration_sec <= 0.05
                || clip.duration_sec > 5.5
                || is_full_canvas_gfx(clip, assets)
            {
                continue;
            }
            let clip_end = clip.start_sec + clip.duration_sec;
            let cuts_inside = shot_cuts
                .iter()
                .filter(|&&cut_t| clip.start_sec + 0.05 < cut_t && cut_t < clip_end - 0.05)
                .count();
            if cuts_inside >= 2 {
                continue;
            }
            if let Some(&cut_t) = shot_cuts.iter().find(|&&cut_t| {
                cut_t < clip_end
                    && (clip_end - cut_t) >= 0.15
                    && (clip_end - cut_t) <= 1.50
                    && (cut_t - clip.start_sec) >= 0.40
            }) {
                let overhang = clip_end - cut_t;
                let trimmed_duration = (cut_t - clip.start_sec).max(0.40);
                checks.push(QaCheckItem {
                    id: format!("overlay-cut-overhang-{}", clip.id),
                    category: "gfx".to_string(),
                    severity: QaSeverity::Warning,
                    message: format!(
                        "Overlay clip '{}' ({}) lingers {overhang:.2}s past shot cut at {cut_t:.2}s; trim duration_sec to ~{trimmed_duration:.2}s so it ends cleanly before {cut_t:.2}s.",
                        clip.id,
                        track.id.to_uppercase(),
                    ),
                    time_sec: Some(cut_t),
                    auto_fixed: false,
                    code: Some("overlay-cut-overhang".to_string()),
                    clip_id: Some(clip.id.clone()),
                    fix_hint: Some(format!(
                        "Trim '{}' duration_sec to {:.2}s so it exits before the {:.2}s shot cut.",
                        clip.id, trimmed_duration, cut_t
                    )),
                    ..Default::default()
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use serde_json::json;
    use solaris_core_ir::{
        AudioSettings, GfxInstance, MediaAsset, MediaIntelligenceManifest, MediaKind, Transform2D,
    };

    fn make_media_clip(
        id: &str,
        media_id: &str,
        start_sec: f64,
        duration_sec: f64,
        source_in_sec: f64,
        playback_rate: Option<f64>,
    ) -> Clip {
        Clip {
            id: id.into(),
            label: id.into(),
            start_sec,
            duration_sec,
            source_in_sec,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Media {
                media_id: media_id.into(),
                ken_burns: false,
            },
            transition_in: None,
            playback_rate,
            speed_ramp: None,
        }
    }

    fn make_gfx_clip(id: &str, start_sec: f64, duration_sec: f64, html: &str) -> Clip {
        Clip {
            id: id.into(),
            label: id.into(),
            start_sec,
            duration_sec,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Gfx {
                gfx: GfxInstance {
                    asset_id: None,
                    props: json!({}),
                    inline_html: Some(html.into()),
                    motion_assertions: Vec::new(),
                },
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        }
    }

    #[test]
    fn overlay_cut_overhang_flags_short_lingering_overlay_and_skips_trimmed_or_long_corner_bugs() {
        let mut proj = Project::new_default("cut_overhang", AspectPreset::Vertical9x16);
        proj.media_pool.push(MediaAsset {
            id: "m1".into(),
            name: "a.mp4".into(),
            kind: MediaKind::Video,
            role_hint: "a_roll".into(),
            path: "/tmp/a.mp4".into(),
            added_at: Utc::now(),
            intelligence: MediaIntelligenceManifest {
                analyzed: true,
                duration_sec: 20.0,
                // Source cut at 6.0s; with source_in=2.0s & rate=2.0 -> timeline cut at 2.0s inside v1-a (0..4)
                // Source cut at 18.0s; inside v1-b (4..12, source_in=10.0, rate=1.0) -> timeline cut at 12.0s (out of v1-b? 4 + 8 = 12, let's use 16.0 -> timeline 10.0s)
                scene_cuts: vec![6.0, 16.0],
                ..MediaIntelligenceManifest::default()
            },
        });
        let v1 = proj.tracks.iter_mut().find(|t| t.id == "v1").unwrap();
        v1.clips
            .push(make_media_clip("v1-a", "m1", 0.0, 4.0, 2.0, Some(2.0)));
        v1.clips
            .push(make_media_clip("v1-b", "m1", 4.0, 8.0, 10.0, None));

        let g1 = proj.tracks.iter_mut().find(|t| t.id == "g1").unwrap();
        // 1. Lingers 0.60s past mapped scene_cut at 2.0s -> SHOULD flag
        g1.clips.push(make_gfx_clip(
            "pill-lingering-scene",
            0.5,
            2.1,
            r#"<div class="clip" data-start="0" data-duration="2.1">Pill</div>"#,
        ));
        // 2. Cleanly trimmed to end at V1 cut 4.0s -> should NOT flag
        g1.clips.push(make_gfx_clip(
            "pill-clean",
            2.4,
            1.6,
            r#"<div class="clip" data-start="0" data-duration="1.6">Clean</div>"#,
        ));
        // 3. Long corner frame (> 5.5s) spanning cuts -> should NOT flag
        g1.clips.push(make_gfx_clip(
            "corner-bug",
            0.0,
            8.0,
            r#"<div class="clip" data-start="0" data-duration="8">Bug</div>"#,
        ));
        // 4. Short overlay spanning >= 2 cuts (cuts at 2.0s and 4.0s) -> should NOT flag
        g1.clips.push(make_gfx_clip(
            "multi-cut-banner",
            1.2,
            3.5,
            r#"<div class="clip" data-start="0" data-duration="3.5">Banner</div>"#,
        ));

        let t2 = proj.tracks.iter_mut().find(|t| t.id == "t2").unwrap();
        // 5. T2 title lingering 0.50s past V1 boundary at 4.0s -> SHOULD flag
        t2.clips.push(make_gfx_clip(
            "t2-lingering",
            3.2,
            1.3,
            r#"<div class="clip" data-start="0" data-duration="1.3">Title</div>"#,
        ));

        let mut checks = Vec::new();
        check_overlay_cut_overhangs(&proj, &[], &mut checks);

        let mut flagged: Vec<&str> = checks
            .iter()
            .filter(|c| c.code.as_deref() == Some("overlay-cut-overhang"))
            .filter_map(|c| c.clip_id.as_deref())
            .collect();
        flagged.sort();
        assert_eq!(flagged, vec!["pill-lingering-scene", "t2-lingering"]);
        assert!(checks.iter().all(|c| c.severity == QaSeverity::Warning));
        let pill_check = checks
            .iter()
            .find(|c| c.clip_id.as_deref() == Some("pill-lingering-scene"))
            .unwrap();
        assert!(pill_check.message.contains("2.00s"));
        let t2_check = checks
            .iter()
            .find(|c| c.clip_id.as_deref() == Some("t2-lingering"))
            .unwrap();
        assert!(t2_check.message.contains("4.00s"));
    }
}
