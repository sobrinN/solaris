use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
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
        for clip in &mut track.clips {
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

        let export_started = Instant::now();
        let has_overlays = project.tracks.iter().any(|t| {
            !t.muted && matches!(t.kind, TrackKind::Gfx | TrackKind::Text) && !t.clips.is_empty()
        });
        let output_file_name = output_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("export")
            .to_string();

        state_bg.push_log(LogEntry {
            id: Uuid::new_v4().to_string(),
            timestamp: Utc::now(),
            level: LogLevel::Info,
            source: "export".to_string(),
            project_id: Some(id.clone()),
            run_id: Some(job_id_bg.clone()),
            agent_id: None,
            message: format!(
                "Export started ({:?}, {:?}, overlays={}, output={output_file_name})",
                req.format, req.quality, has_overlays
            ),
            details: None,
        });

        let overlay_tmp_dir = state_bg
            .inner
            .workspace_dir
            .join("exports")
            .join(format!(".tmp_{job_id_bg}"));
        let _overlay_tmp_guard = TempDirCleanupGuard(overlay_tmp_dir.clone());

        let overlay_images = if has_overlays {
            if state_bg.inner.toolchain.chromium_path.is_none() {
                let failed = ExportJobStatus {
                    id: job_id_bg.clone(),
                    project_id: id.clone(),
                    state: ExportState::Failed,
                    progress: 0.1,
                    stage_label: "Export failed: headless Chromium unavailable".to_string(),
                    output_path: None,
                    error: Some(
                        "Project contains active GFX/Caption overlays, but headless Chromium is not installed (set SOLARIS_CHROME_PATH or install chromium)."
                            .to_string(),
                    ),
                    updated_at: Utc::now(),
                };
                if update_existing_export_job(&state_bg, &job_id_bg, failed.clone()).await {
                    state_bg.emit(EngineEvent::ExportProgress {
                        project_id: id.clone(),
                        job: failed.clone(),
                    });
                }
                state_bg.push_log(LogEntry {
                    id: Uuid::new_v4().to_string(),
                    timestamp: Utc::now(),
                    level: LogLevel::Error,
                    source: "export".to_string(),
                    project_id: Some(id),
                    run_id: Some(failed.id),
                    agent_id: None,
                    message: failed.stage_label,
                    details: failed.error,
                });
                return;
            }

            let rendering_gfx = ExportJobStatus {
                id: job_id_bg.clone(),
                project_id: id.clone(),
                state: ExportState::RenderingGfx,
                progress: 0.15,
                stage_label: "Rendering GFX & caption overlays via Chromium".to_string(),
                output_path: None,
                error: None,
                updated_at: Utc::now(),
            };
            if update_existing_export_job(&state_bg, &job_id_bg, rendering_gfx.clone()).await {
                state_bg.emit(EngineEvent::ExportProgress {
                    project_id: id.clone(),
                    job: rendering_gfx,
                });
            }
            state_bg.push_log(LogEntry {
                id: Uuid::new_v4().to_string(),
                timestamp: Utc::now(),
                level: LogLevel::Info,
                source: "export".to_string(),
                project_id: Some(id.clone()),
                run_id: Some(job_id_bg.clone()),
                agent_id: None,
                message: "Rendering GFX & caption overlays via Chromium".to_string(),
                details: None,
            });

            let overlay_started = Instant::now();
            let brand_fonts = state_bg
                .load_brand_fonts_cached(&project.brand_playbook_id)
                .await;
            let tc = state_bg.inner.toolchain.clone();
            let proj_clone = project.clone();
            let tokens_clone = brand_tokens.clone();
            let assets_clone = workspace_assets.clone();
            let tmp_clone = overlay_tmp_dir.clone();
            let state_ov = state_bg.clone();
            let job_ov = job_id_bg.clone();
            let proj_id_ov = id.clone();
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
                            state_ov.push_log(LogEntry {
                                id: Uuid::new_v4().to_string(),
                                timestamp: Utc::now(),
                                level: LogLevel::Info,
                                source: "export".to_string(),
                                project_id: Some(proj_id_ov.clone()),
                                run_id: Some(job_ov.clone()),
                                agent_id: None,
                                message: format!(
                                    "Overlay render progress: {}/{} frames ({pct}%, {:.1}s elapsed)",
                                    ov_prog.completed_frames,
                                    total,
                                    overlay_started.elapsed().as_secs_f64()
                                ),
                                details: None,
                            });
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
                            let prog_job = ExportJobStatus {
                                id: job_ov.clone(),
                                project_id: proj_id_ov.clone(),
                                state: ExportState::RenderingGfx,
                                progress: scaled,
                                stage_label: ov_prog.stage_label,
                                output_path: None,
                                error: None,
                                updated_at: Utc::now(),
                            };
                            let mut existed = true;
                            if let Ok(mut jobs) = state_ov.inner.export_jobs.try_write() {
                                if let Some(slot) = jobs.get_mut(&job_ov) {
                                    *slot = prog_job.clone();
                                } else {
                                    existed = false;
                                }
                            }
                            if existed {
                                state_ov.emit(EngineEvent::ExportProgress {
                                    project_id: proj_id_ov.clone(),
                                    job: prog_job,
                                });
                            }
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
                    state_bg.push_log(LogEntry {
                        id: Uuid::new_v4().to_string(),
                        timestamp: Utc::now(),
                        level: LogLevel::Info,
                        source: "export".to_string(),
                        project_id: Some(id.clone()),
                        run_id: Some(job_id_bg.clone()),
                        agent_id: None,
                        message: format!(
                            "Chromium overlay render complete ({} layer(s) in {:.1}s)",
                            specs.len(),
                            overlay_started.elapsed().as_secs_f64()
                        ),
                        details: None,
                    });
                    specs
                }
                Ok(Err(err)) => {
                    let failed = ExportJobStatus {
                        id: job_id_bg.clone(),
                        project_id: id.clone(),
                        state: ExportState::Failed,
                        progress: 0.15,
                        stage_label: "Export failed during overlay rendering".to_string(),
                        output_path: None,
                        error: Some(format!("Overlay render failed: {err}")),
                        updated_at: Utc::now(),
                    };
                    if update_existing_export_job(&state_bg, &job_id_bg, failed.clone()).await {
                        state_bg.emit(EngineEvent::ExportProgress {
                            project_id: id.clone(),
                            job: failed.clone(),
                        });
                    }
                    state_bg.push_log(LogEntry {
                        id: Uuid::new_v4().to_string(),
                        timestamp: Utc::now(),
                        level: LogLevel::Error,
                        source: "export".to_string(),
                        project_id: Some(id),
                        run_id: Some(failed.id),
                        agent_id: None,
                        message: format!(
                            "Export failed during Chromium overlay rendering after {:.1}s",
                            export_started.elapsed().as_secs_f64()
                        ),
                        details: failed.error,
                    });
                    return;
                }
                Err(join_err) => {
                    let failed = ExportJobStatus {
                        id: job_id_bg.clone(),
                        project_id: id.clone(),
                        state: ExportState::Failed,
                        progress: 0.15,
                        stage_label: "Export overlay render task panicked".to_string(),
                        output_path: None,
                        error: Some(format!("Overlay render task panicked: {join_err}")),
                        updated_at: Utc::now(),
                    };
                    if update_existing_export_job(&state_bg, &job_id_bg, failed.clone()).await {
                        state_bg.emit(EngineEvent::ExportProgress {
                            project_id: id.clone(),
                            job: failed.clone(),
                        });
                    }
                    state_bg.push_log(LogEntry {
                        id: Uuid::new_v4().to_string(),
                        timestamp: Utc::now(),
                        level: LogLevel::Error,
                        source: "export".to_string(),
                        project_id: Some(id),
                        run_id: Some(failed.id),
                        agent_id: None,
                        message: format!(
                            "Export failed during Chromium overlay rendering after {:.1}s",
                            export_started.elapsed().as_secs_f64()
                        ),
                        details: failed.error,
                    });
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
        let mut compositing = ExportJobStatus {
            id: job_id_bg.clone(),
            project_id: id.clone(),
            state: ExportState::Compositing,
            progress: compose_base,
            stage_label: "Compositing timeline & -14 LUFS audio master".to_string(),
            output_path: None,
            error: None,
            updated_at: Utc::now(),
        };
        if update_existing_export_job(&state_bg, &job_id_bg, compositing.clone()).await {
            state_bg.emit(EngineEvent::ExportProgress {
                project_id: id.clone(),
                job: compositing.clone(),
            });
        }
        state_bg.push_log(LogEntry {
            id: Uuid::new_v4().to_string(),
            timestamp: Utc::now(),
            level: LogLevel::Info,
            source: "export".to_string(),
            project_id: Some(id.clone()),
            run_id: Some(job_id_bg.clone()),
            agent_id: None,
            message: "Compositing timeline & -14 LUFS audio master via FFmpeg".to_string(),
            details: None,
        });

        let toolchain = state_bg.inner.toolchain.clone();
        let hw_encoders = state_bg.inner.capabilities.hw_encoders.clone();
        let out_clone = output_path.clone();
        let state_prog = state_bg.clone();
        let job_prog = job_id_bg.clone();
        let proj_id_prog = id.clone();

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
                        let prog_job = ExportJobStatus {
                            id: job_prog.clone(),
                            project_id: proj_id_prog.clone(),
                            state: ExportState::Compositing,
                            progress: scaled,
                            stage_label: "Compositing timeline & -14 LUFS audio master".to_string(),
                            output_path: None,
                            error: None,
                            updated_at: Utc::now(),
                        };
                        let mut existed = true;
                        if let Ok(mut jobs) = state_prog.inner.export_jobs.try_write() {
                            if let Some(slot) = jobs.get_mut(&job_prog) {
                                *slot = prog_job.clone();
                            } else {
                                existed = false;
                            }
                        }
                        if existed {
                            state_prog.emit(EngineEvent::ExportProgress {
                                project_id: proj_id_prog.clone(),
                                job: prog_job,
                            });
                        }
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
                compositing.state = ExportState::Completed;
                compositing.progress = 1.0;
                compositing.stage_label = "Export complete".to_string();
                compositing.output_path = Some(synced_output);
                compositing.updated_at = Utc::now();
            }
            Ok(Err(e)) => {
                compositing.state = ExportState::Failed;
                compositing.stage_label = "Export failed".to_string();
                compositing.error = Some(e.to_string());
                compositing.updated_at = Utc::now();
            }
            Err(e) => {
                compositing.state = ExportState::Failed;
                compositing.stage_label = "Export task panicked".to_string();
                compositing.error = Some(e.to_string());
                compositing.updated_at = Utc::now();
            }
        }

        if update_existing_export_job(&state_bg, &job_id_bg, compositing.clone()).await {
            state_bg.emit(EngineEvent::ExportProgress {
                project_id: id.clone(),
                job: compositing.clone(),
            });
        }
        let total_elapsed = export_started.elapsed().as_secs_f64();
        if compositing.state == ExportState::Failed {
            state_bg.push_log(LogEntry {
                id: Uuid::new_v4().to_string(),
                timestamp: Utc::now(),
                level: LogLevel::Error,
                source: "export".to_string(),
                project_id: Some(id),
                run_id: Some(compositing.id),
                agent_id: None,
                message: format!("{} ({total_elapsed:.1}s)", compositing.stage_label),
                details: compositing.error,
            });
        } else if compositing.state == ExportState::Completed {
            state_bg.push_log(LogEntry {
                id: Uuid::new_v4().to_string(),
                timestamp: Utc::now(),
                level: LogLevel::Info,
                source: "export".to_string(),
                project_id: Some(id),
                run_id: Some(compositing.id),
                agent_id: None,
                message: format!("Export completed successfully in {total_elapsed:.1}s"),
                details: compositing.output_path,
            });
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
