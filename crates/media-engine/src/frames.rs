use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use flate2::Compression;
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use serde::{Deserialize, Serialize};
use solaris_core_ir::{
    Clip, ClipKind, ColorGrade, MediaAsset, MediaKind, Project, TrackKind, Transform2D,
};

use crate::error::MediaError;
use crate::export::{
    VideoTransformFilters, append_color_grade_filters,
    build_color_grade_core_filters_from_effective, ensure_even, escape_ffmpeg_filter_path,
    resolve_effective_color_grade, validate_local_media_path,
};
use crate::ffmpeg::MediaToolchain;

const MAX_FRAME_FFMPEG_CONCURRENCY: usize = 4;

fn frame_ffmpeg_worker_count(item_count: usize) -> usize {
    let available_parallelism = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    item_count
        .min(MAX_FRAME_FFMPEG_CONCURRENCY)
        .min(available_parallelism)
        .max(1)
}

fn run_bounded_indexed<T, E, F>(
    item_count: usize,
    fail_fast: bool,
    worker_fn: F,
) -> Vec<Option<Result<T, E>>>
where
    T: Send,
    E: Send,
    F: Fn(usize) -> Result<T, E> + Sync,
{
    if item_count == 0 {
        return Vec::new();
    }

    let worker_count = frame_ffmpeg_worker_count(item_count);
    if worker_count <= 1 {
        let mut results = Vec::with_capacity(item_count);
        for idx in 0..item_count {
            let res = worker_fn(idx);
            let is_err = res.is_err();
            results.push(Some(res));
            if fail_fast && is_err {
                results.resize_with(item_count, || None);
                break;
            }
        }
        return results;
    }

    let next_idx = AtomicUsize::new(0);
    let abort = AtomicBool::new(false);
    let results: Mutex<Vec<Option<Result<T, E>>>> =
        Mutex::new((0..item_count).map(|_| None).collect());

    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            let next_idx = &next_idx;
            let abort = &abort;
            let results = &results;
            let worker_fn = &worker_fn;
            scope.spawn(move || {
                loop {
                    if fail_fast && abort.load(Ordering::Acquire) {
                        break;
                    }
                    let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                    if idx >= item_count {
                        break;
                    }
                    let res = worker_fn(idx);
                    if fail_fast && res.is_err() {
                        abort.store(true, Ordering::Release);
                    }
                    if let Ok(mut guard) = results.lock() {
                        guard[idx] = Some(res);
                    }
                }
            });
        }
    });

    results
        .into_inner()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
struct TempDirGuard(PathBuf);

#[cfg(test)]
impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Debug, Clone, Default)]
pub struct CompositeFrameOptions<'a> {
    pub canvas_width: u32,
    pub canvas_height: u32,
    pub max_width: Option<u32>,
    pub transform: Option<&'a Transform2D>,
    pub grade: Option<&'a ColorGrade>,
    pub resolved_lut: Option<&'a Path>,
    pub overlay_pngs: &'a [PathBuf],
}

pub fn capture_frame_png(
    toolchain: &MediaToolchain,
    input: &Path,
    time_sec: f64,
    output_png: &Path,
    max_width: Option<u32>,
) -> Result<PathBuf, MediaError> {
    capture_graded_frame_png(
        toolchain, input, time_sec, output_png, max_width, None, None,
    )
}

pub fn build_grade_preview_vf(
    grade: Option<&ColorGrade>,
    resolved_lut: Option<&Path>,
    max_width: Option<u32>,
) -> Option<String> {
    let mut filters: Vec<String> = Vec::new();
    if let Some(w) = max_width.filter(|&w| w > 0) {
        let even_w = ensure_even(w);
        filters.push(format!("scale='min({even_w},iw)':-2"));
    }

    if let Some(g) = grade {
        let eff = resolve_effective_color_grade(g);
        let (cb, eq) = build_color_grade_core_filters_from_effective(&eff, None);
        filters.push(cb);
        filters.push(eq);

        let lut_intensity = if eff.lut_intensity.is_finite() {
            eff.lut_intensity.clamp(0.0, 1.0)
        } else {
            0.85
        };
        if let Some(lut_path) = resolved_lut
            && lut_intensity > 0.001
        {
            let escaped = escape_ffmpeg_filter_path(&lut_path.to_string_lossy());
            if lut_intensity >= 0.999 {
                filters.push(format!("lut3d=file={escaped}"));
            } else {
                let inv = 1.0 - lut_intensity;
                filters.push(format!(
                    "split=2[vf_lut_orig][vf_lut_in];[vf_lut_in]lut3d=file={escaped}[vf_lut_out];[vf_lut_orig][vf_lut_out]blend=all_expr='A*{inv:.3}+B*{lut_intensity:.3}'"
                ));
            }
        }
        if eff.vignette.is_finite() && eff.vignette > 0.001 {
            let angle = 0.2 + eff.vignette.clamp(0.0, 1.0) * 0.65;
            filters.push(format!("vignette=angle={angle:.3}"));
        }
        if eff.grain.is_finite() && eff.grain > 0.001 {
            let strength = (eff.grain.clamp(0.0, 1.0) * 24.0).clamp(1.0, 24.0);
            filters.push(format!("noise=alls={strength:.0}:allf=t+u"));
        }
    }

    if filters.is_empty() {
        None
    } else {
        Some(filters.join(","))
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ActiveVisualClipOptions {
    /// When `true`, validates `asset.path` via `validate_local_media_path`.
    pub validate_media_path: bool,
    /// When `true`, clamps video timestamps near EOF to `media_dur - 0.04`.
    pub clamp_to_media_eof: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct ResolvedVisualClip<'a> {
    pub clip: &'a Clip,
    pub asset: &'a MediaAsset,
    pub local_time_sec: f64,
}

pub fn has_any_visual_solo(project: &Project) -> bool {
    project
        .tracks
        .iter()
        .any(|t| matches!(t.kind, TrackKind::ARoll | TrackKind::BRoll) && t.solo)
}

pub fn resolve_active_visual_clip<'a>(
    project: &'a Project,
    time_sec: f64,
    options: ActiveVisualClipOptions,
) -> Result<Option<ResolvedVisualClip<'a>>, MediaError> {
    let media_map: std::collections::HashMap<&str, &MediaAsset> = project
        .media_pool
        .iter()
        .map(|m| (m.id.as_str(), m))
        .collect();
    let any_visual_solo = has_any_visual_solo(project);
    let resolve_match =
        |clip: &'a Clip, asset: &'a MediaAsset| -> Result<ResolvedVisualClip<'a>, MediaError> {
            if options.validate_media_path {
                validate_local_media_path(&asset.path)?;
            }
            let local_time_sec = if asset.kind == MediaKind::Image {
                0.0
            } else {
                let rate = clip
                    .playback_rate
                    .filter(|r| r.is_finite())
                    .unwrap_or(1.0)
                    .clamp(0.25, 4.0);
                let src_in = if clip.source_in_sec.is_finite() {
                    clip.source_in_sec.max(0.0)
                } else {
                    0.0
                };
                let raw_t = (src_in + (time_sec - clip.start_sec).max(0.0) * rate).max(0.0);
                if options.clamp_to_media_eof {
                    let media_dur = asset.intelligence.duration_sec;
                    if media_dur.is_finite() && media_dur > 0.05 {
                        raw_t.min((media_dur - 0.04).max(0.0))
                    } else {
                        raw_t
                    }
                } else {
                    raw_t
                }
            };
            Ok(ResolvedVisualClip {
                clip,
                asset,
                local_time_sec,
            })
        };

    // First pass: prefer half-open `[start_sec, start_sec + duration_sec)` so cut seams
    // resolve to the incoming clip rather than the outgoing clip.
    // Second pass: fall back to inclusive `time_sec == start_sec + duration_sec` only when
    // no clip starts at `time_sec` (e.g., querying the exact end of the timeline).
    let mut boundary_fallback: Option<(&'a Clip, &'a MediaAsset)> = None;
    for kind in [TrackKind::BRoll, TrackKind::ARoll] {
        if let Some(track) = project
            .tracks
            .iter()
            .find(|t| t.kind == kind && !t.muted && (!any_visual_solo || t.solo))
        {
            for clip in &track.clips {
                if clip.start_sec.is_finite()
                    && clip.duration_sec.is_finite()
                    && clip.duration_sec > 0.0
                    && time_sec >= clip.start_sec
                    && time_sec <= clip.start_sec + clip.duration_sec
                    && let ClipKind::Media { media_id, .. } = &clip.payload
                    && let Some(asset) = media_map.get(media_id.as_str()).copied()
                    && matches!(asset.kind, MediaKind::Video | MediaKind::Image)
                {
                    if time_sec < clip.start_sec + clip.duration_sec {
                        return Ok(Some(resolve_match(clip, asset)?));
                    }
                    if boundary_fallback.is_none() {
                        boundary_fallback = Some((clip, asset));
                    }
                }
            }
        }
    }
    if let Some((clip, asset)) = boundary_fallback {
        return Ok(Some(resolve_match(clip, asset)?));
    }
    Ok(None)
}

fn resolve_look_comparison_clip(
    project: &Project,
    time_sec: f64,
) -> Result<Option<(&MediaAsset, f64)>, MediaError> {
    Ok(resolve_active_visual_clip(
        project,
        time_sec,
        ActiveVisualClipOptions {
            validate_media_path: true,
            clamp_to_media_eof: false,
        },
    )?
    .map(|resolved| (resolved.asset, resolved.local_time_sec)))
}

fn build_look_comparison_filter_complex(
    active_grade: &ColorGrade,
    presets: &[String],
    tile_width: u32,
) -> String {
    let even_w = ensure_even(tile_width.max(160));
    let mut filters: Vec<String> = Vec::with_capacity(presets.len() + 2);

    if presets.len() == 1 {
        filters.push(format!(
            "[0:v]trim=end_frame=1,setpts=PTS-STARTPTS,scale='min({even_w},iw)':-2,format=rgb24[base]"
        ));
        let mut g = active_grade.clone();
        g.look_preset = Some(presets[0].clone());
        append_color_grade_filters(
            &mut filters,
            "[base]",
            "[out]",
            "look0",
            &g,
            None,
            false,
            None,
        );
        return filters.join(";");
    }

    let split_outs: String = (0..presets.len()).map(|i| format!("[b{i}]")).collect();
    filters.push(format!(
        "[0:v]trim=end_frame=1,setpts=PTS-STARTPTS,scale='min({even_w},iw)':-2,format=rgb24,split={}{split_outs}",
        presets.len()
    ));

    for (idx, preset_id) in presets.iter().enumerate() {
        let mut g = active_grade.clone();
        g.look_preset = Some(preset_id.clone());
        let in_tag = format!("[b{idx}]");
        let out_tag = format!("[t{idx}]");
        let prefix = format!("look{idx}");
        append_color_grade_filters(
            &mut filters,
            &in_tag,
            &out_tag,
            &prefix,
            &g,
            None,
            false,
            None,
        );
    }

    let concat_ins: String = (0..presets.len()).map(|i| format!("[t{i}]")).collect();
    filters.push(format!(
        "{concat_ins}concat=n={}:v=1:a=0,setpts=N/TB[out]",
        presets.len()
    ));
    filters.join(";")
}

fn split_png_stream(stream: &[u8]) -> Result<Vec<Vec<u8>>, MediaError> {
    let mut frames = Vec::new();
    let mut pos = 0usize;

    while pos < stream.len() {
        let frame_start = pos;
        if pos + 8 > stream.len() || stream[pos..pos + 8] != PNG_SIGNATURE {
            return Err(MediaError::ParseError(format!(
                "invalid PNG signature at byte offset {pos}"
            )));
        }
        pos += 8;

        let mut saw_ihdr = false;
        let mut saw_iend = false;
        while pos + 12 <= stream.len() {
            let chunk_len = u32::from_be_bytes([
                stream[pos],
                stream[pos + 1],
                stream[pos + 2],
                stream[pos + 3],
            ]) as usize;
            let chunk_type = &stream[pos + 4..pos + 8];
            let Some(next_pos) = pos
                .checked_add(8)
                .and_then(|p| p.checked_add(chunk_len))
                .and_then(|p| p.checked_add(4))
            else {
                return Err(MediaError::ParseError(
                    "PNG chunk length overflow in stream".to_string(),
                ));
            };
            if next_pos > stream.len() {
                return Err(MediaError::ParseError(
                    "truncated PNG chunk in stream".to_string(),
                ));
            }
            if !saw_ihdr {
                if chunk_type != b"IHDR" || chunk_len != 13 {
                    return Err(MediaError::ParseError(
                        "PNG frame in stream missing valid 13-byte IHDR chunk".to_string(),
                    ));
                }
                saw_ihdr = true;
            }
            pos = next_pos;
            if chunk_type == b"IEND" {
                if chunk_len != 0 {
                    return Err(MediaError::ParseError(
                        "invalid PNG IEND chunk length in stream".to_string(),
                    ));
                }
                saw_iend = true;
                break;
            }
        }

        if !saw_ihdr || !saw_iend {
            return Err(MediaError::ParseError(
                "truncated PNG frame in stream (missing IEND)".to_string(),
            ));
        }
        frames.push(stream[frame_start..pos].to_vec());
    }

    Ok(frames)
}

/// Renders a horizontal contact-sheet PNG comparing candidate look presets at `time_sec`
/// in memory using a single FFmpeg invocation and returns the encoded PNG bytes.
/// Degrades cleanly with `MediaError::ToolchainUnavailable` if FFmpeg is absent.
pub fn render_look_comparison_sheet_bytes(
    toolchain: &MediaToolchain,
    project: &Project,
    time_sec: f64,
    presets: &[String],
    tile_width: u32,
) -> Result<Vec<u8>, MediaError> {
    let ffmpeg = toolchain
        .ffmpeg_path
        .as_ref()
        .ok_or_else(|| MediaError::ToolchainUnavailable("ffmpeg not found".to_string()))?;

    if !time_sec.is_finite() || time_sec < 0.0 {
        return Err(MediaError::ParseError(
            "time_sec must be finite and >= 0".to_string(),
        ));
    }

    if presets.is_empty() {
        return Err(MediaError::ParseError(
            "render_look_comparison_sheet requires at least one preset".to_string(),
        ));
    }

    // Locate an active visual clip at `time_sec` on V2 or V1 (falling back to any visual clip)
    let selected = resolve_look_comparison_clip(project, time_sec)?;

    let tw = tile_width.max(160);
    let even_w = ensure_even(tw);
    let filter_complex = build_look_comparison_filter_complex(&project.active_grade, presets, tw);

    let mut cmd = Command::new(ffmpeg);
    cmd.args(["-hide_banner", "-v", "error"]);
    if let Some((asset, local_t)) = selected {
        cmd.arg("-ss")
            .arg(format!("{local_t:.3}"))
            .arg("-i")
            .arg(&asset.path);
    } else {
        // Generate a neutral SMPTE/color gradient fallback frame if no clip is at time_sec
        let even_h = ensure_even((even_w * 9) / 16);
        cmd.args([
            "-f",
            "lavfi",
            "-i",
            &format!("testsrc2=s={even_w}x{even_h}"),
        ]);
    }
    cmd.args([
        "-filter_complex",
        &filter_complex,
        "-map",
        "[out]",
        "-frames:v",
        &presets.len().to_string(),
        "-c:v",
        "png",
        "-f",
        "image2pipe",
        "pipe:1",
    ]);

    let out = cmd.output()?;
    if !out.status.success() {
        return Err(MediaError::ProcessFailed(format!(
            "ffmpeg look comparison render failed: {}",
            String::from_utf8_lossy(&out.stderr)
        )));
    }

    let png_frames = split_png_stream(&out.stdout).map_err(|e| {
        MediaError::ProcessFailed(format!("ffmpeg look comparison PNG stream invalid: {e}"))
    })?;
    if png_frames.len() != presets.len() {
        return Err(MediaError::ProcessFailed(format!(
            "ffmpeg look comparison emitted {} PNG frame(s), expected {}",
            png_frames.len(),
            presets.len()
        )));
    }

    let tiles: Vec<ReviewSheetTile> = presets
        .iter()
        .zip(png_frames)
        .map(|(preset_id, png_bytes)| ReviewSheetTile {
            label: preset_id.clone(),
            time_sec,
            png_bytes: Some(png_bytes),
        })
        .collect();

    let mut config = ReviewSheetConfig::for_mode(
        ReviewSheetMode::CutSeams,
        presets.len(),
        project.canvas.width,
        project.canvas.height,
    );
    config.columns = presets.len().clamp(1, 5);
    config.tile_width = tw;
    config.tile_height = 0;
    let (sheet_bytes, _, _) = compose_review_sheet_png(&tiles, &config)?;
    Ok(sheet_bytes)
}

/// Render a horizontal contact-sheet PNG comparing candidate look presets at `time_sec`.
/// Degrades cleanly with `MediaError::ToolchainUnavailable` if FFmpeg is absent.
pub fn render_look_comparison_sheet(
    toolchain: &MediaToolchain,
    project: &Project,
    time_sec: f64,
    presets: &[String],
    output_png: &Path,
    tile_width: u32,
) -> Result<PathBuf, MediaError> {
    let sheet_bytes =
        render_look_comparison_sheet_bytes(toolchain, project, time_sec, presets, tile_width)?;
    ensure_output_parent_dir(output_png)?;
    std::fs::write(output_png, sheet_bytes)?;
    Ok(output_png.to_path_buf())
}

fn ensure_output_parent_dir(output_png: &Path) -> Result<(), MediaError> {
    if let Some(parent) = output_png.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    Ok(())
}

fn resolve_scaled_canvas_dimensions(
    canvas_width: u32,
    canvas_height: u32,
    max_width: Option<u32>,
) -> (u32, u32) {
    let cw = ensure_even(if canvas_width >= 2 {
        canvas_width
    } else {
        1080
    });
    let ch = ensure_even(if canvas_height >= 2 {
        canvas_height
    } else {
        1920
    });
    if let Some(mw) = max_width.filter(|&w| w >= 2 && w < cw) {
        let target_w = ensure_even(mw);
        let scaled_h = ((ch as f64) * (target_w as f64 / cw as f64)).round() as u32;
        (target_w, ensure_even(scaled_h.max(2)))
    } else {
        (cw, ch)
    }
}

fn run_ffmpeg_png_capture(
    cmd: &mut Command,
    output_png: &Path,
    time_sec: Option<f64>,
) -> Result<(), MediaError> {
    let _ = std::fs::remove_file(output_png);
    let out = cmd.output()?;
    if !out.status.success() {
        return Err(MediaError::ProcessFailed(
            String::from_utf8_lossy(&out.stderr).to_string(),
        ));
    }

    let valid_png = output_png
        .metadata()
        .is_ok_and(|m| m.is_file() && m.len() > 0);
    if !valid_png {
        let msg = match time_sec {
            Some(ts) => format!(
                "ffmpeg exited 0 but failed to write non-empty PNG at '{}' (timestamp {ts:.3}s may exceed media duration)",
                output_png.display()
            ),
            None => format!(
                "ffmpeg exited 0 but failed to write non-empty PNG at '{}'",
                output_png.display()
            ),
        };
        return Err(MediaError::ProcessFailed(msg));
    }

    Ok(())
}

pub fn capture_graded_frame_png(
    toolchain: &MediaToolchain,
    input: &Path,
    time_sec: f64,
    output_png: &Path,
    max_width: Option<u32>,
    grade: Option<&ColorGrade>,
    resolved_lut: Option<&Path>,
) -> Result<PathBuf, MediaError> {
    let ffmpeg = toolchain
        .ffmpeg_path
        .as_ref()
        .ok_or_else(|| MediaError::ToolchainUnavailable("ffmpeg not found".to_string()))?;

    if !time_sec.is_finite() || time_sec < 0.0 {
        return Err(MediaError::ParseError(
            "time_sec must be finite and >= 0".to_string(),
        ));
    }
    if let Some(lp) = resolved_lut {
        validate_local_media_path(&lp.to_string_lossy())?;
    }
    ensure_output_parent_dir(output_png)?;

    let mut cmd = Command::new(ffmpeg);
    cmd.args(["-y", "-hide_banner", "-v", "error", "-ss"])
        .arg(format!("{time_sec:.3}"))
        .arg("-i")
        .arg(input);

    if let Some(g) = grade {
        let mut fc: Vec<String> = Vec::new();
        let mut cur = "[0:v]".to_string();
        if let Some(w) = max_width.filter(|&w| w > 0) {
            let even_w = ensure_even(w);
            fc.push(format!("{cur}scale='min({even_w},iw)':-2[vscaled]"));
            cur = "[vscaled]".to_string();
        }
        append_color_grade_filters(
            &mut fc,
            &cur,
            "[vout]",
            "preview",
            g,
            resolved_lut,
            false,
            None,
        );
        cmd.args(["-filter_complex", &fc.join(";"), "-map", "[vout]"]);
    } else if let Some(w) = max_width.filter(|&w| w > 0) {
        let even_w = ensure_even(w);
        cmd.args(["-vf", &format!("scale='min({even_w},iw)':-2")]);
    }

    cmd.args(["-frames:v", "1"]).arg(output_png);

    run_ffmpeg_png_capture(&mut cmd, output_png, Some(time_sec))?;

    Ok(output_png.to_path_buf())
}

pub fn capture_composited_frame_png(
    toolchain: &MediaToolchain,
    input: &Path,
    time_sec: f64,
    output_png: &Path,
    opts: &CompositeFrameOptions<'_>,
) -> Result<(PathBuf, u32, u32), MediaError> {
    let ffmpeg = toolchain
        .ffmpeg_path
        .as_ref()
        .ok_or_else(|| MediaError::ToolchainUnavailable("ffmpeg not found".to_string()))?;

    if !time_sec.is_finite() || time_sec < 0.0 {
        return Err(MediaError::ParseError(
            "time_sec must be finite and >= 0".to_string(),
        ));
    }
    if let Some(lp) = opts.resolved_lut {
        validate_local_media_path(&lp.to_string_lossy())?;
    }
    ensure_output_parent_dir(output_png)?;

    let (out_w, out_h) =
        resolve_scaled_canvas_dimensions(opts.canvas_width, opts.canvas_height, opts.max_width);

    let mut cmd = Command::new(ffmpeg);
    cmd.args(["-y", "-hide_banner", "-v", "error"]);
    if time_sec > 0.001 {
        cmd.arg("-ss").arg(format!("{time_sec:.3}"));
    }
    cmd.arg("-i").arg(input);

    let active_overlays: Vec<&PathBuf> = opts.overlay_pngs.iter().filter(|p| p.is_file()).collect();
    for ov in &active_overlays {
        cmd.arg("-i").arg(ov);
    }

    let filter_complex = build_composite_frame_filter_complex(
        out_w,
        out_h,
        opts.transform,
        opts.grade,
        opts.resolved_lut,
        active_overlays.len(),
    );

    cmd.args([
        "-filter_complex",
        &filter_complex,
        "-map",
        "[vfinal]",
        "-frames:v",
        "1",
    ])
    .arg(output_png);

    run_ffmpeg_png_capture(&mut cmd, output_png, Some(time_sec))?;

    let (png_w, png_h) = read_png_dimensions(output_png)?;
    Ok((output_png.to_path_buf(), png_w, png_h))
}

fn sanitize_ffmpeg_color(bg_hex: &str) -> String {
    let trimmed = bg_hex.trim();
    if let Some(hex) = trimmed.strip_prefix('#')
        && (hex.len() == 6 || hex.len() == 8)
        && hex.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return format!("0x{}", &hex[..6]);
    }
    "0x080404".to_string()
}

fn build_overlay_only_filter_complex(
    out_w: u32,
    out_h: u32,
    bg_hex: &str,
    overlay_count: usize,
) -> String {
    let bg = sanitize_ffmpeg_color(bg_hex);
    let mut filters: Vec<String> = vec![format!(
        "color=c={bg}:s={out_w}x{out_h}:d=1,format=rgb24[base]"
    )];
    let mut cur = "[base]".to_string();
    for idx in 0..overlay_count {
        let scaled_tag = format!("[ov_s{idx}]");
        let next_tag = format!("[vov{idx}]");
        filters.push(format!(
            "[{idx}:v]scale={out_w}:{out_h}:flags=lanczos,format=rgba{scaled_tag};{cur}{scaled_tag}overlay=0:0:eof_action=repeat:format=rgb{next_tag}"
        ));
        cur = next_tag;
    }
    filters.push(format!("{cur}null[vfinal]"));
    filters.join(";")
}

/// Composites one or more Chromium-rendered overlay PNGs onto a solid brand canvas
/// when a programmatic project has no underlying V1/V2 video/image clip at `time_sec`.
pub fn capture_overlay_only_frame_png(
    toolchain: &MediaToolchain,
    output_png: &Path,
    canvas_width: u32,
    canvas_height: u32,
    max_width: Option<u32>,
    bg_hex: &str,
    overlay_pngs: &[PathBuf],
) -> Result<(PathBuf, u32, u32), MediaError> {
    let active_overlays: Vec<&PathBuf> = overlay_pngs.iter().filter(|p| p.is_file()).collect();
    if active_overlays.is_empty() {
        return Err(MediaError::ProcessFailed(
            "no rendered overlay PNGs available to composite".to_string(),
        ));
    }
    ensure_output_parent_dir(output_png)?;

    let Some(ffmpeg) = toolchain.ffmpeg_path.as_ref() else {
        // Graceful fallback if FFmpeg is unavailable: copy top-most overlay PNG directly (e.g. T1 over G1)
        let top_overlay = active_overlays.last().copied().ok_or_else(|| {
            MediaError::ProcessFailed("no rendered overlay PNGs available to composite".to_string())
        })?;
        std::fs::copy(top_overlay, output_png)?;
        let (png_w, png_h) = read_png_dimensions(output_png)?;
        return Ok((output_png.to_path_buf(), png_w, png_h));
    };

    let (out_w, out_h) = resolve_scaled_canvas_dimensions(canvas_width, canvas_height, max_width);

    let mut cmd = Command::new(ffmpeg);
    cmd.args(["-y", "-hide_banner", "-v", "error"]);
    for ov in &active_overlays {
        cmd.arg("-i").arg(ov);
    }

    let fc = build_overlay_only_filter_complex(out_w, out_h, bg_hex, active_overlays.len());

    cmd.args(["-filter_complex", &fc, "-map", "[vfinal]", "-frames:v", "1"])
        .arg(output_png);

    run_ffmpeg_png_capture(&mut cmd, output_png, None)?;

    let (png_w, png_h) = read_png_dimensions(output_png)?;
    Ok((output_png.to_path_buf(), png_w, png_h))
}

fn build_composite_frame_filter_complex(
    out_w: u32,
    out_h: u32,
    transform: Option<&Transform2D>,
    grade: Option<&ColorGrade>,
    resolved_lut: Option<&Path>,
    overlay_count: usize,
) -> String {
    let t = transform.cloned().unwrap_or_default();
    let tf = VideoTransformFilters::from_transform(&t, out_w, out_h);
    let is_full_frame_opaque = tf.is_full_frame_opaque();
    let scale_crop_or_pad = tf.scale_crop_or_pad;
    let overlay_ox = tf.overlay_ox;
    let overlay_oy = tf.overlay_oy;
    let rotation_suffix = tf.rotation_suffix;
    let opacity_suffix = tf.opacity_suffix;

    let pos_x = if overlay_ox == 0 {
        "(W-w)/2".to_string()
    } else {
        format!("(W-w)/2+({overlay_ox})")
    };
    let pos_y = if overlay_oy == 0 {
        "(H-h)/2".to_string()
    } else {
        format!("(H-h)/2+({overlay_oy})")
    };

    let mut filters: Vec<String> = Vec::new();
    let mut cur = if is_full_frame_opaque {
        filters.push(format!(
            "[0:v]setpts=PTS-STARTPTS,{scale_crop_or_pad},format=rgb24[vclip]"
        ));
        "[vclip]".to_string()
    } else {
        filters.push(format!(
            "color=c=black:s={out_w}x{out_h}:d=1,format=rgb24[base]"
        ));
        filters.push(format!(
            "[0:v]setpts=PTS-STARTPTS,{scale_crop_or_pad}{rotation_suffix}{opacity_suffix}[vclip]"
        ));
        filters.push(format!(
            "[base][vclip]overlay={pos_x}:{pos_y}:eof_action=pass:format=rgb[vcomp]"
        ));
        "[vcomp]".to_string()
    };
    if let Some(g) = grade {
        append_color_grade_filters(
            &mut filters,
            &cur,
            "[vgraded]",
            "qa",
            g,
            resolved_lut,
            false,
            None,
        );
        cur = "[vgraded]".to_string();
    }

    for idx in 0..overlay_count {
        let in_idx = idx + 1;
        let scaled_tag = format!("[ov_s{idx}]");
        let next_tag = format!("[vov{idx}]");
        filters.push(format!(
            "[{in_idx}:v]setpts=PTS-STARTPTS,scale={out_w}:{out_h}:flags=lanczos,format=rgba{scaled_tag};{cur}{scaled_tag}overlay=0:0:eof_action=repeat:format=rgb{next_tag}"
        ));
        cur = next_tag;
    }

    filters.push(format!("{cur}null[vfinal]"));
    filters.join(";")
}

fn read_png_dimensions_from_bytes(png_bytes: &[u8]) -> Result<(u32, u32), MediaError> {
    if png_bytes.len() < 24 || png_bytes[..8] != PNG_SIGNATURE {
        return Err(MediaError::ParseError(
            "invalid PNG signature or truncated header".to_string(),
        ));
    }
    let ihdr_len = u32::from_be_bytes([png_bytes[8], png_bytes[9], png_bytes[10], png_bytes[11]]);
    if ihdr_len != 13 || &png_bytes[12..16] != b"IHDR" {
        return Err(MediaError::ParseError(
            "PNG missing valid 13-byte IHDR chunk".to_string(),
        ));
    }
    let w = u32::from_be_bytes([png_bytes[16], png_bytes[17], png_bytes[18], png_bytes[19]]);
    let h = u32::from_be_bytes([png_bytes[20], png_bytes[21], png_bytes[22], png_bytes[23]]);
    if w == 0 || h == 0 || w > MAX_PNG_DIM || h > MAX_PNG_DIM {
        return Err(MediaError::ParseError(format!(
            "PNG has invalid dimensions {w}x{h}"
        )));
    }
    Ok((w, h))
}

fn read_png_dimensions(path: &Path) -> Result<(u32, u32), MediaError> {
    let mut file = std::fs::File::open(path)?;
    let mut header = [0u8; 24];
    file.read_exact(&mut header).map_err(|e| {
        MediaError::ParseError(format!(
            "failed to read PNG header from '{}': {e}",
            path.display()
        ))
    })?;
    read_png_dimensions_from_bytes(&header).map_err(|e| {
        MediaError::ParseError(format!("invalid PNG header in '{}': {e}", path.display()))
    })
}

pub fn extract_keyframes_png(
    toolchain: &MediaToolchain,
    input: &Path,
    timestamps_sec: &[f64],
    out_dir: &Path,
    max_width: u32,
) -> Result<Vec<(f64, PathBuf)>, MediaError> {
    if !out_dir.as_os_str().is_empty() {
        std::fs::create_dir_all(out_dir)?;
    }
    let slice = &timestamps_sec[..timestamps_sec.len().min(8)];
    if slice.is_empty() {
        return Ok(Vec::new());
    }
    let max_width_opt = (max_width > 0).then_some(max_width);
    let slot_results = run_bounded_indexed(slice.len(), false, |idx| {
        let ts = slice[idx];
        let clamped = if ts.is_finite() { ts.max(0.0) } else { 0.0 };
        let path = out_dir.join(format!("kf_{idx:02}.png"));
        match capture_frame_png(toolchain, input, clamped, &path, max_width_opt) {
            Ok(written) => Ok((clamped, written)),
            Err(err) => {
                tracing::debug!(
                    time_sec = clamped,
                    error = %err,
                    "skipping keyframe timestamp that failed capture"
                );
                let _ = std::fs::remove_file(&path);
                Err(err)
            }
        }
    });

    let mut results = Vec::with_capacity(slice.len());
    let mut last_err: Option<MediaError> = None;
    for slot in slot_results {
        match slot {
            Some(Ok(pair)) => results.push(pair),
            Some(Err(err)) => last_err = Some(err),
            None => {}
        }
    }
    if results.is_empty() {
        return Err(last_err.unwrap_or_else(|| {
            MediaError::ProcessFailed("no keyframes could be extracted".to_string())
        }));
    }
    Ok(results)
}

// ---------------------------------------------------------------------------
// Pure-Rust PNG RGBA8 Codec & Multi-Mode Visual Review Contact Sheets (F4/F5)
// ---------------------------------------------------------------------------

const PNG_SIGNATURE: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];
const MAX_PNG_DIM: u32 = 16_384;
const SHEET_LABEL_HEIGHT: u32 = 26;
const SHEET_PADDING: u32 = 4;
const SHEET_BG_RGBA: [u8; 4] = [26, 26, 26, 255];

pub const REVIEW_SEAM_OFFSETS: [f64; 5] = [-0.2, -0.1, 0.0, 0.1, 0.2];
pub const REVIEW_SHEET_BEAT_WIDTH: u32 = 480;
pub const REVIEW_SHEET_SEAM_WIDTH: u32 = 384;
pub const REVIEW_SHEET_PHONE_WIDTH: u32 = 360;
pub const REVIEW_SHEET_PAGE_SIZE: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewSheetMode {
    CutSeams,
    Beats,
    Phone360,
}

impl ReviewSheetMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CutSeams => "cut_seams",
            Self::Beats => "beats",
            Self::Phone360 => "phone_360",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ReviewSheetTile {
    pub label: String,
    pub time_sec: f64,
    pub png_bytes: Option<Vec<u8>>,
}

#[derive(Debug, Clone)]
pub struct DecodedReviewSheetTile {
    pub label: String,
    pub time_sec: f64,
    pub rgba: Option<(u32, u32, Vec<u8>)>,
}

#[derive(Debug, Clone)]
pub struct ReviewSheetConfig {
    pub mode: ReviewSheetMode,
    pub columns: usize,
    pub tile_width: u32,
    pub tile_height: u32,
    pub padding: u32,
    pub bg_rgba: [u8; 4],
}

impl ReviewSheetConfig {
    pub fn for_mode(
        mode: ReviewSheetMode,
        tile_count: usize,
        canvas_width: u32,
        canvas_height: u32,
    ) -> Self {
        let cw = canvas_width.max(2) as f64;
        let ch = canvas_height.max(2) as f64;
        let tile_width = match mode {
            ReviewSheetMode::CutSeams => REVIEW_SHEET_SEAM_WIDTH,
            ReviewSheetMode::Beats => REVIEW_SHEET_BEAT_WIDTH,
            ReviewSheetMode::Phone360 => REVIEW_SHEET_PHONE_WIDTH,
        };
        let tile_height = ((ch * (tile_width as f64 / cw)).round() as u32).max(2);
        let columns = match mode {
            ReviewSheetMode::CutSeams => tile_count.clamp(1, 5),
            ReviewSheetMode::Beats => match tile_count {
                0..=3 => tile_count.max(1),
                4..=9 => 3,
                _ => 4,
            },
            ReviewSheetMode::Phone360 => tile_count.clamp(1, 4),
        };
        Self {
            mode,
            columns,
            tile_width,
            tile_height,
            padding: SHEET_PADDING,
            bg_rgba: SHEET_BG_RGBA,
        }
    }
}

fn paeth_predictor(a: u8, b: u8, c: u8) -> u8 {
    let a_i = i32::from(a);
    let b_i = i32::from(b);
    let c_i = i32::from(c);
    let p = a_i + b_i - c_i;
    let pa = (p - a_i).abs();
    let pb = (p - b_i).abs();
    let pc = (p - c_i).abs();
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

const CRC32_IEEE_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut crc = i as u32;
        let mut bit = 0;
        while bit < 8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
};

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFF_u32;
    for &byte in data {
        let idx = ((crc ^ u32::from(byte)) & 0xFF) as usize;
        crc = (crc >> 8) ^ CRC32_IEEE_TABLE[idx];
    }
    !crc
}

fn push_png_chunk(out: &mut Vec<u8>, chunk_type: &[u8; 4], data: &[u8]) {
    let len = data.len() as u32;
    out.extend_from_slice(&len.to_be_bytes());
    let crc_start = out.len();
    out.extend_from_slice(chunk_type);
    out.extend_from_slice(data);
    let crc = crc32_ieee(&out[crc_start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

/// Decodes an 8-bit non-interlaced PNG byte buffer into tightly packed RGBA8 pixels.
pub fn decode_png_rgba(png_bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), MediaError> {
    if png_bytes.len() < 33 || png_bytes[..8] != PNG_SIGNATURE {
        return Err(MediaError::ParseError(
            "invalid PNG signature or truncated header".to_string(),
        ));
    }

    let mut pos = 8usize;
    let mut width = 0u32;
    let mut height = 0u32;
    let mut color_type = 0u8;
    let mut got_ihdr = false;
    let mut palette: Vec<[u8; 4]> = Vec::new();
    let mut idat = Vec::new();

    while pos + 12 <= png_bytes.len() {
        let chunk_len = u32::from_be_bytes([
            png_bytes[pos],
            png_bytes[pos + 1],
            png_bytes[pos + 2],
            png_bytes[pos + 3],
        ]) as usize;
        let chunk_type = &png_bytes[pos + 4..pos + 8];
        let data_start = pos + 8;
        let Some(data_end) = data_start.checked_add(chunk_len) else {
            return Err(MediaError::ParseError(
                "PNG chunk length overflow".to_string(),
            ));
        };
        let Some(next_pos) = data_end.checked_add(4) else {
            return Err(MediaError::ParseError("PNG chunk CRC overflow".to_string()));
        };
        if next_pos > png_bytes.len() {
            return Err(MediaError::ParseError("truncated PNG chunk".to_string()));
        }
        let data = &png_bytes[data_start..data_end];

        match chunk_type {
            b"IHDR" => {
                if data.len() != 13 {
                    return Err(MediaError::ParseError(
                        "invalid PNG IHDR length".to_string(),
                    ));
                }
                width = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
                height = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
                let bit_depth = data[8];
                color_type = data[9];
                let compression = data[10];
                let filter = data[11];
                let interlace = data[12];
                if width == 0 || height == 0 || width > MAX_PNG_DIM || height > MAX_PNG_DIM {
                    return Err(MediaError::ParseError(format!(
                        "unsupported PNG dimensions {width}x{height}"
                    )));
                }
                if bit_depth != 8 || compression != 0 || filter != 0 || interlace != 0 {
                    return Err(MediaError::ParseError(format!(
                        "unsupported PNG format (depth={bit_depth}, comp={compression}, filter={filter}, interlace={interlace})"
                    )));
                }
                if !matches!(color_type, 0 | 2 | 3 | 4 | 6) {
                    return Err(MediaError::ParseError(format!(
                        "unsupported PNG color type {color_type}"
                    )));
                }
                got_ihdr = true;
            }
            b"PLTE" => {
                if !data.len().is_multiple_of(3) {
                    return Err(MediaError::ParseError(
                        "invalid PNG PLTE length".to_string(),
                    ));
                }
                palette = data
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .map(|c| [c[0], c[1], c[2], 255])
                    .collect();
            }
            b"tRNS" => {
                if color_type == 3 {
                    for (idx, &alpha) in data.iter().enumerate() {
                        if let Some(entry) = palette.get_mut(idx) {
                            entry[3] = alpha;
                        }
                    }
                }
            }
            b"IDAT" => idat.extend_from_slice(data),
            b"IEND" => break,
            _ => {}
        }
        pos = next_pos;
    }

    if !got_ihdr || idat.is_empty() {
        return Err(MediaError::ParseError(
            "PNG missing IHDR or IDAT chunks".to_string(),
        ));
    }

    let bpp: usize = match color_type {
        0 | 3 => 1,
        2 => 3,
        4 => 2,
        6 => 4,
        _ => unreachable!(),
    };
    let stride = (width as usize) * bpp;
    let expected_raw = (height as usize)
        .checked_mul(stride + 1)
        .ok_or_else(|| MediaError::ParseError("PNG image buffer size overflow".to_string()))?;

    let mut raw = Vec::with_capacity(expected_raw);
    ZlibDecoder::new(idat.as_slice())
        .read_to_end(&mut raw)
        .map_err(|e| MediaError::ParseError(format!("PNG zlib inflate failed: {e}")))?;
    if raw.len() < expected_raw {
        return Err(MediaError::ParseError(format!(
            "PNG decompressed data truncated: expected {expected_raw}, got {}",
            raw.len()
        )));
    }

    let mut prev_scanline = vec![0u8; stride];
    let mut cur_scanline = vec![0u8; stride];
    let mut rgba = Vec::with_capacity((width as usize) * (height as usize) * 4);

    for row in 0..(height as usize) {
        let row_start = row * (stride + 1);
        let filter_type = raw[row_start];
        let src = &raw[row_start + 1..row_start + 1 + stride];

        match filter_type {
            0 => cur_scanline.copy_from_slice(src),
            1 => {
                for i in 0..stride {
                    let a = if i >= bpp { cur_scanline[i - bpp] } else { 0 };
                    cur_scanline[i] = src[i].wrapping_add(a);
                }
            }
            2 => {
                for i in 0..stride {
                    cur_scanline[i] = src[i].wrapping_add(prev_scanline[i]);
                }
            }
            3 => {
                for i in 0..stride {
                    let a = if i >= bpp {
                        u16::from(cur_scanline[i - bpp])
                    } else {
                        0
                    };
                    let b = u16::from(prev_scanline[i]);
                    cur_scanline[i] = src[i].wrapping_add(((a + b) / 2) as u8);
                }
            }
            4 => {
                for i in 0..stride {
                    let a = if i >= bpp { cur_scanline[i - bpp] } else { 0 };
                    let b = prev_scanline[i];
                    let c = if i >= bpp { prev_scanline[i - bpp] } else { 0 };
                    cur_scanline[i] = src[i].wrapping_add(paeth_predictor(a, b, c));
                }
            }
            other => {
                return Err(MediaError::ParseError(format!(
                    "unsupported PNG scanline filter {other}"
                )));
            }
        }

        match color_type {
            0 => {
                for &g in &cur_scanline {
                    rgba.extend_from_slice(&[g, g, g, 255]);
                }
            }
            2 => {
                for px in cur_scanline.as_chunks::<3>().0 {
                    rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
                }
            }
            3 => {
                for &idx in &cur_scanline {
                    let col = palette
                        .get(usize::from(idx))
                        .copied()
                        .unwrap_or([0, 0, 0, 255]);
                    rgba.extend_from_slice(&col);
                }
            }
            4 => {
                for px in cur_scanline.as_chunks::<2>().0 {
                    rgba.extend_from_slice(&[px[0], px[0], px[0], px[1]]);
                }
            }
            6 => rgba.extend_from_slice(&cur_scanline),
            _ => unreachable!(),
        }

        std::mem::swap(&mut prev_scanline, &mut cur_scanline);
    }

    Ok((width, height, rgba))
}

/// Encodes tightly packed RGBA8 pixels (`width * height * 4` bytes) into a PNG byte buffer.
pub fn encode_png_rgba(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, MediaError> {
    if width == 0 || height == 0 || width > MAX_PNG_DIM || height > MAX_PNG_DIM {
        return Err(MediaError::ParseError(format!(
            "invalid PNG encode dimensions {width}x{height}"
        )));
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|p| p.checked_mul(4))
        .ok_or_else(|| MediaError::ParseError("PNG RGBA buffer size overflow".to_string()))?;
    if rgba.len() != expected {
        return Err(MediaError::ParseError(format!(
            "RGBA buffer length mismatch: expected {expected}, got {}",
            rgba.len()
        )));
    }

    let stride = (width as usize) * 4;
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
    let mut filtered_row = vec![0u8; stride + 1];
    filtered_row[0] = 1; // Sub filter

    for row in 0..(height as usize) {
        let src = &rgba[row * stride..(row + 1) * stride];
        for i in 0..stride {
            let left = if i >= 4 { src[i - 4] } else { 0 };
            filtered_row[i + 1] = src[i].wrapping_sub(left);
        }
        std::io::Write::write_all(&mut encoder, &filtered_row)
            .map_err(|e| MediaError::ProcessFailed(format!("PNG zlib encode failed: {e}")))?;
    }
    let compressed = encoder
        .finish()
        .map_err(|e| MediaError::ProcessFailed(format!("PNG zlib finalize failed: {e}")))?;

    let mut out = Vec::with_capacity(64 + compressed.len());
    out.extend_from_slice(&PNG_SIGNATURE);

    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8; // bit depth
    ihdr[9] = 6; // RGBA
    push_png_chunk(&mut out, b"IHDR", &ihdr);
    push_png_chunk(&mut out, b"IDAT", &compressed);
    push_png_chunk(&mut out, b"IEND", &[]);
    Ok(out)
}

/// Resizes an RGBA8 pixel buffer using area-averaging when downscaling and bilinear
/// interpolation when upscaling. Returns an empty `Vec` if any dimension is zero, `src` is
/// truncated, or the output buffer size overflows or cannot be allocated.
pub fn resize_rgba_area_bilinear(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
) -> Vec<u8> {
    let Some(required) = (src_w as usize)
        .checked_mul(src_h as usize)
        .and_then(|p| p.checked_mul(4))
    else {
        return Vec::new();
    };
    let Some(dst_required) = (dst_w as usize)
        .checked_mul(dst_h as usize)
        .and_then(|p| p.checked_mul(4))
    else {
        return Vec::new();
    };
    if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 || src.len() < required {
        return Vec::new();
    }
    if src_w == dst_w && src_h == dst_h {
        return src[..required].to_vec();
    }
    let sw = src_w as usize;
    let sh = src_h as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;
    let mut out = Vec::new();
    if out.try_reserve_exact(dst_required).is_err() {
        return Vec::new();
    }
    out.resize(dst_required, 0);

    if dw <= sw && dh <= sh {
        // Box/area average downscaler for sharp text & thumbnails
        let scale_x = sw as f64 / dw as f64;
        let scale_y = sh as f64 / dh as f64;
        for dy in 0..dh {
            let sy0 = (dy as f64 * scale_y).floor() as usize;
            let sy1 = (((dy + 1) as f64 * scale_y).ceil() as usize).clamp(sy0 + 1, sh);
            for dx in 0..dw {
                let sx0 = (dx as f64 * scale_x).floor() as usize;
                let sx1 = (((dx + 1) as f64 * scale_x).ceil() as usize).clamp(sx0 + 1, sw);
                let mut r_sum = 0u64;
                let mut g_sum = 0u64;
                let mut b_sum = 0u64;
                let mut a_sum = 0u64;
                let count = ((sx1 - sx0) * (sy1 - sy0)) as u64;
                for sy in sy0..sy1 {
                    let row_off = sy * sw * 4;
                    for sx in sx0..sx1 {
                        let idx = row_off + sx * 4;
                        r_sum += u64::from(src[idx]);
                        g_sum += u64::from(src[idx + 1]);
                        b_sum += u64::from(src[idx + 2]);
                        a_sum += u64::from(src[idx + 3]);
                    }
                }
                let dst_idx = (dy * dw + dx) * 4;
                out[dst_idx] = (r_sum / count) as u8;
                out[dst_idx + 1] = (g_sum / count) as u8;
                out[dst_idx + 2] = (b_sum / count) as u8;
                out[dst_idx + 3] = (a_sum / count) as u8;
            }
        }
        return out;
    }

    // Bilinear fallback when upscaling either dimension
    for dy in 0..dh {
        let fy = if dh > 1 {
            (dy as f64) * ((sh - 1) as f64) / ((dh - 1) as f64)
        } else {
            0.0
        };
        let y0 = (fy.floor() as usize).min(sh - 1);
        let y1 = (y0 + 1).min(sh - 1);
        let wy = fy - y0 as f64;
        for dx in 0..dw {
            let fx = if dw > 1 {
                (dx as f64) * ((sw - 1) as f64) / ((dw - 1) as f64)
            } else {
                0.0
            };
            let x0 = (fx.floor() as usize).min(sw - 1);
            let x1 = (x0 + 1).min(sw - 1);
            let wx = fx - x0 as f64;

            let i00 = (y0 * sw + x0) * 4;
            let i10 = (y0 * sw + x1) * 4;
            let i01 = (y1 * sw + x0) * 4;
            let i11 = (y1 * sw + x1) * 4;
            let dst_idx = (dy * dw + dx) * 4;
            for c in 0..4 {
                let top = f64::from(src[i00 + c]) * (1.0 - wx) + f64::from(src[i10 + c]) * wx;
                let bot = f64::from(src[i01 + c]) * (1.0 - wx) + f64::from(src[i11 + c]) * wx;
                out[dst_idx + c] = (top * (1.0 - wy) + bot * wy).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

/// Compact 5x7 ASCII bitmap glyphs for printable ASCII (`0x20..=0x7E`), 7 rows per glyph, MSB-left 5 bits.
const FONT_5X7: [[u8; 7]; 95] = [
    [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00], // ' '
    [0x04, 0x04, 0x04, 0x04, 0x04, 0x00, 0x04], // '!'
    [0x0A, 0x0A, 0x00, 0x00, 0x00, 0x00, 0x00], // '"'
    [0x0A, 0x1F, 0x0A, 0x0A, 0x1F, 0x0A, 0x00], // '#'
    [0x04, 0x0F, 0x14, 0x0E, 0x05, 0x1E, 0x04], // '$'
    [0x18, 0x19, 0x02, 0x04, 0x08, 0x13, 0x03], // '%'
    [0x0C, 0x12, 0x14, 0x08, 0x15, 0x12, 0x0D], // '&'
    [0x04, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00], // '\''
    [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02], // '('
    [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08], // ')'
    [0x00, 0x04, 0x15, 0x0E, 0x15, 0x04, 0x00], // '*'
    [0x00, 0x04, 0x04, 0x1F, 0x04, 0x04, 0x00], // '+'
    [0x00, 0x00, 0x00, 0x00, 0x04, 0x04, 0x08], // ','
    [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00], // '-'
    [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C], // '.'
    [0x01, 0x01, 0x02, 0x04, 0x08, 0x10, 0x10], // '/'
    [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E], // '0'
    [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E], // '1'
    [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F], // '2'
    [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E], // '3'
    [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02], // '4'
    [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E], // '5'
    [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E], // '6'
    [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08], // '7'
    [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E], // '8'
    [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C], // '9'
    [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x0C, 0x00], // ':'
    [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x04, 0x08], // ';'
    [0x02, 0x04, 0x08, 0x10, 0x08, 0x04, 0x02], // '<'
    [0x00, 0x00, 0x1F, 0x00, 0x1F, 0x00, 0x00], // '='
    [0x08, 0x04, 0x02, 0x01, 0x02, 0x04, 0x08], // '>'
    [0x0E, 0x11, 0x01, 0x02, 0x04, 0x00, 0x04], // '?'
    [0x0E, 0x11, 0x17, 0x15, 0x17, 0x10, 0x0E], // '@'
    [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11], // 'A'
    [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E], // 'B'
    [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E], // 'C'
    [0x1E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1E], // 'D'
    [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F], // 'E'
    [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10], // 'F'
    [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F], // 'G'
    [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11], // 'H'
    [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E], // 'I'
    [0x07, 0x02, 0x02, 0x02, 0x12, 0x12, 0x0C], // 'J'
    [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11], // 'K'
    [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F], // 'L'
    [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11], // 'M'
    [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11], // 'N'
    [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E], // 'O'
    [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10], // 'P'
    [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D], // 'Q'
    [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11], // 'R'
    [0x0E, 0x11, 0x10, 0x0E, 0x01, 0x11, 0x0E], // 'S'
    [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04], // 'T'
    [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E], // 'U'
    [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04], // 'V'
    [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11], // 'W'
    [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11], // 'X'
    [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04], // 'Y'
    [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F], // 'Z'
    [0x0E, 0x08, 0x08, 0x08, 0x08, 0x08, 0x0E], // '['
    [0x10, 0x10, 0x08, 0x04, 0x02, 0x01, 0x01], // '\'
    [0x0E, 0x02, 0x02, 0x02, 0x02, 0x02, 0x0E], // ']'
    [0x04, 0x0A, 0x11, 0x00, 0x00, 0x00, 0x00], // '^'
    [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1F], // '_'
    [0x08, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00], // '`'
    [0x00, 0x00, 0x0E, 0x01, 0x0F, 0x11, 0x0F], // 'a'
    [0x10, 0x10, 0x1E, 0x11, 0x11, 0x11, 0x1E], // 'b'
    [0x00, 0x00, 0x0E, 0x11, 0x10, 0x11, 0x0E], // 'c'
    [0x01, 0x01, 0x0F, 0x11, 0x11, 0x11, 0x0F], // 'd'
    [0x00, 0x00, 0x0E, 0x11, 0x1F, 0x10, 0x0E], // 'e'
    [0x06, 0x09, 0x08, 0x1E, 0x08, 0x08, 0x08], // 'f'
    [0x00, 0x0F, 0x11, 0x11, 0x0F, 0x01, 0x0E], // 'g'
    [0x10, 0x10, 0x1E, 0x11, 0x11, 0x11, 0x11], // 'h'
    [0x04, 0x00, 0x0C, 0x04, 0x04, 0x04, 0x0E], // 'i'
    [0x02, 0x00, 0x06, 0x02, 0x02, 0x12, 0x0C], // 'j'
    [0x10, 0x10, 0x12, 0x14, 0x18, 0x14, 0x12], // 'k'
    [0x0C, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E], // 'l'
    [0x00, 0x00, 0x1A, 0x15, 0x15, 0x11, 0x11], // 'm'
    [0x00, 0x00, 0x1E, 0x11, 0x11, 0x11, 0x11], // 'n'
    [0x00, 0x00, 0x0E, 0x11, 0x11, 0x11, 0x0E], // 'o'
    [0x00, 0x00, 0x1E, 0x11, 0x1E, 0x10, 0x10], // 'p'
    [0x00, 0x00, 0x0F, 0x11, 0x0F, 0x01, 0x01], // 'q'
    [0x00, 0x00, 0x16, 0x19, 0x10, 0x10, 0x10], // 'r'
    [0x00, 0x00, 0x0F, 0x10, 0x0E, 0x01, 0x1E], // 's'
    [0x08, 0x08, 0x1E, 0x08, 0x08, 0x09, 0x06], // 't'
    [0x00, 0x00, 0x11, 0x11, 0x11, 0x13, 0x0D], // 'u'
    [0x00, 0x00, 0x11, 0x11, 0x11, 0x0A, 0x04], // 'v'
    [0x00, 0x00, 0x11, 0x11, 0x15, 0x15, 0x0A], // 'w'
    [0x00, 0x00, 0x11, 0x0A, 0x04, 0x0A, 0x11], // 'x'
    [0x00, 0x00, 0x11, 0x11, 0x0F, 0x01, 0x0E], // 'y'
    [0x00, 0x00, 0x1F, 0x02, 0x04, 0x08, 0x1F], // 'z'
    [0x02, 0x04, 0x04, 0x08, 0x04, 0x04, 0x02], // '{'
    [0x04, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04], // '|'
    [0x08, 0x04, 0x04, 0x02, 0x04, 0x04, 0x08], // '}'
    [0x00, 0x00, 0x08, 0x15, 0x02, 0x00, 0x00], // '~'
];

struct RgbaCanvas<'a> {
    buf: &'a mut [u8],
    w: u32,
    h: u32,
}

impl RgbaCanvas<'_> {
    fn fill_rect(&mut self, x: u32, y: u32, w: u32, h: u32, color: [u8; 4]) {
        let x1 = x.saturating_add(w).min(self.w);
        let y1 = y.saturating_add(h).min(self.h);
        for py in y..y1 {
            let row_off = (py as usize) * (self.w as usize) * 4;
            for px in x..x1 {
                let idx = row_off + (px as usize) * 4;
                self.buf[idx..idx + 4].copy_from_slice(&color);
            }
        }
    }

    fn draw_ascii_text_2x(
        &mut self,
        start_x: u32,
        start_y: u32,
        max_width: u32,
        text: &str,
        color: [u8; 4],
    ) {
        let scale = 2u32;
        let char_advance = 6 * scale; // 10px glyph + 2px spacing
        let max_chars = ((max_width / char_advance) as usize).min(60);
        if max_chars == 0 {
            return;
        }
        let clean: String = text
            .chars()
            .map(|c| {
                if c.is_ascii() && (0x20..=0x7E).contains(&(c as u32)) {
                    c
                } else {
                    '?'
                }
            })
            .collect();
        let display = if clean.len() > max_chars && max_chars > 3 {
            format!("{}...", &clean[..max_chars - 3])
        } else {
            clean.chars().take(max_chars).collect()
        };

        for (ci, ch) in display.bytes().enumerate() {
            let glyph_idx = usize::from(ch.saturating_sub(0x20)).min(FONT_5X7.len() - 1);
            let glyph = FONT_5X7[glyph_idx];
            let gx = start_x + (ci as u32) * char_advance;
            for (row_i, &bits) in glyph.iter().enumerate() {
                for col_i in 0..5u32 {
                    if (bits & (0x10 >> col_i)) != 0 {
                        self.fill_rect(
                            gx + col_i * scale,
                            start_y + (row_i as u32) * scale,
                            scale,
                            scale,
                            color,
                        );
                    }
                }
            }
        }
    }

    fn blit(&mut self, dst_x: u32, dst_y: u32, src: &[u8], src_w: u32, src_h: u32) {
        let copy_w = src_w.min(self.w.saturating_sub(dst_x)) as usize;
        let copy_h = src_h.min(self.h.saturating_sub(dst_y)) as usize;
        for row in 0..copy_h {
            let dst_off = ((dst_y as usize + row) * (self.w as usize) + (dst_x as usize)) * 4;
            let src_off = row * (src_w as usize) * 4;
            for col in 0..copy_w {
                let s = src_off + col * 4;
                let d = dst_off + col * 4;
                let alpha = src[s + 3];
                if alpha == 255 {
                    self.buf[d..d + 4].copy_from_slice(&src[s..s + 4]);
                } else if alpha > 0 {
                    let a = u16::from(alpha);
                    let inv = 255 - a;
                    for c in 0..3 {
                        self.buf[d + c] = ((u16::from(src[s + c]) * a
                            + u16::from(self.buf[d + c]) * inv)
                            / 255) as u8;
                    }
                    self.buf[d + 3] = 255;
                }
            }
        }
    }
}

fn compose_review_sheet_canvas<'a, I>(
    tile_meta: I,
    resized_tiles: Vec<Option<Result<Option<Vec<u8>>, ()>>>,
    cols: usize,
    rows: usize,
    tile_w: u32,
    tile_h: u32,
    config: &ReviewSheetConfig,
) -> Result<(Vec<u8>, u32, u32), MediaError>
where
    I: IntoIterator<Item = (&'a str, f64)>,
{
    let pad = config.padding;
    let sheet_w = (cols as u32) * tile_w + (cols as u32 + 1) * pad;
    let sheet_h = (rows as u32) * (tile_h + SHEET_LABEL_HEIGHT) + (rows as u32 + 1) * pad;

    let mut raw_canvas = vec![0u8; (sheet_w as usize) * (sheet_h as usize) * 4];
    for px in raw_canvas.as_chunks_mut::<4>().0 {
        px.copy_from_slice(&config.bg_rgba);
    }
    let mut canvas = RgbaCanvas {
        buf: &mut raw_canvas,
        w: sheet_w,
        h: sheet_h,
    };

    for (idx, ((label, time_sec), slot)) in tile_meta.into_iter().zip(resized_tiles).enumerate() {
        let col = (idx % cols) as u32;
        let row = (idx / cols) as u32;
        let x = pad + col * (tile_w + pad);
        let y = pad + row * (tile_h + SHEET_LABEL_HEIGHT + pad);

        // Header bar
        canvas.fill_rect(x, y, tile_w, SHEET_LABEL_HEIGHT, [26, 26, 26, 255]);
        let header_label = format!("{}. {}", idx + 1, label.trim());
        canvas.draw_ascii_text_2x(
            x + 8,
            y + 6,
            tile_w.saturating_sub(16),
            &header_label,
            [247, 245, 239, 255],
        );

        let img_y = y + SHEET_LABEL_HEIGHT;
        // Dark canvas well behind frame so transparent G1 frames composite onto Void #080404
        canvas.fill_rect(x, img_y, tile_w, tile_h, [8, 4, 4, 255]);

        if let Some(Ok(Some(resized))) = slot {
            canvas.blit(x, img_y, &resized, tile_w, tile_h);
        } else {
            // Missing/gap tile placeholder
            canvas.fill_rect(x, img_y, tile_w, tile_h, [36, 24, 24, 255]);
            canvas.fill_rect(x, img_y, tile_w, 2, [90, 46, 46, 255]);
            if tile_h >= 16 {
                canvas.draw_ascii_text_2x(
                    x + 12,
                    img_y + (tile_h / 2).saturating_sub(7),
                    tile_w.saturating_sub(24),
                    &format!("MISSING {time_sec:.2}s"),
                    [247, 183, 51, 255],
                );
            }
        }
    }

    let encoded = encode_png_rgba(sheet_w, sheet_h, &raw_canvas)?;
    Ok((encoded, sheet_w, sheet_h))
}

/// Composes labeled PNG contact sheets across `CutSeams`, `Beats`, and `Phone360` modes
/// purely in Rust without requiring FFmpeg or external image/font crates.
pub fn compose_review_sheet_png(
    tiles: &[ReviewSheetTile],
    config: &ReviewSheetConfig,
) -> Result<(Vec<u8>, u32, u32), MediaError> {
    if tiles.is_empty() {
        return Err(MediaError::ParseError(
            "cannot compose review contact sheet with 0 tiles".to_string(),
        ));
    }
    let cols = config.columns.max(1).min(tiles.len());
    let rows = tiles.len().div_ceil(cols);
    let tile_w = config.tile_width.max(64);
    let mut tile_h = config.tile_height;
    if tile_h == 0 {
        for tile in tiles {
            if let Some(bytes) = tile.png_bytes.as_deref()
                && let Ok((sw, sh)) = read_png_dimensions_from_bytes(bytes)
            {
                tile_h =
                    ((f64::from(sh) * (f64::from(tile_w) / f64::from(sw))).round() as u32).max(2);
                break;
            }
        }
        if tile_h == 0 {
            tile_h = ((tile_w * 16) / 9).max(2);
        }
    }

    let resized_tiles =
        run_bounded_indexed(tiles.len(), false, |idx| -> Result<Option<Vec<u8>>, ()> {
            let resized = tiles[idx]
                .png_bytes
                .as_deref()
                .and_then(|bytes| decode_png_rgba(bytes).ok())
                .map(|(sw, sh, rgba)| resize_rgba_area_bilinear(&rgba, sw, sh, tile_w, tile_h))
                .filter(|buf| !buf.is_empty());
            Ok(resized)
        });

    compose_review_sheet_canvas(
        tiles.iter().map(|t| (t.label.as_str(), t.time_sec)),
        resized_tiles,
        cols,
        rows,
        tile_w,
        tile_h,
        config,
    )
}

/// Composes labeled PNG contact sheets from pre-decoded RGBA8 tiles without re-decoding PNG bytes.
pub fn compose_review_sheet_from_rgba(
    tiles: &[DecodedReviewSheetTile],
    config: &ReviewSheetConfig,
) -> Result<(Vec<u8>, u32, u32), MediaError> {
    if tiles.is_empty() {
        return Err(MediaError::ParseError(
            "cannot compose review contact sheet with 0 tiles".to_string(),
        ));
    }
    let cols = config.columns.max(1).min(tiles.len());
    let rows = tiles.len().div_ceil(cols);
    let tile_w = config.tile_width.max(64);
    let mut tile_h = config.tile_height;
    if tile_h == 0 {
        for tile in tiles {
            if let Some((sw, sh, ref rgba)) = tile.rgba
                && sw > 0
                && sh > 0
                && (sw as usize)
                    .checked_mul(sh as usize)
                    .and_then(|px| px.checked_mul(4))
                    .is_some_and(|expected| rgba.len() >= expected)
            {
                tile_h =
                    ((f64::from(sh) * (f64::from(tile_w) / f64::from(sw))).round() as u32).max(2);
                break;
            }
        }
        if tile_h == 0 {
            tile_h = ((tile_w * 16) / 9).max(2);
        }
    }

    let resized_tiles =
        run_bounded_indexed(tiles.len(), false, |idx| -> Result<Option<Vec<u8>>, ()> {
            let resized = tiles[idx].rgba.as_ref().and_then(|(sw, sh, rgba)| {
                let expected = (*sw as usize).checked_mul(*sh as usize)?.checked_mul(4)?;
                if *sw == 0 || *sh == 0 || rgba.len() < expected {
                    return None;
                }
                let out = resize_rgba_area_bilinear(rgba, *sw, *sh, tile_w, tile_h);
                (!out.is_empty()).then_some(out)
            });
            Ok(resized)
        });

    compose_review_sheet_canvas(
        tiles.iter().map(|t| (t.label.as_str(), t.time_sec)),
        resized_tiles,
        cols,
        rows,
        tile_w,
        tile_h,
        config,
    )
}

fn primary_visual_scenes(project: &Project) -> Vec<(String, f64, f64)> {
    let has_v = project
        .tracks
        .iter()
        .filter(|t| (t.id == "v1" || t.id == "v2") && !t.muted)
        .any(|t| t.clips.iter().any(|c| c.duration_sec > 0.05));
    let track_ids: &[&str] = if has_v { &["v1", "v2"] } else { &["g1"] };
    let mut scenes: Vec<(String, f64, f64)> = project
        .tracks
        .iter()
        .filter(|t| !t.muted && track_ids.contains(&t.id.as_str()))
        .flat_map(|t| t.clips.iter())
        .filter(|c| c.start_sec.is_finite() && c.duration_sec.is_finite() && c.duration_sec > 0.05)
        .map(|c| {
            let name = if c.label.trim().is_empty() {
                c.id.clone()
            } else {
                c.label.clone()
            };
            (name, c.start_sec.max(0.0), c.duration_sec)
        })
        .collect();
    scenes.sort_by(|a, b| a.1.total_cmp(&b.1));
    scenes
}

/// Plans `[-0.2, -0.1, 0.0, +0.1, +0.2]`s cut-seam inspection timestamps around clip boundaries
/// (always including the `t=0.0` hook seam), clamped to `[0.0, project.duration_sec()]`.
pub fn collect_cut_seam_timestamps(project: &Project, max_seams: usize) -> Vec<(f64, String)> {
    let dur = project.duration_sec();
    if !dur.is_finite() || dur <= 0.05 {
        return Vec::new();
    }
    let scenes = primary_visual_scenes(project);
    let max_t = (dur - 0.02).max(0.0);
    let mut boundaries: Vec<(f64, String)> = Vec::new();
    let hook_name = scenes.first().map(|(n, _, _)| n.as_str()).unwrap_or("hook");
    boundaries.push((0.0, format!("0.00s hook -> {hook_name}")));

    for (idx, (name, start, clip_dur)) in scenes.iter().enumerate() {
        let s = *start;
        let e = s + *clip_dur;
        if s > 0.05 && s < dur - 0.05 {
            let prev_name = idx
                .checked_sub(1)
                .and_then(|pi| scenes.get(pi))
                .map(|(n, _, _)| n.as_str())
                .unwrap_or("gap");
            boundaries.push((s, format!("{s:.2}s cut {prev_name} -> {name}")));
        }
        let next_starts_at_e = scenes.iter().any(|(_, os, _)| (*os - e).abs() <= 0.05);
        if e > 0.05 && e < dur - 0.05 && !next_starts_at_e {
            boundaries.push((e, format!("{e:.2}s out {name}")));
        }
    }

    boundaries.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut deduped: Vec<(f64, String)> = Vec::new();
    for (t, lbl) in boundaries {
        if deduped.last().is_none_or(|(pt, _)| (t - *pt).abs() > 0.05) {
            deduped.push((t, lbl));
        }
    }
    if max_seams > 0 {
        deduped.truncate(max_seams);
    }

    const OFFSET_TAGS: [&str; 5] = ["-0.2", "-0.1", "cut", "+0.1", "+0.2"];
    let mut tiles = Vec::with_capacity(deduped.len() * REVIEW_SEAM_OFFSETS.len());
    for (seam_t, seam_label) in deduped {
        let mut seam_label = Some(seam_label);
        for (&off, &tag) in REVIEW_SEAM_OFFSETS.iter().zip(OFFSET_TAGS.iter()) {
            let ts = (seam_t + off).clamp(0.0, max_t);
            let lbl = if off == 0.0 {
                seam_label.take().unwrap_or_default()
            } else {
                format!("{ts:.2}s {tag}")
            };
            tiles.push((ts, lbl));
        }
    }
    tiles
}

pub fn collect_beat_timestamps(project: &Project, max_frames: usize) -> Vec<(f64, String)> {
    let dur = project.duration_sec();
    if !dur.is_finite() || dur <= 0.05 {
        return Vec::new();
    }
    let cap = max_frames.clamp(1, REVIEW_SHEET_PAGE_SIZE);
    let scenes = primary_visual_scenes(project);
    let max_t = (dur - 0.02).max(0.0);

    let mut beats: Vec<(f64, String)> = Vec::new();
    if scenes.len() >= 2 {
        for (name, start, clip_dur) in &scenes {
            let end = start + clip_dur;
            let settled = (start + 0.3_f64.min(clip_dur * 0.5)).clamp(0.0, max_t);
            beats.push((settled, format!("{settled:.2}s {name}")));
            let mid = ((start + end) * 0.5).clamp(0.0, max_t);
            if mid - settled >= 0.5 {
                beats.push((mid, format!("{mid:.2}s {name} mid")));
            }
        }
        beats.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut deduped: Vec<(f64, String)> = Vec::new();
        for item in beats {
            if deduped
                .last()
                .is_none_or(|(pt, _)| (item.0 - *pt).abs() > 0.05)
            {
                deduped.push(item);
            }
        }
        deduped.truncate(cap);
        deduped
    } else {
        let count = cap.min(5);
        (0..count)
            .map(|i| {
                let t = (((i as f64) + 0.5) / (count as f64) * dur).clamp(0.0, max_t);
                (t, format!("beat {} ({t:.2}s)", i + 1))
            })
            .collect()
    }
}

pub fn collect_phone_360_timestamps(project: &Project, max_frames: usize) -> Vec<(f64, String)> {
    let dur = project.duration_sec();
    if !dur.is_finite() || dur <= 0.05 {
        return Vec::new();
    }
    let cap = max_frames.clamp(1, REVIEW_SHEET_PAGE_SIZE);
    let scenes = primary_visual_scenes(project);
    let max_t = (dur - 0.02).max(0.0);
    if scenes.is_empty() {
        return collect_beat_timestamps(project, cap);
    }
    let mut out: Vec<(f64, String)> = Vec::new();
    for (name, start, clip_dur) in scenes {
        let settled_off = if clip_dur >= 1.8 {
            (clip_dur * 0.68).clamp(1.2, clip_dur - 0.45)
        } else {
            clip_dur * 0.60
        };
        let t = (start + settled_off).clamp(0.0, max_t);
        if out.last().is_none_or(|(pt, _)| (t - *pt).abs() > 0.05) {
            out.push((t, format!("{t:.2}s {name}")));
        }
        if out.len() >= cap {
            break;
        }
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct FrameDiffMetrics {
    pub ssim: f64,
    pub psnr_db: f64,
    pub mean_abs_diff: f64,
    pub width: u32,
    pub height: u32,
}

/// Pure-Rust RGBA frame comparison returning SSIM (luminance), PSNR (dB), and normalized mean abs diff.
pub fn compare_rgba_frames(a: &[u8], b: &[u8], w: u32, h: u32) -> FrameDiffMetrics {
    let pixel_count = (w as usize).saturating_mul(h as usize);
    let required_bytes = pixel_count.saturating_mul(4);
    if w == 0 || h == 0 || a.len() < required_bytes || b.len() < required_bytes {
        return FrameDiffMetrics {
            ssim: 0.0,
            psnr_db: 0.0,
            mean_abs_diff: 1.0,
            width: w,
            height: h,
        };
    }

    let mut sum_abs_diff = 0.0_f64;
    let mut sum_sq_err = 0.0_f64;
    let mut luma_a = Vec::with_capacity(pixel_count);
    let mut luma_b = Vec::with_capacity(pixel_count);

    for i in 0..pixel_count {
        let off = i * 4;
        let ar = f64::from(a[off]);
        let ag = f64::from(a[off + 1]);
        let ab = f64::from(a[off + 2]);
        let br = f64::from(b[off]);
        let bg = f64::from(b[off + 1]);
        let bb = f64::from(b[off + 2]);

        let dr = ar - br;
        let dg = ag - bg;
        let db = ab - bb;
        sum_abs_diff += dr.abs() + dg.abs() + db.abs();
        sum_sq_err += dr * dr + dg * dg + db * db;

        luma_a.push(0.299 * ar + 0.587 * ag + 0.114 * ab);
        luma_b.push(0.299 * br + 0.587 * bg + 0.114 * bb);
    }

    let channel_count = (pixel_count * 3) as f64;
    let mean_abs_diff = (sum_abs_diff / (channel_count * 255.0)).clamp(0.0, 1.0);
    let mse = sum_sq_err / channel_count;
    let psnr_db = if mse <= 1e-12 {
        100.0
    } else {
        (20.0 * (255.0 / mse.sqrt()).log10()).clamp(0.0, 100.0)
    };

    const C1: f64 = 6.5025; // (0.01 * 255)^2
    const C2: f64 = 58.5225; // (0.03 * 255)^2
    let win = 8usize;
    let wu = w as usize;
    let hu = h as usize;
    let mut ssim_sum = 0.0_f64;
    let mut ssim_blocks = 0usize;

    let step_y = if hu >= win { win } else { hu };
    let step_x = if wu >= win { win } else { wu };
    let mut y0 = 0usize;
    while y0 < hu {
        let y1 = (y0 + step_y).min(hu);
        let mut x0 = 0usize;
        while x0 < wu {
            let x1 = (x0 + step_x).min(wu);
            let mut n = 0.0_f64;
            let mut sum_x = 0.0_f64;
            let mut sum_y = 0.0_f64;
            for y in y0..y1 {
                let row = y * wu;
                for x in x0..x1 {
                    sum_x += luma_a[row + x];
                    sum_y += luma_b[row + x];
                    n += 1.0;
                }
            }
            let mu_x = sum_x / n;
            let mu_y = sum_y / n;
            let mut var_x = 0.0_f64;
            let mut var_y = 0.0_f64;
            let mut cov_xy = 0.0_f64;
            for y in y0..y1 {
                let row = y * wu;
                for x in x0..x1 {
                    let dx = luma_a[row + x] - mu_x;
                    let dy = luma_b[row + x] - mu_y;
                    var_x += dx * dx;
                    var_y += dy * dy;
                    cov_xy += dx * dy;
                }
            }
            let denom_n = if n > 1.0 { n - 1.0 } else { 1.0 };
            var_x /= denom_n;
            var_y /= denom_n;
            cov_xy /= denom_n;

            let num = (2.0 * mu_x * mu_y + C1) * (2.0 * cov_xy + C2);
            let den = (mu_x * mu_x + mu_y * mu_y + C1) * (var_x + var_y + C2);
            ssim_sum += if den > 0.0 { num / den } else { 1.0 };
            ssim_blocks += 1;
            x0 += step_x;
        }
        y0 += step_y;
    }

    let ssim = if ssim_blocks > 0 {
        (ssim_sum / (ssim_blocks as f64)).clamp(-1.0, 1.0)
    } else {
        0.0
    };

    FrameDiffMetrics {
        ssim,
        psnr_db,
        mean_abs_diff,
        width: w,
        height: h,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use solaris_core_ir::SmartReframeBox;

    fn track_mut<'a>(project: &'a mut Project, id: &str) -> &'a mut solaris_core_ir::Track {
        std::sync::Arc::make_mut(
            project
                .tracks
                .iter_mut()
                .find(|t| t.id == id)
                .unwrap_or_else(|| panic!("missing track '{id}'")),
        )
    }

    #[test]
    fn builds_grade_preview_vf_matching_export_math_and_unquoted_lut() {
        let grade = ColorGrade {
            exposure: 1.0,
            brightness: 0.12,
            temp: 0.5,
            tint: -0.25,
            contrast: 1.1,
            saturation: 1.2,
            lut_intensity: 0.75,
            ..ColorGrade::default()
        };
        let vf = build_grade_preview_vf(
            Some(&grade),
            Some(Path::new("/tmp/o'reilly/look:1,2[a].cube")),
            Some(640),
        )
        .unwrap();
        assert!(vf.contains("scale='min(640,iw)':-2"));
        assert!(vf.contains("exposure=exposure=1.000"));
        assert!(vf.contains("brightness=0.120"));
        assert!(vf.contains("rm=0.080"));
        assert!(vf.contains("gm=-0.035"));
        assert!(vf.contains("bm=-0.080"));
        assert!(vf.contains("lut3d=file=/tmp/o\\\\\\'reilly/look\\\\:1\\,2\\[a\\].cube"));
        assert!(!vf.contains("lut3d=file='"));
    }

    #[test]
    fn builds_composited_frame_filtergraph_with_transform_grade_lut_blend_and_overlays() {
        let transform = Transform2D {
            x: 0.1,
            y: -0.05,
            scale: 1.25,
            rotation_deg: 2.0,
            opacity: 0.9,
            smart_reframe: Some(SmartReframeBox {
                x: 0.2,
                y: 0.0,
                width: 0.6,
                height: 1.0,
            }),
        };
        let grade = ColorGrade {
            exposure: 0.5,
            lut_intensity: 0.5,
            ..ColorGrade::default()
        };
        let fc = build_composite_frame_filter_complex(
            540,
            960,
            Some(&transform),
            Some(&grade),
            Some(Path::new("/tmp/warm.cube")),
            2,
        );
        assert!(fc.contains("color=c=black:s=540x960:d=1,format=rgb24[base]"));
        assert!(fc.contains("[0:v]setpts=PTS-STARTPTS,"));
        assert!(fc.contains(":format=rgb[vcomp]"));
        assert!(fc.contains("crop=iw*0.6000:ih*1.0000"));
        assert!(fc.contains("clamp((iw-540)/2-(54),0,iw-540)"));
        assert!(fc.contains("blend=all_expr='A*0.500+B*0.500'"));
        assert!(
            fc.contains("[1:v]setpts=PTS-STARTPTS,scale=540:960:flags=lanczos,format=rgba[ov_s0]")
        );
        assert!(
            fc.contains("[2:v]setpts=PTS-STARTPTS,scale=540:960:flags=lanczos,format=rgba[ov_s1]")
        );
        assert!(fc.ends_with("[vov1]null[vfinal]"));
    }

    #[test]
    fn composite_frame_filtergraph_bypasses_black_base_for_full_frame_opaque_and_normalizes_pts() {
        let fc_identity = build_composite_frame_filter_complex(
            540,
            960,
            Some(&Transform2D::default()),
            None,
            None,
            1,
        );
        assert!(!fc_identity.contains("color=c=black"));
        assert!(!fc_identity.contains("[base]"));
        assert!(fc_identity.starts_with("[0:v]setpts=PTS-STARTPTS,"));
        assert!(fc_identity.contains(",format=rgb24[vclip]"));
        assert!(
            fc_identity.contains(
                "[1:v]setpts=PTS-STARTPTS,scale=540:960:flags=lanczos,format=rgba[ov_s0]"
            )
        );
        assert!(
            fc_identity.contains("[vclip][ov_s0]overlay=0:0:eof_action=repeat:format=rgb[vov0]")
        );

        // Scaled-down transform still needs color=c=black backdrop AND normalizes [0:v] PTS
        let scaled = Transform2D {
            scale: 0.75,
            ..Transform2D::default()
        };
        let fc_scaled =
            build_composite_frame_filter_complex(540, 960, Some(&scaled), None, None, 0);
        assert!(fc_scaled.contains("color=c=black:s=540x960:d=1,format=rgb24[base]"));
        assert!(fc_scaled.contains("[0:v]setpts=PTS-STARTPTS,"));
        assert!(fc_scaled.contains(":format=rgb[vcomp]"));
    }

    #[test]
    fn capture_composited_frame_png_preserves_v1_pixels_on_mid_frame_seek_with_overlay_and_fails_on_eof()
     {
        let toolchain = MediaToolchain::from_env();
        let Some(ffmpeg) = &toolchain.ffmpeg_path else {
            return;
        };

        let dir =
            std::env::temp_dir().join(format!("solaris_composite_qa_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let _guard = TempDirGuard(dir.clone());

        let vid = dir.join("blue.mp4");
        let gen_out = Command::new(ffmpeg)
            .args([
                "-y",
                "-hide_banner",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=blue:s=160x120:r=30:d=1.5",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(&vid)
            .output()
            .unwrap();
        assert!(gen_out.status.success());

        // Create a 160x120 mostly transparent RGBA PNG with a solid red badge at top-left
        let mut ov_rgba = vec![0u8; 160 * 120 * 4];
        for y in 8..28usize {
            for x in 8..40usize {
                let idx = (y * 160 + x) * 4;
                ov_rgba[idx..idx + 4].copy_from_slice(&[240, 30, 30, 255]);
            }
        }
        let ov_png = dir.join("overlay.png");
        std::fs::write(&ov_png, encode_png_rgba(160, 120, &ov_rgba).unwrap()).unwrap();

        let out_png = dir.join("frame.png");
        let overlays = [ov_png];
        let (_, w, h) = capture_composited_frame_png(
            &toolchain,
            &vid,
            0.37,
            &out_png,
            &CompositeFrameOptions {
                canvas_width: 160,
                canvas_height: 120,
                max_width: None,
                transform: Some(&Transform2D::default()),
                grade: None,
                resolved_lut: None,
                overlay_pngs: &overlays,
            },
        )
        .unwrap();
        assert_eq!((w, h), (160, 120));

        let decoded_bytes = std::fs::read(&out_png).unwrap();
        let (dw, dh, rgba) = decode_png_rgba(&decoded_bytes).unwrap();
        assert_eq!((dw, dh), (160, 120));

        // Center pixel must show underlying blue video (never black [base])
        let center_idx = ((60 * 160 + 80) * 4) as usize;
        assert!(
            rgba[center_idx + 2] > 200 && rgba[center_idx] < 30 && rgba[center_idx + 1] < 30,
            "expected blue V1 pixel at center, got {:?}",
            &rgba[center_idx..center_idx + 4]
        );

        // Top-left badge pixel must show red overlay
        let badge_idx = ((16 * 160 + 20) * 4) as usize;
        assert!(
            rgba[badge_idx] > 180 && rgba[badge_idx + 2] < 40,
            "expected red overlay pixel at badge, got {:?}",
            &rgba[badge_idx..badge_idx + 4]
        );

        // Seeking past EOF must return an error cleanly instead of leaving stale/black PNG
        let eof_err = capture_composited_frame_png(
            &toolchain,
            &vid,
            10.0,
            &out_png,
            &CompositeFrameOptions {
                canvas_width: 160,
                canvas_height: 120,
                max_width: None,
                transform: Some(&Transform2D::default()),
                grade: None,
                resolved_lut: None,
                overlay_pngs: &overlays,
            },
        );
        assert!(
            matches!(eof_err, Err(MediaError::ProcessFailed(_))),
            "expected ProcessFailed on past-EOF seek, got {eof_err:?}"
        );
    }

    #[test]
    fn parses_png_ihdr_dimensions() {
        let dir = std::env::temp_dir().join(format!("solaris_png_ihdr_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let p = dir.join("tiny.png");
        let mut bytes = vec![137, 80, 78, 71, 13, 10, 26, 10]; // PNG sig
        bytes.extend_from_slice(&13u32.to_be_bytes()); // IHDR len
        bytes.extend_from_slice(b"IHDR");
        bytes.extend_from_slice(&540u32.to_be_bytes());
        bytes.extend_from_slice(&960u32.to_be_bytes());
        std::fs::write(&p, &bytes).unwrap();
        assert_eq!(read_png_dimensions(&p).unwrap(), (540, 960));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sanitizes_ffmpeg_color_and_blocks_filter_injection() {
        assert_eq!(sanitize_ffmpeg_color("#1A0E0E"), "0x1A0E0E");
        assert_eq!(sanitize_ffmpeg_color("  #F05A00CC "), "0xF05A00");
        assert_eq!(
            sanitize_ffmpeg_color("#080404:s=1x1,format=rgba[x];"),
            "0x080404"
        );
        assert_eq!(sanitize_ffmpeg_color("#fff"), "0x080404");
        assert_eq!(sanitize_ffmpeg_color("red"), "0x080404");
        assert_eq!(sanitize_ffmpeg_color("#GGGGGG"), "0x080404");
    }

    #[test]
    fn overlay_only_filtergraph_uses_rgb24_base_and_rgb_overlay_format() {
        let fc = build_overlay_only_filter_complex(540, 960, "#1A0E0E", 2);
        assert!(fc.contains("color=c=0x1A0E0E:s=540x960:d=1,format=rgb24[base]"));
        assert!(fc.contains("overlay=0:0:eof_action=repeat:format=rgb[vov0]"));
        assert!(fc.contains("overlay=0:0:eof_action=repeat:format=rgb[vov1]"));
        assert!(fc.ends_with("[vov1]null[vfinal]"));
    }

    #[test]
    fn overlay_only_capture_errors_on_empty_and_picks_top_layer_without_ffmpeg() {
        let no_ffmpeg = MediaToolchain::with_paths(None, None);
        let dir =
            std::env::temp_dir().join(format!("solaris_overlay_only_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let out_png = dir.join("out.png");

        // Empty overlays -> error
        assert!(matches!(
            capture_overlay_only_frame_png(&no_ffmpeg, &out_png, 1080, 1920, None, "#080404", &[]),
            Err(MediaError::ProcessFailed(_))
        ));

        // Write two minimal PNG headers with distinct dimensions (bottom = G1, top = T1)
        let write_hdr = |path: &Path, w: u32, h: u32| {
            let mut bytes = vec![137, 80, 78, 71, 13, 10, 26, 10];
            bytes.extend_from_slice(&13u32.to_be_bytes());
            bytes.extend_from_slice(b"IHDR");
            bytes.extend_from_slice(&w.to_be_bytes());
            bytes.extend_from_slice(&h.to_be_bytes());
            std::fs::write(path, &bytes).unwrap();
        };
        let bottom = dir.join("g1.png");
        let top = dir.join("t1.png");
        write_hdr(&bottom, 320, 240);
        write_hdr(&top, 540, 960);

        let (_, w, h) = capture_overlay_only_frame_png(
            &no_ffmpeg,
            &out_png,
            1080,
            1920,
            None,
            "#080404",
            &[bottom, top],
        )
        .unwrap();
        assert_eq!((w, h), (540, 960));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn png_rgba_encode_decode_round_trip_and_invalid_rejected() {
        let mut rgba = vec![0u8; 6 * 4 * 4];
        for y in 0..4u32 {
            for x in 0..6u32 {
                let idx = ((y * 6 + x) * 4) as usize;
                rgba[idx] = (x * 40) as u8;
                rgba[idx + 1] = (y * 60) as u8;
                rgba[idx + 2] = 180;
                rgba[idx + 3] = 255;
            }
        }
        let png = encode_png_rgba(6, 4, &rgba).expect("encode PNG");
        let (w, h, decoded) = decode_png_rgba(&png).expect("decode PNG");
        assert_eq!((w, h), (6, 4));
        assert_eq!(decoded, rgba);

        assert!(decode_png_rgba(b"not-a-png").is_err());
        assert!(encode_png_rgba(0, 4, &[]).is_err());
        assert!(encode_png_rgba(2, 2, &[0u8; 8]).is_err());
    }

    #[test]
    fn compose_review_sheets_renders_cut_seams_beats_and_phone360_with_missing_tiles() {
        let solid = |r: u8, g: u8, b: u8| -> Vec<u8> {
            let mut px = vec![0u8; 108 * 192 * 4];
            for c in px.as_chunks_mut::<4>().0 {
                c.copy_from_slice(&[r, g, b, 255]);
            }
            encode_png_rgba(108, 192, &px).unwrap()
        };

        let tiles = vec![
            ReviewSheetTile {
                label: "cut -0.2".into(),
                time_sec: 1.8,
                png_bytes: Some(solid(200, 40, 40)),
            },
            ReviewSheetTile {
                label: "-0.1".into(),
                time_sec: 1.9,
                png_bytes: Some(solid(40, 200, 40)),
            },
            ReviewSheetTile {
                label: "2.00s cut S1 -> S2".into(),
                time_sec: 2.0,
                png_bytes: None, // missing/gap placeholder
            },
            ReviewSheetTile {
                label: "+0.1".into(),
                time_sec: 2.1,
                png_bytes: Some(solid(40, 40, 200)),
            },
            ReviewSheetTile {
                label: "+0.2".into(),
                time_sec: 2.2,
                png_bytes: Some(solid(240, 180, 40)),
            },
        ];

        let cfg_seams =
            ReviewSheetConfig::for_mode(ReviewSheetMode::CutSeams, tiles.len(), 1080, 1920);
        assert_eq!(cfg_seams.columns, 5);
        assert_eq!(cfg_seams.tile_width, 384);
        let (seam_png, sw, sh) = compose_review_sheet_png(&tiles, &cfg_seams).unwrap();
        let (dw, dh, seam_rgba) = decode_png_rgba(&seam_png).unwrap();
        assert_eq!((dw, dh), (sw, sh));
        assert_eq!(sw, 5 * 384 + 6 * 4);
        assert_eq!(sh, cfg_seams.tile_height + 26 + 2 * 4);
        // First tile pixel center should reflect red input
        let tx = 4 + 384 / 2;
        let ty = 4 + 26 + cfg_seams.tile_height / 2;
        let idx = ((ty * sw + tx) * 4) as usize;
        assert!(seam_rgba[idx] > 180 && seam_rgba[idx + 1] < 60);

        let cfg_phone = ReviewSheetConfig::for_mode(ReviewSheetMode::Phone360, 4, 1080, 1920);
        assert_eq!(cfg_phone.tile_width, 360);
        assert_eq!(cfg_phone.columns, 4);
        let (phone_png, pw, ph) = compose_review_sheet_png(&tiles[..4], &cfg_phone).unwrap();
        let (pdw, pdh, _) = decode_png_rgba(&phone_png).unwrap();
        assert_eq!((pdw, pdh), (pw, ph));
        assert_eq!(pw, 4 * 360 + 5 * 4);

        let cfg_beats = ReviewSheetConfig::for_mode(ReviewSheetMode::Beats, 4, 1920, 1080);
        assert_eq!(cfg_beats.tile_width, 480);
        assert_eq!(cfg_beats.columns, 3);
        let (beats_png, bw, bh) = compose_review_sheet_png(&tiles[..4], &cfg_beats).unwrap();
        let (bdw, bdh, _) = decode_png_rgba(&beats_png).unwrap();
        assert_eq!((bdw, bdh), (bw, bh));
    }

    #[test]
    fn parse_png_dimensions_handles_valid_and_invalid_buffers() {
        let valid_rgba = vec![255u8; 64 * 36 * 4];
        let valid_png = encode_png_rgba(64, 36, &valid_rgba).unwrap();
        assert_eq!(
            read_png_dimensions_from_bytes(&valid_png).unwrap(),
            (64, 36)
        );
        // Only the 24-byte header is required
        assert_eq!(
            read_png_dimensions_from_bytes(&valid_png[..24]).unwrap(),
            (64, 36)
        );

        // Truncated header
        assert!(read_png_dimensions_from_bytes(&valid_png[..23]).is_err());
        assert!(read_png_dimensions_from_bytes(b"").is_err());

        // Bad signature
        let mut bad_sig = valid_png[..24].to_vec();
        bad_sig[0] = 0;
        assert!(read_png_dimensions_from_bytes(&bad_sig).is_err());

        // Invalid IHDR length
        let mut bad_ihdr_len = valid_png[..24].to_vec();
        bad_ihdr_len[8..12].copy_from_slice(&12u32.to_be_bytes());
        assert!(read_png_dimensions_from_bytes(&bad_ihdr_len).is_err());

        // Missing IHDR chunk
        let mut bad_ihdr = valid_png[..24].to_vec();
        bad_ihdr[12..16].copy_from_slice(b"IDAT");
        assert!(read_png_dimensions_from_bytes(&bad_ihdr).is_err());

        // Zero width / height
        let mut zero_w = valid_png[..24].to_vec();
        zero_w[16..20].copy_from_slice(&0u32.to_be_bytes());
        assert!(read_png_dimensions_from_bytes(&zero_w).is_err());

        let mut zero_h = valid_png[..24].to_vec();
        zero_h[20..24].copy_from_slice(&0u32.to_be_bytes());
        assert!(read_png_dimensions_from_bytes(&zero_h).is_err());
    }

    #[test]
    fn crc32_ieee_matches_standard_vector_and_reference_bitwise() {
        assert_eq!(crc32_ieee(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32_ieee(b""), 0x0000_0000);

        let reference_bitwise = |data: &[u8]| -> u32 {
            let mut crc = 0xFFFF_FFFF_u32;
            for &byte in data {
                crc ^= u32::from(byte);
                for _ in 0..8 {
                    let mask = (crc & 1).wrapping_neg();
                    crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
                }
            }
            !crc
        };

        let payload: Vec<u8> = (0..1024usize)
            .map(|i| ((i * 37 + 11) & 0xFF) as u8)
            .collect();
        assert_eq!(crc32_ieee(&payload), reference_bitwise(&payload));
    }

    #[test]
    fn compose_review_sheet_from_rgba_is_byte_identical_to_raw_png_and_skips_corrupt_tile0() {
        let make_frame = |w: u32, h: u32, r: u8, g: u8, b: u8| -> (Vec<u8>, Vec<u8>) {
            let mut rgba = vec![0u8; (w as usize) * (h as usize) * 4];
            for (i, px) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                px.copy_from_slice(&[
                    r.wrapping_add((i % 17) as u8),
                    g.wrapping_add(((i / 7) % 13) as u8),
                    b,
                    255,
                ]);
            }
            let png = encode_png_rgba(w, h, &rgba).unwrap();
            (rgba, png)
        };

        let (rgba1, png1) = make_frame(160, 90, 180, 40, 40);
        let (rgba2, png2) = make_frame(160, 90, 40, 180, 40);
        let (rgba3, png3) = make_frame(160, 90, 40, 40, 180);

        // Include a corrupt tile 0 and a missing tile to verify tile_height == 0 probing and
        // MISSING placeholder parity between raw PNG and pre-decoded RGBA paths.
        let raw_tiles = vec![
            ReviewSheetTile {
                label: "corrupt".into(),
                time_sec: 0.0,
                png_bytes: Some(b"not-a-valid-png".to_vec()),
            },
            ReviewSheetTile {
                label: "frame 1".into(),
                time_sec: 1.0,
                png_bytes: Some(png1),
            },
            ReviewSheetTile {
                label: "missing".into(),
                time_sec: 2.0,
                png_bytes: None,
            },
            ReviewSheetTile {
                label: "frame 2".into(),
                time_sec: 3.0,
                png_bytes: Some(png2),
            },
            ReviewSheetTile {
                label: "frame 3".into(),
                time_sec: 4.0,
                png_bytes: Some(png3),
            },
        ];

        let decoded_tiles = vec![
            DecodedReviewSheetTile {
                label: "corrupt".into(),
                time_sec: 0.0,
                rgba: None,
            },
            DecodedReviewSheetTile {
                label: "frame 1".into(),
                time_sec: 1.0,
                rgba: Some((160, 90, rgba1)),
            },
            DecodedReviewSheetTile {
                label: "missing".into(),
                time_sec: 2.0,
                rgba: None,
            },
            DecodedReviewSheetTile {
                label: "frame 2".into(),
                time_sec: 3.0,
                rgba: Some((160, 90, rgba2)),
            },
            DecodedReviewSheetTile {
                label: "frame 3".into(),
                time_sec: 4.0,
                rgba: Some((160, 90, rgba3)),
            },
        ];

        let mut cfg =
            ReviewSheetConfig::for_mode(ReviewSheetMode::Beats, raw_tiles.len(), 1920, 1080);
        cfg.tile_height = 0;

        let (raw_sheet, rw, rh) = compose_review_sheet_png(&raw_tiles, &cfg).unwrap();
        let (rgba_sheet, dw, dh) = compose_review_sheet_from_rgba(&decoded_tiles, &cfg).unwrap();

        assert_eq!((rw, rh), (dw, dh));
        assert_eq!(raw_sheet, rgba_sheet);

        // If all tiles are corrupt/missing and tile_height == 0, fallback to 16:9 ratio
        let all_missing_raw = vec![ReviewSheetTile {
            label: "bad".into(),
            time_sec: 0.5,
            png_bytes: Some(b"short".to_vec()),
        }];
        let all_missing_rgba = vec![DecodedReviewSheetTile {
            label: "bad".into(),
            time_sec: 0.5,
            rgba: None,
        }];
        let (mr_png, mrw, mrh) = compose_review_sheet_png(&all_missing_raw, &cfg).unwrap();
        let (md_png, mdw, mdh) = compose_review_sheet_from_rgba(&all_missing_rgba, &cfg).unwrap();
        assert_eq!((mrw, mrh), (mdw, mdh));
        assert_eq!(mr_png, md_png);
    }

    #[test]
    fn cut_seam_and_beat_planners_produce_clamped_offsets_around_boundaries() {
        use solaris_core_ir::{AspectPreset, AudioSettings, Clip, ClipKind, GfxInstance};
        let mut proj = Project::new_default("planner_test", AspectPreset::Vertical9x16);
        let g1 = std::sync::Arc::make_mut(proj.tracks.iter_mut().find(|t| t.id == "g1").unwrap());
        for (id, start, dur) in [("s1", 0.0, 2.5), ("s2", 2.5, 3.0), ("s3", 5.5, 2.5)] {
            g1.clips.push(Clip {
                id: id.into(),
                label: id.into(),
                start_sec: start,
                duration_sec: dur,
                source_in_sec: 0.0,
                transform: Transform2D::default(),
                audio: AudioSettings::default(),
                payload: ClipKind::Gfx {
                    gfx: GfxInstance {
                        asset_id: None,
                        props: serde_json::json!({}),
                        inline_html: Some(std::sync::Arc::new("<div/>".to_string())),
                        motion_assertions: Vec::new(),
                    },
                },
                transition_in: None,
                playback_rate: None,
                speed_ramp: None,
            });
        }

        let tiles = collect_cut_seam_timestamps(&proj, 4);
        assert_eq!(tiles.len(), 15); // 3 seams (0.0 hook, 2.5 cut, 5.5 cut) x 5 offsets
        let mid_times: Vec<f64> = tiles[5..10].iter().map(|(t, _)| *t).collect();
        assert!((mid_times[0] - 2.3).abs() < 1e-6);
        assert!((mid_times[1] - 2.4).abs() < 1e-6);
        assert!((mid_times[2] - 2.5).abs() < 1e-6);
        assert!((mid_times[3] - 2.6).abs() < 1e-6);
        assert!((mid_times[4] - 2.7).abs() < 1e-6);
        assert!(tiles[..5].iter().all(|(t, _)| *t >= 0.0));
        assert!(tiles[2].1.starts_with("0.00s hook -> "));
        assert!(tiles[7].1.starts_with("2.50s cut "));

        let beats = collect_beat_timestamps(&proj, 16);
        assert!(beats.len() >= 3);
        let phone = collect_phone_360_timestamps(&proj, 16);
        assert_eq!(phone.len(), 3);
    }

    #[test]
    fn compare_rgba_frames_identical_and_inverted() {
        let w = 16u32;
        let h = 16u32;
        let mut a = Vec::with_capacity((w * h * 4) as usize);
        let mut b_inv = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let r = ((x * 16) % 256) as u8;
                let g = ((y * 16) % 256) as u8;
                let b = (((x + y) * 8) % 256) as u8;
                a.extend_from_slice(&[r, g, b, 255]);
                b_inv.extend_from_slice(&[255 - r, 255 - g, 255 - b, 255]);
            }
        }

        let same = compare_rgba_frames(&a, &a, w, h);
        assert!((same.ssim - 1.0).abs() < 1e-9);
        assert!(same.psnr_db >= 99.9);
        assert!(same.mean_abs_diff.abs() < 1e-12);
        assert_eq!(same.width, w);
        assert_eq!(same.height, h);

        let inv = compare_rgba_frames(&a, &b_inv, w, h);
        assert!(
            inv.ssim < 0.1,
            "expected low SSIM for inverted, got {}",
            inv.ssim
        );
        assert!(
            inv.psnr_db < 15.0,
            "expected low PSNR for inverted, got {}",
            inv.psnr_db
        );
        assert!(inv.mean_abs_diff > 0.3);
    }

    #[test]
    fn temp_dir_guard_removes_directory_on_drop_and_early_error() {
        let tmp_dir =
            std::env::temp_dir().join(format!("solaris_guard_test_{}", uuid::Uuid::new_v4()));
        let nested = tmp_dir.join("sub").join("file.txt");
        let run = || -> Result<(), ()> {
            std::fs::create_dir_all(nested.parent().unwrap()).unwrap();
            let _guard = TempDirGuard(tmp_dir.clone());
            std::fs::write(&nested, b"temp").unwrap();
            assert!(tmp_dir.exists());
            Err(())
        };
        assert!(run().is_err());
        assert!(
            !tmp_dir.exists(),
            "TempDirGuard must remove directory on early error return"
        );
    }

    #[test]
    fn look_comparison_clip_resolution_accounts_for_playback_rate_solo_and_validates_path() {
        use chrono::Utc;
        use solaris_core_ir::{
            AspectPreset, AudioSettings, Clip, ClipKind, MediaAsset, MediaIntelligenceManifest,
            MediaKind,
        };

        let mut p = Project::new_default("look_clip", AspectPreset::Landscape16x9);
        p.media_pool.push(MediaAsset {
            id: "m_v1".into(),
            name: "v1.mp4".into(),
            kind: MediaKind::Video,
            role_hint: "a_roll".into(),
            path: "/tmp/v1.mp4".into(),
            added_at: Utc::now(),
            intelligence: std::sync::Arc::new(MediaIntelligenceManifest::default()),
        });
        p.media_pool.push(MediaAsset {
            id: "m_v2".into(),
            name: "v2.mp4".into(),
            kind: MediaKind::Video,
            role_hint: "b_roll".into(),
            path: "/tmp/v2.mp4".into(),
            added_at: Utc::now(),
            intelligence: std::sync::Arc::new(MediaIntelligenceManifest::default()),
        });
        p.media_pool.push(MediaAsset {
            id: "m_img".into(),
            name: "img.png".into(),
            kind: MediaKind::Image,
            role_hint: "b_roll".into(),
            path: "/tmp/img.png".into(),
            added_at: Utc::now(),
            intelligence: std::sync::Arc::new(MediaIntelligenceManifest::default()),
        });

        // V1 clip: start=1.0, dur=4.0, src_in=3.0, rate=2.0 -> at t=2.5, local_t = 3.0 + 1.5*2.0 = 6.0
        track_mut(&mut p, "v1").clips.push(Clip {
            id: "c_v1".into(),
            label: "V1".into(),
            start_sec: 1.0,
            duration_sec: 4.0,
            source_in_sec: 3.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Media {
                media_id: "m_v1".into(),
                ken_burns: false,
            },
            transition_in: None,
            playback_rate: Some(2.0),
            speed_ramp: None,
        });
        let (_, t_fast) = resolve_look_comparison_clip(&p, 2.5).unwrap().unwrap();
        assert!((t_fast - 6.0).abs() < 1e-9);

        track_mut(&mut p, "v1").clips[0].playback_rate = Some(0.5);
        let (_, t_slow) = resolve_look_comparison_clip(&p, 2.5).unwrap().unwrap();
        assert!((t_slow - 3.75).abs() < 1e-9);

        track_mut(&mut p, "v1").clips[0].playback_rate = Some(f64::NAN);
        let (_, t_nan) = resolve_look_comparison_clip(&p, 2.5).unwrap().unwrap();
        assert!((t_nan - 4.5).abs() < 1e-9);

        // V2 image clip takes precedence unless V1 is soloed
        track_mut(&mut p, "v2").clips.push(Clip {
            id: "c_img".into(),
            label: "Img".into(),
            start_sec: 0.0,
            duration_sec: 5.0,
            source_in_sec: 2.0,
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
        let (img_asset, t_img) = resolve_look_comparison_clip(&p, 2.5).unwrap().unwrap();
        assert_eq!(img_asset.id, "m_img");
        assert_eq!(t_img, 0.0);

        // Solo V1 -> ignores V2
        track_mut(&mut p, "v1").solo = true;
        let (v1_asset, _) = resolve_look_comparison_clip(&p, 2.5).unwrap().unwrap();
        assert_eq!(v1_asset.id, "m_v1");

        // Reject unsafe local media paths
        for bad in ["lavfi:testsrc", "-i", "http://example.com/a.mp4"] {
            p.media_pool[0].path = bad.into();
            assert!(
                matches!(
                    resolve_look_comparison_clip(&p, 2.5),
                    Err(MediaError::StorageError(_))
                ),
                "expected StorageError for {bad}"
            );
        }

        // Verify render_look_comparison_sheet_bytes validation
        let fake_tc = MediaToolchain::with_paths(Some(PathBuf::from("/nonexistent/ffmpeg")), None);
        let err =
            render_look_comparison_sheet_bytes(&fake_tc, &p, 2.5, &["solar-warm".into()], 320);
        assert!(err.is_err());
        let bad_t =
            render_look_comparison_sheet_bytes(&fake_tc, &p, -1.0, &["solar-warm".into()], 320);
        assert!(matches!(bad_t, Err(MediaError::ParseError(_))));
        let empty_presets = render_look_comparison_sheet_bytes(&fake_tc, &p, 0.5, &[], 320);
        assert!(matches!(empty_presets, Err(MediaError::ParseError(_))));
    }

    #[test]
    fn build_grade_preview_vf_matches_export_preset_once_and_blends_lut_intensity() {
        let grade = ColorGrade {
            look_preset: Some("solar-warm".into()),
            vignette: 0.4,
            grain: 0.25,
            ..ColorGrade::default()
        };
        let vf = build_grade_preview_vf(Some(&grade), None, None).unwrap();
        let mut exp_filters = Vec::new();
        append_color_grade_filters(
            &mut exp_filters,
            "[in]",
            "[out]",
            "p",
            &grade,
            None,
            false,
            None,
        );
        let exp = exp_filters.join(";");
        // Strip [in] and [out] from export filter chain to verify 1:1 parity
        let exp_body = exp
            .strip_prefix("[in]")
            .unwrap()
            .strip_suffix("[out]")
            .unwrap();
        assert_eq!(vf, exp_body);

        // Fractional LUT intensity emits split + lut3d + blend
        let mut g_half = ColorGrade {
            lut_intensity: 0.5,
            ..ColorGrade::default()
        };
        let vf_half =
            build_grade_preview_vf(Some(&g_half), Some(Path::new("/tmp/warm.cube")), None).unwrap();
        assert!(vf_half.contains(
            "split=2[vf_lut_orig][vf_lut_in];[vf_lut_in]lut3d=file=/tmp/warm.cube[vf_lut_out];[vf_lut_orig][vf_lut_out]blend=all_expr='A*0.500+B*0.500'"
        ));

        // Full LUT intensity emits direct lut3d without blend
        g_half.lut_intensity = 1.0;
        let vf_full =
            build_grade_preview_vf(Some(&g_half), Some(Path::new("/tmp/warm.cube")), None).unwrap();
        assert!(vf_full.contains("lut3d=file=/tmp/warm.cube"));
        assert!(!vf_full.contains("blend=all_expr="));

        // Zero LUT intensity emits no lut3d
        g_half.lut_intensity = 0.0;
        let vf_zero =
            build_grade_preview_vf(Some(&g_half), Some(Path::new("/tmp/warm.cube")), None).unwrap();
        assert!(!vf_zero.contains("lut3d="));
    }

    #[test]
    fn resize_rgba_area_bilinear_downscales_upscales_and_guards_empty_or_truncated_inputs() {
        let img_2x2 = vec![
            10, 20, 30, 255, 30, 40, 50, 255, // row 0
            50, 60, 70, 255, 70, 80, 90, 255, // row 1
        ];
        // Identity
        assert_eq!(resize_rgba_area_bilinear(&img_2x2, 2, 2, 2, 2), img_2x2);
        assert_eq!(
            crate::resize_rgba_area_bilinear(&img_2x2, 2, 2, 2, 2),
            img_2x2
        );

        // Downscale 4x4 -> 2x2 averages quadrants accurately
        let mut img_4x4 = vec![0u8; 4 * 4 * 4];
        for y in 0..4usize {
            for x in 0..4usize {
                let idx = (y * 4 + x) * 4;
                let v = if x < 2 && y < 2 {
                    40
                } else if x >= 2 && y < 2 {
                    80
                } else if x < 2 && y >= 2 {
                    120
                } else {
                    200
                };
                img_4x4[idx..idx + 4].copy_from_slice(&[v, v, v, 255]);
            }
        }
        let down = resize_rgba_area_bilinear(&img_4x4, 4, 4, 2, 2);
        assert_eq!(
            down,
            vec![
                40, 40, 40, 255, 80, 80, 80, 255, //
                120, 120, 120, 255, 200, 200, 200, 255
            ]
        );

        // Upscale 2x2 -> 4x4
        let up = resize_rgba_area_bilinear(&img_2x2, 2, 2, 4, 4);
        assert_eq!(up.len(), 4 * 4 * 4);
        assert_eq!(&up[0..4], &[10, 20, 30, 255]);
        assert_eq!(&up[up.len() - 4..], &[70, 80, 90, 255]);

        // Zero-dimension and truncated-slice guards
        assert!(resize_rgba_area_bilinear(&img_2x2, 0, 2, 4, 4).is_empty());
        assert!(resize_rgba_area_bilinear(&img_2x2, 2, 0, 4, 4).is_empty());
        assert!(resize_rgba_area_bilinear(&img_2x2, 2, 2, 0, 4).is_empty());
        assert!(resize_rgba_area_bilinear(&img_2x2, 2, 2, 4, 0).is_empty());
        assert!(resize_rgba_area_bilinear(&img_2x2, 0, 0, 0, 0).is_empty());
        assert!(resize_rgba_area_bilinear(&img_2x2[..8], 2, 2, 4, 4).is_empty());
        assert!(resize_rgba_area_bilinear(&img_2x2[..8], 2, 2, 2, 2).is_empty());

        // Overflow and huge-allocation guards must return empty Vec without panicking
        assert!(resize_rgba_area_bilinear(&[0u8; 16], 2, 2, u32::MAX, u32::MAX).is_empty());
        assert!(resize_rgba_area_bilinear(&[0u8; 16], u32::MAX, u32::MAX, 2, 2).is_empty());
    }

    #[test]
    fn export_and_composite_frame_emit_identical_transform_filters() {
        use crate::export::{ExportPlanOptions, build_export_plan_with_options};
        use chrono::Utc;
        use solaris_core_ir::{
            AspectPreset, AudioSettings, ExportFormat, ExportQuality, ExportRequest,
            MediaIntelligenceManifest,
        };

        let cases: Vec<(&str, Transform2D)> = vec![
            ("identity_opaque", Transform2D::default()),
            (
                "scaled_up_with_offset",
                Transform2D {
                    x: 0.1,
                    y: -0.05,
                    scale: 1.35,
                    rotation_deg: 0.0,
                    opacity: 1.0,
                    smart_reframe: None,
                },
            ),
            (
                "scaled_down_pip",
                Transform2D {
                    x: -0.15,
                    y: 0.2,
                    scale: 0.6,
                    rotation_deg: 0.0,
                    opacity: 1.0,
                    smart_reframe: None,
                },
            ),
            (
                "reframed_rotated_transparent",
                Transform2D {
                    x: 0.05,
                    y: -0.1,
                    scale: 1.25,
                    rotation_deg: 3.5,
                    opacity: 0.75,
                    smart_reframe: Some(SmartReframeBox {
                        x: 0.2,
                        y: 0.1,
                        width: 0.6,
                        height: 0.8,
                    }),
                },
            ),
            (
                "scaled_down_rotated_transparent",
                Transform2D {
                    x: 0.12,
                    y: -0.08,
                    scale: 0.75,
                    rotation_deg: -4.0,
                    opacity: 0.5,
                    smart_reframe: Some(SmartReframeBox {
                        x: 0.1,
                        y: 0.05,
                        width: 0.7,
                        height: 0.9,
                    }),
                },
            ),
        ];

        for (label, transform) in cases {
            let mut project = Project::new_default("transform_parity", AspectPreset::Vertical9x16);
            let w = project.canvas.width;
            let h = project.canvas.height;
            project.media_pool.push(MediaAsset {
                id: "m1".into(),
                name: "clip.mp4".into(),
                kind: MediaKind::Video,
                role_hint: "a_roll".into(),
                path: "/tmp/clip.mp4".into(),
                added_at: Utc::now(),
                intelligence: std::sync::Arc::new(MediaIntelligenceManifest::default()),
            });
            track_mut(&mut project, "v1").clips.push(Clip {
                id: "c1".into(),
                label: "V1".into(),
                start_sec: 0.0,
                duration_sec: 3.0,
                source_in_sec: 0.0,
                transform: transform.clone(),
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
                quality: ExportQuality::High,
                output_name: Some("out.mp4".into()),
                target_lufs: -14.0,
            };
            let plan = build_export_plan_with_options(
                &project,
                &req,
                Path::new("/tmp/out.mp4"),
                ExportPlanOptions::default(),
                &[],
            )
            .expect("export plan should succeed");
            let composite_fc =
                build_composite_frame_filter_complex(w, h, Some(&transform), None, None, 0);

            let tf = VideoTransformFilters::from_transform(&transform, w, h);
            let expected_segment = format!(
                "{}{}{}",
                tf.scale_crop_or_pad, tf.rotation_suffix, tf.opacity_suffix
            );
            assert!(
                plan.filter_complex.contains(&expected_segment),
                "export filter_complex missing expected transform segment for {label}: {expected_segment}\nactual: {}",
                plan.filter_complex
            );
            assert!(
                composite_fc.contains(&expected_segment),
                "composite filter_complex missing expected transform segment for {label}: {expected_segment}\nactual: {composite_fc}"
            );
        }
    }

    #[test]
    fn has_any_visual_solo_only_checks_aroll_and_broll() {
        use solaris_core_ir::AspectPreset;

        let mut project = Project::new_default("solo_check", AspectPreset::Vertical9x16);
        assert!(!has_any_visual_solo(&project));

        // Soloing a non-visual track (e.g., music/audio/overlay) must not trigger visual solo
        if let Some(music) = project
            .tracks
            .iter_mut()
            .find(|t| !matches!(t.kind, TrackKind::ARoll | TrackKind::BRoll))
        {
            std::sync::Arc::make_mut(music).solo = true;
        }
        assert!(!has_any_visual_solo(&project));

        track_mut(&mut project, "v1").solo = true;
        assert!(has_any_visual_solo(&project));
    }

    #[test]
    fn resolve_active_visual_clip_prefers_half_open_at_cut_seams_with_end_fallback() {
        use chrono::Utc;
        use solaris_core_ir::{AspectPreset, AudioSettings, MediaIntelligenceManifest};

        let mut project = Project::new_default("cut_seam", AspectPreset::Landscape16x9);
        for (id, path) in [("m1", "/tmp/a.mp4"), ("m2", "/tmp/b.mp4")] {
            project.media_pool.push(MediaAsset {
                id: id.into(),
                name: format!("{id}.mp4"),
                kind: MediaKind::Video,
                role_hint: "a_roll".into(),
                path: path.into(),
                added_at: Utc::now(),
                intelligence: std::sync::Arc::new(MediaIntelligenceManifest {
                    analyzed: true,
                    duration_sec: 5.0,
                    ..Default::default()
                }),
            });
        }
        let v1 = track_mut(&mut project, "v1");
        v1.clips.push(Clip {
            id: "c1".into(),
            label: "Clip 1".into(),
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
        v1.clips.push(Clip {
            id: "c2".into(),
            label: "Clip 2".into(),
            start_sec: 2.0,
            duration_sec: 2.0,
            source_in_sec: 0.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Media {
                media_id: "m2".into(),
                ken_burns: false,
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        });

        let opts = ActiveVisualClipOptions {
            validate_media_path: false,
            clamp_to_media_eof: false,
        };

        // At cut seam t=2.0, must resolve to incoming clip c2 ([2.0, 4.0)), not outgoing c1
        let at_seam = resolve_active_visual_clip(&project, 2.0, opts)
            .expect("resolve at seam")
            .expect("clip at seam");
        assert_eq!(at_seam.clip.id, "c2");
        assert!((at_seam.local_time_sec - 0.0).abs() < 1e-6);

        // At timeline end t=4.0, no clip starts at 4.0 so inclusive fallback resolves c2
        let at_end = resolve_active_visual_clip(&project, 4.0, opts)
            .expect("resolve at end")
            .expect("clip at end");
        assert_eq!(at_end.clip.id, "c2");
        assert!((at_end.local_time_sec - 2.0).abs() < 1e-6);
    }

    #[test]
    fn run_bounded_indexed_handles_empty_and_runs_single_item_inline() {
        let empty: Vec<Option<Result<usize, ()>>> = run_bounded_indexed(0, false, Ok);
        assert!(empty.is_empty());

        let main_tid = std::thread::current().id();
        let single: Vec<Option<Result<std::thread::ThreadId, ()>>> =
            run_bounded_indexed(1, false, |_| Ok(std::thread::current().id()));
        assert_eq!(single.len(), 1);
        assert_eq!(single[0], Some(Ok(main_tid)));

        assert_eq!(frame_ffmpeg_worker_count(1), 1);
        assert!(frame_ffmpeg_worker_count(8) <= MAX_FRAME_FFMPEG_CONCURRENCY);
        assert!(frame_ffmpeg_worker_count(8) >= 1);
    }

    #[cfg(unix)]
    fn write_solid_png_fixture(path: &Path, rgba_color: [u8; 4]) {
        let w = 16u32;
        let h = 16u32;
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for _ in 0..(w * h) {
            rgba.extend_from_slice(&rgba_color);
        }
        let bytes = encode_png_rgba(w, h, &rgba).expect("encode solid png");
        std::fs::write(path, bytes).expect("write png fixture");
    }

    #[cfg(unix)]
    fn write_executable_stub(path: &Path, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(path, body).expect("write stub script");
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
            .expect("chmod stub script");
    }

    #[cfg(unix)]
    #[test]
    fn extract_keyframes_png_parallel_preserves_order_partial_failures_and_edge_cases() {
        let root = std::env::temp_dir().join(format!("solaris_kf_test_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let _guard = TempDirGuard(root.clone());

        let input = root.join("video.mp4");
        std::fs::write(&input, b"dummy").unwrap();

        // Write distinct PNG fixtures for indices 0..8
        let fixtures_dir = root.join("fixtures");
        std::fs::create_dir_all(&fixtures_dir).unwrap();
        for idx in 0..8u8 {
            write_solid_png_fixture(
                &fixtures_dir.join(format!("kf_{idx:02}.png")),
                [idx.saturating_mul(30).saturating_add(10), 40, 80, 255],
            );
        }

        // Stub script:
        // - kf_00 sleeps longer than later frames so later frames finish first
        // - kf_01 and kf_04 fail after creating a partial file (verifying cleanup)
        let stub = root.join("ffmpeg_kf_partial.sh");
        write_executable_stub(
            &stub,
            &format!(
                r#"#!/bin/sh
for arg in "$@"; do out="$arg"; done
base=$(basename "$out")
case "$base" in
  kf_00.png) sleep 0.12 ;;
  kf_01.png) printf 'partial' > "$out"; echo "fail_kf_01" >&2; exit 1 ;;
  kf_04.png) printf 'partial' > "$out"; echo "fail_kf_04" >&2; exit 1 ;;
  *) sleep 0.02 ;;
esac
cp "{fixtures}/$base" "$out"
"#,
                fixtures = fixtures_dir.display()
            ),
        );
        let tc = MediaToolchain::with_paths(Some(stub), None);

        // 1. Empty timestamps -> Ok(empty) without error
        let empty_dir = root.join("empty_out");
        let empty_res = extract_keyframes_png(&tc, &input, &[], &empty_dir, 320).unwrap();
        assert!(empty_res.is_empty());
        assert!(empty_dir.is_dir());

        // 2. Single timestamp -> inline execution
        let single_dir = root.join("single_out");
        let single_res = extract_keyframes_png(&tc, &input, &[2.5], &single_dir, 320).unwrap();
        assert_eq!(single_res.len(), 1);
        assert!((single_res[0].0 - 2.5).abs() < 1e-9);
        assert_eq!(single_res[0].1, single_dir.join("kf_00.png"));

        // 3. 10 timestamps (capped at 8), including negative and non-finite, with partial failures
        let out_dir = root.join("partial_out");
        let timestamps = [
            -1.0,
            1.0,
            f64::NAN,
            3.0,
            4.0,
            f64::INFINITY,
            6.0,
            7.0,
            8.0,
            9.0,
        ];
        let res = extract_keyframes_png(&tc, &input, &timestamps, &out_dir, 320).unwrap();

        let expected_indices = [0usize, 2, 3, 5, 6, 7];
        let expected_times = [0.0, 0.0, 3.0, 0.0, 6.0, 7.0];
        assert_eq!(res.len(), expected_indices.len());
        for ((got_t, got_path), (&exp_idx, &exp_t)) in res
            .iter()
            .zip(expected_indices.iter().zip(expected_times.iter()))
        {
            assert!((got_t - exp_t).abs() < 1e-9);
            assert_eq!(*got_path, out_dir.join(format!("kf_{exp_idx:02}.png")));
            let expected_bytes =
                std::fs::read(fixtures_dir.join(format!("kf_{exp_idx:02}.png"))).unwrap();
            assert_eq!(std::fs::read(got_path).unwrap(), expected_bytes);
        }
        // Failed files must be cleaned up, and indices >= 8 must never be created
        assert!(!out_dir.join("kf_01.png").exists());
        assert!(!out_dir.join("kf_04.png").exists());
        assert!(!out_dir.join("kf_08.png").exists());

        // 4. All timestamps fail -> returns last error in input index order even if earlier index finishes later
        let stub_all_fail = root.join("ffmpeg_kf_all_fail.sh");
        write_executable_stub(
            &stub_all_fail,
            r#"#!/bin/sh
for arg in "$@"; do out="$arg"; done
base=$(basename "$out")
case "$base" in
  kf_00.png) sleep 0.12 ;;
  *) sleep 0.01 ;;
esac
echo "err_$base" >&2
exit 1
"#,
        );
        let tc_fail = MediaToolchain::with_paths(Some(stub_all_fail), None);
        let fail_dir = root.join("all_fail_out");
        let err = extract_keyframes_png(&tc_fail, &input, &[0.0, 1.0, 2.0, 3.0, 4.0], &fail_dir, 0)
            .unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("err_kf_04.png"),
            "expected last error in index order (err_kf_04.png), got: {msg}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn extract_keyframes_png_enforces_bounded_concurrency() {
        let root = std::env::temp_dir().join(format!("solaris_kf_conc_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let _guard = TempDirGuard(root.clone());

        let fixture = root.join("sample.png");
        write_solid_png_fixture(&fixture, [100, 150, 200, 255]);
        let input = root.join("video.mp4");
        std::fs::write(&input, b"dummy").unwrap();
        let track_dir = root.join("track");
        std::fs::create_dir_all(&track_dir).unwrap();

        let stub = root.join("ffmpeg_conc.sh");
        write_executable_stub(
            &stub,
            &format!(
                r#"#!/bin/sh
track="{track}"
lock="$track/lock"
while ! mkdir "$lock" 2>/dev/null; do sleep 0.005; done
cur=$(cat "$track/cur" 2>/dev/null || echo 0)
cur=$((cur + 1))
echo "$cur" > "$track/cur"
max=$(cat "$track/max" 2>/dev/null || echo 0)
if [ "$cur" -gt "$max" ]; then echo "$cur" > "$track/max"; fi
rmdir "$lock"

sleep 0.15
for arg in "$@"; do out="$arg"; done
cp "{fixture}" "$out"

while ! mkdir "$lock" 2>/dev/null; do sleep 0.005; done
cur=$(cat "$track/cur" 2>/dev/null || echo 1)
cur=$((cur - 1))
echo "$cur" > "$track/cur"
rmdir "$lock"
"#,
                track = track_dir.display(),
                fixture = fixture.display()
            ),
        );

        let tc = MediaToolchain::with_paths(Some(stub), None);
        let out_dir = root.join("out");
        let timestamps = [0.5, 1.5, 2.5, 3.5, 4.5, 5.5, 6.5, 7.5];
        let res = extract_keyframes_png(&tc, &input, &timestamps, &out_dir, 320).unwrap();
        assert_eq!(res.len(), 8);

        let max_conc: usize = std::fs::read_to_string(track_dir.join("max"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(
            max_conc <= MAX_FRAME_FFMPEG_CONCURRENCY,
            "max concurrency {max_conc} exceeded cap {MAX_FRAME_FFMPEG_CONCURRENCY}"
        );
        let cpus = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1);
        if cpus >= 2 {
            assert!(
                max_conc >= 2,
                "expected concurrent keyframe extraction on {cpus}-core host, got max concurrency {max_conc}"
            );
        }
    }

    #[test]
    fn build_look_comparison_filter_complex_handles_single_and_multi_presets() {
        let grade = ColorGrade::default();

        let single = build_look_comparison_filter_complex(&grade, &["solar-warm".into()], 320);
        assert!(
            single.starts_with(
                "[0:v]trim=end_frame=1,setpts=PTS-STARTPTS,scale='min(320,iw)':-2,format=rgb24[base];"
            ),
            "unexpected single-preset prefix: {single}"
        );
        assert!(
            !single.contains("split="),
            "single preset must omit split: {single}"
        );
        assert!(
            !single.contains("concat="),
            "single preset must omit concat: {single}"
        );
        assert!(
            single.ends_with("[out]"),
            "single preset must map directly to [out]: {single}"
        );

        let presets: Vec<String> = vec![
            "solar-warm".into(),
            "teal-orange".into(),
            "noir-contrast".into(),
            "clean-editorial".into(),
            "vintage-film".into(),
        ];
        let multi = build_look_comparison_filter_complex(&grade, &presets, 321);
        assert!(
            multi.starts_with(
                "[0:v]trim=end_frame=1,setpts=PTS-STARTPTS,scale='min(320,iw)':-2,format=rgb24,split=5[b0][b1][b2][b3][b4];"
            ),
            "unexpected multi-preset prefix: {multi}"
        );
        for idx in 0..5 {
            assert!(
                multi.contains(&format!("[b{idx}]")),
                "missing split input [b{idx}]: {multi}"
            );
            assert!(
                multi.contains(&format!("[t{idx}]")),
                "missing graded output [t{idx}]: {multi}"
            );
        }
        assert!(
            multi.ends_with("[t0][t1][t2][t3][t4]concat=n=5:v=1:a=0,setpts=N/TB[out]"),
            "missing concat tail: {multi}"
        );

        let tc = MediaToolchain::from_env();
        if tc.ffmpeg_path.is_some() {
            let mut project =
                Project::new_default("look-cmp-live", solaris_core_ir::AspectPreset::Vertical9x16);
            project.active_grade = grade;
            let bytes = render_look_comparison_sheet_bytes(&tc, &project, 0.0, &presets, 160)
                .expect("live ffmpeg look comparison must emit all 5 presets");
            let (w, h, _) = decode_png_rgba(&bytes).expect("valid PNG sheet");
            assert!(w >= 800 && h > 0, "expected 5-tile sheet, got {w}x{h}");
        }
    }

    #[test]
    fn read_png_dimensions_from_bytes_validates_ihdr_without_zlib() {
        let mut header_only = Vec::new();
        header_only.extend_from_slice(&PNG_SIGNATURE);
        header_only.extend_from_slice(&13u32.to_be_bytes());
        header_only.extend_from_slice(b"IHDR");
        header_only.extend_from_slice(&320u32.to_be_bytes());
        header_only.extend_from_slice(&180u32.to_be_bytes());
        assert_eq!(
            read_png_dimensions_from_bytes(&header_only).unwrap(),
            (320, 180)
        );

        // Truncated header
        assert!(read_png_dimensions_from_bytes(&header_only[..23]).is_err());

        // Bad signature
        let mut bad_sig = header_only.clone();
        bad_sig[0] = 0;
        assert!(read_png_dimensions_from_bytes(&bad_sig).is_err());

        // Wrong IHDR length
        let mut bad_len = header_only.clone();
        bad_len[11] = 12;
        assert!(read_png_dimensions_from_bytes(&bad_len).is_err());

        // Wrong chunk type
        let mut bad_type = header_only.clone();
        bad_type[12..16].copy_from_slice(b"IDAT");
        assert!(read_png_dimensions_from_bytes(&bad_type).is_err());

        // Zero or oversized dimensions
        let mut zero_w = header_only.clone();
        zero_w[16..20].copy_from_slice(&0u32.to_be_bytes());
        assert!(read_png_dimensions_from_bytes(&zero_w).is_err());

        let mut huge_h = header_only;
        huge_h[20..24].copy_from_slice(&(MAX_PNG_DIM + 1).to_be_bytes());
        assert!(read_png_dimensions_from_bytes(&huge_h).is_err());
    }

    #[test]
    fn split_png_stream_parses_concatenated_frames_and_rejects_truncation() {
        let png_a = encode_png_rgba(2, 2, &[255, 0, 0, 255].repeat(4)).unwrap();
        let png_b = encode_png_rgba(2, 2, &[0, 255, 0, 255].repeat(4)).unwrap();
        let png_c = encode_png_rgba(2, 2, &[0, 0, 255, 255].repeat(4)).unwrap();

        assert!(split_png_stream(&[]).unwrap().is_empty());

        let single = split_png_stream(&png_a).unwrap();
        assert_eq!(single.len(), 1);
        assert_eq!(single[0], png_a);

        let mut stream = Vec::new();
        stream.extend_from_slice(&png_a);
        stream.extend_from_slice(&png_b);
        stream.extend_from_slice(&png_c);
        let parsed = split_png_stream(&stream).unwrap();
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0], png_a);
        assert_eq!(parsed[1], png_b);
        assert_eq!(parsed[2], png_c);

        // Truncated second frame (missing IEND / bytes)
        assert!(split_png_stream(&stream[..stream.len() - 5]).is_err());
        // Trailing garbage after valid PNG
        let mut trailing = png_a.clone();
        trailing.extend_from_slice(b"junk");
        assert!(split_png_stream(&trailing).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn render_look_comparison_sheet_invokes_ffmpeg_once_and_preserves_tile_order() {
        use solaris_core_ir::AspectPreset;

        let root =
            std::env::temp_dir().join(format!("solaris_look_single_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let _guard = TempDirGuard(root.clone());

        let tile_colors: [[u8; 4]; 5] = [
            [220, 40, 40, 255],
            [40, 220, 40, 255],
            [40, 40, 220, 255],
            [220, 220, 40, 255],
            [40, 220, 220, 255],
        ];
        let stream_fixture = root.join("stream.bin");
        let mut stream_bytes = Vec::new();
        for color in &tile_colors {
            let mut rgba = Vec::with_capacity(160 * 90 * 4);
            for _ in 0..(160 * 90) {
                rgba.extend_from_slice(color);
            }
            stream_bytes.extend_from_slice(&encode_png_rgba(160, 90, &rgba).unwrap());
        }
        std::fs::write(&stream_fixture, &stream_bytes).unwrap();

        let count_file = root.join("invocations.log");
        let args_file = root.join("args.log");
        let stub = root.join("ffmpeg_single_look.sh");
        write_executable_stub(
            &stub,
            &format!(
                r#"#!/bin/sh
echo "call" >> "{count_file}"
printf '%s\n' "$@" > "{args_file}"
cat "{stream_fixture}"
"#,
                count_file = count_file.display(),
                args_file = args_file.display(),
                stream_fixture = stream_fixture.display()
            ),
        );

        let project = Project::new_default("look_single", AspectPreset::Landscape16x9);
        let presets: Vec<String> = vec![
            "solar-warm".into(),
            "teal-orange".into(),
            "noir-contrast".into(),
            "clean-editorial".into(),
            "vintage-film".into(),
        ];
        let tc = MediaToolchain::with_paths(Some(stub), None);
        let out_sheet = root.join("sheet.png");

        let rendered =
            render_look_comparison_sheet(&tc, &project, 0.5, &presets, &out_sheet, 160).unwrap();
        assert_eq!(rendered, out_sheet);

        let invocations = std::fs::read_to_string(&count_file)
            .unwrap()
            .lines()
            .count();
        assert_eq!(
            invocations, 1,
            "expected exactly 1 FFmpeg invocation per sheet, got {invocations}"
        );

        let recorded_args = std::fs::read_to_string(&args_file).unwrap();
        assert!(recorded_args.contains("-filter_complex"));
        assert!(recorded_args.contains("testsrc2=s=160x90"));
        assert!(recorded_args.contains("split=5[b0][b1][b2][b3][b4]"));
        assert!(recorded_args.contains("concat=n=5:v=1:a=0,setpts=N/TB[out]"));
        assert!(recorded_args.contains("image2pipe"));
        assert!(recorded_args.contains("pipe:1"));

        // Verify tiles were composed in exact input preset order [0, 1, 2, 3, 4]
        let sheet_bytes = std::fs::read(&out_sheet).unwrap();
        let (sheet_w, sheet_h, rgba) = decode_png_rgba(&sheet_bytes).unwrap();
        let tile_w = 160u32;
        let sample_y =
            SHEET_PADDING + SHEET_LABEL_HEIGHT + (sheet_h - SHEET_PADDING - SHEET_LABEL_HEIGHT) / 2;
        for (idx, expected) in tile_colors.iter().enumerate() {
            let sample_x = SHEET_PADDING + (idx as u32) * (tile_w + SHEET_PADDING) + tile_w / 2;
            let offset = ((sample_y * sheet_w + sample_x) * 4) as usize;
            let pixel = &rgba[offset..offset + 4];
            assert_eq!(
                pixel, expected,
                "tile {idx} pixel mismatch at ({sample_x}, {sample_y})"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn render_look_comparison_sheet_fails_cleanly_on_nonzero_exit_and_truncated_stdout() {
        use solaris_core_ir::AspectPreset;

        let root =
            std::env::temp_dir().join(format!("solaris_look_errors_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let _guard = TempDirGuard(root.clone());

        let project = Project::new_default("look_errors", AspectPreset::Landscape16x9);
        let presets: Vec<String> = vec!["solar-warm".into(), "teal-orange".into()];

        // Case 1: Non-zero FFmpeg exit
        let fail_stub = root.join("ffmpeg_fail.sh");
        write_executable_stub(
            &fail_stub,
            "#!/bin/sh\necho 'simulated filter error' >&2\nexit 1\n",
        );
        let tc_fail = MediaToolchain::with_paths(Some(fail_stub), None);
        let out_fail = root.join("sheet_fail.png");
        let err = render_look_comparison_sheet(&tc_fail, &project, 0.5, &presets, &out_fail, 160)
            .unwrap_err();
        assert!(
            matches!(err, MediaError::ProcessFailed(ref msg) if msg.contains("simulated filter error")),
            "expected ProcessFailed with stderr, got: {err:?}"
        );
        assert!(!out_fail.exists());

        // Case 2: Fewer than N PNG frames emitted on stdout
        let single_png = root.join("one.png");
        write_solid_png_fixture(&single_png, [100, 120, 140, 255]);
        let short_stub = root.join("ffmpeg_short.sh");
        write_executable_stub(
            &short_stub,
            &format!("#!/bin/sh\ncat \"{}\"\n", single_png.display()),
        );
        let tc_short = MediaToolchain::with_paths(Some(short_stub), None);
        let out_short = root.join("sheet_short.png");
        let err = render_look_comparison_sheet(&tc_short, &project, 0.5, &presets, &out_short, 160)
            .unwrap_err();
        assert!(
            matches!(err, MediaError::ProcessFailed(_)),
            "expected ProcessFailed on short PNG stream, got: {err:?}"
        );
        assert!(!out_short.exists());

        // Case 3: Truncated PNG bytes on stdout
        let trunc_png = root.join("trunc.png");
        let full_bytes = std::fs::read(&single_png).unwrap();
        std::fs::write(&trunc_png, &full_bytes[..full_bytes.len() - 6]).unwrap();
        let trunc_stub = root.join("ffmpeg_trunc.sh");
        write_executable_stub(
            &trunc_stub,
            &format!("#!/bin/sh\ncat \"{}\"\n", trunc_png.display()),
        );
        let tc_trunc = MediaToolchain::with_paths(Some(trunc_stub), None);
        let out_trunc = root.join("sheet_trunc.png");
        let err = render_look_comparison_sheet(
            &tc_trunc,
            &project,
            0.5,
            &["solar-warm".into()],
            &out_trunc,
            160,
        )
        .unwrap_err();
        assert!(
            matches!(err, MediaError::ProcessFailed(_)),
            "expected ProcessFailed on truncated PNG stream, got: {err:?}"
        );
        assert!(!out_trunc.exists());
    }

    #[test]
    fn resolve_scaled_canvas_dimensions_handles_fallbacks_and_scaling() {
        for (cw, ch, max_w, expected) in [
            (0, 1, None, (1080, 1920)),
            (1081, 1921, None, (1080, 1920)),
            (1080, 1920, Some(540), (540, 960)),
            (1080, 1920, Some(541), (540, 960)),
            (1080, 1920, Some(1), (1080, 1920)),
            (1080, 1920, Some(1080), (1080, 1920)),
            (1080, 1920, Some(2000), (1080, 1920)),
            (10000, 4, Some(2), (2, 2)),
        ] {
            assert_eq!(resolve_scaled_canvas_dimensions(cw, ch, max_w), expected);
        }
    }

    #[test]
    fn ensure_output_parent_dir_creates_nested_dirs_and_allows_bare_filename() {
        ensure_output_parent_dir(Path::new("frame.png")).unwrap();
        let root =
            std::env::temp_dir().join(format!("solaris_parent_dir_{}", uuid::Uuid::new_v4()));
        let _guard = TempDirGuard(root.clone());
        let nested_png = root.join("a/b/c/frame.png");
        ensure_output_parent_dir(&nested_png).unwrap();
        assert!(nested_png.parent().unwrap().is_dir());
    }
}
