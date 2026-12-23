use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use solaris_core_ir::{
    Clip, ClipKind, ColorGrade, ExportFormat, ExportQuality, ExportRequest, MediaAsset, MediaKind,
    Project, SpeedRampPreset, TrackKind, Transform2D, TransitionKind,
};
pub use solaris_core_ir::{LookPresetSpec, NAMED_LOOK_PRESETS, resolve_effective_color_grade};
use uuid::Uuid;

use crate::error::MediaError;
use crate::ffmpeg::MediaToolchain;
use crate::frames::has_any_visual_solo;
use crate::gfx_render::OverlayImageSpec;

struct TempFileGuard(PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ExportFfmpegPlan {
    pub inputs: Vec<String>,
    pub filter_complex: String,
    pub video_map: String,
    pub audio_map: Option<String>,
    pub codec_args: Vec<String>,
    pub output_path: PathBuf,
}

#[derive(Debug, Clone, Default)]
pub struct ExportPlanOptions<'a> {
    pub overlay_sequence_dir: Option<&'a Path>,
    pub overlay_images: &'a [OverlayImageSpec],
    pub resolved_lut_path: Option<&'a Path>,
}

fn sanitize_f64(val: f64, default: f64, min: f64, max: f64) -> f64 {
    if val.is_finite() {
        val.clamp(min, max)
    } else {
        default
    }
}

fn compute_export_duration_sec(project: &Project) -> f64 {
    let unmuted_max = project
        .tracks
        .iter()
        .filter(|t| !t.muted)
        .flat_map(|t| t.clips.iter())
        .map(|c| c.start_sec + c.duration_sec)
        .filter(|d| d.is_finite() && *d > 0.0)
        .fold(0.0_f64, f64::max);
    if unmuted_max > 0.0 {
        unmuted_max
    } else {
        project.duration_sec()
    }
}

pub fn build_export_plan_with_options(
    project: &Project,
    req: &ExportRequest,
    output_path: &Path,
    options: ExportPlanOptions<'_>,
    hw_encoders: &[String],
) -> Result<ExportFfmpegPlan, MediaError> {
    if let Some(lut_path) = options.resolved_lut_path {
        validate_local_media_path(&lut_path.to_string_lossy())?;
    }

    let w = project.canvas.width.max(2);
    let h = project.canvas.height.max(2);
    let fps_num = project.canvas.fps_num.max(1);
    let fps_den = project.canvas.fps_den.max(1);
    let fps_expr = format!("{fps_num}/{fps_den}");
    let fps_float = (fps_num as f64 / fps_den as f64).clamp(1.0, 240.0);
    let duration = compute_export_duration_sec(project).max(1.0);
    let target_lufs = sanitize_f64(req.target_lufs, -14.0, -70.0, -5.0);

    let media_map: HashMap<&str, &MediaAsset> = project
        .media_pool
        .iter()
        .map(|m| (m.id.as_str(), m))
        .collect();

    let mut inputs: Vec<String> = Vec::new();
    let mut input_count: usize = 0;
    let mut filters: Vec<String> = Vec::new();

    let is_alpha_format = matches!(
        req.format,
        ExportFormat::MovProRes4444 | ExportFormat::WebmAlpha
    );
    let ov_fmt = if is_alpha_format {
        ":format=rgb"
    } else {
        ":format=auto"
    };

    if is_alpha_format {
        filters.push(format!(
            "color=c=black@0.0:s={w}x{h}:r={fps_expr}:d={duration:.3},format=rgba[base0]"
        ));
    } else {
        filters.push(format!(
            "color=c=black:s={w}x{h}:r={fps_expr}:d={duration:.3}[base0]"
        ));
    }
    let mut current_v = "[base0]".to_string();
    let mut v_idx = 0usize;
    let mut a_roll_audio_sources: Vec<(usize, &Clip, bool, f64)> = Vec::new();
    let mut b_roll_audio_sources: Vec<(usize, &Clip, bool, f64)> = Vec::new();

    // Respect track.solo across visual tracks (V1, V2)
    let any_visual_solo = has_any_visual_solo(project);

    // Visual tracks: V1 (A-Roll) then V2 (B-Roll)
    for track_kind in [TrackKind::ARoll, TrackKind::BRoll] {
        let Some(track) = project.tracks.iter().find(|t| t.kind == track_kind) else {
            continue;
        };
        if track.muted || (any_visual_solo && !track.solo) {
            continue;
        }
        struct VisualClipCandidate<'a> {
            clip: &'a Clip,
            asset: &'a MediaAsset,
            ken_burns: bool,
            start_sec: f64,
            duration_sec: f64,
            end_sec: f64,
            source_in_sec: f64,
            rate: f64,
            pre_sec: f64,
        }
        let mut candidates: Vec<VisualClipCandidate<'_>> = Vec::new();
        for clip in &track.clips {
            let ClipKind::Media {
                media_id,
                ken_burns,
            } = &clip.payload
            else {
                continue;
            };
            let Some(asset) = media_map.get(media_id.as_str()) else {
                continue;
            };
            // Validate stream kind before mapping [idx:v]
            if !matches!(asset.kind, MediaKind::Video | MediaKind::Image) {
                continue;
            }
            validate_local_media_path(&asset.path)?;

            let start_sec = sanitize_f64(clip.start_sec, 0.0, 0.0, 86_400.0);
            let duration_sec = sanitize_f64(clip.duration_sec, 0.0, 0.0, 86_400.0);
            let end_sec = start_sec + duration_sec;
            let source_in_sec = sanitize_f64(clip.source_in_sec, 0.0, 0.0, 86_400.0);
            let rate = clip
                .playback_rate
                .filter(|r| r.is_finite())
                .unwrap_or(1.0)
                .clamp(0.25, 4.0);

            candidates.push(VisualClipCandidate {
                clip,
                asset,
                ken_burns: *ken_burns,
                start_sec,
                duration_sec,
                end_sec,
                source_in_sec,
                rate,
                pre_sec: 0.0,
            });
        }

        // Pre-compute timeline-preserving pre-roll (`pre_sec`) for contiguous transition groups
        // before emitting `-ss`/`-t` inputs so `xfade` preserves IR timeline coordinates.
        let mut group_ranges: Vec<(usize, usize)> = Vec::new();
        let mut g_idx = 0usize;
        while g_idx < candidates.len() {
            let group_start = candidates[g_idx].start_sec;
            let mut running_dur = candidates[g_idx].duration_sec;
            let mut g_end = g_idx + 1;
            while g_end < candidates.len() {
                let prev_end = candidates[g_end - 1].end_sec;
                let curr_start = candidates[g_end].start_sec;
                let curr_dur = candidates[g_end].duration_sec;
                let curr_end = candidates[g_end].end_sec;
                let is_adjacent = (curr_start - prev_end).abs() <= 0.15;
                let Some(spec) = candidates[g_end].clip.transition_in.as_ref() else {
                    break;
                };
                if !is_adjacent {
                    break;
                }
                let Some(d) = clamp_transition_duration(spec.duration_sec, running_dur, curr_dur)
                else {
                    break;
                };
                let offset = (running_dur - d).max(0.0);
                let pre_sec = (curr_end - group_start - offset - curr_dur).max(0.0);
                candidates[g_end].pre_sec = pre_sec;
                running_dur = offset + curr_dur + pre_sec;
                g_end += 1;
            }
            group_ranges.push((g_idx, g_end));
            g_idx = g_end;
        }

        struct PreparedVisualClip<'a> {
            clip: &'a Clip,
            clip_tag: String,
            base_chain: String,
            overlay_ox: i32,
            overlay_oy: i32,
            has_rotation: bool,
            needs_alpha: bool,
            start_sec: f64,
            duration_sec: f64,
            end_sec: f64,
            pre_sec: f64,
        }
        let mut prepared: Vec<PreparedVisualClip<'_>> = Vec::with_capacity(candidates.len());
        for cand in candidates {
            let clip = cand.clip;
            let asset = cand.asset;
            let ken_burns = cand.ken_burns;
            let pre_sec = cand.pre_sec;
            let rate = if asset.kind == MediaKind::Image {
                1.0
            } else {
                cand.rate
            };
            let src_pre = if asset.kind == MediaKind::Image {
                0.0
            } else {
                (pre_sec * rate).min(cand.source_in_sec)
            };
            let eff_src_in = (cand.source_in_sec - src_pre).max(0.0);
            let eff_src_dur = if asset.kind == MediaKind::Image {
                cand.duration_sec + pre_sec
            } else {
                cand.duration_sec * rate + src_pre
            };
            let pad_pre = if asset.kind == MediaKind::Image {
                0.0
            } else {
                (pre_sec - src_pre / rate).max(0.0)
            };

            let input_idx = input_count;
            input_count += 1;

            let mut pre_trimmed = false;
            if asset.kind == MediaKind::Image {
                if ken_burns {
                    inputs.extend(["-i".into(), asset.path.clone()]);
                } else {
                    inputs.extend([
                        "-loop".into(),
                        "1".into(),
                        "-t".into(),
                        format!("{eff_src_dur:.3}"),
                        "-i".into(),
                        asset.path.clone(),
                    ]);
                }
            } else {
                // Fast input seeking (-ss / -t before -i) avoids O(N) full-file decoding on split clips.
                // Over-read slightly (+0.15s) so residual `-ss` first_pts > 0 never starves `trim=duration=...`.
                if eff_src_in > 0.001 {
                    inputs.extend([
                        "-ss".into(),
                        format!("{eff_src_in:.3}"),
                        "-t".into(),
                        format!("{:.3}", eff_src_dur + 0.15),
                        "-i".into(),
                        asset.path.clone(),
                    ]);
                    pre_trimmed = true;
                } else {
                    inputs.extend(["-i".into(), asset.path.clone()]);
                }
                let gain_db = sanitize_f64(clip.audio.gain_db, 0.0, -120.0, 36.0);
                let has_audio_stream = asset_has_audio(asset);
                let video_src_pre = if pre_trimmed { src_pre } else { 0.0 };
                if track_kind == TrackKind::ARoll && gain_db > -80.0 && has_audio_stream {
                    a_roll_audio_sources.push((input_idx, clip, pre_trimmed, video_src_pre));
                } else if track_kind == TrackKind::BRoll && gain_db > -80.0 && has_audio_stream {
                    b_roll_audio_sources.push((input_idx, clip, pre_trimmed, video_src_pre));
                }
            }

            v_idx += 1;
            let clip_tag = format!("vc{v_idx}");

            let tf = VideoTransformFilters::from_transform(&clip.transform, w, h);
            let scale = tf.scale;
            let ox = tf.ox;
            let oy = tf.oy;
            let reframe_prefix = tf.reframe_prefix;
            let scale_crop_or_pad = tf.scale_crop_or_pad;
            let overlay_ox = tf.overlay_ox;
            let overlay_oy = tf.overlay_oy;
            let rotation_suffix = tf.rotation_suffix;
            let opacity_suffix = tf.opacity_suffix;

            let setpts_zero = build_video_setpts_expr(rate, clip.speed_ramp, eff_src_dur, None);
            let tpad_suffix = if pad_pre > 0.001 {
                format!(",tpad=start_duration={pad_pre:.3}:start_mode=clone")
            } else {
                String::new()
            };

            let base_chain = if asset.kind == MediaKind::Image && ken_burns {
                let total_frames = (eff_src_dur * fps_float).max(1.0).round() as u32;
                let zoom_step = 0.12 / (total_frames.max(1) as f64);
                let kb_w = ensure_even(w.saturating_mul(2));
                let kb_h = ensure_even(h.saturating_mul(2));
                let kb_pre = if scale >= 1.0 {
                    let kb_sw = ensure_even(((kb_w as f64 * scale).round() as u32).max(kb_w));
                    let kb_sh = ensure_even(((kb_h as f64 * scale).round() as u32).max(kb_h));
                    let kb_ox = ox.saturating_mul(2);
                    let kb_oy = oy.saturating_mul(2);
                    let kb_crop = if kb_ox == 0 && kb_oy == 0 {
                        format!("crop={kb_w}:{kb_h}")
                    } else {
                        format!(
                            "crop={kb_w}:{kb_h}:clamp((iw-{kb_w})/2-({kb_ox}),0,iw-{kb_w}):clamp((ih-{kb_h})/2-({kb_oy}),0,ih-{kb_h})"
                        )
                    };
                    format!(
                        "{reframe_prefix}scale={kb_sw}:{kb_sh}:force_original_aspect_ratio=increase,{kb_crop}"
                    )
                } else {
                    format!("{scale_crop_or_pad},scale={kb_w}:{kb_h}:flags=lanczos")
                };
                format!(
                    "[{input_idx}:v]{kb_pre},zoompan=z='min(zoom+{zoom_step:.6},1.12)':x='iw/2-(iw/zoom/2)':y='ih/2-(ih/zoom/2)':d={total_frames}:s={w}x{h}:fps={fps_float:.3},{setpts_zero}{rotation_suffix}{opacity_suffix}"
                )
            } else if asset.kind == MediaKind::Image {
                format!(
                    "[{input_idx}:v]{scale_crop_or_pad},fps={fps_float:.3},{setpts_zero}{rotation_suffix}{opacity_suffix}"
                )
            } else {
                let _ = pre_trimmed;
                // Normalize PTS to 0 and clone-pad 100ms before `trim=duration=...` so residual
                // `-ss` first_pts or slightly shorter video streams never drop the final frame.
                format!(
                    "[{input_idx}:v]setpts=PTS-STARTPTS,tpad=stop_duration=0.100:stop_mode=clone,trim=duration={eff_src_dur:.3},{setpts_zero}{tpad_suffix},{scale_crop_or_pad}{rotation_suffix}{opacity_suffix}"
                )
            };

            prepared.push(PreparedVisualClip {
                clip,
                clip_tag,
                base_chain,
                overlay_ox,
                overlay_oy,
                has_rotation: tf.has_rotation,
                needs_alpha: tf.has_rotation || tf.has_opacity || tf.scale < 1.0,
                start_sec: cand.start_sec,
                duration_sec: cand.duration_sec,
                end_sec: cand.end_sec,
                pre_sec,
            });
        }

        // Emit single clips or grouped adjacent clips compiled with FFmpeg `xfade`
        // (preserving alpha formats when `is_alpha_format`).
        for (idx, group_end_idx) in group_ranges {
            if group_end_idx == idx + 1 {
                let item = &prepared[idx];
                let next_v = format!("[v{idx}_{v_idx}]");
                let mut chain = format!(
                    "{},setpts=PTS+{:.3}/TB[{}]",
                    item.base_chain, item.start_sec, item.clip_tag
                );
                let pos_x = if item.overlay_ox == 0 {
                    "(W-w)/2".to_string()
                } else {
                    format!("(W-w)/2+({})", item.overlay_ox)
                };
                let pos_y = if item.overlay_oy == 0 {
                    "(H-h)/2".to_string()
                } else {
                    format!("(H-h)/2+({})", item.overlay_oy)
                };
                chain.push_str(&format!(
                    ";{current_v}[{}]overlay={pos_x}:{pos_y}:enable='between(t,{:.3},{:.3})':eof_action=pass{ov_fmt}{next_v}",
                    item.clip_tag, item.start_sec, item.end_sec
                ));
                filters.push(chain);
                current_v = next_v;
            } else {
                let group_needs_alpha = is_alpha_format
                    || prepared[idx..group_end_idx]
                        .iter()
                        .any(|item| item.needs_alpha);
                let xfade_fmt = if group_needs_alpha { "rgba" } else { "yuv420p" };
                let group_start = prepared[idx].start_sec;
                let mut xfade_parts: Vec<String> = Vec::new();
                for item in &prepared[idx..group_end_idx] {
                    // Normalize rotated or PiP-offset frames to exact canvas `w x h` before `xfade`,
                    // baking `overlay_ox`/`overlay_oy` into transparent padding+crop so `xfade`
                    // receives uniform canvas dimensions without dropping PiP offsets.
                    let normalize_suffix = if item.has_rotation
                        || item.overlay_ox != 0
                        || item.overlay_oy != 0
                    {
                        let pad_extra_w = item.overlay_ox.unsigned_abs().saturating_mul(2);
                        let pad_extra_h = item.overlay_oy.unsigned_abs().saturating_mul(2);
                        let pad_w = if pad_extra_w == 0 {
                            format!("max(iw\\,{w})")
                        } else {
                            format!("max(iw\\,{w})+{pad_extra_w}")
                        };
                        let pad_h = if pad_extra_h == 0 {
                            format!("max(ih\\,{h})")
                        } else {
                            format!("max(ih\\,{h})+{pad_extra_h}")
                        };
                        let crop_x = if item.overlay_ox == 0 {
                            format!("(iw-{w})/2")
                        } else {
                            format!("(iw-{w})/2-({})", item.overlay_ox)
                        };
                        let crop_y = if item.overlay_oy == 0 {
                            format!("(ih-{h})/2")
                        } else {
                            format!("(ih-{h})/2-({})", item.overlay_oy)
                        };
                        format!(
                            ",format=rgba,pad={pad_w}:{pad_h}:(ow-iw)/2:(oh-ih)/2:color=black@0.0,crop={w}:{h}:{crop_x}:{crop_y}"
                        )
                    } else {
                        String::new()
                    };
                    xfade_parts.push(format!(
                        "{}{normalize_suffix},format={xfade_fmt},fps={fps_expr}[{}]",
                        item.base_chain, item.clip_tag
                    ));
                }
                let mut running_tag = format!("[{}]", prepared[idx].clip_tag);
                let mut running_dur = prepared[idx].duration_sec;
                for (offset_i, item) in prepared[idx + 1..group_end_idx].iter().enumerate() {
                    let (trans_name, raw_trans_dur) = match item.clip.transition_in.as_ref() {
                        Some(spec) => (xfade_transition_name(spec.kind), spec.duration_sec),
                        None => ("fade", 0.25),
                    };
                    let d =
                        clamp_transition_duration(raw_trans_dur, running_dur, item.duration_sec)
                            .unwrap_or(0.005);
                    let offset = (running_dur - d).max(0.0);
                    let xf_out = format!("[xf_{idx}_{v_idx}_{offset_i}]");
                    xfade_parts.push(format!(
                        "{running_tag}[{}]xfade=transition={trans_name}:duration={d:.3}:offset={offset:.3}{xf_out}",
                        item.clip_tag
                    ));
                    running_tag = xf_out;
                    running_dur = offset + item.duration_sec + item.pre_sec;
                }
                let group_end = group_start + running_dur;
                let shifted_tag = format!("[xf_shift_{idx}_{v_idx}]");
                xfade_parts.push(format!(
                    "{running_tag}setpts=PTS-STARTPTS+{group_start:.3}/TB{shifted_tag}"
                ));
                let next_v = format!("[vxf_{idx}_{v_idx}]");
                xfade_parts.push(format!(
                    "{current_v}{shifted_tag}overlay=(W-w)/2:(H-h)/2:enable='between(t,{group_start:.3},{group_end:.3})':eof_action=pass{ov_fmt}{next_v}"
                ));
                filters.push(xfade_parts.join(";"));
                current_v = next_v;
            }
        }
    }

    // Master Color Grade (preserving alpha via alphaextract/alphamerge on alpha exports)
    let grade_tag = "[vgraded]".to_string();
    append_color_grade_filters(
        &mut filters,
        &current_v,
        &grade_tag,
        "master",
        &project.active_grade,
        options.resolved_lut_path,
        is_alpha_format,
        None,
    );
    current_v = grade_tag;

    // FX Adjustment-Layer Grade Clips (`TrackKind::Grade`) applied inline with `enable='between(...)'`
    // directly on the main video stream (avoiding split+overlay alpha doubling on transparent exports).
    if let Some(fx_track) = project.tracks.iter().find(|t| t.kind == TrackKind::Grade)
        && !fx_track.muted
    {
        for (fx_idx, clip) in fx_track.clips.iter().enumerate() {
            let ClipKind::Grade { grade } = &clip.payload else {
                continue;
            };
            let clip_lut = grade
                .lut_path
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(Path::new);
            if let Some(lp) = clip_lut {
                validate_local_media_path(&lp.to_string_lossy())?;
            }
            let end_sec = clip.start_sec + clip.duration_sec;
            let enable_expr = format!("between(t,{:.3},{:.3})", clip.start_sec, end_sec);
            let next_v = format!("[vfx_done_{fx_idx}]");
            append_color_grade_filters(
                &mut filters,
                &current_v,
                &next_v,
                &format!("fx{fx_idx}"),
                grade,
                clip_lut,
                is_alpha_format,
                Some(&enable_expr),
            );
            current_v = next_v;
        }
    }

    // Tier-2 RGBA Overlay Sequence (if directory of PNG frames is supplied)
    if let Some(seq_dir) = options.overlay_sequence_dir {
        let pattern = seq_dir.join("frame_%06d.png");
        let ov_idx = input_count;
        input_count += 1;
        inputs.extend([
            "-framerate".into(),
            format!("{fps_float:.3}"),
            "-i".into(),
            pattern.to_string_lossy().to_string(),
        ]);
        filters.push(format!(
            "{current_v}[{ov_idx}:v]overlay=0:0:eof_action=pass{ov_fmt}[vseq]"
        ));
        current_v = "[vseq]".to_string();
    }

    // Tier-2 Per-Clip RGBA Overlay PNGs / Sequences / Concat Playlists (from Headless Chromium for G1/T1/T2 clips)
    for (idx, ov) in options.overlay_images.iter().enumerate() {
        let ov_idx = input_count;
        input_count += 1;
        let next_tag = format!("[vov{idx}]");
        if ov.is_concat {
            inputs.extend([
                "-f".into(),
                "concat".into(),
                "-safe".into(),
                "0".into(),
                "-i".into(),
                ov.path.to_string_lossy().to_string(),
            ]);
            let shifted = format!("[vov_s{idx}]");
            filters.push(format!(
                "[{ov_idx}:v]setpts=PTS-STARTPTS+{:.3}/TB{shifted};{current_v}{shifted}overlay=0:0:enable='between(t,{:.3},{:.3})':eof_action=pass{ov_fmt}{next_tag}",
                ov.start_sec, ov.start_sec, ov.end_sec
            ));
        } else if ov.is_sequence {
            let ov_fps = sanitize_f64(ov.fps.unwrap_or(fps_float), fps_float, 0.001, 60.0);
            inputs.extend([
                "-framerate".into(),
                format!("{ov_fps:.3}"),
                "-i".into(),
                ov.path.to_string_lossy().to_string(),
            ]);
            let shifted = format!("[vov_s{idx}]");
            filters.push(format!(
                "[{ov_idx}:v]setpts=PTS-STARTPTS+{:.3}/TB{shifted};{current_v}{shifted}overlay=0:0:enable='between(t,{:.3},{:.3})':eof_action=repeat{ov_fmt}{next_tag}",
                ov.start_sec, ov.start_sec, ov.end_sec
            ));
        } else {
            inputs.extend(["-i".into(), ov.path.to_string_lossy().to_string()]);
            // eof_action=repeat keeps single-frame PNG visible across its entire [start_sec, end_sec] window
            filters.push(format!(
                "{current_v}[{ov_idx}:v]overlay=0:0:enable='between(t,{:.3},{:.3})':eof_action=repeat{ov_fmt}{next_tag}",
                ov.start_sec, ov.end_sec
            ));
        }
        current_v = next_tag;
    }

    // Audio Mix (A1 VOICE + A2 MUSIC [ducked vs unducked SFX] + optional V1 embedded audio with track.solo & -14 LUFS @ 48 kHz)
    let mut voice_labels: Vec<String> = Vec::new();
    let mut ducked_music_labels: Vec<String> = Vec::new();
    let mut unducked_music_labels: Vec<String> = Vec::new();
    let mut duck_target_db: Option<f64> = None;
    let mut a_idx = 0usize;
    let mut active_voice_intervals: Vec<(f64, f64)> = Vec::new();

    let any_audio_solo = project.tracks.iter().any(|t| {
        matches!(
            t.kind,
            TrackKind::ARoll | TrackKind::BRoll | TrackKind::Voice | TrackKind::Music
        ) && t.solo
    });
    let a_roll_track = project.tracks.iter().find(|t| t.kind == TrackKind::ARoll);
    let voice_track = project.tracks.iter().find(|t| t.kind == TrackKind::Voice);
    let voice_muted = voice_track.is_some_and(|t| t.muted);
    let voice_clips: &[Clip] = voice_track.map(|t| t.clips.as_slice()).unwrap_or(&[]);

    let voice_active = !voice_muted && (!any_audio_solo || voice_track.is_some_and(|t| t.solo));

    if voice_active {
        for vc in voice_clips {
            if vc.duration_sec > 0.0 && vc.audio.gain_db > -80.0 {
                active_voice_intervals.push((vc.start_sec, vc.start_sec + vc.duration_sec));
            }
        }
    }

    // Include V1 embedded audio whenever V1 is unmuted and solo permits, skipping individual V1
    // clips whose timeline span is substantially overlapped (>= 50%) by an active A1 clip.
    if !a_roll_track.is_some_and(|t| t.muted)
        && (!any_audio_solo
            || a_roll_track.is_some_and(|t| t.solo)
            || voice_track.is_some_and(|t| t.solo))
    {
        let filtered_a_roll: Vec<(usize, &Clip, bool, f64)> = a_roll_audio_sources
            .into_iter()
            .filter(|(_, clip, _, _)| {
                if !voice_active {
                    return true;
                }
                let clip_start = clip.start_sec;
                let clip_end = clip.start_sec + clip.duration_sec;
                let overlapped_by_a1 = voice_clips.iter().any(|vc| {
                    let ov = (clip_end.min(vc.start_sec + vc.duration_sec)
                        - clip_start.max(vc.start_sec))
                    .max(0.0);
                    ov >= clip.duration_sec * 0.5
                });
                !overlapped_by_a1
            })
            .collect();
        for (_, clip, _, _) in &filtered_a_roll {
            if clip.duration_sec > 0.0 && clip.audio.gain_db > -80.0 {
                active_voice_intervals.push((clip.start_sec, clip.start_sec + clip.duration_sec));
            }
        }
        emit_grouped_audio_clips(
            &filtered_a_roll,
            &[],
            &mut a_idx,
            &mut filters,
            &mut voice_labels,
        );
    }

    // Include unmuted V2 (B-Roll) video clips with audio (gain_db > -80.0).
    let b_roll_track = project.tracks.iter().find(|t| t.kind == TrackKind::BRoll);
    if !b_roll_track.is_some_and(|t| t.muted)
        && (!any_audio_solo || b_roll_track.is_some_and(|t| t.solo))
    {
        emit_grouped_audio_clips(
            &b_roll_audio_sources,
            &active_voice_intervals,
            &mut a_idx,
            &mut filters,
            &mut unducked_music_labels,
        );
    }

    for (kind, is_voice) in [(TrackKind::Voice, true), (TrackKind::Music, false)] {
        let Some(track) = project.tracks.iter().find(|t| t.kind == kind) else {
            continue;
        };
        if track.muted || (any_audio_solo && !track.solo) {
            continue;
        }
        for clip in &track.clips {
            let Some(path) = media_path_for_audio(clip, &media_map) else {
                continue;
            };
            validate_local_media_path(path)?;
            let rate = clip
                .playback_rate
                .filter(|r| r.is_finite())
                .unwrap_or(1.0)
                .clamp(0.25, 4.0);
            let dur = sanitize_f64(clip.duration_sec, 0.0, 0.0, 86_400.0);
            let src_in = sanitize_f64(clip.source_in_sec, 0.0, 0.0, 86_400.0);
            let src_duration = dur * rate;
            let input_idx = input_count;
            input_count += 1;
            let pre_trimmed = if src_in > 0.001 {
                inputs.extend([
                    "-ss".into(),
                    format!("{src_in:.3}"),
                    "-t".into(),
                    format!("{src_duration:.3}"),
                    "-i".into(),
                    path.to_string(),
                ]);
                true
            } else {
                inputs.extend(["-i".into(), path.to_string()]);
                false
            };
            a_idx += 1;
            let tag = format!("[a{a_idx}]");
            let carve_intervals = if is_voice {
                &[][..]
            } else {
                active_voice_intervals.as_slice()
            };
            filters.push(build_audio_clip_chain(
                input_idx,
                clip,
                &tag,
                pre_trimmed,
                carve_intervals,
            ));
            if is_voice {
                voice_labels.push(tag);
            } else if clip.audio.ducking_enabled {
                let target = sanitize_f64(clip.audio.duck_target_db, -18.0, -60.0, 0.0);
                duck_target_db = Some(duck_target_db.map_or(target, |cur| cur.min(target)));
                ducked_music_labels.push(tag);
            } else {
                unducked_music_labels.push(tag);
            }
        }
    }

    let audio_map = if !voice_labels.is_empty() && !ducked_music_labels.is_empty() {
        let v_mix = if voice_labels.len() == 1 {
            voice_labels[0].clone()
        } else {
            let joined = voice_labels.join("");
            filters.push(format!(
                "{joined}amix=inputs={}:normalize=0[avoice]",
                voice_labels.len()
            ));
            "[avoice]".to_string()
        };
        let dm_mix = if ducked_music_labels.len() == 1 {
            ducked_music_labels[0].clone()
        } else {
            let joined = ducked_music_labels.join("");
            filters.push(format!(
                "{joined}amix=inputs={}:normalize=0[amusic]",
                ducked_music_labels.len()
            ));
            "[amusic]".to_string()
        };

        let ratio = ((-duck_target_db.unwrap_or(-18.0)) / 3.0).clamp(2.0, 12.0);
        let mut final_inputs = vec!["[vmain]".to_string(), "[mducked]".to_string()];
        final_inputs.extend(unducked_music_labels);
        let final_joined = final_inputs.join("");
        // Pad sidechain key [vkey] with apad=whole_dur so A2 music never truncates when voice ends early.
        // Append aresample=48000 after loudnorm so FFmpeg never upsamples AAC output to 96 kHz.
        filters.push(format!(
            "{v_mix}asplit=2[vkey_raw][vmain];[vkey_raw]apad=whole_dur={duration:.3}[vkey];{dm_mix}[vkey]sidechaincompress=threshold=0.03:ratio={ratio:.1}:attack=25:release=250[mducked];{final_joined}amix=inputs={}:normalize=0,loudnorm=I={target_lufs:.1}:TP=-1.5:LRA=11,aresample=48000[afinal]",
            final_inputs.len()
        ));
        Some("[afinal]".to_string())
    } else {
        let all: Vec<String> = voice_labels
            .into_iter()
            .chain(ducked_music_labels)
            .chain(unducked_music_labels)
            .collect();
        if all.is_empty() {
            None
        } else if all.len() == 1 {
            filters.push(format!(
                "{}loudnorm=I={target_lufs:.1}:TP=-1.5:LRA=11,aresample=48000[afinal]",
                all[0]
            ));
            Some("[afinal]".to_string())
        } else {
            let joined = all.join("");
            filters.push(format!(
                "{joined}amix=inputs={}:normalize=0,loudnorm=I={target_lufs:.1}:TP=-1.5:LRA=11,aresample=48000[afinal]",
                all.len()
            ));
            Some("[afinal]".to_string())
        }
    };

    let codec_args = codec_args_for(req.format, req.quality, hw_encoders);

    Ok(ExportFfmpegPlan {
        inputs,
        filter_complex: filters.join(";"),
        video_map: current_v,
        audio_map,
        codec_args,
        output_path: output_path.to_path_buf(),
    })
}

pub(crate) fn clamp_transition_duration(
    raw_sec: f64,
    running_dur: f64,
    clip_dur: f64,
) -> Option<f64> {
    let raw = if raw_sec.is_finite() {
        raw_sec.clamp(0.05, 5.0)
    } else {
        0.25
    };
    let max_d = (running_dur.max(0.0) * 0.49).min(clip_dur.max(0.0) * 0.49);
    if !max_d.is_finite() || max_d < 0.005 {
        return None;
    }
    Some(raw.min(max_d))
}

pub fn xfade_transition_name(kind: TransitionKind) -> &'static str {
    match kind {
        TransitionKind::Crossfade => "fade",
        TransitionKind::WipeLeft => "wipeleft",
        TransitionKind::WipeRight => "wiperight",
        TransitionKind::DipBlack => "fadeblack",
        TransitionKind::ZoomIn => "zoomin",
    }
}

pub fn build_video_setpts_expr(
    rate: f64,
    ramp: Option<SpeedRampPreset>,
    src_dur: f64,
    start_sec: Option<f64>,
) -> String {
    let r = if rate.is_finite() {
        rate.clamp(0.25, 4.0)
    } else {
        1.0
    };
    let dur = if src_dur.is_finite() {
        src_dur.max(0.05)
    } else {
        0.05
    };
    let u = format!("clip((PTS-STARTPTS)*TB/{dur:.3},0,1)");
    let base = match ramp.unwrap_or(SpeedRampPreset::Uniform) {
        SpeedRampPreset::Uniform => {
            if (r - 1.0).abs() <= 0.001 {
                "PTS-STARTPTS".to_string()
            } else {
                format!("(PTS-STARTPTS)/{r:.4}")
            }
        }
        SpeedRampPreset::EaseIn => {
            format!("({dur:.3}/({r:.4}*TB))*log(1+1.076923*{u})/0.730888")
        }
        SpeedRampPreset::EaseOut => {
            format!("({dur:.3}/({r:.4}*TB))*(-log(1-0.518519*{u}))/0.730888")
        }
        SpeedRampPreset::Pulse => {
            format!(
                "({dur:.3}/({r:.4}*TB))*(1-atan((0.45*cos(0.5*PI*{u}))/(0.75*sin(0.5*PI*{u})+0.60*cos(0.5*PI*{u})))/0.643501)"
            )
        }
    };
    match start_sec.filter(|s| s.is_finite()) {
        Some(s) => format!("setpts='{base}+{s:.3}/TB'"),
        None => format!("setpts='{base}'"),
    }
}

/// Split an arbitrary playback rate in `[0.25, 4.0]` into chained FFmpeg `atempo` stages,
/// each within `[0.5, 2.0]`. Returns an empty string when `rate` is ~1.0.
pub fn build_atempo_filters(rate: f64) -> String {
    let mut rem = rate.clamp(0.25, 4.0);
    if (rem - 1.0).abs() <= 0.001 {
        return String::new();
    }
    let mut stages = Vec::new();
    while rem < 0.5 - 1e-6 {
        stages.push("atempo=0.5000".to_string());
        rem /= 0.5;
    }
    while rem > 2.0 + 1e-6 {
        stages.push("atempo=2.0000".to_string());
        rem /= 2.0;
    }
    if (rem - 1.0).abs() > 0.001 {
        stages.push(format!("atempo={rem:.4}"));
    }
    if stages.is_empty() {
        String::new()
    } else {
        format!(",{}", stages.join(","))
    }
}

/// Core colorbalance + eq filter pair from an already-resolved `ColorGrade`
/// (avoids double-applying `look_preset` deltas and multipliers).
pub(crate) fn build_color_grade_core_filters_from_effective(
    eff: &ColorGrade,
    enable_expr: Option<&str>,
) -> (String, String) {
    let exposure = sanitize_f64(eff.exposure, 0.0, -3.0, 3.0);
    let brightness = sanitize_f64(eff.brightness, 0.0, -0.5, 0.5);
    let contrast = sanitize_f64(eff.contrast, 1.0, 0.4, 2.0);
    let sat = sanitize_f64(eff.saturation, 1.0, 0.0, 3.0);
    let temp = sanitize_f64(eff.temp, 0.0, -5.0, 5.0);
    let tint = sanitize_f64(eff.tint, 0.0, -5.0, 5.0);
    let rs = sanitize_f64(eff.lift.r, 0.0, -1.0, 1.0);
    let gs = sanitize_f64(eff.lift.g, 0.0, -1.0, 1.0);
    let bs = sanitize_f64(eff.lift.b, 0.0, -1.0, 1.0);
    let rm = (sanitize_f64(eff.gamma.r, 0.0, -1.0, 1.0) + temp * 0.16).clamp(-1.0, 1.0);
    let gm = (sanitize_f64(eff.gamma.g, 0.0, -1.0, 1.0) + tint * 0.14).clamp(-1.0, 1.0);
    let bm = (sanitize_f64(eff.gamma.b, 0.0, -1.0, 1.0) - temp * 0.16).clamp(-1.0, 1.0);
    let rh = sanitize_f64(eff.gain.r, 0.0, -1.0, 1.0);
    let gh = sanitize_f64(eff.gain.g, 0.0, -1.0, 1.0);
    let bh = sanitize_f64(eff.gain.b, 0.0, -1.0, 1.0);

    let enable_suffix = enable_expr
        .map(|expr| format!(":enable='{expr}'"))
        .unwrap_or_default();

    let cb = format!(
        "colorbalance=rs={rs:.3}:gs={gs:.3}:bs={bs:.3}:rm={rm:.3}:gm={gm:.3}:bm={bm:.3}:rh={rh:.3}:gh={gh:.3}:bh={bh:.3}{enable_suffix}"
    );
    let eq_base = format!(
        "eq=contrast={contrast:.3}:saturation={sat:.3}:brightness={brightness:.3}{enable_suffix}"
    );
    let eq = if exposure.abs() > 0.001 {
        format!("exposure=exposure={exposure:.3}{enable_suffix},{eq_base}")
    } else {
        eq_base
    };
    (cb, eq)
}

/// Shared color-grade + LUT intensity blend + vignette/grain filter builder used by both export and frame capture.
#[allow(clippy::too_many_arguments)]
pub fn append_color_grade_filters(
    filters: &mut Vec<String>,
    input_tag: &str,
    output_tag: &str,
    label_prefix: &str,
    g: &ColorGrade,
    resolved_lut_path: Option<&Path>,
    preserve_alpha: bool,
    enable_expr: Option<&str>,
) {
    let eff = resolve_effective_color_grade(g);
    let (cb, eq) = build_color_grade_core_filters_from_effective(&eff, enable_expr);
    let enable_suffix = enable_expr
        .map(|expr| format!(":enable='{expr}'"))
        .unwrap_or_default();
    let vignette = sanitize_f64(eff.vignette, 0.0, 0.0, 1.0);
    let grain = sanitize_f64(eff.grain, 0.0, 0.0, 1.0);
    let mut look_tail = String::new();
    if vignette > 0.001 {
        let angle = 0.2 + vignette * 0.65;
        look_tail.push_str(&format!(",vignette=angle={angle:.3}{enable_suffix}"));
    }
    if grain > 0.001 {
        let strength = (grain * 24.0).clamp(1.0, 24.0);
        look_tail.push_str(&format!(
            ",noise=alls={strength:.0}:allf=t+u{enable_suffix}"
        ));
    }
    let grade_core = format!("{cb},{eq}");
    let lut_intensity = sanitize_f64(eff.lut_intensity, 0.85, 0.0, 1.0);

    let build_rgb_chain = |in_lbl: &str, out_lbl: &str| -> String {
        if let Some(lut_path) = resolved_lut_path
            && lut_intensity > 0.001
        {
            let escaped = escape_ffmpeg_filter_path(&lut_path.to_string_lossy());
            if lut_intensity >= 0.999 {
                format!(
                    "{in_lbl}{grade_core},lut3d=file={escaped}{enable_suffix}{look_tail}{out_lbl}"
                )
            } else {
                let inv = 1.0 - lut_intensity;
                let lo = format!("[{label_prefix}_lut_orig]");
                let li = format!("[{label_prefix}_lut_in]");
                let lout = format!("[{label_prefix}_lut_out]");
                format!(
                    "{in_lbl}{grade_core},split=2{lo}{li};{li}lut3d=file={escaped}{enable_suffix}{lout};{lo}{lout}blend=all_expr='A*{inv:.3}+B*{lut_intensity:.3}'{enable_suffix}{look_tail}{out_lbl}"
                )
            }
        } else {
            format!("{in_lbl}{grade_core}{look_tail}{out_lbl}")
        }
    };

    if preserve_alpha {
        let rgb_in = format!("[{label_prefix}_rgb_in]");
        let a_in = format!("[{label_prefix}_a_in]");
        let a_ext = format!("[{label_prefix}_alpha]");
        let rgb_out = format!("[{label_prefix}_rgb_out]");
        let rgb_rgba = format!("[{label_prefix}_rgba]");
        let graded_rgb = build_rgb_chain(&rgb_in, &rgb_out);
        filters.push(format!(
            "{input_tag}split=2{rgb_in}{a_in};{a_in}alphaextract{a_ext};{graded_rgb};{rgb_out}format=rgba{rgb_rgba};{rgb_rgba}{a_ext}alphamerge{output_tag}"
        ));
    } else {
        filters.push(build_rgb_chain(input_tag, output_tag));
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct VideoTransformFilters {
    pub scale: f64,
    pub ox: i32,
    pub oy: i32,
    pub reframe_prefix: String,
    pub scale_crop_or_pad: String,
    pub overlay_ox: i32,
    pub overlay_oy: i32,
    pub has_rotation: bool,
    pub rotation_suffix: String,
    pub has_opacity: bool,
    pub opacity_suffix: String,
}

impl VideoTransformFilters {
    pub(crate) fn from_transform(transform: &Transform2D, w: u32, h: u32) -> Self {
        let scale = sanitize_f64(transform.scale, 1.0, 0.1, 4.0);
        let scaled_w = ensure_even(((w as f64 * scale).round() as u32).max(2));
        let scaled_h = ensure_even(((h as f64 * scale).round() as u32).max(2));
        let ox = if transform.x.is_finite() {
            (transform.x * w as f64).round() as i32
        } else {
            0
        };
        let oy = if transform.y.is_finite() {
            (transform.y * h as f64).round() as i32
        } else {
            0
        };

        let reframe_prefix = if let Some(rf) = &transform.smart_reframe
            && rf.x.is_finite()
            && rf.y.is_finite()
            && rf.width.is_finite()
            && rf.height.is_finite()
            && rf.width > 0.05
            && rf.height > 0.05
        {
            let rx = rf.x.clamp(0.0, 0.95);
            let ry = rf.y.clamp(0.0, 0.95);
            let rw = rf.width.clamp(0.05, 1.0 - rx);
            let rh = rf.height.clamp(0.05, 1.0 - ry);
            format!("crop=iw*{rw:.4}:ih*{rh:.4}:iw*{rx:.4}:ih*{ry:.4},")
        } else {
            String::new()
        };

        let (scale_crop_or_pad, overlay_ox, overlay_oy) = if scale >= 1.0 {
            let crop_expr = if ox == 0 && oy == 0 {
                format!("crop={w}:{h}")
            } else {
                format!(
                    "crop={w}:{h}:clamp((iw-{w})/2-({ox}),0,iw-{w}):clamp((ih-{h})/2-({oy}),0,ih-{h})"
                )
            };
            (
                format!(
                    "{reframe_prefix}scale={scaled_w}:{scaled_h}:force_original_aspect_ratio=increase,{crop_expr}"
                ),
                0,
                0,
            )
        } else {
            // Convert to RGBA before transparent padding so PiP clips never paint solid black over V1
            (
                format!(
                    "{reframe_prefix}scale={scaled_w}:{scaled_h}:force_original_aspect_ratio=decrease,format=rgba,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2:color=black@0.0"
                ),
                ox,
                oy,
            )
        };

        let has_rotation =
            transform.rotation_deg.is_finite() && transform.rotation_deg.abs() > 0.05;
        let rotation_suffix = if has_rotation {
            let rad = transform.rotation_deg.to_radians();
            format!(",format=rgba,rotate={rad:.6}:c=none:ow=rotw({rad:.6}):oh=roth({rad:.6})")
        } else {
            String::new()
        };

        let has_opacity = transform.opacity.is_finite() && transform.opacity < 0.999;
        let opacity_suffix = if has_opacity {
            format!(
                ",format=rgba,colorchannelmixer=aa={:.3}",
                transform.opacity.clamp(0.0, 1.0)
            )
        } else {
            String::new()
        };

        Self {
            scale,
            ox,
            oy,
            reframe_prefix,
            scale_crop_or_pad,
            overlay_ox,
            overlay_oy,
            has_rotation,
            rotation_suffix,
            has_opacity,
            opacity_suffix,
        }
    }

    pub(crate) fn is_full_frame_opaque(&self) -> bool {
        self.scale >= 1.0
            && !self.has_rotation
            && !self.has_opacity
            && self.overlay_ox == 0
            && self.overlay_oy == 0
    }
}

pub(crate) fn ensure_even(n: u32) -> u32 {
    if n <= 2 { 2 } else { n & !1 }
}

fn has_disallowed_scheme(trimmed: &str) -> bool {
    let bytes = trimmed.as_bytes();
    // Allow Windows drive letters like `C:\...` or `C:/...`
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        return false;
    }
    if let Some(colon_idx) = trimmed.find(':') {
        let prefix = &trimmed[..colon_idx];
        if !prefix.is_empty()
            && prefix.as_bytes()[0].is_ascii_alphabetic()
            && prefix
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'-'))
        {
            return true;
        }
    }
    false
}

pub(crate) fn validate_local_media_path(raw: &str) -> Result<(), MediaError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(MediaError::StorageError("media path is empty".to_string()));
    }
    if trimmed.starts_with('-') {
        return Err(MediaError::StorageError(format!(
            "media path must not start with '-': {trimmed}"
        )));
    }
    if trimmed.contains("://") || has_disallowed_scheme(trimmed) {
        return Err(MediaError::StorageError(format!(
            "URL or FFmpeg protocol scheme is not allowed in local media path: {trimmed}"
        )));
    }
    Ok(())
}

/// FFmpeg unquoted 2-level filtergraph path escaping (for `lut3d=file=...`, `whisper=model=...`).
pub fn escape_ffmpeg_filter_path(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 12);
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\\\\\"),
            '\'' => out.push_str("\\\\\\'"),
            ':' => out.push_str("\\\\:"),
            ',' => out.push_str("\\,"),
            ';' => out.push_str("\\;"),
            '[' => out.push_str("\\["),
            ']' => out.push_str("\\]"),
            _ => out.push(ch),
        }
    }
    out
}

fn emit_grouped_audio_clips(
    sources: &[(usize, &Clip, bool, f64)],
    voice_intervals: &[(f64, f64)],
    a_idx: &mut usize,
    filters: &mut Vec<String>,
    dest_labels: &mut Vec<String>,
) {
    let mut i = 0usize;
    while i < sources.len() {
        let group_start = sanitize_f64(sources[i].1.start_sec, 0.0, 0.0, 86_400.0);
        let mut running_dur = sanitize_f64(sources[i].1.duration_sec, 0.0, 0.0, 86_400.0);
        let mut group_params: Vec<(f64, f64)> = vec![(0.0, 0.0)]; // (trans_d, pre_sec)
        let mut group_end = i + 1;
        while group_end < sources.len() {
            let prev = sources[group_end - 1].1;
            let curr = sources[group_end].1;
            let prev_end = sanitize_f64(prev.start_sec, 0.0, 0.0, 86_400.0)
                + sanitize_f64(prev.duration_sec, 0.0, 0.0, 86_400.0);
            let curr_start = sanitize_f64(curr.start_sec, 0.0, 0.0, 86_400.0);
            let curr_dur = sanitize_f64(curr.duration_sec, 0.0, 0.0, 86_400.0);
            let curr_end = curr_start + curr_dur;
            let is_adjacent = (curr_start - prev_end).abs() <= 0.15;
            let Some(spec) = curr.transition_in.as_ref() else {
                break;
            };
            if !is_adjacent {
                break;
            }
            let Some(d) = clamp_transition_duration(spec.duration_sec, running_dur, curr_dur)
            else {
                break;
            };
            let offset = (running_dur - d).max(0.0);
            let pre_sec = (curr_end - group_start - offset - curr_dur).max(0.0);
            group_params.push((d, pre_sec));
            running_dur = offset + curr_dur + pre_sec;
            group_end += 1;
        }
        if group_end == i + 1 {
            let (input_idx, clip, pre_trimmed, video_src_pre) = sources[i];
            *a_idx += 1;
            let tag = format!("[a{}]", *a_idx);
            filters.push(build_audio_clip_chain_inner(
                input_idx,
                clip,
                &tag,
                pre_trimmed,
                video_src_pre,
                0.0,
                voice_intervals,
                true,
            ));
            dest_labels.push(tag);
        } else {
            let mut parts = Vec::new();
            let mut clip_tags = Vec::new();
            for (&(input_idx, clip, pre_trimmed, video_src_pre), &(trans_d, pre_sec)) in
                sources[i..group_end].iter().zip(group_params.iter())
            {
                *a_idx += 1;
                let ctag = format!("[ac{}]", *a_idx);
                parts.push(build_audio_clip_chain_inner(
                    input_idx,
                    clip,
                    &ctag,
                    pre_trimmed,
                    video_src_pre,
                    pre_sec,
                    voice_intervals,
                    false,
                ));
                clip_tags.push((ctag, trans_d));
            }
            let mut running_tag = clip_tags[0].0.clone();
            for (k, (ctag, d)) in clip_tags.iter().enumerate().skip(1) {
                let is_last = k + 1 == clip_tags.len();
                if is_last {
                    *a_idx += 1;
                    let out_tag = format!("[a{}]", *a_idx);
                    if group_start > 0.001 {
                        // Avoid `acrossfade` -> `adelay > 0`: FFmpeg emits AV_NOPTS_VALUE on
                        // delayed frames after acrossfade, deadlocking loudnorm + AAC encoding.
                        // Prepend deterministic silence via `anullsrc` + `concat` instead.
                        let raw_tag = format!("[axf_raw{}]", *a_idx);
                        let sil_tag = format!("[asil{}]", *a_idx);
                        parts.push(format!(
                            "{running_tag}{ctag}acrossfade=d={d:.3}:c1=tri:c2=tri,aformat=sample_rates=48000:channel_layouts=stereo,asetpts=N/SR/TB{raw_tag};anullsrc=r=48000:cl=stereo,atrim=duration={group_start:.3},asetpts=N/SR/TB{sil_tag};{sil_tag}{raw_tag}concat=n=2:v=0:a=1{out_tag}"
                        ));
                    } else {
                        parts.push(format!(
                            "{running_tag}{ctag}acrossfade=d={d:.3}:c1=tri:c2=tri,asetpts=N/SR/TB{out_tag}"
                        ));
                    }
                    dest_labels.push(out_tag);
                } else {
                    *a_idx += 1;
                    let mid_tag = format!("[axf{}]", *a_idx);
                    parts.push(format!(
                        "{running_tag}{ctag}acrossfade=d={d:.3}:c1=tri:c2=tri{mid_tag}"
                    ));
                    running_tag = mid_tag;
                }
            }
            filters.push(parts.join(";"));
        }
        i = group_end;
    }
}

fn build_audio_clip_chain(
    input_idx: usize,
    clip: &Clip,
    out_tag: &str,
    pre_trimmed: bool,
    voice_intervals: &[(f64, f64)],
) -> String {
    build_audio_clip_chain_inner(
        input_idx,
        clip,
        out_tag,
        pre_trimmed,
        0.0,
        0.0,
        voice_intervals,
        true,
    )
}

#[allow(clippy::too_many_arguments)]
fn build_audio_clip_chain_inner(
    input_idx: usize,
    clip: &Clip,
    out_tag: &str,
    pre_trimmed: bool,
    video_src_pre: f64,
    pre_sec: f64,
    voice_intervals: &[(f64, f64)],
    apply_delay: bool,
) -> String {
    let start_sec = sanitize_f64(clip.start_sec, 0.0, 0.0, 86_400.0);
    let duration_sec = sanitize_f64(clip.duration_sec, 0.0, 0.0, 86_400.0);
    let clip_src_in = sanitize_f64(clip.source_in_sec, 0.0, 0.0, 86_400.0);
    let rate = clip
        .playback_rate
        .filter(|r| r.is_finite())
        .unwrap_or(1.0)
        .clamp(0.25, 4.0);
    let audio_src_pre = if pre_sec > 0.0 {
        (pre_sec * rate).min(clip_src_in)
    } else {
        0.0
    };
    let audio_pad_pre = if pre_sec > 0.0 {
        (pre_sec - audio_src_pre / rate).max(0.0)
    } else {
        0.0
    };
    let src_duration = duration_sec * rate + audio_src_pre;
    let out_duration = duration_sec + audio_src_pre / rate;
    let delay_ms = (start_sec * 1000.0).round() as u64;
    let gain_db = sanitize_f64(clip.audio.gain_db, 0.0, -120.0, 36.0);
    let mut chain = if pre_trimmed {
        let skip = (video_src_pre - audio_src_pre).max(0.0);
        if skip > 0.001 {
            format!(
                "[{input_idx}:a]atrim=start={skip:.3}:duration={src_duration:.3},asetpts=PTS-STARTPTS"
            )
        } else {
            format!("[{input_idx}:a]atrim=duration={src_duration:.3},asetpts=PTS-STARTPTS")
        }
    } else {
        let eff_src_in = (clip_src_in - audio_src_pre).max(0.0);
        format!(
            "[{input_idx}:a]atrim=start={eff_src_in:.3}:duration={src_duration:.3},asetpts=PTS-STARTPTS"
        )
    };
    chain.push_str(&build_atempo_filters(rate));
    if let Some(hp_hz) = clip.audio.highpass_hz
        && hp_hz.is_finite()
        && hp_hz > 0.0
    {
        let hz = sanitize_f64(hp_hz, 80.0, 20.0, 1000.0);
        chain.push_str(&format!(",highpass=f={hz:.0}"));
    }
    if let Some(presence_db) = clip.audio.presence_db
        && presence_db.is_finite()
        && presence_db.abs() > 0.05
    {
        let db = sanitize_f64(presence_db, 0.0, -18.0, 18.0);
        chain.push_str(&format!(",equalizer=f=3000:t=q:w=1.2:g={db:.1}"));
    }
    if clip.audio.carve_against_voice && !voice_intervals.is_empty() && duration_sec > 0.0 {
        let clip_end = start_sec + duration_sec;
        let mut local_spans: Vec<(f64, f64)> = voice_intervals
            .iter()
            .filter_map(|&(vs, ve)| {
                let s = vs.max(start_sec) - start_sec;
                let e = ve.min(clip_end) - start_sec;
                (e - s > 0.01).then_some((s.max(0.0), e.min(duration_sec)))
            })
            .collect();
        local_spans.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut merged: Vec<(f64, f64)> = Vec::new();
        for (s, e) in local_spans {
            if let Some(last) = merged.last_mut()
                && s <= last.1 + 0.05
            {
                last.1 = last.1.max(e);
            } else {
                merged.push((s, e));
            }
        }
        if !merged.is_empty() {
            let expr = merged
                .into_iter()
                .map(|(s, e)| format!("between(t,{s:.3},{e:.3})"))
                .collect::<Vec<_>>()
                .join("+");
            chain.push_str(&format!(
                ",equalizer=f=3000:t=q:w=1.5:g=-4.5:enable='{expr}'"
            ));
        }
    }
    if clip.audio.compress {
        chain.push_str(",acompressor=threshold=-18dB:ratio=3:attack=10:release=120:makeup=2dB");
    }
    chain.push_str(&format!(",volume={gain_db:.2}dB"));
    let fade_in_raw = sanitize_f64(clip.audio.fade_in_sec, 0.0, 0.0, out_duration);
    if fade_in_raw > 0.001 && out_duration > 0.0 {
        let fade_in = fade_in_raw.min(out_duration);
        chain.push_str(&format!(",afade=t=in:st=0:d={fade_in:.3}"));
    }
    let fade_out_raw = if clip.audio.fade_out_sec.is_finite() {
        clip.audio.fade_out_sec.max(0.0)
    } else {
        0.0
    };
    if fade_out_raw > 0.001 && out_duration > 0.0 {
        let fade_out = fade_out_raw.min(out_duration);
        let fade_start = (out_duration - fade_out).max(0.0);
        chain.push_str(&format!(",afade=t=out:st={fade_start:.3}:d={fade_out:.3}"));
    }
    if audio_pad_pre > 0.001 {
        let pad_ms = (audio_pad_pre * 1000.0).round() as u64;
        chain.push_str(&format!(",adelay={pad_ms}:all=1"));
    }
    if apply_delay {
        chain.push_str(&format!(",adelay={delay_ms}:all=1{out_tag}"));
    } else {
        chain.push_str(out_tag);
    }
    chain
}

fn asset_has_audio(asset: &MediaAsset) -> bool {
    asset.intelligence.has_audio
        || !asset.intelligence.waveform_peaks.is_empty()
        || asset.intelligence.integrated_lufs.is_some()
}

fn media_path_for_audio<'a>(
    clip: &Clip,
    media_map: &HashMap<&str, &'a MediaAsset>,
) -> Option<&'a str> {
    if let ClipKind::Media { media_id, .. } = &clip.payload
        && let Some(asset) = media_map.get(media_id.as_str())
    {
        match asset.kind {
            MediaKind::Audio => return Some(asset.path.as_str()),
            MediaKind::Video => {
                if asset_has_audio(asset) {
                    return Some(asset.path.as_str());
                }
            }
            MediaKind::Image | MediaKind::Document => {}
        }
    }
    None
}

fn codec_args_for(
    format: ExportFormat,
    quality: ExportQuality,
    hw_encoders: &[String],
) -> Vec<String> {
    match format {
        ExportFormat::Mp4 => {
            let use_vt = hw_encoders.iter().any(|e| e == "h264_videotoolbox");
            let use_nvenc = !use_vt && hw_encoders.iter().any(|e| e == "h264_nvenc");
            if use_vt {
                let bitrate = match quality {
                    ExportQuality::Draft => "3500k",
                    ExportQuality::Standard => "8000k",
                    ExportQuality::High => "16000k",
                };
                vec![
                    "-c:v".into(),
                    "h264_videotoolbox".into(),
                    "-b:v".into(),
                    bitrate.into(),
                    "-pix_fmt".into(),
                    "yuv420p".into(),
                    "-c:a".into(),
                    "aac".into(),
                    "-ar".into(),
                    "48000".into(),
                    "-b:a".into(),
                    "192k".into(),
                    "-movflags".into(),
                    "+faststart".into(),
                ]
            } else if use_nvenc {
                let (preset, cq, bitrate) = match quality {
                    ExportQuality::Draft => ("p2", "28", "4000k"),
                    ExportQuality::Standard => ("p4", "22", "8000k"),
                    ExportQuality::High => ("p6", "18", "16000k"),
                };
                vec![
                    "-c:v".into(),
                    "h264_nvenc".into(),
                    "-preset".into(),
                    preset.into(),
                    "-cq".into(),
                    cq.into(),
                    "-b:v".into(),
                    bitrate.into(),
                    "-pix_fmt".into(),
                    "yuv420p".into(),
                    "-c:a".into(),
                    "aac".into(),
                    "-ar".into(),
                    "48000".into(),
                    "-b:a".into(),
                    "192k".into(),
                    "-movflags".into(),
                    "+faststart".into(),
                ]
            } else {
                let (preset, crf) = match quality {
                    ExportQuality::Draft => ("veryfast", "26"),
                    ExportQuality::Standard => ("medium", "20"),
                    ExportQuality::High => ("slow", "16"),
                };
                vec![
                    "-c:v".into(),
                    "libx264".into(),
                    "-preset".into(),
                    preset.into(),
                    "-crf".into(),
                    crf.into(),
                    "-pix_fmt".into(),
                    "yuv420p".into(),
                    "-c:a".into(),
                    "aac".into(),
                    "-ar".into(),
                    "48000".into(),
                    "-b:a".into(),
                    "192k".into(),
                    "-movflags".into(),
                    "+faststart".into(),
                ]
            }
        }
        ExportFormat::MovProRes4444 => vec![
            "-c:v".into(),
            "prores_ks".into(),
            "-profile:v".into(),
            "4444".into(),
            "-pix_fmt".into(),
            "yuva444p10le".into(),
            "-c:a".into(),
            "aac".into(),
            "-ar".into(),
            "48000".into(),
            "-b:a".into(),
            "256k".into(),
        ],
        ExportFormat::WebmAlpha => {
            let (crf, cpu_used) = match quality {
                ExportQuality::Draft => ("36", "4"),
                ExportQuality::Standard => ("28", "2"),
                ExportQuality::High => ("20", "1"),
            };
            vec![
                "-c:v".into(),
                "libvpx-vp9".into(),
                "-b:v".into(),
                "0".into(),
                "-crf".into(),
                crf.into(),
                "-deadline".into(),
                "good".into(),
                "-cpu-used".into(),
                cpu_used.into(),
                "-pix_fmt".into(),
                "yuva420p".into(),
                "-auto-alt-ref".into(),
                "0".into(),
                "-c:a".into(),
                "libopus".into(),
                "-ar".into(),
                "48000".into(),
                "-b:a".into(),
                "192k".into(),
            ]
        }
    }
}

fn run_ffmpeg_plan<F>(
    ffmpeg: &Path,
    plan: &ExportFfmpegPlan,
    total_us: f64,
    on_progress: &mut F,
) -> Result<(), MediaError>
where
    F: FnMut(f32),
{
    const INLINE_FILTER_COMPLEX_MAX_BYTES: usize = 24_000;
    if plan.filter_complex.len() <= INLINE_FILTER_COMPLEX_MAX_BYTES {
        return run_ffmpeg_plan_inner(ffmpeg, plan, None, false, total_us, on_progress);
    }

    let script_path = std::env::temp_dir().join(format!("solaris_fc_{}.txt", Uuid::new_v4()));
    std::fs::write(&script_path, &plan.filter_complex)?;
    let _script_guard = TempFileGuard(script_path.clone());

    match run_ffmpeg_plan_inner(
        ffmpeg,
        plan,
        Some(&script_path),
        false,
        total_us,
        on_progress,
    ) {
        Ok(()) => Ok(()),
        Err(MediaError::ProcessFailed(msg))
            if msg.contains("Unrecognized option '/filter_complex'")
                || msg.contains("Option not found") =>
        {
            run_ffmpeg_plan_inner(
                ffmpeg,
                plan,
                Some(&script_path),
                true,
                total_us,
                on_progress,
            )
        }
        Err(err) => Err(err),
    }
}

fn run_ffmpeg_plan_inner<F>(
    ffmpeg: &Path,
    plan: &ExportFfmpegPlan,
    script_path: Option<&Path>,
    legacy_script_flag: bool,
    total_us: f64,
    on_progress: &mut F,
) -> Result<(), MediaError>
where
    F: FnMut(f32),
{
    let mut cmd = Command::new(ffmpeg);
    cmd.args([
        "-y",
        "-hide_banner",
        "-v",
        "error",
        "-nostats",
        "-progress",
        "pipe:1",
    ]);
    cmd.args(&plan.inputs);
    match script_path {
        Some(path) if legacy_script_flag => {
            cmd.arg("-filter_complex_script").arg(path);
        }
        Some(path) => {
            cmd.arg("-/filter_complex").arg(path);
        }
        None => {
            cmd.arg("-filter_complex").arg(&plan.filter_complex);
        }
    }
    cmd.args(["-map", &plan.video_map]);
    if let Some(amap) = &plan.audio_map {
        cmd.args(["-map", amap]);
    }
    cmd.args(&plan.codec_args);
    cmd.arg(&plan.output_path);
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());

    let mut child = cmd.spawn()?;
    // Drain stderr concurrently on a background thread to eliminate OS pipe deadlocks
    let stderr_handle = child.stderr.take().map(|mut err_pipe| {
        std::thread::spawn(move || {
            let mut buf = String::new();
            let _ = err_pipe.read_to_string(&mut buf);
            buf
        })
    });

    if let Some(stdout) = child.stdout.take() {
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(Result::ok) {
            if let Some(val) = line.strip_prefix("out_time_us=")
                && let Ok(us) = val.trim().parse::<f64>()
            {
                let frac = (us / total_us).clamp(0.0, 0.99) as f32;
                on_progress(frac);
            }
        }
    }

    let status = child.wait()?;
    let stderr_text = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();

    if !status.success() {
        return Err(MediaError::ProcessFailed(stderr_text));
    }
    Ok(())
}

pub fn execute_export_with_progress<F>(
    toolchain: &MediaToolchain,
    project: &Project,
    req: &ExportRequest,
    output_path: &Path,
    options: ExportPlanOptions<'_>,
    hw_encoders: &[String],
    mut on_progress: F,
) -> Result<PathBuf, MediaError>
where
    F: FnMut(f32),
{
    let ffmpeg = toolchain
        .ffmpeg_path
        .as_ref()
        .ok_or_else(|| MediaError::ToolchainUnavailable("ffmpeg not found".to_string()))?;

    if let Some(parent) = output_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }

    let total_us = (compute_export_duration_sec(project).max(1.0) * 1_000_000.0).max(1.0);
    let plan =
        build_export_plan_with_options(project, req, output_path, options.clone(), hw_encoders)?;
    let used_hw = req.format == ExportFormat::Mp4
        && (plan.codec_args.iter().any(|a| a == "h264_videotoolbox")
            || plan.codec_args.iter().any(|a| a == "h264_nvenc"));

    match run_ffmpeg_plan(ffmpeg, &plan, total_us, &mut on_progress) {
        Ok(()) => Ok(output_path.to_path_buf()),
        Err(hw_err) if used_hw => {
            tracing::warn!(
                "hardware video export failed ({hw_err}); falling back to libx264 software encoder"
            );
            let sw_plan = build_export_plan_with_options(project, req, output_path, options, &[])?;
            run_ffmpeg_plan(ffmpeg, &sw_plan, total_us, &mut on_progress)?;
            Ok(output_path.to_path_buf())
        }
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use solaris_core_ir::{
        AspectPreset, AudioSettings, MediaAsset, MediaIntelligenceManifest, SmartReframeBox,
        Transform2D,
    };

    fn track_mut<'a>(project: &'a mut Project, id: &str) -> &'a mut solaris_core_ir::Track {
        std::sync::Arc::make_mut(
            project
                .tracks
                .iter_mut()
                .find(|t| t.id == id)
                .unwrap_or_else(|| panic!("missing track '{id}'")),
        )
    }

    fn seeded_project() -> Project {
        let mut p = Project::new_default("export_test", AspectPreset::Vertical9x16);
        p.media_pool.push(MediaAsset {
            id: "m_aroll".into(),
            name: "aroll.mp4".into(),
            kind: MediaKind::Video,
            role_hint: "a_roll".into(),
            path: "/tmp/aroll.mp4".into(),
            added_at: Utc::now(),
            intelligence: std::sync::Arc::new(MediaIntelligenceManifest::default()),
        });
        p.media_pool.push(MediaAsset {
            id: "m_voice".into(),
            name: "voice.wav".into(),
            kind: MediaKind::Audio,
            role_hint: "voice".into(),
            path: "/tmp/voice.wav".into(),
            added_at: Utc::now(),
            intelligence: std::sync::Arc::new(MediaIntelligenceManifest::default()),
        });
        p.media_pool.push(MediaAsset {
            id: "m_music".into(),
            name: "beat.wav".into(),
            kind: MediaKind::Audio,
            role_hint: "music".into(),
            path: "/tmp/beat.wav".into(),
            added_at: Utc::now(),
            intelligence: std::sync::Arc::new(MediaIntelligenceManifest::default()),
        });

        track_mut(&mut p, "v1").clips.push(Clip {
            id: "c_v1".into(),
            label: "A-Roll".into(),
            start_sec: 0.0,
            duration_sec: 4.0,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Media {
                media_id: "m_aroll".into(),
                ken_burns: false,
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        });
        track_mut(&mut p, "a1").clips.push(Clip {
            id: "c_a1".into(),
            label: "Voice".into(),
            start_sec: 0.0,
            duration_sec: 4.0,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Media {
                media_id: "m_voice".into(),
                ken_burns: false,
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        });
        track_mut(&mut p, "a2").clips.push(Clip {
            id: "c_a2".into(),
            label: "Beat".into(),
            start_sec: 0.0,
            duration_sec: 4.0,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings {
                gain_db: -14.0,
                ducking_enabled: true,
                duck_target_db: -18.0,
                fade_in_sec: 0.25,
                fade_out_sec: 0.5,
                ..AudioSettings::default()
            },
            payload: ClipKind::Media {
                media_id: "m_music".into(),
                ken_burns: false,
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        });
        p
    }

    #[test]
    fn builds_filtergraph_with_exact_input_indices_grade_ducking_apad_and_lufs() {
        let p = seeded_project();
        let req = ExportRequest {
            format: ExportFormat::Mp4,
            quality: ExportQuality::Standard,
            target_lufs: -14.0,
            output_name: None,
        };
        let plan = build_export_plan_with_options(
            &p,
            &req,
            Path::new("/tmp/out.mp4"),
            ExportPlanOptions::default(),
            &[],
        )
        .unwrap();
        assert!(plan.filter_complex.contains("[0:v]"));
        assert!(plan.filter_complex.contains("[1:a]"));
        assert!(plan.filter_complex.contains("[2:a]"));
        assert!(!plan.filter_complex.contains("[4:a]"));
        assert!(plan.filter_complex.contains("colorbalance="));
        assert!(plan.filter_complex.contains("apad=whole_dur=4.000"));
        assert!(plan.filter_complex.contains("sidechaincompress="));
        assert!(
            plan.filter_complex
                .contains("loudnorm=I=-14.0:TP=-1.5:LRA=11,aresample=48000")
        );
        assert!(plan.codec_args.windows(2).any(|w| w == ["-ar", "48000"]));
        assert!(plan.filter_complex.contains("adelay=0:all=1"));
        assert!(plan.filter_complex.contains("afade=t=in"));
        assert!(plan.filter_complex.contains("afade=t=out"));
        assert_eq!(plan.audio_map.as_deref(), Some("[afinal]"));
    }

    #[test]
    fn builds_alpha_overlay_ken_burns_lut_intensity_and_small_scale_pad() {
        let mut p = seeded_project();
        p.active_grade.lut_intensity = 0.5;
        p.media_pool.push(MediaAsset {
            id: "m_img".into(),
            name: "still.png".into(),
            kind: MediaKind::Image,
            role_hint: "b_roll".into(),
            path: "/tmp/still.png".into(),
            added_at: Utc::now(),
            intelligence: std::sync::Arc::new(MediaIntelligenceManifest::default()),
        });
        track_mut(&mut p, "v2").clips.push(Clip {
            id: "c_v2_img".into(),
            label: "Still Ken Burns".into(),
            start_sec: 0.5,
            duration_sec: 2.0,
            source_in_sec: 0.0,
            transform: Transform2D {
                scale: 0.5,
                rotation_deg: 5.0,
                smart_reframe: Some(SmartReframeBox {
                    x: 0.25,
                    y: 0.0,
                    width: 0.5,
                    height: 1.0,
                }),
                ..Transform2D::default()
            },
            audio: AudioSettings::default(),
            payload: ClipKind::Media {
                media_id: "m_img".into(),
                ken_burns: true,
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        });
        track_mut(&mut p, "fx").clips.push(Clip {
            id: "c_fx_1".into(),
            label: "Warm Boost".into(),
            start_sec: 1.0,
            duration_sec: 2.0,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Grade {
                grade: ColorGrade {
                    contrast: 1.15,
                    ..ColorGrade::default()
                },
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        });

        let req = ExportRequest {
            format: ExportFormat::MovProRes4444,
            quality: ExportQuality::High,
            target_lufs: -14.0,
            output_name: None,
        };
        let overlays = [OverlayImageSpec::single(
            PathBuf::from("/tmp/ov1.png"),
            0.5,
            2.5,
        )];
        let plan = build_export_plan_with_options(
            &p,
            &req,
            Path::new("/tmp/out.mov"),
            ExportPlanOptions {
                overlay_sequence_dir: None,
                overlay_images: &overlays,
                resolved_lut_path: Some(Path::new("/tmp/o'reilly/warm:look,1[a].cube")),
            },
            &[],
        )
        .unwrap();

        assert!(plan.filter_complex.contains("color=c=black@0.0"));
        assert!(!plan.inputs.contains(&"-loop".to_string()));
        assert!(plan.filter_complex.contains("format=rgba,pad=1080:1920"));
        assert!(
            plan.filter_complex
                .contains("scale=2160:3840:flags=lanczos")
        );
        assert!(plan.filter_complex.contains("min(zoom+0.002000,1.12)"));
        assert!(plan.filter_complex.contains("x='iw/2-(iw/zoom/2)'"));
        assert!(plan.filter_complex.contains("crop=iw*0.5000:ih*1.0000"));
        assert!(plan.filter_complex.contains("rotate="));
        assert!(plan.filter_complex.contains("alphaextract"));
        assert!(plan.filter_complex.contains("alphamerge"));
        assert!(plan.filter_complex.contains(":format=rgb"));
        assert!(plan.filter_complex.contains("blend=all_expr="));
        assert!(
            plan.filter_complex
                .contains("lut3d=file=/tmp/o\\\\\\'reilly/warm\\\\:look\\,1\\[a\\].cube")
        );
        assert!(!plan.filter_complex.contains("lut3d=file='"));
        assert!(plan.filter_complex.contains("eof_action=repeat"));
        assert!(plan.filter_complex.contains("between(t,0.500,2.500)"));
        // FX adjustment layer uses inline enable instead of split+overlay (preventing alpha doubling)
        assert!(plan.filter_complex.contains("vfx_done_0"));
        assert!(
            plan.filter_complex
                .contains(":enable='between(t,1.000,3.000)'")
        );
        assert!(!plan.filter_complex.contains("vfx_base_0"));
        assert!(plan.codec_args.contains(&"prores_ks".to_string()));
        assert!(plan.codec_args.contains(&"yuva444p10le".to_string()));
        assert!(plan.codec_args.windows(2).any(|w| w == ["-ar", "48000"]));
    }

    #[test]
    fn partitions_ducked_music_and_unducked_sfx_and_respects_a1_mute() {
        let mut p = seeded_project();
        std::sync::Arc::make_mut(&mut p.media_pool[0].intelligence).has_audio = true;
        p.media_pool.push(MediaAsset {
            id: "m_sfx".into(),
            name: "whoosh.wav".into(),
            kind: MediaKind::Audio,
            role_hint: "sfx".into(),
            path: "/tmp/whoosh.wav".into(),
            added_at: Utc::now(),
            intelligence: std::sync::Arc::new(MediaIntelligenceManifest::default()),
        });
        track_mut(&mut p, "a2").clips.push(Clip {
            id: "c_sfx".into(),
            label: "Whoosh SFX".into(),
            start_sec: 1.0,
            duration_sec: 0.4,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings {
                gain_db: 0.0,
                ducking_enabled: false,
                duck_target_db: -18.0,
                fade_in_sec: 0.0,
                fade_out_sec: 0.8, // longer than duration_sec -> still emits clamped afade out
                ..AudioSettings::default()
            },
            payload: ClipKind::Media {
                media_id: "m_sfx".into(),
                ken_burns: false,
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        });

        let req = ExportRequest {
            format: ExportFormat::Mp4,
            quality: ExportQuality::Standard,
            target_lufs: -14.0,
            output_name: None,
        };
        let plan = build_export_plan_with_options(
            &p,
            &req,
            Path::new("/tmp/out.mp4"),
            ExportPlanOptions::default(),
            &[],
        )
        .unwrap();
        // Music clip [a2] is ducked via sidechaincompress, while SFX [a3] joins final mix unducked
        assert!(plan.filter_complex.contains("[a2][vkey]sidechaincompress="));
        assert!(
            plan.filter_complex
                .contains("[vmain][mducked][a3]amix=inputs=3")
        );
        // Short clip with fade_out > duration still emits clamped fade out
        assert!(plan.filter_complex.contains("afade=t=out:st=0.000:d=0.400"));

        // Muting A1 preserves V1 embedded audio ([0:a]); muting both A1 and V1 removes voice & ducking
        track_mut(&mut p, "a1").muted = true;
        let a1_muted_plan = build_export_plan_with_options(
            &p,
            &req,
            Path::new("/tmp/out.mp4"),
            ExportPlanOptions::default(),
            &[],
        )
        .unwrap();
        assert!(a1_muted_plan.filter_complex.contains("[0:a]"));

        track_mut(&mut p, "v1").muted = true;
        let both_muted_plan = build_export_plan_with_options(
            &p,
            &req,
            Path::new("/tmp/out.mp4"),
            ExportPlanOptions::default(),
            &[],
        )
        .unwrap();
        assert!(!both_muted_plan.filter_complex.contains("[vmain]"));
        assert!(
            !both_muted_plan
                .filter_complex
                .contains("sidechaincompress=")
        );
    }

    #[test]
    fn folds_pan_into_crop_for_zoomed_clips_and_rejects_bad_paths() {
        let mut p = seeded_project();
        track_mut(&mut p, "v1").clips[0].transform = Transform2D {
            x: 0.1,
            y: -0.05,
            scale: 1.2,
            ..Transform2D::default()
        };
        let req = ExportRequest {
            format: ExportFormat::Mp4,
            quality: ExportQuality::Standard,
            target_lufs: -14.0,
            output_name: None,
        };
        let plan = build_export_plan_with_options(
            &p,
            &req,
            Path::new("/tmp/out.mp4"),
            ExportPlanOptions::default(),
            &[],
        )
        .unwrap();
        assert!(plan.filter_complex.contains(
            "crop=1080:1920:clamp((iw-1080)/2-(108),0,iw-1080):clamp((ih-1920)/2-(-96),0,ih-1920)"
        ));

        // Leading dash and arbitrary protocol schemes are rejected
        assert!(validate_local_media_path("-i").is_err());
        assert!(validate_local_media_path("lavfi:testsrc").is_err());
        assert!(validate_local_media_path("custom+proto:foo").is_err());
        assert!(validate_local_media_path(r"C:\Users\solaris\clip.mp4").is_ok());
        assert!(validate_local_media_path("D:/media/clip.mp4").is_ok());
        assert!(validate_local_media_path("/tmp/o'reilly/warm:look.cube").is_ok());

        // resolved_lut_path is also validated
        assert!(
            build_export_plan_with_options(
                &p,
                &req,
                Path::new("/tmp/out.mp4"),
                ExportPlanOptions {
                    overlay_sequence_dir: None,
                    overlay_images: &[],
                    resolved_lut_path: Some(Path::new("http://169.254.169.254/evil.cube")),
                },
                &[],
            )
            .is_err()
        );
    }

    #[test]
    fn webm_alpha_uses_crf_nvenc_wired_and_rejects_ssrf_urls() {
        let mut p = seeded_project();
        let webm_req = ExportRequest {
            format: ExportFormat::WebmAlpha,
            quality: ExportQuality::High,
            target_lufs: f64::NAN,
            output_name: None,
        };
        let webm = build_export_plan_with_options(
            &p,
            &webm_req,
            Path::new("/tmp/out.webm"),
            ExportPlanOptions::default(),
            &[],
        )
        .unwrap();
        assert!(webm.codec_args.contains(&"-crf".to_string()));
        assert!(webm.codec_args.contains(&"20".to_string()));
        assert!(webm.codec_args.windows(2).any(|w| w == ["-ar", "48000"]));
        assert!(webm.filter_complex.contains("loudnorm=I=-14.0"));

        let nv_req = ExportRequest {
            format: ExportFormat::Mp4,
            quality: ExportQuality::Standard,
            target_lufs: -14.0,
            output_name: None,
        };
        let nv = build_export_plan_with_options(
            &p,
            &nv_req,
            Path::new("/tmp/out.mp4"),
            ExportPlanOptions::default(),
            &["h264_nvenc".to_string()],
        )
        .unwrap();
        assert!(nv.codec_args.contains(&"h264_nvenc".to_string()));

        p.media_pool[0].path = "http://169.254.169.254/latest/meta-data".into();
        assert!(
            build_export_plan_with_options(
                &p,
                &nv_req,
                Path::new("/tmp/out.mp4"),
                ExportPlanOptions::default(),
                &[],
            )
            .is_err()
        );
    }

    #[test]
    fn honors_track_solo_and_full_clip_fade_out() {
        let mut p = seeded_project();
        track_mut(&mut p, "a2").solo = true;
        track_mut(&mut p, "a2").clips[0].audio.fade_out_sec = 4.0; // equals duration_sec
        let req = ExportRequest {
            format: ExportFormat::Mp4,
            quality: ExportQuality::Standard,
            target_lufs: -14.0,
            output_name: None,
        };
        let plan = build_export_plan_with_options(
            &p,
            &req,
            Path::new("/tmp/out.mp4"),
            ExportPlanOptions::default(),
            &[],
        )
        .unwrap();
        // Voice track was not soloed, so only music should be mixed (no sidechaincompress)
        assert!(!plan.filter_complex.contains("sidechaincompress="));
        assert!(plan.filter_complex.contains("afade=t=out:st=0.000:d=4.000"));
    }

    #[test]
    fn executes_real_ffmpeg_when_available() {
        let toolchain = MediaToolchain::from_env();
        let Some(ffmpeg) = &toolchain.ffmpeg_path else {
            return;
        };

        let dir = std::env::temp_dir().join(format!("solaris_export_e2e_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let src_vid = dir.join("src.mp4");
        let out_vid = dir.join("out.mp4");

        let gen_out = Command::new(ffmpeg)
            .args([
                "-y",
                "-hide_banner",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc=size=320x240:rate=30:duration=1",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=1",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
                "-shortest",
            ])
            .arg(&src_vid)
            .output()
            .unwrap();
        assert!(gen_out.status.success(), "failed generating test video");

        let mut p = Project::new_default("e2e_test", AspectPreset::Vertical9x16);
        p.canvas.width = 320;
        p.canvas.height = 480;
        p.media_pool.push(MediaAsset {
            id: "m1".into(),
            name: "src.mp4".into(),
            kind: MediaKind::Video,
            role_hint: "a_roll".into(),
            path: src_vid.to_string_lossy().to_string(),
            added_at: Utc::now(),
            intelligence: std::sync::Arc::new(MediaIntelligenceManifest {
                analyzed: true,
                duration_sec: 1.0,
                has_audio: true,
                ..MediaIntelligenceManifest::default()
            }),
        });
        track_mut(&mut p, "v1").clips.push(Clip {
            id: "c1".into(),
            label: "Src".into(),
            start_sec: 0.0,
            duration_sec: 1.0,
            source_in_sec: 0.0,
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

        let req = ExportRequest {
            format: ExportFormat::Mp4,
            quality: ExportQuality::Draft,
            target_lufs: -14.0,
            output_name: None,
        };
        let rendered = execute_export_with_progress(
            &toolchain,
            &p,
            &req,
            &out_vid,
            ExportPlanOptions::default(),
            &toolchain.detect_capabilities().hw_encoders,
            |_| {},
        )
        .unwrap();
        assert!(rendered.is_file());
        assert!(std::fs::metadata(&rendered).unwrap().len() > 1000);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preserves_v1_audio_outside_partial_a1_and_mixes_unmuted_v2_audio() {
        let mut p = Project::new_default("v1_a1_v2_audio", AspectPreset::Vertical9x16);
        p.media_pool.push(MediaAsset {
            id: "m_v1".into(),
            name: "v1.mp4".into(),
            kind: MediaKind::Video,
            role_hint: "a_roll".into(),
            path: "/tmp/v1.mp4".into(),
            added_at: Utc::now(),
            intelligence: std::sync::Arc::new(MediaIntelligenceManifest {
                has_audio: true,
                duration_sec: 10.0,
                ..MediaIntelligenceManifest::default()
            }),
        });
        p.media_pool.push(MediaAsset {
            id: "m_v2_sound".into(),
            name: "v2_sound.mp4".into(),
            kind: MediaKind::Video,
            role_hint: "b_roll".into(),
            path: "/tmp/v2_sound.mp4".into(),
            added_at: Utc::now(),
            intelligence: std::sync::Arc::new(MediaIntelligenceManifest {
                has_audio: true,
                duration_sec: 3.0,
                ..MediaIntelligenceManifest::default()
            }),
        });
        p.media_pool.push(MediaAsset {
            id: "m_v2_muted".into(),
            name: "v2_muted.mp4".into(),
            kind: MediaKind::Video,
            role_hint: "b_roll".into(),
            path: "/tmp/v2_muted.mp4".into(),
            added_at: Utc::now(),
            intelligence: std::sync::Arc::new(MediaIntelligenceManifest {
                has_audio: true,
                duration_sec: 2.0,
                ..MediaIntelligenceManifest::default()
            }),
        });
        p.media_pool.push(MediaAsset {
            id: "m_vo".into(),
            name: "vo.wav".into(),
            kind: MediaKind::Audio,
            role_hint: "voice".into(),
            path: "/tmp/vo.wav".into(),
            added_at: Utc::now(),
            intelligence: std::sync::Arc::new(MediaIntelligenceManifest::default()),
        });

        // Two V1 clips: 0..4s (no A1 overlap) and 4..8s (overlapped by A1 4..8s)
        track_mut(&mut p, "v1").clips.push(Clip {
            id: "v1_1".into(),
            label: "V1 1".into(),
            start_sec: 0.0,
            duration_sec: 4.0,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Media {
                media_id: "m_v1".into(),
                ken_burns: false,
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        });
        track_mut(&mut p, "v1").clips.push(Clip {
            id: "v1_2".into(),
            label: "V1 2".into(),
            start_sec: 4.0,
            duration_sec: 4.0,
            source_in_sec: 4.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Media {
                media_id: "m_v1".into(),
                ken_burns: false,
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        });
        // Two V2 clips: one unmuted (gain 0), one muted (gain -99)
        track_mut(&mut p, "v2").clips.push(Clip {
            id: "v2_1".into(),
            label: "V2 Sound".into(),
            start_sec: 1.0,
            duration_sec: 2.0,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Media {
                media_id: "m_v2_sound".into(),
                ken_burns: false,
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        });
        track_mut(&mut p, "v2").clips.push(Clip {
            id: "v2_2".into(),
            label: "V2 Muted".into(),
            start_sec: 5.0,
            duration_sec: 2.0,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings {
                gain_db: -99.0,
                ..AudioSettings::default()
            },
            payload: ClipKind::Media {
                media_id: "m_v2_muted".into(),
                ken_burns: false,
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        });
        // A1 voiceover covering only 4..8s
        track_mut(&mut p, "a1").clips.push(Clip {
            id: "a1_1".into(),
            label: "VO".into(),
            start_sec: 4.0,
            duration_sec: 4.0,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Media {
                media_id: "m_vo".into(),
                ken_burns: false,
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        });

        let req = ExportRequest {
            format: ExportFormat::Mp4,
            quality: ExportQuality::Standard,
            target_lufs: -14.0,
            output_name: None,
        };
        let plan = build_export_plan_with_options(
            &p,
            &req,
            Path::new("/tmp/out.mp4"),
            ExportPlanOptions::default(),
            &[],
        )
        .unwrap();
        // Input 0 (v1_1) kept, input 1 (v1_2) skipped due to A1 overlap, input 2 (v2_1) kept, input 3 (v2_2) muted, input 4 (a1_1) kept
        assert!(plan.filter_complex.contains("[0:a]"));
        assert!(!plan.filter_complex.contains("[1:a]"));
        assert!(plan.filter_complex.contains("[2:a]"));
        assert!(!plan.filter_complex.contains("[3:a]"));
        assert!(plan.filter_complex.contains("[4:a]"));
    }

    #[test]
    fn builds_voice_cleanup_and_frequency_carving_audio_filters() {
        let dir =
            std::env::temp_dir().join(format!("solaris_export_audio_fx_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let vo_path = dir.join("vo.wav");
        let music_path = dir.join("music.wav");
        std::fs::write(&vo_path, b"dummy").unwrap();
        std::fs::write(&music_path, b"dummy").unwrap();

        let mut p = Project::new_default("Audio FX", AspectPreset::Landscape16x9);
        p.media_pool.push(MediaAsset {
            id: "m_vo".into(),
            name: "vo.wav".into(),
            kind: MediaKind::Audio,
            role_hint: "voice".into(),
            path: vo_path.to_string_lossy().to_string(),
            added_at: chrono::Utc::now(),
            intelligence: std::sync::Arc::new(MediaIntelligenceManifest::default()),
        });
        p.media_pool.push(MediaAsset {
            id: "m_music".into(),
            name: "music.wav".into(),
            kind: MediaKind::Audio,
            role_hint: "music".into(),
            path: music_path.to_string_lossy().to_string(),
            added_at: chrono::Utc::now(),
            intelligence: std::sync::Arc::new(MediaIntelligenceManifest::default()),
        });

        track_mut(&mut p, "a1").clips.push(Clip {
            id: "c_vo".into(),
            label: "Voiceover".into(),
            start_sec: 1.0,
            duration_sec: 3.0,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings {
                highpass_hz: Some(95.0),
                presence_db: Some(2.5),
                compress: true,
                ..AudioSettings::default()
            },
            payload: ClipKind::Media {
                media_id: "m_vo".into(),
                ken_burns: false,
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        });
        track_mut(&mut p, "a2").clips.push(Clip {
            id: "c_music".into(),
            label: "Bed".into(),
            start_sec: 0.0,
            duration_sec: 5.0,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings {
                carve_against_voice: true,
                ..AudioSettings::default()
            },
            payload: ClipKind::Media {
                media_id: "m_music".into(),
                ken_burns: false,
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        });

        let req = ExportRequest {
            format: ExportFormat::Mp4,
            quality: ExportQuality::Standard,
            target_lufs: -14.0,
            output_name: None,
        };
        let plan = build_export_plan_with_options(
            &p,
            &req,
            Path::new("/tmp/out.mp4"),
            ExportPlanOptions::default(),
            &[],
        )
        .unwrap();
        assert!(
            plan.filter_complex.contains("highpass=f=95"),
            "missing highpass filter in: {}",
            plan.filter_complex
        );
        assert!(
            plan.filter_complex
                .contains("equalizer=f=3000:t=q:w=1.2:g=2.5"),
            "missing presence equalizer filter in: {}",
            plan.filter_complex
        );
        assert!(
            plan.filter_complex
                .contains("acompressor=threshold=-18dB:ratio=3:attack=10:release=120:makeup=2dB"),
            "missing acompressor filter in: {}",
            plan.filter_complex
        );
        assert!(
            plan.filter_complex
                .contains("equalizer=f=3000:t=q:w=1.5:g=-4.5:enable='between(t,1.000,4.000)'"),
            "missing carve_against_voice equalizer filter in: {}",
            plan.filter_complex
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn compiles_xfade_and_acrossfade_for_adjacent_clips_with_alpha_preservation() {
        let dir = std::env::temp_dir().join(format!("solaris_xfade_{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let v1_path = dir.join("v1.mp4");
        std::fs::write(&v1_path, b"fake").unwrap();

        let mut p = Project::new_default("xfade_test", AspectPreset::Landscape16x9);
        let intel = MediaIntelligenceManifest {
            has_audio: true,
            ..Default::default()
        };
        p.media_pool.push(MediaAsset {
            id: "m1".into(),
            name: "v1.mp4".into(),
            kind: MediaKind::Video,
            role_hint: "a_roll".into(),
            path: v1_path.to_string_lossy().to_string(),
            added_at: Utc::now(),
            intelligence: std::sync::Arc::new(intel),
        });
        track_mut(&mut p, "v1").clips.push(Clip {
            id: "c1".into(),
            label: "C1".into(),
            start_sec: 0.0,
            duration_sec: 4.0,
            source_in_sec: 0.0,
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
        track_mut(&mut p, "v1").clips.push(Clip {
            id: "c2".into(),
            label: "C2".into(),
            start_sec: 4.0,
            duration_sec: 4.0,
            source_in_sec: 4.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Media {
                media_id: "m1".into(),
                ken_burns: false,
            },
            transition_in: Some(solaris_core_ir::TransitionSpec {
                kind: TransitionKind::WipeLeft,
                duration_sec: 0.5,
            }),
            playback_rate: None,
            speed_ramp: None,
        });

        let req = ExportRequest {
            format: ExportFormat::WebmAlpha,
            quality: ExportQuality::Standard,
            target_lufs: -14.0,
            output_name: None,
        };
        let plan = build_export_plan_with_options(
            &p,
            &req,
            Path::new("/tmp/out.webm"),
            ExportPlanOptions::default(),
            &[],
        )
        .unwrap();
        assert!(
            plan.filter_complex
                .contains("xfade=transition=wipeleft:duration=0.500:offset=3.500"),
            "missing xfade in: {}",
            plan.filter_complex
        );
        assert!(
            plan.filter_complex.contains("format=rgba"),
            "missing alpha format=rgba in: {}",
            plan.filter_complex
        );
        assert!(
            plan.filter_complex
                .contains("acrossfade=d=0.500:c1=tri:c2=tri"),
            "missing acrossfade in: {}",
            plan.filter_complex
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn compiles_speed_ramps_and_multi_stage_atempo() {
        assert_eq!(build_atempo_filters(1.0), "");
        assert_eq!(build_atempo_filters(0.25), ",atempo=0.5000,atempo=0.5000");
        assert_eq!(build_atempo_filters(4.0), ",atempo=2.0000,atempo=2.0000");
        assert_eq!(build_atempo_filters(3.0), ",atempo=2.0000,atempo=1.5000");

        let dir = std::env::temp_dir().join(format!("solaris_speed_{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let v1_path = dir.join("v1.mp4");
        std::fs::write(&v1_path, b"fake").unwrap();

        let mut p = Project::new_default("speed_test", AspectPreset::Vertical9x16);
        let intel = MediaIntelligenceManifest {
            has_audio: true,
            ..Default::default()
        };
        p.media_pool.push(MediaAsset {
            id: "m1".into(),
            name: "v1.mp4".into(),
            kind: MediaKind::Video,
            role_hint: "a_roll".into(),
            path: v1_path.to_string_lossy().to_string(),
            added_at: Utc::now(),
            intelligence: std::sync::Arc::new(intel),
        });
        track_mut(&mut p, "v1").clips.push(Clip {
            id: "c1".into(),
            label: "Fast".into(),
            start_sec: 0.0,
            duration_sec: 2.0,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Media {
                media_id: "m1".into(),
                ken_burns: false,
            },
            transition_in: None,
            playback_rate: Some(3.0),
            speed_ramp: Some(SpeedRampPreset::EaseIn),
        });

        let req = ExportRequest {
            format: ExportFormat::Mp4,
            quality: ExportQuality::Standard,
            target_lufs: -14.0,
            output_name: None,
        };
        let plan = build_export_plan_with_options(
            &p,
            &req,
            Path::new("/tmp/out.mp4"),
            ExportPlanOptions::default(),
            &[],
        )
        .unwrap();
        assert!(
            plan.filter_complex.contains(
                "setpts='(6.000/(3.0000*TB))*log(1+1.076923*clip((PTS-STARTPTS)*TB/6.000,0,1))/0.730888'"
            ),
            "missing normalized speed ramp setpts in: {}",
            plan.filter_complex
        );
        assert!(
            plan.filter_complex.contains("atempo=2.0000,atempo=1.5000"),
            "missing chained atempo in: {}",
            plan.filter_complex
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn compiles_look_preset_vignette_and_grain() {
        let grade = ColorGrade {
            look_preset: Some("noir-contrast".into()),
            vignette: 0.5,
            grain: 0.5,
            ..ColorGrade::default()
        };
        let mut filters = Vec::new();
        append_color_grade_filters(
            &mut filters,
            "[in]",
            "[out]",
            "test",
            &grade,
            None,
            false,
            None,
        );
        let joined = filters.join(";");
        assert!(
            joined.contains("vignette=angle="),
            "missing vignette in: {joined}"
        );
        assert!(
            joined.contains("noise=alls=12:allf=t+u"),
            "missing grain in: {joined}"
        );
    }

    #[test]
    fn clamps_short_clip_transition_durations_without_exceeding_49_percent() {
        assert_eq!(clamp_transition_duration(0.5, 4.0, 4.0), Some(0.5));
        let short = clamp_transition_duration(0.5, 4.0, 0.08).unwrap();
        assert!((short - 0.0392).abs() < 1e-6);
        let very_short = clamp_transition_duration(0.5, 0.05, 0.05).unwrap();
        assert!((very_short - 0.0245).abs() < 1e-6);
        let tiny = clamp_transition_duration(0.5, 0.02, 0.02).unwrap();
        assert!((tiny - 0.0098).abs() < 1e-6);
        assert_eq!(clamp_transition_duration(0.5, 4.0, 0.009), None);
        assert_eq!(clamp_transition_duration(f64::NAN, 4.0, 4.0), Some(0.25));
        assert_eq!(clamp_transition_duration(0.5, f64::NAN, 4.0), None);

        let mut p = Project::new_default("short_xfade", AspectPreset::Landscape16x9);
        p.media_pool.push(MediaAsset {
            id: "m1".into(),
            name: "v1.mp4".into(),
            kind: MediaKind::Video,
            role_hint: "a_roll".into(),
            path: "/tmp/v1.mp4".into(),
            added_at: Utc::now(),
            intelligence: std::sync::Arc::new(MediaIntelligenceManifest {
                has_audio: true,
                ..Default::default()
            }),
        });
        for (id, start, dur, trans) in [
            ("c1", 0.0, 4.0, None),
            (
                "c2",
                4.0,
                0.08,
                Some(solaris_core_ir::TransitionSpec {
                    kind: TransitionKind::Crossfade,
                    duration_sec: 0.5,
                }),
            ),
        ] {
            track_mut(&mut p, "v1").clips.push(Clip {
                id: id.into(),
                label: id.into(),
                start_sec: start,
                duration_sec: dur,
                source_in_sec: 0.0,
                transform: Transform2D::default(),
                audio: AudioSettings::default(),
                payload: ClipKind::Media {
                    media_id: "m1".into(),
                    ken_burns: false,
                },
                transition_in: trans,
                playback_rate: None,
                speed_ramp: None,
            });
        }
        let req = ExportRequest {
            format: ExportFormat::Mp4,
            quality: ExportQuality::Draft,
            target_lufs: -14.0,
            output_name: None,
        };
        let plan = build_export_plan_with_options(
            &p,
            &req,
            Path::new("/tmp/out.mp4"),
            ExportPlanOptions::default(),
            &[],
        )
        .unwrap();
        assert!(
            plan.filter_complex
                .contains("xfade=transition=fade:duration=0.039:offset=3.961"),
            "short xfade not clamped below 49%: {}",
            plan.filter_complex
        );
        assert!(
            plan.filter_complex
                .contains("acrossfade=d=0.039:c1=tri:c2=tri"),
            "short acrossfade not clamped below 49%: {}",
            plan.filter_complex
        );

        // Clips < ~0.0102s fall back cleanly to hard cut (no xfade / acrossfade)
        track_mut(&mut p, "v1").clips[1].duration_sec = 0.009;
        let hard_plan = build_export_plan_with_options(
            &p,
            &req,
            Path::new("/tmp/out.mp4"),
            ExportPlanOptions::default(),
            &[],
        )
        .unwrap();
        assert!(!hard_plan.filter_complex.contains("xfade="));
        assert!(!hard_plan.filter_complex.contains("acrossfade="));
    }

    #[test]
    fn xfade_preserves_timeline_duration_and_syncs_subsequent_clips_and_audio() {
        let mut p = Project::new_default("xfade_sync", AspectPreset::Landscape16x9);
        p.media_pool.push(MediaAsset {
            id: "m1".into(),
            name: "v1.mp4".into(),
            kind: MediaKind::Video,
            role_hint: "a_roll".into(),
            path: "/tmp/v1.mp4".into(),
            added_at: Utc::now(),
            intelligence: std::sync::Arc::new(MediaIntelligenceManifest {
                has_audio: true,
                ..Default::default()
            }),
        });
        p.media_pool.push(MediaAsset {
            id: "m_img".into(),
            name: "still.png".into(),
            kind: MediaKind::Image,
            role_hint: "b_roll".into(),
            path: "/tmp/still.png".into(),
            added_at: Utc::now(),
            intelligence: std::sync::Arc::new(MediaIntelligenceManifest::default()),
        });
        track_mut(&mut p, "v1").clips.push(Clip {
            id: "c1".into(),
            label: "C1".into(),
            start_sec: 0.0,
            duration_sec: 4.0,
            source_in_sec: 0.0,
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
        track_mut(&mut p, "v1").clips.push(Clip {
            id: "c2".into(),
            label: "C2".into(),
            start_sec: 4.0,
            duration_sec: 4.0,
            source_in_sec: 4.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Media {
                media_id: "m1".into(),
                ken_burns: false,
            },
            transition_in: Some(solaris_core_ir::TransitionSpec {
                kind: TransitionKind::Crossfade,
                duration_sec: 0.5,
            }),
            playback_rate: None,
            speed_ramp: None,
        });
        track_mut(&mut p, "v1").clips.push(Clip {
            id: "c3".into(),
            label: "C3".into(),
            start_sec: 8.0,
            duration_sec: 4.0,
            source_in_sec: 8.0,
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
        // Image on B-Roll with playback_rate=2.0 should ignore rate for image duration
        track_mut(&mut p, "v2").clips.push(Clip {
            id: "img1".into(),
            label: "Still".into(),
            start_sec: 1.0,
            duration_sec: 2.0,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Media {
                media_id: "m_img".into(),
                ken_burns: false,
            },
            transition_in: None,
            playback_rate: Some(2.0),
            speed_ramp: None,
        });

        let req = ExportRequest {
            format: ExportFormat::Mp4,
            quality: ExportQuality::Draft,
            target_lufs: -14.0,
            output_name: None,
        };
        let plan = build_export_plan_with_options(
            &p,
            &req,
            Path::new("/tmp/out.mp4"),
            ExportPlanOptions::default(),
            &[],
        )
        .unwrap();
        assert!(
            plan.filter_complex
                .contains("xfade=transition=fade:duration=0.500:offset=3.500"),
            "expected xfade offset 3.500: {}",
            plan.filter_complex
        );
        assert!(
            plan.filter_complex
                .contains("enable='between(t,0.000,8.000)'"),
            "group_end should match 8.000: {}",
            plan.filter_complex
        );
        assert!(
            plan.inputs
                .windows(4)
                .any(|w| w == ["-ss", "3.500", "-t", "4.650"]),
            "expected c2 pre-roll -ss 3.500 -t 4.650 in inputs: {:?}",
            plan.inputs
        );
        assert!(
            plan.filter_complex
                .contains("enable='between(t,8.000,12.000)'"),
            "c3 overlay window should remain 8.000..12.000: {}",
            plan.filter_complex
        );
        // Image with playback_rate=2.0 uses rate=1.0 (PTS-STARTPTS, not /2.0000)
        assert!(
            !plan.filter_complex.contains("/2.0000"),
            "image clip should not apply playback_rate speed-up: {}",
            plan.filter_complex
        );

        // If A1 overlaps c1 (0..4) so c2's audio is ungrouped, c2's audio must skip video's 0.5s pre-roll
        p.media_pool.push(MediaAsset {
            id: "m_vo".into(),
            name: "vo.wav".into(),
            kind: MediaKind::Audio,
            role_hint: "voice".into(),
            path: "/tmp/vo.wav".into(),
            added_at: Utc::now(),
            intelligence: std::sync::Arc::new(MediaIntelligenceManifest::default()),
        });
        track_mut(&mut p, "a1").clips.push(Clip {
            id: "vo_1".into(),
            label: "VO".into(),
            start_sec: 0.0,
            duration_sec: 4.0,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Media {
                media_id: "m_vo".into(),
                ken_burns: false,
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        });
        let split_audio_plan = build_export_plan_with_options(
            &p,
            &req,
            Path::new("/tmp/out.mp4"),
            ExportPlanOptions::default(),
            &[],
        )
        .unwrap();
        assert!(
            split_audio_plan
                .filter_complex
                .contains("[1:a]atrim=start=0.500:duration=4.000,asetpts=PTS-STARTPTS"),
            "ungrouped pre-trimmed audio must skip video_src_pre: {}",
            split_audio_plan.filter_complex
        );

        // Live FFmpeg verification when ffmpeg & ffprobe are present
        let toolchain = MediaToolchain::from_env();
        let (Some(ffmpeg), Some(ffprobe)) = (&toolchain.ffmpeg_path, &toolchain.ffprobe_path)
        else {
            return;
        };
        let dir = std::env::temp_dir().join(format!("solaris_xfade_live_{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let src_vid = dir.join("src.mp4");
        let gen_out = Command::new(ffmpeg)
            .args([
                "-y",
                "-hide_banner",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc=size=160x120:rate=30:duration=10",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=10",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
                "-shortest",
            ])
            .arg(&src_vid)
            .output()
            .unwrap();
        assert!(gen_out.status.success(), "failed generating 10s test clip");

        // Test both source_in=4.0 (pre-roll from source) and source_in=0.0 (tpad+adelay)
        for (case_name, c2_src_in) in [("src_preroll", 4.0), ("tpad_adelay", 0.0)] {
            let mut lp = Project::new_default(case_name, AspectPreset::Landscape16x9);
            lp.canvas.width = 160;
            lp.canvas.height = 120;
            lp.media_pool.push(MediaAsset {
                id: "m1".into(),
                name: "src.mp4".into(),
                kind: MediaKind::Video,
                role_hint: "a_roll".into(),
                path: src_vid.to_string_lossy().to_string(),
                added_at: Utc::now(),
                intelligence: std::sync::Arc::new(MediaIntelligenceManifest {
                    analyzed: true,
                    duration_sec: 10.0,
                    has_audio: true,
                    ..Default::default()
                }),
            });
            track_mut(&mut lp, "v1").clips.push(Clip {
                id: "c1".into(),
                label: "C1".into(),
                start_sec: 0.0,
                duration_sec: 2.0,
                source_in_sec: 0.0,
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
            track_mut(&mut lp, "v1").clips.push(Clip {
                id: "c2".into(),
                label: "C2".into(),
                start_sec: 2.0,
                duration_sec: 2.0,
                source_in_sec: c2_src_in,
                transform: Transform2D::default(),
                audio: AudioSettings::default(),
                payload: ClipKind::Media {
                    media_id: "m1".into(),
                    ken_burns: false,
                },
                transition_in: Some(solaris_core_ir::TransitionSpec {
                    kind: TransitionKind::Crossfade,
                    duration_sec: 0.5,
                }),
                playback_rate: None,
                speed_ramp: None,
            });
            let out_mp4 = dir.join(format!("{case_name}.mp4"));
            let live_req = ExportRequest {
                format: ExportFormat::Mp4,
                quality: ExportQuality::Draft,
                target_lufs: -14.0,
                output_name: None,
            };
            execute_export_with_progress(
                &toolchain,
                &lp,
                &live_req,
                &out_mp4,
                ExportPlanOptions::default(),
                &toolchain.detect_capabilities().hw_encoders,
                |_| {},
            )
            .unwrap();
            let probe = Command::new(ffprobe)
                .args([
                    "-v",
                    "error",
                    "-show_entries",
                    "stream=codec_type,duration",
                    "-of",
                    "default=nw=1",
                ])
                .arg(&out_mp4)
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&probe.stdout);
            for line in stdout.lines() {
                if let Some(d_str) = line.strip_prefix("duration=") {
                    let dur: f64 = d_str.trim().parse().unwrap();
                    assert!(
                        (dur - 4.0).abs() <= 0.08,
                        "{case_name}: expected ~4.0s stream duration, got {dur} ({stdout})"
                    );
                }
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn speed_ramp_presets_quote_commas_and_render_exact_duration() {
        let u_default = build_video_setpts_expr(1.0, Some(SpeedRampPreset::Uniform), 6.0, None);
        assert_eq!(u_default, "setpts='PTS-STARTPTS'");
        let u_fast = build_video_setpts_expr(2.0, Some(SpeedRampPreset::Uniform), 6.0, Some(1.5));
        assert_eq!(u_fast, "setpts='(PTS-STARTPTS)/2.0000+1.500/TB'");

        for (ramp, expected_fn) in [
            (SpeedRampPreset::EaseIn, "log(1+1.076923*"),
            (SpeedRampPreset::EaseOut, "-log(1-0.518519*"),
            (SpeedRampPreset::Pulse, "atan((0.45*cos("),
        ] {
            let expr = build_video_setpts_expr(3.0, Some(ramp), 6.0, Some(1.5));
            assert!(
                expr.starts_with("setpts='") && expr.ends_with('\''),
                "{expr}"
            );
            assert!(
                expr.contains(expected_fn),
                "missing {expected_fn} in {expr}"
            );
            assert!(expr.contains("+1.500/TB'"), "missing start_sec in {expr}");
        }

        let toolchain = MediaToolchain::from_env();
        let (Some(ffmpeg), Some(ffprobe)) = (&toolchain.ffmpeg_path, &toolchain.ffprobe_path)
        else {
            return;
        };
        let dir = std::env::temp_dir().join(format!("solaris_ramp_live_{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let src_vid = dir.join("src6s.mp4");
        let gen_out = Command::new(ffmpeg)
            .args([
                "-y",
                "-hide_banner",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc=size=160x120:rate=30:duration=6",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=6",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
                "-shortest",
            ])
            .arg(&src_vid)
            .output()
            .unwrap();
        assert!(gen_out.status.success());

        for (name, ramp) in [
            ("ease_in", SpeedRampPreset::EaseIn),
            ("ease_out", SpeedRampPreset::EaseOut),
            ("pulse", SpeedRampPreset::Pulse),
        ] {
            let mut lp = Project::new_default(name, AspectPreset::Landscape16x9);
            lp.canvas.width = 160;
            lp.canvas.height = 120;
            lp.media_pool.push(MediaAsset {
                id: "m1".into(),
                name: "src6s.mp4".into(),
                kind: MediaKind::Video,
                role_hint: "a_roll".into(),
                path: src_vid.to_string_lossy().to_string(),
                added_at: Utc::now(),
                intelligence: std::sync::Arc::new(MediaIntelligenceManifest {
                    analyzed: true,
                    duration_sec: 6.0,
                    has_audio: true,
                    ..Default::default()
                }),
            });
            track_mut(&mut lp, "v1").clips.push(Clip {
                id: "c1".into(),
                label: "Ramped".into(),
                start_sec: 0.0,
                duration_sec: 2.0,
                source_in_sec: 0.0,
                transform: Transform2D::default(),
                audio: AudioSettings::default(),
                payload: ClipKind::Media {
                    media_id: "m1".into(),
                    ken_burns: false,
                },
                transition_in: None,
                playback_rate: Some(3.0),
                speed_ramp: Some(ramp),
            });
            let out_mp4 = dir.join(format!("{name}.mp4"));
            let req = ExportRequest {
                format: ExportFormat::Mp4,
                quality: ExportQuality::Draft,
                target_lufs: -14.0,
                output_name: None,
            };
            execute_export_with_progress(
                &toolchain,
                &lp,
                &req,
                &out_mp4,
                ExportPlanOptions::default(),
                &toolchain.detect_capabilities().hw_encoders,
                |_| {},
            )
            .unwrap();
            let probe = Command::new(ffprobe)
                .args([
                    "-v",
                    "error",
                    "-select_streams",
                    "v:0",
                    "-show_entries",
                    "stream=duration,nb_frames",
                    "-of",
                    "default=nw=1",
                ])
                .arg(&out_mp4)
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&probe.stdout);
            let dur: f64 = stdout
                .lines()
                .find_map(|l| l.strip_prefix("duration="))
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            assert!(
                (dur - 2.0).abs() <= 0.06,
                "{name}: expected ~2.000s output duration, got {dur} ({stdout})"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn voice_and_music_pretrim_scales_duration_by_playback_rate() {
        let mut p = seeded_project();
        // Voice: source_in=1.0, dur=2.0, rate=2.0 -> -ss 1.000 -t 4.000
        track_mut(&mut p, "a1").clips[0].source_in_sec = 1.0;
        track_mut(&mut p, "a1").clips[0].duration_sec = 2.0;
        track_mut(&mut p, "a1").clips[0].playback_rate = Some(2.0);
        // Music: source_in=0.5, dur=1.5, rate=0.5 -> -ss 0.500 -t 0.750
        track_mut(&mut p, "a2").clips[0].source_in_sec = 0.5;
        track_mut(&mut p, "a2").clips[0].duration_sec = 1.5;
        track_mut(&mut p, "a2").clips[0].playback_rate = Some(0.5);

        let req = ExportRequest {
            format: ExportFormat::Mp4,
            quality: ExportQuality::Draft,
            target_lufs: -14.0,
            output_name: None,
        };
        let plan = build_export_plan_with_options(
            &p,
            &req,
            Path::new("/tmp/out.mp4"),
            ExportPlanOptions::default(),
            &[],
        )
        .unwrap();
        assert!(
            plan.inputs
                .windows(4)
                .any(|w| w == ["-ss", "1.000", "-t", "4.000"]),
            "Voice pre-trim did not scale by rate: {:?}",
            plan.inputs
        );
        assert!(
            plan.inputs
                .windows(4)
                .any(|w| w == ["-ss", "0.500", "-t", "0.750"]),
            "Music pre-trim did not scale by rate: {:?}",
            plan.inputs
        );
        assert!(
            plan.filter_complex
                .contains("atrim=duration=4.000,asetpts=PTS-STARTPTS,atempo=2.0000")
        );
        assert!(
            plan.filter_complex
                .contains("atrim=duration=0.750,asetpts=PTS-STARTPTS,atempo=0.5000")
        );
    }

    #[test]
    fn audio_solo_on_b_roll_mutes_voice_aroll_and_music() {
        let mut p = seeded_project();
        std::sync::Arc::make_mut(&mut p.media_pool[0].intelligence).has_audio = true;
        p.media_pool.push(MediaAsset {
            id: "m_broll".into(),
            name: "broll.mp4".into(),
            kind: MediaKind::Video,
            role_hint: "b_roll".into(),
            path: "/tmp/broll.mp4".into(),
            added_at: Utc::now(),
            intelligence: std::sync::Arc::new(MediaIntelligenceManifest {
                has_audio: true,
                ..Default::default()
            }),
        });
        track_mut(&mut p, "v2").clips.push(Clip {
            id: "c_broll".into(),
            label: "B-Roll".into(),
            start_sec: 0.0,
            duration_sec: 3.0,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Media {
                media_id: "m_broll".into(),
                ken_burns: false,
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        });
        track_mut(&mut p, "v2").solo = true;

        let req = ExportRequest {
            format: ExportFormat::Mp4,
            quality: ExportQuality::Draft,
            target_lufs: -14.0,
            output_name: None,
        };
        let plan = build_export_plan_with_options(
            &p,
            &req,
            Path::new("/tmp/out.mp4"),
            ExportPlanOptions::default(),
            &[],
        )
        .unwrap();
        // Input 0 is A-Roll (muted in visual+audio), input 0 after skip is B-Roll (soloed)
        assert!(plan.filter_complex.contains("[0:a]"));
        assert!(!plan.inputs.iter().any(|a| a.contains("voice.wav")));
        assert!(!plan.inputs.iter().any(|a| a.contains("beat.wav")));
        assert!(!plan.inputs.iter().any(|a| a.contains("aroll.mp4")));
    }

    #[test]
    fn look_preset_applies_once_and_allows_vignette_grain_override() {
        let base_grade = ColorGrade {
            look_preset: Some("noir-contrast".into()),
            ..ColorGrade::default()
        };
        let (cb, eq) = build_color_grade_core_filters_from_effective(
            &resolve_effective_color_grade(&base_grade),
            None,
        );
        let mut filters = Vec::new();
        append_color_grade_filters(
            &mut filters,
            "[in]",
            "[out]",
            "once",
            &base_grade,
            None,
            false,
            None,
        );
        let joined = filters.join(";");
        assert!(joined.contains(&cb), "core colorbalance mismatch: {joined}");
        assert!(joined.contains(&eq), "core eq mismatch: {joined}");
        assert!(
            joined.contains("contrast=1.320:saturation=0.120"),
            "noir-contrast must apply once (not squared): {joined}"
        );
        assert!(
            joined.contains("exposure=exposure=-0.080"),
            "noir-contrast exposure must apply once (not doubled): {joined}"
        );
        // Default vignette=0.45 -> 0.2 + 0.45*0.65 = 0.4925 -> 0.493, grain=0.25 -> 6
        assert!(joined.contains("vignette=angle=0.493"), "{joined}");
        assert!(joined.contains("noise=alls=6:allf=t+u"), "{joined}");

        // Explicit > 0.001 overrides preset defaults, and NaN falls back to preset default
        let override_grade = ColorGrade {
            look_preset: Some("noir-contrast".into()),
            vignette: 0.8,
            grain: f64::NAN,
            ..ColorGrade::default()
        };
        let mut ov_filters = Vec::new();
        append_color_grade_filters(
            &mut ov_filters,
            "[in]",
            "[out]",
            "ov",
            &override_grade,
            None,
            false,
            None,
        );
        let ov_joined = ov_filters.join(";");
        // 0.2 + 0.8*0.65 = 0.720; grain NaN -> preset default 0.25 -> 6
        assert!(ov_joined.contains("vignette=angle=0.720"), "{ov_joined}");
        assert!(ov_joined.contains("noise=alls=6:allf=t+u"), "{ov_joined}");
    }

    #[test]
    fn xfade_group_after_audioless_clip_prepends_anullsrc_and_exports_cleanly_live() {
        let mut p = Project::new_default("ImageThenAudioXfade", AspectPreset::Landscape16x9);
        p.canvas.width = 320;
        p.canvas.height = 180;
        p.canvas.fps_num = 30;
        p.canvas.fps_den = 1;

        let tmp = std::env::temp_dir().join(format!("solaris_xfade_1f_{}", Uuid::new_v4()));
        std::fs::create_dir_all(&tmp).unwrap();
        let _guard = TempDirCleanup(tmp.clone());

        let img_path = tmp.join("c1.png");
        let v2_path = tmp.join("c2.mp4");
        let v3_path = tmp.join("c3.mp4");
        let out_path = tmp.join("out.mp4");

        p.media_pool.push(MediaAsset {
            id: "m_img".into(),
            name: "c1.png".into(),
            kind: MediaKind::Image,
            role_hint: "a_roll".into(),
            path: img_path.to_string_lossy().into_owned(),
            added_at: Utc::now(),
            intelligence: std::sync::Arc::new(MediaIntelligenceManifest::default()),
        });
        for (id, name, path) in [("m_v2", "c2.mp4", &v2_path), ("m_v3", "c3.mp4", &v3_path)] {
            p.media_pool.push(MediaAsset {
                id: id.into(),
                name: name.into(),
                kind: MediaKind::Video,
                role_hint: "a_roll".into(),
                path: path.to_string_lossy().into_owned(),
                added_at: Utc::now(),
                intelligence: std::sync::Arc::new(MediaIntelligenceManifest {
                    has_audio: true,
                    ..Default::default()
                }),
            });
        }

        let v1 = std::sync::Arc::make_mut(
            p.tracks
                .iter_mut()
                .find(|t| t.kind == TrackKind::ARoll)
                .unwrap(),
        );
        v1.clips.push(Clip {
            id: "c1".into(),
            label: "Still".into(),
            start_sec: 0.0,
            duration_sec: 2.0,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Media {
                media_id: "m_img".into(),
                ken_burns: false,
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        });
        v1.clips.push(Clip {
            id: "c2".into(),
            label: "Clip2".into(),
            start_sec: 2.0,
            duration_sec: 2.0,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Media {
                media_id: "m_v2".into(),
                ken_burns: false,
            },
            transition_in: Some(solaris_core_ir::TransitionSpec {
                kind: TransitionKind::Crossfade,
                duration_sec: 0.5,
            }),
            playback_rate: None,
            speed_ramp: None,
        });
        v1.clips.push(Clip {
            id: "c3".into(),
            label: "Clip3".into(),
            start_sec: 4.0,
            duration_sec: 2.0,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Media {
                media_id: "m_v3".into(),
                ken_burns: false,
            },
            transition_in: Some(solaris_core_ir::TransitionSpec {
                kind: TransitionKind::WipeRight,
                duration_sec: 0.5,
            }),
            playback_rate: None,
            speed_ramp: None,
        });

        let req = ExportRequest {
            format: ExportFormat::Mp4,
            quality: ExportQuality::Draft,
            target_lufs: -14.0,
            output_name: None,
        };
        let plan =
            build_export_plan_with_options(&p, &req, &out_path, ExportPlanOptions::default(), &[])
                .unwrap();
        assert!(
            plan.filter_complex
                .contains("anullsrc=r=48000:cl=stereo,atrim=duration=2.000"),
            "delayed acrossfade group must prepend anullsrc silence instead of adelay: {}",
            plan.filter_complex
        );
        assert!(
            plan.filter_complex.contains("concat=n=2:v=0:a=1"),
            "missing concat for delayed acrossfade group: {}",
            plan.filter_complex
        );
        assert!(
            !plan
                .filter_complex
                .contains("acrossfade=d=0.500:c1=tri:c2=tri,adelay="),
            "must not emit adelay directly after acrossfade: {}",
            plan.filter_complex
        );

        let tc = MediaToolchain::from_env();
        let (Some(ffmpeg), Some(ffprobe)) = (tc.ffmpeg_path.as_ref(), tc.ffprobe_path.as_ref())
        else {
            return;
        };

        assert!(
            Command::new(ffmpeg)
                .args([
                    "-y",
                    "-f",
                    "lavfi",
                    "-i",
                    "color=c=red:s=320x180:d=1",
                    "-frames:v",
                    "1",
                    img_path.to_string_lossy().as_ref(),
                ])
                .output()
                .unwrap()
                .status
                .success()
        );
        for (path, color, freq) in [(&v2_path, "green", 440), (&v3_path, "blue", 880)] {
            assert!(
                Command::new(ffmpeg)
                    .args([
                        "-y",
                        "-f",
                        "lavfi",
                        "-i",
                        &format!("color=c={color}:s=320x180:r=30:d=3"),
                        "-f",
                        "lavfi",
                        "-i",
                        &format!("sine=f={freq}:r=48000:d=3"),
                        "-c:v",
                        "libx264",
                        "-pix_fmt",
                        "yuv420p",
                        "-c:a",
                        "aac",
                        path.to_string_lossy().as_ref(),
                    ])
                    .output()
                    .unwrap()
                    .status
                    .success()
            );
        }

        let started = std::time::Instant::now();
        execute_export_with_progress(
            &tc,
            &p,
            &req,
            &out_path,
            ExportPlanOptions::default(),
            &tc.detect_capabilities().hw_encoders,
            |_| {},
        )
        .expect("live export must not deadlock");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "export took too long: {:?}",
            started.elapsed()
        );

        let probe = Command::new(ffprobe)
            .args([
                "-v",
                "error",
                "-show_entries",
                "stream=codec_type,duration",
                "-of",
                "csv=p=0",
                out_path.to_string_lossy().as_ref(),
            ])
            .output()
            .unwrap();
        assert!(probe.status.success());
        let stdout = String::from_utf8_lossy(&probe.stdout);
        let mut video_dur: Option<f64> = None;
        let mut audio_dur: Option<f64> = None;
        for line in stdout.lines() {
            let mut parts = line.split(',');
            if let (Some(kind), Some(dur_str)) = (parts.next(), parts.next())
                && let Ok(dur) = dur_str.trim().parse::<f64>()
            {
                match kind.trim() {
                    "video" => video_dur = Some(dur),
                    "audio" => audio_dur = Some(dur),
                    _ => {}
                }
            }
        }
        let v_dur = video_dur.expect("exported mp4 missing video stream");
        let a_dur = audio_dur.expect("exported mp4 missing audio stream");
        assert!(
            (v_dur - 6.0).abs() < 0.25,
            "expected ~6.0s video, got {v_dur}s"
        );
        assert!(
            (a_dur - 6.0).abs() < 0.25,
            "expected ~6.0s audio, got {a_dur}s"
        );
    }

    struct TempDirCleanup(PathBuf);
    impl Drop for TempDirCleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn export_duration_ignores_muted_overhang_and_normalizes_pts_before_trim() {
        let mut p = seeded_project();
        track_mut(&mut p, "v1").clips[0].source_in_sec = 1.5;
        track_mut(&mut p, "v1").clips[0].duration_sec = 3.0;
        // Muted A2 clip extending to 12.0s must not pad black [base0] past 3.0s
        track_mut(&mut p, "a2").muted = true;
        track_mut(&mut p, "a2").clips[0].duration_sec = 12.0;
        // Muted A1 clip extending to 10.0s also ignored
        track_mut(&mut p, "a1").muted = true;
        track_mut(&mut p, "a1").clips[0].duration_sec = 10.0;

        let req = ExportRequest {
            format: ExportFormat::Mp4,
            quality: ExportQuality::Draft,
            target_lufs: -14.0,
            output_name: None,
        };
        let plan = build_export_plan_with_options(
            &p,
            &req,
            Path::new("/tmp/out.mp4"),
            ExportPlanOptions::default(),
            &[],
        )
        .unwrap();
        assert!(
            plan.filter_complex.contains("d=3.000[base0]"),
            "muted tracks should not extend base0 duration: {}",
            plan.filter_complex
        );
        assert!(
            plan.inputs
                .windows(4)
                .any(|w| w == ["-ss", "1.500", "-t", "3.150"]),
            "expected +0.15s over-read on -ss/-t input: {:?}",
            plan.inputs
        );
        assert!(
            plan.filter_complex
                .contains("[0:v]setpts=PTS-STARTPTS,tpad=stop_duration=0.100:stop_mode=clone,trim=duration=3.000,"),
            "expected setpts+tpad before trim=duration: {}",
            plan.filter_complex
        );
    }

    #[test]
    fn export_trailing_frame_remains_non_black_when_source_video_is_slightly_short_live() {
        let toolchain = MediaToolchain::from_env();
        let Some(ffmpeg) = &toolchain.ffmpeg_path else {
            return;
        };

        let dir = std::env::temp_dir().join(format!("solaris_tail_frame_{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let _guard = TempDirCleanup(dir.clone());

        // Video stream slightly shorter (2.94s) than audio (3.05s), cut from 1.0s for 2.0s
        let src_vid = dir.join("short_tail.mp4");
        let gen_out = Command::new(ffmpeg)
            .args([
                "-y",
                "-hide_banner",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=blue:s=160x120:r=30:d=2.94",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:r=48000:d=3.05",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
            ])
            .arg(&src_vid)
            .output()
            .unwrap();
        assert!(gen_out.status.success());

        let mut p = Project::new_default("tail_frame", AspectPreset::Landscape16x9);
        p.canvas.width = 160;
        p.canvas.height = 120;
        p.media_pool.push(MediaAsset {
            id: "m1".into(),
            name: "short_tail.mp4".into(),
            kind: MediaKind::Video,
            role_hint: "a_roll".into(),
            path: src_vid.to_string_lossy().to_string(),
            added_at: Utc::now(),
            intelligence: std::sync::Arc::new(MediaIntelligenceManifest {
                analyzed: true,
                duration_sec: 3.0,
                has_audio: true,
                ..Default::default()
            }),
        });
        track_mut(&mut p, "v1").clips.push(Clip {
            id: "c1".into(),
            label: "Tail".into(),
            start_sec: 0.0,
            duration_sec: 2.0,
            source_in_sec: 1.0,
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

        let out_vid = dir.join("out.mp4");
        let req = ExportRequest {
            format: ExportFormat::Mp4,
            quality: ExportQuality::Draft,
            target_lufs: -14.0,
            output_name: None,
        };
        execute_export_with_progress(
            &toolchain,
            &p,
            &req,
            &out_vid,
            ExportPlanOptions::default(),
            &toolchain.detect_capabilities().hw_encoders,
            |_| {},
        )
        .unwrap();

        let raw_out = Command::new(ffmpeg)
            .args([
                "-v",
                "error",
                "-i",
                out_vid.to_string_lossy().as_ref(),
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgb24",
                "-",
            ])
            .output()
            .unwrap();
        assert!(raw_out.status.success());
        let frame_bytes = 160 * 120 * 3;
        let frame_count = raw_out.stdout.len() / frame_bytes;
        assert!(frame_count >= 55, "expected ~60 frames, got {frame_count}");
        let last_off = (frame_count - 1) * frame_bytes + (60 * 160 + 80) * 3;
        let last_rgb = &raw_out.stdout[last_off..last_off + 3];
        assert!(
            last_rgb[2] > 200 && last_rgb[0] < 30 && last_rgb[1] < 30,
            "expected non-black blue final frame, got {:?}",
            last_rgb
        );
    }

    #[test]
    fn two_separate_xfade_groups_on_one_track_emit_unique_pad_labels() {
        use solaris_core_ir::TransitionSpec;
        let mut p = Project::new_default("two_xfade_groups", AspectPreset::Landscape16x9);
        p.media_pool.push(MediaAsset {
            id: "m1".into(),
            name: "a.mp4".into(),
            kind: MediaKind::Video,
            role_hint: "a_roll".into(),
            path: "/tmp/a.mp4".into(),
            added_at: Utc::now(),
            intelligence: std::sync::Arc::new(MediaIntelligenceManifest {
                analyzed: true,
                duration_sec: 10.0,
                has_audio: false,
                ..Default::default()
            }),
        });

        let make_clip = |id: &str, start_sec: f64, trans: bool| Clip {
            id: id.into(),
            label: id.into(),
            start_sec,
            duration_sec: 2.0,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Media {
                media_id: "m1".into(),
                ken_burns: false,
            },
            transition_in: if trans {
                Some(TransitionSpec {
                    kind: TransitionKind::Crossfade,
                    duration_sec: 0.5,
                })
            } else {
                None
            },
            playback_rate: None,
            speed_ramp: None,
        };

        // Group 1: c1 (0..2) -> c2 (2..4) with xfade
        // Gap / hard cut to Group 2: c3 (5..7) -> c4 (7..9) with xfade
        let v1 = track_mut(&mut p, "v1");
        v1.clips.push(make_clip("c1", 0.0, false));
        v1.clips.push(make_clip("c2", 2.0, true));
        v1.clips.push(make_clip("c3", 5.0, false));
        v1.clips.push(make_clip("c4", 7.0, true));

        let req = ExportRequest {
            format: ExportFormat::Mp4,
            quality: ExportQuality::Draft,
            target_lufs: -14.0,
            output_name: None,
        };
        let plan = build_export_plan_with_options(
            &p,
            &req,
            Path::new("/tmp/out.mp4"),
            ExportPlanOptions::default(),
            &[],
        )
        .expect("export plan");

        // Extract every output pad label (trailing `[label]` at the end of each filtergraph segment)
        let mut output_pads = std::collections::HashSet::new();
        for seg in plan.filter_complex.split(';') {
            let trimmed = seg.trim();
            if let Some(open) = trimmed.rfind('[')
                && trimmed.ends_with(']')
            {
                let pad = &trimmed[open..];
                assert!(
                    output_pads.insert(pad.to_string()),
                    "duplicate filtergraph output pad label {pad} in:\n{}",
                    plan.filter_complex
                );
            }
        }
        assert!(
            plan.filter_complex.contains("[xf_0_") && plan.filter_complex.contains("[xf_2_"),
            "expected distinct group indices in xfade pads:\n{}",
            plan.filter_complex
        );
        assert!(
            plan.filter_complex.contains("[vxf_0_") && plan.filter_complex.contains("[vxf_2_"),
            "expected distinct group indices in vxf pads:\n{}",
            plan.filter_complex
        );
    }

    #[test]
    fn rotated_and_pip_offset_clips_in_xfade_group_normalize_to_canvas_dimensions() {
        use solaris_core_ir::TransitionSpec;
        let mut p = Project::new_default("rotated_xfade", AspectPreset::Vertical9x16);
        p.media_pool.push(MediaAsset {
            id: "m1".into(),
            name: "a.mp4".into(),
            kind: MediaKind::Video,
            role_hint: "b_roll".into(),
            path: "/tmp/a.mp4".into(),
            added_at: Utc::now(),
            intelligence: std::sync::Arc::new(MediaIntelligenceManifest {
                analyzed: true,
                duration_sec: 10.0,
                has_audio: false,
                ..Default::default()
            }),
        });

        let v2 = track_mut(&mut p, "v2");
        v2.clips.push(Clip {
            id: "c1".into(),
            label: "Rotated".into(),
            start_sec: 0.0,
            duration_sec: 2.0,
            source_in_sec: 0.0,
            transform: Transform2D {
                rotation_deg: 15.0,
                ..Transform2D::default()
            },
            audio: AudioSettings::default(),
            payload: ClipKind::Media {
                media_id: "m1".into(),
                ken_burns: false,
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        });
        v2.clips.push(Clip {
            id: "c2".into(),
            label: "PiP Offset".into(),
            start_sec: 2.0,
            duration_sec: 2.0,
            source_in_sec: 0.0,
            transform: Transform2D {
                scale: 0.5,
                x: 0.1,
                y: -0.1,
                ..Transform2D::default()
            },
            audio: AudioSettings::default(),
            payload: ClipKind::Media {
                media_id: "m1".into(),
                ken_burns: false,
            },
            transition_in: Some(TransitionSpec {
                kind: TransitionKind::Crossfade,
                duration_sec: 0.5,
            }),
            playback_rate: None,
            speed_ramp: None,
        });

        let req = ExportRequest {
            format: ExportFormat::Mp4,
            quality: ExportQuality::Draft,
            target_lufs: -14.0,
            output_name: None,
        };
        let plan = build_export_plan_with_options(
            &p,
            &req,
            Path::new("/tmp/out.mp4"),
            ExportPlanOptions::default(),
            &[],
        )
        .expect("export plan");

        // Both rotated and PiP-offset clips must be normalized to canvas 1080x1920 before xfade
        assert!(
            plan.filter_complex
                .contains("pad=max(iw\\,1080):max(ih\\,1920):(ow-iw)/2:(oh-ih)/2:color=black@0.0,crop=1080:1920:(iw-1080)/2:(ih-1920)/2"),
            "expected rotated clip canvas normalization in:\n{}",
            plan.filter_complex
        );
        // PiP offset x=0.1 -> ox=108, y=-0.1 -> oy=-192
        assert!(
            plan.filter_complex
                .contains("pad=max(iw\\,1080)+216:max(ih\\,1920)+384:(ow-iw)/2:(oh-ih)/2:color=black@0.0,crop=1080:1920:(iw-1080)/2-(108):(ih-1920)/2-(-192)"),
            "expected PiP offset preservation in xfade normalization:\n{}",
            plan.filter_complex
        );
        // Alpha format should be preserved across xfade for rotated/PiP clips
        assert!(
            plan.filter_complex.contains(",format=rgba,fps=30/1[vc1]")
                && plan.filter_complex.contains(",format=rgba,fps=30/1[vc2]"),
            "expected rgba xfade inputs for alpha-bearing group:\n{}",
            plan.filter_complex
        );
    }

    #[test]
    fn muting_a1_or_soloing_v1_preserves_v1_embedded_audio() {
        let build_project = |a1_muted: bool, v1_solo: bool| {
            let mut p = Project::new_default("v1_a1_audio", AspectPreset::Landscape16x9);
            p.media_pool.push(MediaAsset {
                id: "v_src".into(),
                name: "cam.mp4".into(),
                kind: MediaKind::Video,
                role_hint: "a_roll".into(),
                path: "/tmp/cam.mp4".into(),
                added_at: Utc::now(),
                intelligence: std::sync::Arc::new(MediaIntelligenceManifest {
                    analyzed: true,
                    duration_sec: 4.0,
                    has_audio: true,
                    ..Default::default()
                }),
            });
            p.media_pool.push(MediaAsset {
                id: "a_src".into(),
                name: "vo.wav".into(),
                kind: MediaKind::Audio,
                role_hint: "voice".into(),
                path: "/tmp/vo.wav".into(),
                added_at: Utc::now(),
                intelligence: std::sync::Arc::new(MediaIntelligenceManifest {
                    analyzed: true,
                    duration_sec: 4.0,
                    has_audio: true,
                    ..Default::default()
                }),
            });
            {
                let v1 = track_mut(&mut p, "v1");
                v1.solo = v1_solo;
                v1.clips.push(Clip {
                    id: "vc1".into(),
                    label: "Cam".into(),
                    start_sec: 0.0,
                    duration_sec: 4.0,
                    source_in_sec: 0.0,
                    transform: Transform2D::default(),
                    audio: AudioSettings::default(),
                    payload: ClipKind::Media {
                        media_id: "v_src".into(),
                        ken_burns: false,
                    },
                    transition_in: None,
                    playback_rate: None,
                    speed_ramp: None,
                });
            }
            {
                let a1 = track_mut(&mut p, "a1");
                a1.muted = a1_muted;
                a1.clips.push(Clip {
                    id: "ac1".into(),
                    label: "VO".into(),
                    start_sec: 0.0,
                    duration_sec: 4.0,
                    source_in_sec: 0.0,
                    transform: Transform2D::default(),
                    audio: AudioSettings::default(),
                    payload: ClipKind::Media {
                        media_id: "a_src".into(),
                        ken_burns: false,
                    },
                    transition_in: None,
                    playback_rate: None,
                    speed_ramp: None,
                });
            }
            p
        };

        let req = ExportRequest {
            format: ExportFormat::Mp4,
            quality: ExportQuality::Draft,
            target_lufs: -14.0,
            output_name: None,
        };

        // 1. Both unmuted, no solo: A1 is active and overlaps V1 -> V1 embedded audio ([0:a]) suppressed
        let active_a1 = build_export_plan_with_options(
            &build_project(false, false),
            &req,
            Path::new("/tmp/out.mp4"),
            ExportPlanOptions::default(),
            &[],
        )
        .expect("plan active a1");
        assert!(
            !active_a1.filter_complex.contains("[0:a]"),
            "expected V1 embedded audio to be suppressed when active A1 overlaps:\n{}",
            active_a1.filter_complex
        );
        assert!(
            active_a1.filter_complex.contains("[1:a]"),
            "expected A1 voice audio to be present when active:\n{}",
            active_a1.filter_complex
        );

        // 2. A1 muted: V1 embedded audio ([0:a]) MUST be preserved
        let muted_a1 = build_export_plan_with_options(
            &build_project(true, false),
            &req,
            Path::new("/tmp/out.mp4"),
            ExportPlanOptions::default(),
            &[],
        )
        .expect("plan muted a1");
        assert!(
            muted_a1.filter_complex.contains("[0:a]"),
            "expected V1 embedded audio when A1 is muted:\n{}",
            muted_a1.filter_complex
        );

        // 3. V1 soloed (A1 not soloed): V1 embedded audio ([0:a]) MUST be preserved
        let solo_v1 = build_export_plan_with_options(
            &build_project(false, true),
            &req,
            Path::new("/tmp/out.mp4"),
            ExportPlanOptions::default(),
            &[],
        )
        .expect("plan solo v1");
        assert!(
            solo_v1.filter_complex.contains("[0:a]"),
            "expected V1 embedded audio when V1 is soloed:\n{}",
            solo_v1.filter_complex
        );
    }

    #[test]
    fn concat_caption_lane_emits_one_input_and_one_overlay_filter_for_300_words() {
        let mut p = seeded_project();
        p.canvas.width = 1920;
        p.canvas.height = 1080;

        // Add 300 spoken words across T1 caption clips (180 seconds total)
        let mut words = Vec::with_capacity(300);
        for i in 0..300 {
            words.push(solaris_core_ir::CaptionWord {
                text: format!("w{i}"),
                start_sec: (i as f64) * 0.6,
                end_sec: ((i + 1) as f64) * 0.6,
            });
        }
        track_mut(&mut p, "t1").clips.push(Clip {
            id: "c_cap_300".into(),
            label: "300-word narration".into(),
            start_sec: 0.0,
            duration_sec: 180.0,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Caption {
                caption: solaris_core_ir::CaptionBlock {
                    words: std::sync::Arc::new(words),
                    preset: solaris_core_ir::CaptionPreset::Minimal,
                    font_family: "Sora".into(),
                    highlight_color: "#F7B733".into(),
                },
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        });

        let overlays = [OverlayImageSpec::concat(
            PathBuf::from("/tmp/caption_lane_1.ffconcat"),
            0.0,
            180.0,
        )];

        for (format, expected_fmt_flag, out_name) in [
            (ExportFormat::Mp4, ":format=auto", "/tmp/out.mp4"),
            (ExportFormat::MovProRes4444, ":format=rgb", "/tmp/out.mov"),
            (ExportFormat::WebmAlpha, ":format=rgb", "/tmp/out.webm"),
        ] {
            let req = ExportRequest {
                format,
                quality: ExportQuality::High,
                target_lufs: -14.0,
                output_name: None,
            };
            let plan = build_export_plan_with_options(
                &p,
                &req,
                Path::new(out_name),
                ExportPlanOptions {
                    overlay_sequence_dir: None,
                    overlay_images: &overlays,
                    resolved_lut_path: None,
                },
                &[],
            )
            .expect("concat plan must build");

            // Exactly 1 `-f concat -safe 0 -i` input for the 300-word caption track
            let concat_input_count = plan
                .inputs
                .windows(6)
                .filter(|w| {
                    w[0] == "-f"
                        && w[1] == "concat"
                        && w[2] == "-safe"
                        && w[3] == "0"
                        && w[4] == "-i"
                        && w[5] == "/tmp/caption_lane_1.ffconcat"
                })
                .count();
            assert_eq!(concat_input_count, 1, "format={format:?}");

            // Exactly 1 overlay filter node for the packed caption lane
            let ov_nodes = plan
                .filter_complex
                .matches("overlay=0:0:enable='between(t,0.000,180.000)':eof_action=pass")
                .count();
            assert_eq!(
                ov_nodes, 1,
                "expected 1 concat overlay node for format={format:?}, got:\n{}",
                plan.filter_complex
            );
            assert!(
                plan.filter_complex
                    .contains("setpts=PTS-STARTPTS+0.000/TB[vov_s0]"),
                "expected setpts shift on concat stream:\n{}",
                plan.filter_complex
            );
            assert!(
                plan.filter_complex.contains(&format!(
                    "overlay=0:0:enable='between(t,0.000,180.000)':eof_action=pass{expected_fmt_flag}[vov0]"
                )),
                "expected {expected_fmt_flag} for format={format:?}:\n{}",
                plan.filter_complex
            );
        }
    }
}
