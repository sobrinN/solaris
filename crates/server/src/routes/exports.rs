use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use chrono::Utc;
use uuid::Uuid;

use solaris_core_ir::{
    ClipKind, EngineEvent, ExportFormat, ExportJobStatus, ExportRequest, ExportState, LogEntry,
    LogLevel, SavedCodeAsset, TrackKind,
};
use solaris_media_engine::{
    ExportPlanOptions, execute_export_with_progress,
    render_project_overlays_via_chromium_with_progress,
};

struct TempDirCleanupGuard(PathBuf);

impl Drop for TempDirCleanupGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

use crate::routes::media::{sanitize_file_name, stream_file_with_range};
use crate::state::{
    AppState, DEFAULT_BATCH_RESOLVE_CONCURRENCY, map_storage_error, validate_safe_id,
};

async fn update_existing_export_job(
    state: &AppState,
    job_id: &str,
    status: ExportJobStatus,
) -> bool {
    let mut jobs = state.inner.export_jobs.write().await;
    if let Some(slot) = jobs.get_mut(job_id) {
        *slot = status;
        true
    } else {
        false
    }
}

#[derive(Clone)]
struct ExportJobReporter {
    state: AppState,
    project_id: String,
    job_id: String,
}

impl ExportJobReporter {
    fn new(state: AppState, project_id: String, job_id: String) -> Self {
        Self {
            state,
            project_id,
            job_id,
        }
    }

    fn build_status(
        &self,
        state: ExportState,
        progress: f32,
        stage_label: impl Into<String>,
        output_path: Option<String>,
        error: Option<String>,
    ) -> ExportJobStatus {
        ExportJobStatus {
            id: self.job_id.clone(),
            project_id: self.project_id.clone(),
            state,
            progress,
            stage_label: stage_label.into(),
            output_path,
            error,
            updated_at: Utc::now(),
        }
    }

    fn log(&self, level: LogLevel, message: impl Into<String>, details: Option<String>) {
        self.state.push_log(LogEntry {
            id: Uuid::new_v4().to_string(),
            timestamp: Utc::now(),
            level,
            source: "export".to_string(),
            project_id: Some(self.project_id.clone()),
            run_id: Some(self.job_id.clone()),
            agent_id: None,
            message: message.into(),
            details,
        });
    }

    async fn update_and_emit(&self, status: ExportJobStatus) {
        if update_existing_export_job(&self.state, &self.job_id, status.clone()).await {
            self.state.emit(EngineEvent::ExportProgress {
                project_id: self.project_id.clone(),
                job: status,
            });
        }
    }

    async fn report_stage(
        &self,
        state: ExportState,
        progress: f32,
        stage_label: impl Into<String>,
        log_message: impl Into<String>,
    ) {
        let status = self.build_status(state, progress, stage_label, None, None);
        self.update_and_emit(status).await;
        self.log(LogLevel::Info, log_message, None);
    }

    async fn report_failed(
        &self,
        progress: f32,
        stage_label: impl Into<String>,
        error: impl Into<String>,
        log_message: impl Into<String>,
    ) {
        let error = error.into();
        let status = self.build_status(
            ExportState::Failed,
            progress,
            stage_label,
            None,
            Some(error.clone()),
        );
        self.update_and_emit(status).await;
        self.log(LogLevel::Error, log_message, Some(error));
    }

    async fn report_completed(&self, output_path: String, log_message: impl Into<String>) {
        let status = self.build_status(
            ExportState::Completed,
            1.0,
            "Export complete",
            Some(output_path.clone()),
            None,
        );
        self.update_and_emit(status).await;
        self.log(LogLevel::Info, log_message, Some(output_path));
    }

    fn try_report_progress(
        &self,
        state: ExportState,
        progress: f32,
        stage_label: impl Into<String>,
    ) {
        let prog_job = self.build_status(state, progress, stage_label, None, None);
        let mut existed = true;
        if let Ok(mut jobs) = self.state.inner.export_jobs.try_write() {
            if let Some(slot) = jobs.get_mut(&self.job_id) {
                *slot = prog_job.clone();
            } else {
                existed = false;
            }
        }
        if existed {
            self.state.emit(EngineEvent::ExportProgress {
                project_id: self.project_id.clone(),
                job: prog_job,
            });
        }
    }
}

pub async fn start_export(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<ExportRequest>,
) -> Result<(StatusCode, Json<ExportJobStatus>), (StatusCode, String)> {
    let initial = enqueue_export_job(&state, &id, req).await?;
    Ok((StatusCode::ACCEPTED, Json(initial)))
}

pub async fn enqueue_export_job(
    state: &AppState,
    id: &str,
    req: ExportRequest,
) -> Result<ExportJobStatus, (StatusCode, String)> {
    let id = id.to_string();
    validate_safe_id(&id)?;
    let mut project = {
        let guard = state.inner.projects.read().await;
        let engine = guard
            .get(&id)
            .ok_or_else(|| (StatusCode::NOT_FOUND, format!("project '{id}' not found")))?;
        engine.project().clone()
    };
    state.flush_project(&id).await;

    let (brand_tokens, brand_default_lut) =
        state.load_brand_metadata(&project.brand_playbook_id).await;

    let workspace_assets: Vec<SavedCodeAsset> =
        state.inner.assets.read().await.values().cloned().collect();

    // Resolve all referenced media_pool paths and clip-level LUT paths through AssetStorage
    // so S3 objects are cached locally and external/SSRF paths are blocked before FFmpeg runs.
    let mut referenced_media_ids: HashSet<String> = HashSet::new();
    for track in &project.tracks {
        if track.muted {
            continue;
        }
        for clip in &track.clips {
            if let ClipKind::Media { media_id, .. } = &clip.payload {
                referenced_media_ids.insert(media_id.clone());
            }
        }
    }
    let mut paths_to_resolve: Vec<String> = Vec::new();
    for asset in &project.media_pool {
        if referenced_media_ids.contains(&asset.id) {
            if asset.path.trim().is_empty() {
                return Err((
                    StatusCode::BAD_REQUEST,
                    format!(
                        "referenced media '{}' has no readable file path",
                        asset.name
                    ),
                ));
            }
            paths_to_resolve.push(asset.path.clone());
        }
    }
    for track in &project.tracks {
        if track.muted {
            continue;
        }
        for clip in &track.clips {
            if let ClipKind::Grade { grade } = &clip.payload
                && let Some(raw_clip_lut) =
                    grade.lut_path.as_deref().filter(|s| !s.trim().is_empty())
            {
                paths_to_resolve.push(raw_clip_lut.to_string());
            }
        }
    }

    let raw_default_lut = project
        .active_grade
        .lut_path
        .clone()
        .or(brand_default_lut)
        .filter(|s| !s.trim().is_empty());
    if let Some(ref p) = raw_default_lut {
        paths_to_resolve.push(p.clone());
    }

    let resolved_paths: HashMap<String, Result<PathBuf, (StatusCode, String)>> = state
        .resolve_readable_paths_concurrent(paths_to_resolve, DEFAULT_BATCH_RESOLVE_CONCURRENCY)
        .await
        .into_iter()
        .map(|(k, v)| (k, v.map_err(map_storage_error)))
        .collect();

    for asset in &mut project.media_pool {
        if referenced_media_ids.contains(&asset.id) {
            let safe = match resolved_paths.get(&asset.path) {
                Some(Ok(path)) => path,
                Some(Err(err)) => return Err(err.clone()),
                None => {
                    return Err((
                        StatusCode::INTERNAL_SERVER_ERROR,
                        format!("missing resolved path for media '{}'", asset.name),
                    ));
                }
            };
            asset.path = safe.to_string_lossy().to_string();
        }
    }
    for track in &mut project.tracks {
        if track.muted {
            continue;
        }
        let has_clip_lut = track.clips.iter().any(|clip| {
            matches!(
                &clip.payload,
                ClipKind::Grade { grade }
                    if grade.lut_path.as_deref().is_some_and(|s| !s.trim().is_empty())
            )
        });
        if !has_clip_lut {
            continue;
        }
        for clip in &mut Arc::make_mut(track).clips {
            if let ClipKind::Grade { grade } = &mut clip.payload
                && let Some(raw_clip_lut) = grade.lut_path.clone().filter(|s| !s.trim().is_empty())
            {
                let safe_lut = match resolved_paths.get(&raw_clip_lut) {
                    Some(Ok(path)) => path,
                    Some(Err(err)) => return Err(err.clone()),
                    None => {
                        return Err((
                            StatusCode::INTERNAL_SERVER_ERROR,
                            format!("missing resolved path for clip LUT '{raw_clip_lut}'"),
                        ));
                    }
                };
                grade.lut_path = Some(safe_lut.to_string_lossy().to_string());
            }
        }
    }

    let resolved_lut_path: Option<PathBuf> = match raw_default_lut {
        Some(p) => {
            let safe_lut = match resolved_paths.get(&p) {
                Some(Ok(path)) => path.clone(),
                Some(Err(err)) => return Err(err.clone()),
                None => {
                    return Err((
                        StatusCode::INTERNAL_SERVER_ERROR,
                        format!("missing resolved path for LUT '{p}'"),
                    ));
                }
            };
            Some(safe_lut)
        }
        None => None,
    };

    let job_id = Uuid::new_v4().to_string();
    let short_job = &job_id[..8];
    let ext = match req.format {
        ExportFormat::Mp4 => "mp4",
        ExportFormat::MovProRes4444 => "mov",
        ExportFormat::WebmAlpha => "webm",
    };
    let base_name = req
        .output_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&project.name);
    let safe_base = sanitize_file_name(base_name);
    let output_path = state
        .inner
        .workspace_dir
        .join("exports")
        .join(format!("{safe_base}_{short_job}.{ext}"));

    let initial = ExportJobStatus {
        id: job_id.clone(),
        project_id: id.clone(),
        state: ExportState::Queued,
        progress: 0.05,
        stage_label: "Queued for dual-path render".to_string(),
        output_path: None,
        error: None,
        updated_at: Utc::now(),
    };
    let job_cancel = state.inner.shutdown.child_token();
    state
        .inner
        .export_cancels
        .write()
        .await
        .insert(job_id.clone(), job_cancel.clone());
    {
        let mut jobs = state.inner.export_jobs.write().await;
        while jobs.len() >= 64 {
            if let Some(oldest_id) = jobs
                .iter()
                .filter(|(_, j)| matches!(j.state, ExportState::Completed | ExportState::Failed))
                .min_by_key(|(_, j)| j.updated_at)
                .map(|(k, _)| k.clone())
            {
                jobs.remove(&oldest_id);
            } else {
                break;
            }
        }
        jobs.insert(job_id.clone(), initial.clone());
    }
    state.emit(EngineEvent::ExportProgress {
        project_id: id.clone(),
        job: initial.clone(),
    });

    let state_bg = state.clone();
    let job_id_bg = job_id.clone();
    state.spawn_background_task(async move {
        struct ExportCancelGuard {
            state: AppState,
            job_id: String,
        }
        impl Drop for ExportCancelGuard {
            fn drop(&mut self) {
                if let Ok(mut cancels) = self.state.inner.export_cancels.try_write() {
                    cancels.remove(&self.job_id);
                } else {
                    let state = self.state.clone();
                    let jid = self.job_id.clone();
                    tokio::spawn(async move {
                        state.inner.export_cancels.write().await.remove(&jid);
                    });
                }
            }
        }
        let _cancel_guard = ExportCancelGuard {
            state: state_bg.clone(),
            job_id: job_id_bg.clone(),
        };

        let _export_permit = tokio::select! {
            res = state_bg.inner.export_semaphore.clone().acquire_owned() => match res {
                Ok(permit) => permit,
                Err(_) => return,
            },
            _ = job_cancel.cancelled() => return,
        };
        if job_cancel.is_cancelled() {
            return;
        }

        let reporter = ExportJobReporter::new(state_bg.clone(), id, job_id_bg.clone());

        let export_started = Instant::now();
        let has_overlays = project.tracks.iter().any(|t| {
            !t.muted && matches!(t.kind, TrackKind::Gfx | TrackKind::Text) && !t.clips.is_empty()
        });
        let output_file_name = output_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("export")
            .to_string();

        reporter.log(
            LogLevel::Info,
            format!(
                "Export started ({:?}, {:?}, overlays={}, output={output_file_name})",
                req.format, req.quality, has_overlays
            ),
            None,
        );

        let overlay_tmp_dir = state_bg
            .inner
            .workspace_dir
            .join("exports")
            .join(format!(".tmp_{job_id_bg}"));
        let _overlay_tmp_guard = TempDirCleanupGuard(overlay_tmp_dir.clone());

        let overlay_images = if has_overlays {
            if state_bg.inner.toolchain.chromium_path.is_none() {
                reporter
                    .report_failed(
                        0.1,
                        "Export failed: headless Chromium unavailable",
                        "Project contains active GFX/Caption overlays, but headless Chromium is not installed (set SOLARIS_CHROME_PATH or install chromium).",
                        "Export failed: headless Chromium unavailable",
                    )
                    .await;
                return;
            }

            reporter
                .report_stage(
                    ExportState::RenderingGfx,
                    0.15,
                    "Rendering GFX & caption overlays via Chromium",
                    "Rendering GFX & caption overlays via Chromium",
                )
                .await;

            let overlay_started = Instant::now();
            let brand_fonts = state_bg
                .load_brand_fonts_cached(&project.brand_playbook_id)
                .await;
            let tc = state_bg.inner.toolchain.clone();
            let proj_clone = project.clone();
            let tokens_clone = brand_tokens.clone();
            let assets_clone = workspace_assets.clone();
            let tmp_clone = overlay_tmp_dir.clone();
            let reporter_ov = reporter.clone();
            let render_handle = tokio::task::spawn_blocking(move || {
                let mut last_emit: Option<Instant> = None;
                let mut next_log_milestone = 25u32;
                render_project_overlays_via_chromium_with_progress(
                    &tc,
                    &proj_clone,
                    &tokens_clone,
                    &assets_clone,
                    &brand_fonts,
                    &tmp_clone,
                    |ov_prog| {
                        let total = ov_prog.total_frames.max(1);
                        let pct = ((ov_prog.completed_frames * 100) / total) as u32;
                        if pct >= next_log_milestone && next_log_milestone < 100 {
                            while pct >= next_log_milestone && next_log_milestone < 100 {
                                next_log_milestone += 25;
                            }
                            reporter_ov.log(
                                LogLevel::Info,
                                format!(
                                    "Overlay render progress: {}/{} frames ({pct}%, {:.1}s elapsed)",
                                    ov_prog.completed_frames,
                                    total,
                                    overlay_started.elapsed().as_secs_f64()
                                ),
                                None,
                            );
                        }
                        let is_final = ov_prog.completed_frames >= ov_prog.total_frames;
                        if is_final
                            || last_emit
                                .is_none_or(|prev| prev.elapsed() >= Duration::from_millis(250))
                        {
                            last_emit = Some(Instant::now());
                            let frac = (ov_prog.completed_frames as f32 / total as f32)
                                .clamp(0.0, 1.0);
                            let scaled = 0.15 + frac * 0.45;
                            reporter_ov.try_report_progress(
                                ExportState::RenderingGfx,
                                scaled,
                                ov_prog.stage_label,
                            );
                        }
                    },
                )
            });
            let render_res = tokio::select! {
                res = render_handle => res,
                _ = job_cancel.cancelled() => return,
            };

            match render_res {
                Ok(Ok(specs)) => {
                    reporter.log(
                        LogLevel::Info,
                        format!(
                            "Chromium overlay render complete ({} layer(s) in {:.1}s)",
                            specs.len(),
                            overlay_started.elapsed().as_secs_f64()
                        ),
                        None,
                    );
                    specs
                }
                Ok(Err(err)) => {
                    reporter
                        .report_failed(
                            0.15,
                            "Export failed during overlay rendering",
                            format!("Overlay render failed: {err}"),
                            format!(
                                "Export failed during Chromium overlay rendering after {:.1}s",
                                export_started.elapsed().as_secs_f64()
                            ),
                        )
                        .await;
                    return;
                }
                Err(join_err) => {
                    reporter
                        .report_failed(
                            0.15,
                            "Export overlay render task panicked",
                            format!("Overlay render task panicked: {join_err}"),
                            format!(
                                "Export failed during Chromium overlay rendering after {:.1}s",
                                export_started.elapsed().as_secs_f64()
                            ),
                        )
                        .await;
                    return;
                }
            }
        } else {
            Vec::new()
        };

        if job_cancel.is_cancelled() {
            return;
        }

        let compose_base = if has_overlays { 0.60_f32 } else { 0.15_f32 };
        let compose_span = 0.98_f32 - compose_base;
        reporter
            .report_stage(
                ExportState::Compositing,
                compose_base,
                "Compositing timeline & -14 LUFS audio master",
                "Compositing timeline & -14 LUFS audio master via FFmpeg",
            )
            .await;

        let toolchain = state_bg.inner.toolchain.clone();
        let hw_encoders = state_bg.inner.capabilities.hw_encoders.clone();
        let out_clone = output_path.clone();
        let reporter_prog = reporter.clone();

        let compose_handle = tokio::task::spawn_blocking(move || {
            let mut last_emit = Instant::now();
            execute_export_with_progress(
                &toolchain,
                &project,
                &req,
                &out_clone,
                ExportPlanOptions {
                    overlay_sequence_dir: None,
                    overlay_images: &overlay_images,
                    resolved_lut_path: resolved_lut_path.as_deref(),
                },
                &hw_encoders,
                |frac| {
                    if last_emit.elapsed() >= Duration::from_millis(250) {
                        last_emit = Instant::now();
                        let scaled = compose_base + frac * compose_span;
                        reporter_prog.try_report_progress(
                            ExportState::Compositing,
                            scaled,
                            "Compositing timeline & -14 LUFS audio master",
                        );
                    }
                },
            )
        });
        let res = tokio::select! {
            res = compose_handle => res,
            _ = job_cancel.cancelled() => return,
        };

        let _ = tokio::fs::remove_dir_all(&overlay_tmp_dir).await;

        match res {
            Ok(Ok(final_path)) => {
                let rel_key = format!(
                    "exports/{}",
                    final_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("export.mp4")
                );
                let storage = state_bg.inner.storage.clone();
                let fp_clone = final_path.clone();
                let synced_output =
                    tokio::task::spawn_blocking(move || storage.sync_file(&rel_key, &fp_clone))
                        .await
                        .ok()
                        .and_then(Result::ok)
                        .unwrap_or_else(|| final_path.to_string_lossy().to_string());
                let total_elapsed = export_started.elapsed().as_secs_f64();
                reporter
                    .report_completed(
                        synced_output,
                        format!("Export completed successfully in {total_elapsed:.1}s"),
                    )
                    .await;
            }
            Ok(Err(e)) => {
                let total_elapsed = export_started.elapsed().as_secs_f64();
                reporter
                    .report_failed(
                        compose_base,
                        "Export failed",
                        e.to_string(),
                        format!("Export failed ({total_elapsed:.1}s)"),
                    )
                    .await;
            }
            Err(e) => {
                let total_elapsed = export_started.elapsed().as_secs_f64();
                reporter
                    .report_failed(
                        compose_base,
                        "Export task panicked",
                        e.to_string(),
                        format!("Export task panicked ({total_elapsed:.1}s)"),
                    )
                    .await;
            }
        }
    });

    Ok(initial)
}

pub async fn get_export_job(
    State(state): State<AppState>,
    AxumPath(job_id): AxumPath<String>,
) -> Result<Json<ExportJobStatus>, (StatusCode, String)> {
    let guard = state.inner.export_jobs.read().await;
    let job = guard.get(&job_id).ok_or_else(|| {
        (
            StatusCode::NOT_FOUND,
            format!("export job '{job_id}' not found"),
        )
    })?;
    Ok(Json(job.clone()))
}

pub async fn download_export(
    State(state): State<AppState>,
    AxumPath(job_id): AxumPath<String>,
    headers: HeaderMap,
) -> Result<Response, (StatusCode, String)> {
    let output_str = {
        let guard = state.inner.export_jobs.read().await;
        let job = guard.get(&job_id).ok_or_else(|| {
            (
                StatusCode::NOT_FOUND,
                format!("export job '{job_id}' not found"),
            )
        })?;
        if job.state != ExportState::Completed {
            return Err((
                StatusCode::CONFLICT,
                "export job is not completed yet".to_string(),
            ));
        }
        job.output_path.clone().ok_or_else(|| {
            (
                StatusCode::NOT_FOUND,
                "export output path missing".to_string(),
            )
        })?
    };

    let safe_path = state
        .resolve_readable_path_async(output_str)
        .await
        .map_err(map_storage_error)?;
    let file_name = safe_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("solaris_export.mp4")
        .to_string();

    stream_file_with_range(safe_path, headers, Some(&file_name)).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::ServerConfig;

    fn test_state(tag: &str) -> (AppState, PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("solaris_export_reporter_{tag}_{}", Uuid::new_v4()));
        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        })
        .expect("initialize test AppState");
        (state, dir)
    }

    async fn seed_job(state: &AppState, project_id: &str, job_id: &str) {
        state.inner.export_jobs.write().await.insert(
            job_id.to_string(),
            ExportJobStatus {
                id: job_id.to_string(),
                project_id: project_id.to_string(),
                state: ExportState::Queued,
                progress: 0.05,
                stage_label: "Queued".to_string(),
                output_path: None,
                error: None,
                updated_at: Utc::now(),
            },
        );
    }

    fn drain_events(
        rx: &mut tokio::sync::broadcast::Receiver<std::sync::Arc<crate::state::BroadcastEvent>>,
    ) -> Vec<EngineEvent> {
        let mut events = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            events.push(ev.decode_envelope().expect("decode event envelope").payload);
        }
        events
    }

    #[tokio::test]
    async fn report_stage_updates_status_emits_progress_before_log_and_records_export_log() {
        let (state, dir) = test_state("stage");
        let project_id = "proj-stage".to_string();
        let job_id = "job-stage".to_string();
        seed_job(&state, &project_id, &job_id).await;

        let mut rx = state.inner.events_tx.subscribe();
        let reporter = ExportJobReporter::new(state.clone(), project_id.clone(), job_id.clone());

        reporter
            .report_stage(
                ExportState::Compositing,
                0.60,
                "Compositing timeline & -14 LUFS audio master",
                "Compositing timeline & -14 LUFS audio master via FFmpeg",
            )
            .await;

        let stored = state
            .inner
            .export_jobs
            .read()
            .await
            .get(&job_id)
            .cloned()
            .expect("job must remain stored");
        assert_eq!(stored.state, ExportState::Compositing);
        assert!((stored.progress - 0.60).abs() < f32::EPSILON);
        assert_eq!(
            stored.stage_label,
            "Compositing timeline & -14 LUFS audio master"
        );
        assert_eq!(stored.output_path, None);
        assert_eq!(stored.error, None);

        let events = drain_events(&mut rx);
        assert_eq!(events.len(), 2, "expected ExportProgress then LogEmitted");
        match &events[0] {
            EngineEvent::ExportProgress {
                project_id: ev_pid,
                job,
            } => {
                assert_eq!(ev_pid, &project_id);
                assert_eq!(job.id, job_id);
                assert_eq!(job.state, ExportState::Compositing);
                assert_eq!(
                    job.stage_label,
                    "Compositing timeline & -14 LUFS audio master"
                );
            }
            other => panic!("expected ExportProgress first, got {other:?}"),
        }
        match &events[1] {
            EngineEvent::LogEmitted {
                project_id: ev_pid,
                entry,
            } => {
                assert_eq!(ev_pid.as_deref(), Some(project_id.as_str()));
                assert_eq!(entry.source, "export");
                assert_eq!(entry.level, LogLevel::Info);
                assert_eq!(entry.run_id.as_deref(), Some(job_id.as_str()));
                assert_eq!(entry.agent_id, None);
                assert_eq!(
                    entry.message,
                    "Compositing timeline & -14 LUFS audio master via FFmpeg"
                );
                assert_eq!(entry.details, None);
            }
            other => panic!("expected LogEmitted second, got {other:?}"),
        }

        let logs = state.list_logs(Some(&project_id), None, 10);
        assert_eq!(logs.len(), 1);
        assert_eq!(logs[0].source, "export");
        assert_eq!(logs[0].run_id.as_deref(), Some(job_id.as_str()));
        assert_eq!(logs[0].agent_id, None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn report_failed_and_completed_preserve_progress_details_and_distinct_messages() {
        let (state, dir) = test_state("terminal");
        let project_id = "proj-term".to_string();
        let fail_job_id = "job-fail".to_string();
        let done_job_id = "job-done".to_string();
        seed_job(&state, &project_id, &fail_job_id).await;
        seed_job(&state, &project_id, &done_job_id).await;

        let mut rx = state.inner.events_tx.subscribe();
        let fail_reporter =
            ExportJobReporter::new(state.clone(), project_id.clone(), fail_job_id.clone());
        fail_reporter
            .report_failed(
                0.60,
                "Export failed",
                "ffmpeg exited with status 1",
                "Export failed (1.2s)",
            )
            .await;

        let failed = state
            .inner
            .export_jobs
            .read()
            .await
            .get(&fail_job_id)
            .cloned()
            .expect("failed job stored");
        assert_eq!(failed.state, ExportState::Failed);
        assert!((failed.progress - 0.60).abs() < f32::EPSILON);
        assert_eq!(failed.stage_label, "Export failed");
        assert_eq!(failed.error.as_deref(), Some("ffmpeg exited with status 1"));

        let done_reporter =
            ExportJobReporter::new(state.clone(), project_id.clone(), done_job_id.clone());
        done_reporter
            .report_completed(
                "exports/final.mp4".to_string(),
                "Export completed successfully in 2.5s",
            )
            .await;

        let completed = state
            .inner
            .export_jobs
            .read()
            .await
            .get(&done_job_id)
            .cloned()
            .expect("completed job stored");
        assert_eq!(completed.state, ExportState::Completed);
        assert!((completed.progress - 1.0).abs() < f32::EPSILON);
        assert_eq!(completed.stage_label, "Export complete");
        assert_eq!(completed.output_path.as_deref(), Some("exports/final.mp4"));
        assert_eq!(completed.error, None);

        let events = drain_events(&mut rx);
        assert_eq!(events.len(), 4);
        assert!(matches!(events[0], EngineEvent::ExportProgress { .. }));
        assert!(matches!(events[1], EngineEvent::LogEmitted { .. }));
        assert!(matches!(events[2], EngineEvent::ExportProgress { .. }));
        assert!(matches!(events[3], EngineEvent::LogEmitted { .. }));

        let logs = state.list_logs(Some(&project_id), None, 10);
        assert_eq!(logs.len(), 2);
        assert_eq!(logs[0].level, LogLevel::Error);
        assert_eq!(logs[0].message, "Export failed (1.2s)");
        assert_eq!(
            logs[0].details.as_deref(),
            Some("ffmpeg exited with status 1")
        );
        assert_eq!(logs[1].level, LogLevel::Info);
        assert_eq!(logs[1].message, "Export completed successfully in 2.5s");
        assert_eq!(logs[1].details.as_deref(), Some("exports/final.mp4"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn async_transitions_suppress_progress_event_when_job_removed_but_still_push_log() {
        let (state, dir) = test_state("removed");
        let project_id = "proj-removed".to_string();
        let job_id = "job-removed".to_string();

        let mut rx = state.inner.events_tx.subscribe();
        let reporter = ExportJobReporter::new(state.clone(), project_id.clone(), job_id.clone());

        reporter
            .report_stage(
                ExportState::RenderingGfx,
                0.15,
                "Rendering GFX",
                "Rendering GFX log",
            )
            .await;
        reporter
            .report_failed(0.15, "Failed", "boom", "Failed log")
            .await;
        reporter
            .report_completed("exports/out.mp4".to_string(), "Completed log")
            .await;

        assert!(
            state.inner.export_jobs.read().await.get(&job_id).is_none(),
            "removed job must not be re-inserted"
        );

        let events = drain_events(&mut rx);
        assert_eq!(events.len(), 3, "only LogEmitted events should be emitted");
        for ev in &events {
            assert!(
                matches!(ev, EngineEvent::LogEmitted { .. }),
                "expected no ExportProgress for removed job, got {ev:?}"
            );
        }

        let logs = state.list_logs(Some(&project_id), None, 10);
        assert_eq!(logs.len(), 3);
        assert_eq!(logs[0].message, "Rendering GFX log");
        assert_eq!(logs[1].message, "Failed log");
        assert_eq!(logs[2].message, "Completed log");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn try_report_progress_handles_present_removed_and_contended_lock() {
        let (state, dir) = test_state("try_progress");
        let project_id = "proj-prog".to_string();
        let job_id = "job-prog".to_string();
        seed_job(&state, &project_id, &job_id).await;

        let mut rx = state.inner.events_tx.subscribe();
        let reporter = ExportJobReporter::new(state.clone(), project_id.clone(), job_id.clone());

        // 1) Job present & lock uncontended -> updates map and emits ExportProgress.
        reporter.try_report_progress(ExportState::RenderingGfx, 0.35, "Overlay frame 5/10");
        {
            let jobs = state.inner.export_jobs.read().await;
            let job = jobs.get(&job_id).expect("job present");
            assert_eq!(job.state, ExportState::RenderingGfx);
            assert!((job.progress - 0.35).abs() < f32::EPSILON);
            assert_eq!(job.stage_label, "Overlay frame 5/10");
        }
        let events = drain_events(&mut rx);
        assert_eq!(events.len(), 1);
        assert!(matches!(
            &events[0],
            EngineEvent::ExportProgress { project_id: pid, job }
                if pid == &project_id && (job.progress - 0.35).abs() < f32::EPSILON
        ));

        // 2) Lock contended (holding read guard makes try_write() return Err) ->
        // skips map write without blocking and still emits ExportProgress.
        {
            let _read_guard = state.inner.export_jobs.read().await;
            reporter.try_report_progress(ExportState::RenderingGfx, 0.50, "Overlay frame 8/10");
        }
        {
            let jobs = state.inner.export_jobs.read().await;
            let job = jobs.get(&job_id).expect("job still at previous snapshot");
            assert!((job.progress - 0.35).abs() < f32::EPSILON);
        }
        let events = drain_events(&mut rx);
        assert_eq!(
            events.len(),
            1,
            "try_write contention must still emit ExportProgress"
        );
        assert!(matches!(
            &events[0],
            EngineEvent::ExportProgress { project_id: pid, job }
                if pid == &project_id && (job.progress - 0.50).abs() < f32::EPSILON
        ));

        // 3) Job removed & lock uncontended -> does not insert and suppresses ExportProgress.
        state.inner.export_jobs.write().await.remove(&job_id);
        reporter.try_report_progress(ExportState::Compositing, 0.80, "Compositing");
        assert!(state.inner.export_jobs.read().await.get(&job_id).is_none());
        let events = drain_events(&mut rx);
        assert!(
            events.is_empty(),
            "removed job must suppress ExportProgress when try_write succeeds"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn log_records_standard_export_metadata() {
        let (state, dir) = test_state("standalone_log");
        let project_id = "proj-log".to_string();
        let job_id = "job-log".to_string();
        let reporter = ExportJobReporter::new(state.clone(), project_id.clone(), job_id.clone());

        reporter.log(
            LogLevel::Info,
            "Export started (Mp4, High, overlays=false, output=test.mp4)",
            None,
        );

        let logs = state.list_logs(Some(&project_id), None, 10);
        assert_eq!(logs.len(), 1);
        assert_eq!(logs[0].source, "export");
        assert_eq!(logs[0].level, LogLevel::Info);
        assert_eq!(logs[0].project_id.as_deref(), Some(project_id.as_str()));
        assert_eq!(logs[0].run_id.as_deref(), Some(job_id.as_str()));
        assert_eq!(logs[0].agent_id, None);
        assert_eq!(
            logs[0].message,
            "Export started (Mp4, High, overlays=false, output=test.mp4)"
        );
        assert_eq!(logs[0].details, None);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
