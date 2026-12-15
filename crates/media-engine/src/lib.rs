pub mod analyze;
pub mod error;
pub mod export;
pub mod ffmpeg;
pub mod frames;
pub mod gfx_render;
pub mod lut;
pub mod probe;
pub mod s3_storage;
pub mod storage;
pub mod transcribe;

pub use analyze::{
    analyze_media_file, compute_peaks_from_f32_samples, detect_beats_from_f32_samples,
    detect_scene_cuts, detect_silences, estimate_default_reframe, extract_waveform_and_beats,
    extract_waveform_peaks, generate_llm_video_proxy, generate_proxy, generate_proxy_with_encoders,
    measure_loudness, parse_ebur128_integrated_lufs, parse_scdet_stderr,
    parse_silencedetect_stderr, probe_and_analyze_fast,
};
pub use error::MediaError;
pub use export::{
    ExportFfmpegPlan, ExportPlanOptions, LookPresetSpec, NAMED_LOOK_PRESETS,
    append_color_grade_filters, build_atempo_filters, build_color_grade_core_filters,
    build_export_plan, build_export_plan_with_options, build_video_setpts_expr,
    escape_ffmpeg_filter_path, execute_export, execute_export_with_progress,
    resolve_effective_color_grade, xfade_transition_name,
};
pub use ffmpeg::{MediaToolchain, ToolchainCapabilities, detect_chromium_binary};
pub use frames::{
    ActiveVisualClipOptions, CompositeFrameOptions, FrameDiffMetrics, PlannedSeamStrip,
    REVIEW_SEAM_OFFSETS, REVIEW_SHEET_BEAT_WIDTH, REVIEW_SHEET_PAGE_SIZE, REVIEW_SHEET_PHONE_WIDTH,
    REVIEW_SHEET_SEAM_WIDTH, ResolvedVisualClip, ReviewSheetConfig, ReviewSheetMode,
    ReviewSheetTile, build_grade_preview_vf, capture_composited_frame_png, capture_frame_png,
    capture_graded_frame_png, capture_overlay_only_frame_png, collect_beat_timestamps,
    collect_cut_seam_strips, collect_cut_seam_timestamps, collect_phone_360_timestamps,
    compare_rgba_frames, compose_review_sheet_png, decode_png_rgba, encode_png_rgba,
    extract_keyframes_png, has_any_visual_solo, render_look_comparison_sheet,
    resize_rgba_area_bilinear, resolve_active_visual_clip,
};
pub use gfx_render::{
    BrandFontData, BrandFontFace, ClipGfxDomAudit, GfxDomAuditFinding, GfxDomAuditReport,
    OverlayImageSpec, OverlayRenderProgress, audit_project_gfx_via_chromium,
    audit_single_gfx_clip_via_chromium, build_caption_overlay_html, build_overlay_html,
    path_to_file_uri, render_project_overlays_via_chromium,
    render_project_overlays_via_chromium_with_assets,
    render_project_overlays_via_chromium_with_progress, render_single_frame_overlays_via_chromium,
    suggest_compliant_foreground_color, wcag_contrast_ratio,
};
pub use lut::{ParsedCubeLut, parse_cube_file, parse_cube_str};
pub use probe::{ProbeSummary, parse_ffprobe_json, probe_media};
pub use s3_storage::{S3Storage, S3StorageConfig};
pub use storage::{AssetStorage, LocalFsStorage};
pub use transcribe::{
    discover_whisper_model, extract_audio_for_stt, parse_whisper_json,
    transcribe_via_ffmpeg_whisper, transcribe_via_ffmpeg_whisper_checked,
    transcribe_via_whisper_cli, validate_language_code,
};
