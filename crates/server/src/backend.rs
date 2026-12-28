use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use chrono::Utc;
use flate2::read::ZlibDecoder;
use serde_json::json;
use solaris_agent_runtime::{
    AgentError, BoxFuture, CapturedFrame, KeyframeResult, SolarisBackend, lint_gfx_html,
    transcribe_audio_openrouter,
};
use solaris_core_ir::{
    AgentRole, AspectPreset, BrandPlaybook, ClipKind, CommandMeta, EngineEvent, ExportJobStatus,
    ExportRequest, MAX_BATCH_COMMANDS, MediaAsset, MediaIntelligenceManifest, MediaKind, OpResult,
    Project, ProjectEngine, SavedCodeAsset, TimelineCommand, TrackKind, TranscriptWord,
    validate_single_asset,
};
use solaris_media_engine::{
    CompositeFrameOptions, capture_composited_frame_png, capture_overlay_only_frame_png,
    extract_audio_for_stt, extract_keyframes_png, generate_llm_video_proxy,
    transcribe_via_ffmpeg_whisper_checked,
};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use uuid::Uuid;

use crate::routes::media::spawn_media_analysis_task;
use crate::state::{AppState, save_json_atomic_async, validate_safe_id};

struct TempFileGuard(PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl SolarisBackend for AppState {
    fn list_projects(&self) -> BoxFuture<'_, Result<Vec<serde_json::Value>, AgentError>> {
        Box::pin(async move {
            let guard = self.inner.projects.read().await;
            let mut items: Vec<serde_json::Value> = guard
                .values()
                .map(|engine| {
                    let p = engine.project();
                    json!({
                        "id": p.id,
                        "name": p.name,
                        "revision": p.revision,
                        "aspect_preset": p.canvas.aspect_preset,
                        "duration_sec": p.duration_sec(),
                        "media_count": p.media_pool.len(),
                        "updated_at": p.updated_at,
                    })
                })
                .collect();
            items.sort_by(|a, b| b["updated_at"].as_str().cmp(&a["updated_at"].as_str()));
            Ok(items)
        })
    }

    fn create_project(
        &self,
        name: String,
        aspect_preset: Option<AspectPreset>,
        brand_playbook_id: Option<String>,
        prompt: Option<String>,
        template_id: Option<String>,
    ) -> BoxFuture<'_, Result<Project, AgentError>> {
        Box::pin(async move {
            let project = if let Some(tid) = template_id.filter(|t| !t.trim().is_empty()) {
                let assets_vec: Vec<SavedCodeAsset> =
                    self.inner.assets.read().await.values().cloned().collect();
                solaris_core_ir::instantiate_template(
                    &tid,
                    Some(name),
                    brand_playbook_id,
                    prompt,
                    aspect_preset,
                    &assets_vec,
                )
                .ok_or_else(|| AgentError::ToolError(format!("unknown template '{tid}'")))?
            } else {
                let mut project =
                    Project::new_default(name, aspect_preset.unwrap_or(AspectPreset::Vertical9x16));
                if let Some(brand_id) = brand_playbook_id {
                    project.brand_playbook_id = brand_id;
                }
                if let Some(p) = prompt {
                    project.prompt = p;
                }
                project
            };
            let project_arc = Arc::new(project);
            self.persist_project_locked(Arc::clone(&project_arc)).await;
            let mut guard = self.inner.projects.write().await;
            guard.insert(
                project_arc.id.clone(),
                ProjectEngine::from_arc(Arc::clone(&project_arc)),
            );
            let project = Arc::try_unwrap(project_arc).unwrap_or_else(|arc| (*arc).clone());
            Ok(project)
        })
    }

    fn get_project(&self, project_id: &str) -> BoxFuture<'_, Result<Project, AgentError>> {
        let pid = project_id.to_string();
        Box::pin(async move {
            let guard = self.inner.projects.read().await;
            let engine = guard
                .get(&pid)
                .ok_or_else(|| AgentError::ToolError(format!("project '{pid}' not found")))?;
            Ok(engine.project().clone())
        })
    }

    fn apply_op(
        &self,
        project_id: &str,
        command: TimelineCommand,
        meta: CommandMeta,
    ) -> BoxFuture<'_, Result<(OpResult, Project), AgentError>> {
        let pid = project_id.to_string();
        Box::pin(async move {
            self.validate_timeline_command(&command)
                .await
                .map_err(|(_, msg)| AgentError::ToolError(msg))?;
            let (result, project, persist_lock, event, emit_ticket) = {
                let mut guard = self.inner.projects.write().await;
                let engine = guard
                    .get_mut(&pid)
                    .ok_or_else(|| AgentError::ToolError(format!("project '{pid}' not found")))?;
                let (result, event) = engine
                    .apply(command, meta)
                    .map_err(|e| AgentError::ToolError(e.to_string()))?;
                let project = engine.project_arc();
                let persist_lock = self.project_persist_lock(&pid);
                let emit_ticket = self.reserve_project_emit(&pid);
                (result, project, persist_lock, event, emit_ticket)
            };
            emit_ticket.emit(event);
            self.enqueue_project_persist(persist_lock, Arc::clone(&project))
                .await;
            let project = Arc::try_unwrap(project).unwrap_or_else(|arc| (*arc).clone());
            Ok((result, project))
        })
    }

    fn undo(&self, project_id: &str) -> BoxFuture<'_, Result<Project, AgentError>> {
        let pid = project_id.to_string();
        Box::pin(async move {
            let (project, persist_lock, event, emit_ticket) = {
                let mut guard = self.inner.projects.write().await;
                let engine = guard
                    .get_mut(&pid)
                    .ok_or_else(|| AgentError::ToolError(format!("project '{pid}' not found")))?;
                let event = engine
                    .undo()
                    .map_err(|e| AgentError::ToolError(e.to_string()))?;
                let project = event
                    .project_snapshot()
                    .expect("undo emits ProjectReset with project snapshot");
                let persist_lock = self.project_persist_lock(&pid);
                let emit_ticket = self.reserve_project_emit(&pid);
                (project, persist_lock, event, emit_ticket)
            };
            emit_ticket.emit(event);
            self.enqueue_project_persist(persist_lock, Arc::clone(&project))
                .await;
            let project = Arc::try_unwrap(project).unwrap_or_else(|arc| (*arc).clone());
            Ok(project)
        })
    }

    fn redo(&self, project_id: &str) -> BoxFuture<'_, Result<Project, AgentError>> {
        let pid = project_id.to_string();
        Box::pin(async move {
            let (project, persist_lock, event, emit_ticket) = {
                let mut guard = self.inner.projects.write().await;
                let engine = guard
                    .get_mut(&pid)
                    .ok_or_else(|| AgentError::ToolError(format!("project '{pid}' not found")))?;
                let event = engine
                    .redo()
                    .map_err(|e| AgentError::ToolError(e.to_string()))?;
                let project = event
                    .project_snapshot()
                    .expect("redo emits ProjectReset with project snapshot");
                let persist_lock = self.project_persist_lock(&pid);
                let emit_ticket = self.reserve_project_emit(&pid);
                (project, persist_lock, event, emit_ticket)
            };
            emit_ticket.emit(event);
            self.enqueue_project_persist(persist_lock, Arc::clone(&project))
                .await;
            let project = Arc::try_unwrap(project).unwrap_or_else(|arc| (*arc).clone());
            Ok(project)
        })
    }

    fn acquire_track_lock(
        &self,
        project_id: &str,
        track_id: &str,
        agent_id: &str,
        role: AgentRole,
    ) -> BoxFuture<'_, Result<(), AgentError>> {
        let pid = project_id.to_string();
        let tid = track_id.to_string();
        let aid = agent_id.to_string();
        Box::pin(async move {
            let (event, emit_ticket) = {
                let mut guard = self.inner.projects.write().await;
                let engine = guard
                    .get_mut(&pid)
                    .ok_or_else(|| AgentError::ToolError(format!("project '{pid}' not found")))?;
                let event = engine
                    .acquire_track_lock(&tid, aid, role)
                    .map_err(|e| AgentError::ToolError(e.to_string()))?;
                let emit_ticket = self.reserve_project_emit(&pid);
                (event, emit_ticket)
            };
            emit_ticket.emit(event);
            Ok(())
        })
    }

    fn release_track_lock(
        &self,
        project_id: &str,
        track_id: &str,
        agent_id: &str,
    ) -> BoxFuture<'_, Result<(), AgentError>> {
        let pid = project_id.to_string();
        let tid = track_id.to_string();
        let aid = agent_id.to_string();
        Box::pin(async move {
            let (event, emit_ticket) = {
                let mut guard = self.inner.projects.write().await;
                let engine = guard
                    .get_mut(&pid)
                    .ok_or_else(|| AgentError::ToolError(format!("project '{pid}' not found")))?;
                let event = engine
                    .release_track_lock(&tid, &aid)
                    .map_err(|e| AgentError::ToolError(e.to_string()))?;
                let emit_ticket = self.reserve_project_emit(&pid);
                (event, emit_ticket)
            };
            emit_ticket.emit(event);
            Ok(())
        })
    }

    fn import_media_paths(
        &self,
        project_id: &str,
        paths: Vec<(String, Option<String>)>,
    ) -> BoxFuture<'_, Result<Vec<MediaAsset>, AgentError>> {
        let pid = project_id.to_string();
        Box::pin(async move {
            let resolved_paths: HashMap<String, Result<PathBuf, String>> = self
                .resolve_readable_paths_concurrent(
                    paths.iter().map(|(raw_path, _)| raw_path.as_str()),
                    crate::state::DEFAULT_BATCH_RESOLVE_CONCURRENCY,
                )
                .await
                .into_iter()
                .map(|(k, v)| (k, v.map_err(|e| e.to_string())))
                .collect();

            let mut assets = Vec::with_capacity(paths.len());
            let mut resolved_pairs = Vec::with_capacity(paths.len());
            for (raw_path, role_hint) in paths {
                let resolved = match resolved_paths.get(&raw_path) {
                    Some(Ok(path)) => path.clone(),
                    Some(Err(err)) => return Err(AgentError::ToolError(err.clone())),
                    None => {
                        return Err(AgentError::ToolError(format!(
                            "missing resolved path for '{raw_path}'"
                        )));
                    }
                };
                let name = resolved
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("media")
                    .to_string();
                let ext = name.rsplit('.').next().unwrap_or("").to_lowercase();
                let kind = match ext.as_str() {
                    "mp4" | "mov" | "webm" | "mkv" | "m4v" => MediaKind::Video,
                    "png" | "jpg" | "jpeg" | "webp" | "avif" | "gif" | "svg" => MediaKind::Image,
                    "wav" | "mp3" | "aac" | "m4a" | "ogg" | "flac" => MediaKind::Audio,
                    _ => MediaKind::Document,
                };
                let asset = MediaAsset {
                    id: Uuid::new_v4().to_string(),
                    name,
                    kind,
                    role_hint: role_hint.unwrap_or_else(|| match kind {
                        MediaKind::Video => "a_roll".to_string(),
                        MediaKind::Image => "b_roll".to_string(),
                        MediaKind::Audio => "audio".to_string(),
                        MediaKind::Document => "reference".to_string(),
                    }),
                    path: resolved.to_string_lossy().to_string(),
                    added_at: Utc::now(),
                    intelligence: Arc::new(MediaIntelligenceManifest::default()),
                };
                assets.push(asset.clone());
                resolved_pairs.push((asset, resolved));
            }

            let mut pending_events = Vec::new();
            let import_result = {
                let mut guard = self.inner.projects.write().await;
                match guard.get_mut(&pid) {
                    None => Err(AgentError::ToolError(format!("project '{pid}' not found"))),
                    Some(engine) => {
                        let mut apply_err = None;
                        for chunk in assets.chunks(MAX_BATCH_COMMANDS) {
                            let cmd = if chunk.len() == 1 {
                                TimelineCommand::AddMedia {
                                    asset: chunk[0].clone(),
                                }
                            } else {
                                TimelineCommand::Batch {
                                    commands: chunk
                                        .iter()
                                        .map(|asset| TimelineCommand::AddMedia {
                                            asset: asset.clone(),
                                        })
                                        .collect(),
                                    summary: Some(format!("imported {} media files", chunk.len())),
                                }
                            };
                            match engine.apply(cmd, CommandMeta::default()) {
                                Ok((_, event)) => {
                                    pending_events.push((self.reserve_project_emit(&pid), event));
                                }
                                Err(err) => {
                                    apply_err = Some(AgentError::ToolError(err.to_string()));
                                    break;
                                }
                            }
                        }
                        if let Some(err) = apply_err {
                            Err(err)
                        } else {
                            Ok((!assets.is_empty())
                                .then(|| (engine.project_arc(), self.project_persist_lock(&pid))))
                        }
                    }
                }
            };
            for (emit_ticket, event) in pending_events {
                emit_ticket.emit(event);
            }
            let project_with_lock = import_result?;
            if let Some((project, persist_lock)) = project_with_lock {
                self.persist_project_with_lock(persist_lock, project).await;
            }
            for (asset, resolved) in resolved_pairs {
                spawn_media_analysis_task(self.clone(), pid.clone(), asset, resolved);
            }
            Ok(assets)
        })
    }

    fn transcribe_media(
        &self,
        project_id: &str,
        media_id: &str,
        language: Option<String>,
    ) -> BoxFuture<'_, Result<Vec<TranscriptWord>, AgentError>> {
        let pid = project_id.to_string();
        let mid = media_id.to_string();
        Box::pin(async move {
            let safe_path = resolve_required_project_media_path(self, &pid, &mid).await?;

            let work_dir = self.inner.workspace_dir.join("tmp_stt").join(&pid);
            let whisper_model = match self.discover_whisper_model_cached(false).await {
                Some(path) => Some(path),
                None => self.discover_whisper_model_cached(true).await,
            };

            let mut words: Option<Vec<TranscriptWord>> = None;
            let mut last_stt_err: Option<String> = None;

            if let Some(ref model_path) = whisper_model {
                if self.inner.toolchain.whisper_cli_path.is_some() {
                    let tc = self.inner.toolchain.clone();
                    let sp = safe_path.clone();
                    let mp = model_path.clone();
                    let wd = work_dir.clone();
                    let lang = language.clone();
                    match tokio::task::spawn_blocking(move || {
                        solaris_media_engine::transcribe_via_whisper_cli(
                            &tc,
                            &sp,
                            &mp,
                            lang.as_deref(),
                            &wd,
                        )
                    })
                    .await
                    {
                        Ok(Ok(w)) => words = Some(w),
                        Ok(Err(e)) => {
                            let msg = format!("whisper-cli failed ({e}); falling back");
                            tracing::warn!(project_id = %pid, "{msg}");
                            last_stt_err = Some(e.to_string());
                        }
                        Err(e) => {
                            last_stt_err = Some(e.to_string());
                        }
                    }
                }

                if words.is_none() && self.inner.capabilities.has_whisper_filter {
                    let tc = self.inner.toolchain.clone();
                    let has_whisper = self.inner.capabilities.has_whisper_filter;
                    let sp = safe_path.clone();
                    let mp = model_path.clone();
                    let wd = work_dir.clone();
                    let lang = language.clone();
                    match tokio::task::spawn_blocking(move || {
                        transcribe_via_ffmpeg_whisper_checked(
                            &tc,
                            has_whisper,
                            &sp,
                            &mp,
                            lang.as_deref(),
                            &wd,
                        )
                    })
                    .await
                    {
                        Ok(Ok(w)) => words = Some(w),
                        Ok(Err(e)) => {
                            let msg = format!("ffmpeg whisper failed ({e}); falling back");
                            tracing::warn!(project_id = %pid, "{msg}");
                            last_stt_err = Some(e.to_string());
                        }
                        Err(e) => {
                            last_stt_err = Some(e.to_string());
                        }
                    }
                }
            }

            let words = if let Some(w) = words {
                w
            } else if self.inner.openrouter.is_configured() {
                let mp3_path = work_dir.join(format!("{mid}_{}.mp3", Uuid::new_v4()));
                let _mp3_guard = TempFileGuard(mp3_path.clone());
                let tc = self.inner.toolchain.clone();
                let sp = safe_path.clone();
                let mp3_clone = mp3_path.clone();
                let audio_for_stt = if self.inner.capabilities.ffmpeg_available {
                    tokio::task::spawn_blocking(move || {
                        extract_audio_for_stt(&tc, &sp, &mp3_clone)
                    })
                    .await
                    .map_err(|e| AgentError::Backend(e.to_string()))?
                    .map_err(|e| AgentError::Backend(e.to_string()))?;
                    mp3_path.clone()
                } else {
                    safe_path.clone()
                };
                transcribe_audio_openrouter(
                    &self.inner.openrouter,
                    &self.inner.model_advisor,
                    &audio_for_stt,
                    language.as_deref(),
                )
                .await?
            } else {
                let detail = last_stt_err
                    .map(|e| format!(" Last local STT error: {e}."))
                    .unwrap_or_default();
                return Err(AgentError::ToolError(format!(
                    "Transcription requires either OPENROUTER_API_KEY, or whisper-cpp (`brew install whisper-cpp`) / FFmpeg 8+ whisper filter with a GGML model (SOLARIS_WHISPER_MODEL or ~/.cache/whisper/ggml-base.bin).{detail}"
                )));
            };

            let snap = {
                let mut guard = self.inner.projects.write().await;
                if let Some(engine) = guard.get_mut(&pid)
                    && let Some(latest) = engine
                        .project()
                        .media_pool
                        .iter()
                        .find(|m| m.id == mid)
                        .map(|m| (*m.intelligence).clone())
                {
                    let mut updated_intel = latest;
                    updated_intel.transcript = words.clone();
                    if let Ok((_, ev)) = engine.apply(
                        TimelineCommand::UpdateMediaIntelligence {
                            media_id: mid,
                            intelligence: updated_intel,
                        },
                        CommandMeta::default(),
                    ) {
                        let project = engine.project_arc();
                        let persist_lock = self.project_persist_lock(&pid);
                        let emit_ticket = self.reserve_project_emit(&pid);
                        Some((project, persist_lock, ev, emit_ticket))
                    } else {
                        None
                    }
                } else {
                    None
                }
            };
            if let Some((project, persist_lock, ev, emit_ticket)) = snap {
                emit_ticket.emit(ev);
                self.persist_project_with_lock(persist_lock, project).await;
            }

            Ok(words)
        })
    }

    fn extract_keyframes(
        &self,
        project_id: &str,
        media_id: &str,
        timestamps_sec: Vec<f64>,
    ) -> BoxFuture<'_, Result<Vec<KeyframeResult>, AgentError>> {
        let pid = project_id.to_string();
        let mid = media_id.to_string();
        Box::pin(async move {
            let safe_path = resolve_required_project_media_path(self, &pid, &mid).await?;
            let out_dir = self
                .inner
                .workspace_dir
                .join("tmp_frames")
                .join(Uuid::new_v4().to_string());
            let _out_dir_guard = TempDirGuard(out_dir.clone());
            let out_dir_cleanup = out_dir.clone();
            let tc = self.inner.toolchain.clone();
            let pairs_res = tokio::task::spawn_blocking(move || {
                extract_keyframes_png(&tc, &safe_path, &timestamps_sec, &out_dir, 640)
            })
            .await
            .map_err(|e| AgentError::Backend(e.to_string()))?;

            let pairs = match pairs_res {
                Ok(p) => p,
                Err(e) => {
                    let _ = tokio::fs::remove_dir_all(&out_dir_cleanup).await;
                    return Err(AgentError::Backend(e.to_string()));
                }
            };

            let mut out = Vec::with_capacity(pairs.len());
            for (ts, path) in pairs {
                if let Ok(bytes) = tokio::fs::read(&path).await {
                    out.push(KeyframeResult {
                        time_sec: ts,
                        png_base64: BASE64.encode(bytes),
                    });
                }
            }
            let _ = tokio::fs::remove_dir_all(&out_dir_cleanup).await;
            Ok(out)
        })
    }

    fn capture_preview_frame(
        &self,
        project_id: &str,
        time_sec: f64,
    ) -> BoxFuture<'_, Result<CapturedFrame, AgentError>> {
        let pid = project_id.to_string();
        Box::pin(async move {
            self.capture_preview_frames(&pid, vec![time_sec])
                .await?
                .into_iter()
                .next()
                .unwrap_or_else(|| {
                    Err(AgentError::Backend(format!(
                        "preview frame capture returned no result for {time_sec:.2}s"
                    )))
                })
        })
    }

    fn capture_preview_frames(
        &self,
        project_id: &str,
        timestamps_sec: Vec<f64>,
    ) -> BoxFuture<'_, Result<Vec<Result<CapturedFrame, AgentError>>, AgentError>> {
        let pid = project_id.to_string();
        Box::pin(async move {
            if timestamps_sec.is_empty() {
                return Ok(Vec::new());
            }

            let project = self.get_project(&pid).await?;
            let (brand_tokens, brand_default_lut) =
                self.load_brand_metadata(&project.brand_playbook_id).await;

            // Deduplicate requested timestamps by millisecond key matching FFmpeg `{time_sec:.3}` precision.
            let mut key_to_unique: HashMap<u64, usize> = HashMap::new();
            let mut unique_timestamps: Vec<f64> = Vec::new();
            let mut slot_to_unique: Vec<Option<usize>> = Vec::with_capacity(timestamps_sec.len());
            for &ts in &timestamps_sec {
                if let Some(ms_key) = preview_timestamp_ms_key(ts) {
                    let unique_idx = *key_to_unique.entry(ms_key).or_insert_with(|| {
                        let idx = unique_timestamps.len();
                        unique_timestamps.push(ts);
                        idx
                    });
                    slot_to_unique.push(Some(unique_idx));
                } else {
                    slot_to_unique.push(None);
                }
            }

            let unique_count = unique_timestamps.len();
            let mut unique_targets = Vec::with_capacity(unique_count);
            let mut unique_has_overlays = Vec::with_capacity(unique_count);
            let mut overlay_unique_indices = Vec::new();
            let mut overlay_request_times = Vec::new();
            for (u_idx, &ts) in unique_timestamps.iter().enumerate() {
                let target = resolve_preview_frame_target(&project, ts);
                let has_ov = has_active_preview_overlays(&project, ts);
                if has_ov && self.inner.toolchain.chromium_path.is_some() {
                    overlay_unique_indices.push(u_idx);
                    overlay_request_times.push(ts);
                }
                unique_targets.push(target);
                unique_has_overlays.push(has_ov);
            }

            let batch_tmp_dir = self
                .inner
                .workspace_dir
                .join("tmp_frames")
                .join(format!("batch_{}", Uuid::new_v4()));
            let _batch_dir_guard = TempDirGuard(batch_tmp_dir.clone());
            let overlay_tmp_dir = batch_tmp_dir.join("overlays");

            let mut per_unique_overlays: Vec<Vec<PathBuf>> = vec![Vec::new(); unique_count];
            let mut per_unique_overlay_errors: Vec<Option<String>> = vec![None; unique_count];

            if !overlay_request_times.is_empty() {
                let brand_fonts = self
                    .load_brand_fonts_cached(&project.brand_playbook_id)
                    .await;
                let workspace_assets: Vec<SavedCodeAsset> =
                    self.inner.assets.read().await.values().cloned().collect();
                let tc = self.inner.toolchain.clone();
                let proj_clone = project.clone();
                let tokens_clone = brand_tokens.clone();
                let ov_dir = overlay_tmp_dir.clone();
                let req_times = overlay_request_times.clone();
                let pool = std::sync::Arc::clone(&self.inner.cdp_audit_pool);
                self.ensure_cdp_audit_reaper_started();
                match pool
                    .render_batch_frame_overlays(
                        tc,
                        proj_clone,
                        req_times,
                        tokens_clone,
                        workspace_assets,
                        brand_fonts,
                        ov_dir,
                    )
                    .await
                {
                    Ok(batch_results) => {
                        for (u_idx, ov_res) in overlay_unique_indices.into_iter().zip(batch_results)
                        {
                            match ov_res {
                                Ok(paths) => per_unique_overlays[u_idx] = paths,
                                Err(err) => {
                                    let msg = err.to_string();
                                    tracing::warn!(
                                        project_id = %pid,
                                        time_sec = unique_timestamps[u_idx],
                                        "batch overlay render failed during preview capture: {msg}"
                                    );
                                    per_unique_overlay_errors[u_idx] = Some(msg);
                                }
                            }
                        }
                    }
                    Err(err) => {
                        let msg = err.to_string();
                        tracing::warn!(
                            project_id = %pid,
                            "batch overlay render failed during preview capture: {msg}"
                        );
                        for u_idx in overlay_unique_indices {
                            per_unique_overlay_errors[u_idx] = Some(msg.clone());
                        }
                    }
                }
            }

            let canvas_w = project.canvas.width;
            let canvas_h = project.canvas.height;
            let semaphore = Arc::new(Semaphore::new(MAX_PREVIEW_FFMPEG_CONCURRENCY));
            let mut join_set: JoinSet<(usize, Result<CapturedFrame, AgentError>)> = JoinSet::new();
            let mut unique_results: Vec<Option<Result<CapturedFrame, AgentError>>> =
                vec![None; unique_count];

            let mut unique_effective_grades = Vec::with_capacity(unique_count);
            let mut paths_to_resolve = Vec::new();
            for u_idx in 0..unique_count {
                if let Some((raw_path, _, _, _)) = &unique_targets[u_idx] {
                    paths_to_resolve.push(raw_path.clone());
                    let effective_grade = resolve_effective_preview_grade(
                        &project,
                        unique_timestamps[u_idx],
                        brand_default_lut.as_deref(),
                    );
                    if let Some(raw_lut) = effective_grade
                        .lut_path
                        .as_deref()
                        .filter(|s| !s.trim().is_empty())
                    {
                        paths_to_resolve.push(raw_lut.to_string());
                    }
                    unique_effective_grades.push(Some(effective_grade));
                } else {
                    unique_effective_grades.push(None);
                }
            }

            let mut resolved_path_cache: HashMap<String, Result<PathBuf, String>> = self
                .resolve_readable_paths_concurrent(
                    paths_to_resolve,
                    crate::state::DEFAULT_BATCH_RESOLVE_CONCURRENCY,
                )
                .await
                .into_iter()
                .map(|(k, v)| (k, v.map_err(|e| e.to_string())))
                .collect();

            for u_idx in 0..unique_count {
                let time_sec = unique_timestamps[u_idx];
                let target = unique_targets[u_idx].take();
                let effective_grade_opt = unique_effective_grades[u_idx].take();
                let has_active_overlays = unique_has_overlays[u_idx];
                let overlay_pngs = std::mem::take(&mut per_unique_overlays[u_idx]);
                let overlay_render_error = per_unique_overlay_errors[u_idx].take();

                if target.is_none() && !has_active_overlays {
                    unique_results[u_idx] = Some(Err(AgentError::ToolError(format!(
                        "no active video/image or GFX/caption clip at {time_sec:.2}s"
                    ))));
                    continue;
                }

                let out_png = batch_tmp_dir.join(format!("preview_{u_idx}.png"));
                let overlay_count = overlay_pngs.len();

                if let Some((raw_path, src_t, label, clip_transform)) = target {
                    let safe_path = match resolve_cached_readable_path(
                        self,
                        &mut resolved_path_cache,
                        &raw_path,
                    )
                    .await
                    {
                        Ok(p) => p,
                        Err(msg) => {
                            unique_results[u_idx] = Some(Err(AgentError::ToolError(msg)));
                            continue;
                        }
                    };

                    let effective_grade = effective_grade_opt.unwrap_or_else(|| {
                        resolve_effective_preview_grade(
                            &project,
                            time_sec,
                            brand_default_lut.as_deref(),
                        )
                    });
                    let resolved_lut = match effective_grade.lut_path.as_deref() {
                        Some(raw_lut) if !raw_lut.trim().is_empty() => {
                            resolve_cached_readable_path(self, &mut resolved_path_cache, raw_lut)
                                .await
                                .ok()
                        }
                        _ => None,
                    };

                    let tc = self.inner.toolchain.clone();
                    join_set.spawn(run_preview_capture_worker(
                        u_idx,
                        time_sec,
                        out_png,
                        semaphore.clone(),
                        PreviewNoteSpec::Composited {
                            label,
                            src_t,
                            overlay_count,
                        },
                        move |png_path| {
                            capture_composited_frame_png(
                                &tc,
                                &safe_path,
                                src_t,
                                png_path,
                                &CompositeFrameOptions {
                                    canvas_width: canvas_w,
                                    canvas_height: canvas_h,
                                    max_width: Some(720),
                                    transform: Some(&clip_transform),
                                    grade: Some(&effective_grade),
                                    resolved_lut: resolved_lut.as_deref(),
                                    overlay_pngs: &overlay_pngs,
                                },
                            )
                        },
                    ));
                } else {
                    if overlay_pngs.is_empty() {
                        unique_results[u_idx] = Some(Err(missing_overlay_frame_error(
                            time_sec,
                            overlay_render_error.as_deref(),
                            self.inner.toolchain.chromium_path.is_some(),
                        )));
                        continue;
                    }

                    let tc = self.inner.toolchain.clone();
                    let bg_hex = brand_tokens.bg.clone();
                    join_set.spawn(run_preview_capture_worker(
                        u_idx,
                        time_sec,
                        out_png,
                        semaphore.clone(),
                        PreviewNoteSpec::OverlayOnly {
                            time_sec,
                            overlay_count,
                        },
                        move |png_path| {
                            capture_overlay_only_frame_png(
                                &tc,
                                png_path,
                                canvas_w,
                                canvas_h,
                                Some(720),
                                &bg_hex,
                                &overlay_pngs,
                            )
                        },
                    ));
                }
            }

            while let Some(joined) = join_set.join_next().await {
                match joined {
                    Ok((u_idx, res)) => {
                        unique_results[u_idx] = Some(res);
                    }
                    Err(e) => {
                        tracing::warn!(project_id = %pid, "preview compositor task panicked: {e}");
                    }
                }
            }

            remove_temp_dir_best_effort(&batch_tmp_dir).await;

            let mut out = Vec::with_capacity(timestamps_sec.len());
            for (req_ts, maybe_u_idx) in timestamps_sec.into_iter().zip(slot_to_unique) {
                match maybe_u_idx {
                    Some(u_idx) => match unique_results[u_idx].as_ref() {
                        Some(Ok(frame)) => {
                            let mut cloned = frame.clone();
                            cloned.time_sec = req_ts;
                            out.push(Ok(cloned));
                        }
                        Some(Err(err)) => out.push(Err(err.clone())),
                        None => out.push(Err(AgentError::Backend(format!(
                            "preview frame capture task did not complete for {req_ts:.2}s"
                        )))),
                    },
                    None => out.push(Err(AgentError::ToolError(format!(
                        "no active video/image or GFX/caption clip at {req_ts:.2}s"
                    )))),
                }
            }

            Ok(out)
        })
    }

    fn list_brands(&self) -> BoxFuture<'_, Result<Vec<BrandPlaybook>, AgentError>> {
        Box::pin(async move {
            let guard = self.inner.brands.read().await;
            let mut items: Vec<BrandPlaybook> = guard.values().cloned().collect();
            items.sort_by(|a, b| a.id.cmp(&b.id));
            Ok(items)
        })
    }

    fn get_brand(&self, brand_id: &str) -> BoxFuture<'_, Result<BrandPlaybook, AgentError>> {
        let bid = brand_id.to_string();
        Box::pin(async move {
            let guard = self.inner.brands.read().await;
            guard
                .get(&bid)
                .cloned()
                .ok_or_else(|| AgentError::ToolError(format!("brand '{bid}' not found")))
        })
    }

    fn list_assets(&self) -> BoxFuture<'_, Result<Vec<SavedCodeAsset>, AgentError>> {
        Box::pin(async move {
            let guard = self.inner.assets.read().await;
            let mut items: Vec<SavedCodeAsset> = guard.values().cloned().collect();
            items.sort_by(|a, b| a.id.cmp(&b.id));
            Ok(items)
        })
    }

    fn save_asset(
        &self,
        asset: SavedCodeAsset,
    ) -> BoxFuture<'_, Result<SavedCodeAsset, AgentError>> {
        Box::pin(async move {
            validate_safe_id(&asset.id).map_err(|(_, msg)| AgentError::ToolError(msg))?;
            validate_single_asset(&asset).map_err(AgentError::ToolError)?;
            let lint = lint_gfx_html(&asset.html_source);
            if !lint.valid {
                return Err(AgentError::ToolError(format!(
                    "GFX HTML failed lint: {}",
                    lint.errors.join("; ")
                )));
            }
            let path = self
                .inner
                .workspace_dir
                .join("assets")
                .join(format!("{}.json", asset.id));
            let _persist = self.inner.asset_persist_lock.lock().await;
            save_json_atomic_async(asset.clone(), path)
                .await
                .map_err(AgentError::Backend)?;
            self.undismiss_starter_locked(&asset.id)
                .await
                .map_err(AgentError::Backend)?;
            self.inner
                .assets
                .write()
                .await
                .insert(asset.id.clone(), asset.clone());
            drop(_persist);
            self.emit_assets_changed("saved", Some(&asset.id));
            Ok(asset)
        })
    }

    fn start_export(
        &self,
        project_id: &str,
        req: ExportRequest,
    ) -> BoxFuture<'_, Result<ExportJobStatus, AgentError>> {
        let pid = project_id.to_string();
        Box::pin(async move {
            crate::routes::exports::enqueue_export_job(self, &pid, req)
                .await
                .map_err(|(_, msg)| AgentError::ToolError(msg))
        })
    }

    fn emit_cursor_pulse(
        &self,
        project_id: &str,
        agent_id: &str,
        role: AgentRole,
        ui_anchor: &str,
        label: &str,
    ) -> BoxFuture<'_, Result<(), AgentError>> {
        self.emit(EngineEvent::CursorPulse {
            project_id: project_id.to_string(),
            agent_id: agent_id.to_string(),
            role,
            ui_anchor: ui_anchor.to_string(),
            label: label.to_string(),
        });
        Box::pin(async { Ok(()) })
    }

    fn emit_playhead_seek(
        &self,
        project_id: &str,
        time_sec: f64,
        agent_id: &str,
        role: AgentRole,
    ) -> BoxFuture<'_, Result<(), AgentError>> {
        self.emit(EngineEvent::PlayheadSeek {
            project_id: project_id.to_string(),
            time_sec,
            agent_id: agent_id.to_string(),
            role,
        });
        Box::pin(async { Ok(()) })
    }

    fn read_document_excerpt(
        &self,
        project_id: &str,
        media_id: &str,
        max_chars: usize,
    ) -> BoxFuture<'_, Result<Option<String>, AgentError>> {
        let pid = project_id.to_string();
        let mid = media_id.to_string();
        Box::pin(async move {
            let safe_path = match resolve_project_media_path(
                self,
                &pid,
                &mid,
                MediaPathLookupOptions {
                    allowed_kinds: Some(&[MediaKind::Document]),
                    validate_ids: false,
                    reject_blank_path: true,
                },
            )
            .await
            {
                Ok(path) => path,
                Err(
                    MediaPathLookupError::ProjectNotFound
                    | MediaPathLookupError::MediaNotFound
                    | MediaPathLookupError::BlankPath,
                ) => return Ok(None),
                Err(
                    MediaPathLookupError::InvalidId(msg)
                    | MediaPathLookupError::UnreadablePath(msg),
                ) => return Err(AgentError::ToolError(msg)),
            };
            let capped_chars = max_chars.clamp(64, 16_000);
            let excerpt = tokio::task::spawn_blocking(move || {
                extract_document_text(&safe_path, capped_chars)
            })
            .await
            .map_err(|e| AgentError::Backend(e.to_string()))?;
            Ok(excerpt)
        })
    }

    fn prepare_llm_video_proxy(
        &self,
        project_id: &str,
        media_id: &str,
        max_bytes: usize,
    ) -> BoxFuture<'_, Result<Option<String>, AgentError>> {
        let pid = project_id.to_string();
        let mid = media_id.to_string();
        Box::pin(async move {
            if !self.inner.capabilities.ffmpeg_available {
                return Ok(None);
            }
            let Ok(safe_path) = resolve_project_media_path(
                self,
                &pid,
                &mid,
                MediaPathLookupOptions {
                    allowed_kinds: Some(&[MediaKind::Video]),
                    validate_ids: false,
                    reject_blank_path: true,
                },
            )
            .await
            else {
                return Ok(None);
            };
            let out_mp4 = self
                .inner
                .workspace_dir
                .join("tmp_frames")
                .join(format!("llm_proxy_{}.mp4", Uuid::new_v4()));
            let _mp4_guard = TempFileGuard(out_mp4.clone());
            let out_clone = out_mp4.clone();
            let tc = self.inner.toolchain.clone();
            let res = tokio::task::spawn_blocking(move || {
                generate_llm_video_proxy(&tc, &safe_path, &out_clone, 45.0)
            })
            .await;

            let encoded = match res {
                Ok(Ok(_)) => match tokio::fs::read(&out_mp4).await {
                    Ok(bytes) if !bytes.is_empty() && bytes.len() <= max_bytes => {
                        Some(BASE64.encode(bytes))
                    }
                    _ => None,
                },
                _ => None,
            };
            Ok(encoded)
        })
    }

    fn read_media_image_base64(
        &self,
        project_id: &str,
        media_id: &str,
    ) -> BoxFuture<'_, Result<Option<(String, String)>, AgentError>> {
        let pid = project_id.to_string();
        let mid = media_id.to_string();
        Box::pin(async move {
            let Ok(safe_path) = resolve_project_media_path(
                self,
                &pid,
                &mid,
                MediaPathLookupOptions {
                    allowed_kinds: Some(&[MediaKind::Image]),
                    validate_ids: false,
                    reject_blank_path: true,
                },
            )
            .await
            else {
                return Ok(None);
            };
            let ext = safe_path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let direct_mime = match ext.as_str() {
                "png" => Some("image/png"),
                "jpg" | "jpeg" => Some("image/jpeg"),
                "webp" => Some("image/webp"),
                _ => None,
            };
            if let Some(mime) = direct_mime
                && let Ok(meta) = tokio::fs::metadata(&safe_path).await
                && meta.is_file()
                && meta.len() > 0
                && meta.len() <= 512 * 1024
                && let Ok(bytes) = tokio::fs::read(&safe_path).await
            {
                return Ok(Some((mime.to_string(), BASE64.encode(bytes))));
            }

            if let Some(ffmpeg) = self.inner.toolchain.ffmpeg_path.clone() {
                let out_jpg = self
                    .inner
                    .workspace_dir
                    .join("tmp_frames")
                    .join(format!("img_{}.jpg", Uuid::new_v4()));
                let _jpg_guard = TempFileGuard(out_jpg.clone());
                let out_clone = out_jpg.clone();
                let sp_clone = safe_path.clone();
                let ok = tokio::task::spawn_blocking(move || {
                    if let Some(parent) = out_clone.parent()
                        && !parent.as_os_str().is_empty()
                    {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    Command::new(&ffmpeg)
                        .args(["-y", "-hide_banner", "-v", "error", "-i"])
                        .arg(&sp_clone)
                        .args([
                            "-vf",
                            "scale='min(768,iw)':-2",
                            "-frames:v",
                            "1",
                            "-q:v",
                            "4",
                        ])
                        .arg(&out_clone)
                        .output()
                        .is_ok_and(|o| o.status.success())
                })
                .await
                .unwrap_or(false);
                if ok
                    && let Ok(bytes) = tokio::fs::read(&out_jpg).await
                    && !bytes.is_empty()
                    && bytes.len() <= 2 * 1024 * 1024
                {
                    return Ok(Some(("image/jpeg".to_string(), BASE64.encode(bytes))));
                }
            }

            if let Some(mime) = direct_mime
                && let Ok(meta) = tokio::fs::metadata(&safe_path).await
                && meta.is_file()
                && meta.len() > 0
                && meta.len() <= 2 * 1024 * 1024
                && let Ok(bytes) = tokio::fs::read(&safe_path).await
            {
                return Ok(Some((mime.to_string(), BASE64.encode(bytes))));
            }
            Ok(None)
        })
    }

    fn read_media_audio_base64(
        &self,
        project_id: &str,
        media_id: &str,
        max_sec: f64,
    ) -> BoxFuture<'_, Result<Option<(String, String)>, AgentError>> {
        let pid = project_id.to_string();
        let mid = media_id.to_string();
        Box::pin(async move {
            let Some(ffmpeg) = self.inner.toolchain.ffmpeg_path.clone() else {
                return Ok(None);
            };
            let Ok(safe_path) = resolve_project_media_path(
                self,
                &pid,
                &mid,
                MediaPathLookupOptions {
                    allowed_kinds: Some(&[MediaKind::Audio, MediaKind::Video]),
                    validate_ids: false,
                    reject_blank_path: true,
                },
            )
            .await
            else {
                return Ok(None);
            };
            let dur = if max_sec.is_finite() && max_sec > 0.0 {
                max_sec.clamp(1.0, 60.0)
            } else {
                25.0
            };
            let out_mp3 = self
                .inner
                .workspace_dir
                .join("tmp_stt")
                .join(format!("audio_{}.mp3", Uuid::new_v4()));
            let _mp3_guard = TempFileGuard(out_mp3.clone());
            let out_clone = out_mp3.clone();
            let ok = tokio::task::spawn_blocking(move || {
                if let Some(parent) = out_clone.parent()
                    && !parent.as_os_str().is_empty()
                {
                    let _ = std::fs::create_dir_all(parent);
                }
                Command::new(&ffmpeg)
                    .args(["-y", "-hide_banner", "-v", "error", "-i"])
                    .arg(&safe_path)
                    .args([
                        "-t",
                        &format!("{dur:.3}"),
                        "-vn",
                        "-ac",
                        "1",
                        "-ar",
                        "22050",
                        "-b:a",
                        "64k",
                        "-f",
                        "mp3",
                    ])
                    .arg(&out_clone)
                    .output()
                    .is_ok_and(|o| o.status.success())
            })
            .await
            .unwrap_or(false);
            if !ok {
                return Ok(None);
            }
            match tokio::fs::read(&out_mp3).await {
                Ok(bytes) if !bytes.is_empty() && bytes.len() <= 2 * 1024 * 1024 => {
                    Ok(Some(("mp3".to_string(), BASE64.encode(bytes))))
                }
                _ => Ok(None),
            }
        })
    }

    fn spawn_release_track_lock(&self, project_id: &str, track_id: &str, agent_id: &str) {
        let state = self.clone();
        let pid = project_id.to_string();
        let tid = track_id.to_string();
        let aid = agent_id.to_string();
        tokio::spawn(async move {
            let _ = state.release_track_lock(&pid, &tid, &aid).await;
        });
    }

    fn emit_log(&self, entry: solaris_core_ir::LogEntry) {
        self.push_log(entry);
    }

    fn allowed_reference_dirs(&self) -> Vec<PathBuf> {
        vec![
            self.inner.workspace_dir.join("uploads"),
            self.inner.workspace_dir.join("brands_media"),
            self.inner.workspace_dir.join("exports"),
        ]
    }

    fn load_brand_fonts(
        &self,
        brand_id: &str,
    ) -> BoxFuture<'_, Result<Vec<solaris_media_engine::BrandFontData>, AgentError>> {
        let bid = brand_id.to_string();
        Box::pin(async move { Ok(self.load_brand_fonts_cached(&bid).await) })
    }

    fn resolve_readable_path(&self, raw_path: &str) -> BoxFuture<'_, Result<PathBuf, AgentError>> {
        let raw = raw_path.to_string();
        Box::pin(async move {
            self.resolve_readable_path_async(raw)
                .await
                .map_err(|e| AgentError::ToolError(e.to_string()))
        })
    }

    fn resolve_existing_readable_path(
        &self,
        raw_path: &str,
    ) -> BoxFuture<'_, Result<PathBuf, AgentError>> {
        let raw = raw_path.to_string();
        Box::pin(async move {
            self.resolve_existing_readable_path_async(raw)
                .await
                .map_err(|e| AgentError::ToolError(e.to_string()))
        })
    }

    fn audit_gfx_clip_via_chromium(
        &self,
        project_id: &str,
        clip: &solaris_core_ir::Clip,
    ) -> BoxFuture<'_, Result<Option<solaris_media_engine::ClipGfxDomAudit>, AgentError>> {
        let pid = project_id.to_string();
        let clip_clone = clip.clone();
        Box::pin(async move {
            if self.inner.toolchain.chromium_path.is_none() {
                return Ok(None);
            }
            let project = self.get_project(&pid).await?;
            let (brand_tokens, _, brand_fonts) = self
                .load_brand_render_context(&project.brand_playbook_id)
                .await;
            let assets: Vec<SavedCodeAsset> =
                self.inner.assets.read().await.values().cloned().collect();
            let tc = self.inner.toolchain.clone();
            let pool = std::sync::Arc::clone(&self.inner.cdp_audit_pool);
            self.ensure_cdp_audit_reaper_started();
            match pool
                .audit_single_gfx_clip(
                    tc,
                    project,
                    brand_tokens,
                    assets,
                    brand_fonts,
                    clip_clone,
                    true,
                )
                .await
            {
                Ok(audit) => Ok(audit),
                Err(_) => Ok(None),
            }
        })
    }

    fn audit_project_gfx_via_chromium(
        &self,
        project: &Project,
        brand_tokens: &solaris_core_ir::BrandTokens,
        saved_assets: &[SavedCodeAsset],
        brand_fonts: &[solaris_media_engine::BrandFontData],
        only_clip_ids: Option<&std::collections::HashSet<String>>,
    ) -> BoxFuture<'_, Result<Option<Vec<solaris_media_engine::ClipGfxDomAudit>>, AgentError>> {
        let proj_clone = project.clone();
        let tokens_clone = brand_tokens.clone();
        let assets_clone = saved_assets.to_vec();
        let fonts_clone = brand_fonts.to_vec();
        let only_ids_clone = only_clip_ids.cloned();
        Box::pin(async move {
            if self.inner.toolchain.chromium_path.is_none() {
                return Ok(None);
            }
            let tc = self.inner.toolchain.clone();
            let pool = std::sync::Arc::clone(&self.inner.cdp_audit_pool);
            self.ensure_cdp_audit_reaper_started();
            match pool
                .audit_project_gfx(
                    tc,
                    proj_clone,
                    tokens_clone,
                    assets_clone,
                    fonts_clone,
                    only_ids_clone,
                )
                .await
            {
                Ok(audits) => Ok(Some(audits)),
                Err(solaris_media_engine::MediaError::ToolchainUnavailable(_)) => Ok(None),
                Err(err) => Err(AgentError::Backend(err.to_string())),
            }
        })
    }
}

fn extract_document_text(path: &std::path::Path, max_chars: usize) -> Option<String> {
    use std::io::Read;
    let mut file = std::fs::File::open(path).ok()?;
    let mut buf = Vec::new();
    let _ = file.by_ref().take(512 * 1024).read_to_end(&mut buf).ok()?;
    if buf.is_empty() {
        return None;
    }

    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    let raw_text = if ext == "pdf" || buf.starts_with(b"%PDF") {
        extract_pdf_text(&buf)
    } else {
        String::from_utf8_lossy(&buf).into_owned()
    };

    let cleaned = raw_text.trim();
    if cleaned.is_empty() {
        return None;
    }
    Some(cleaned.chars().take(max_chars).collect())
}

/// Extracts text from both uncompressed PDF text blocks and `/FlateDecode` zlib-compressed streams.
pub(crate) fn extract_pdf_text(bytes: &[u8]) -> String {
    use std::io::Read;

    const MAX_STREAM_INFLATE_BYTES: u64 = 256 * 1024;
    const MAX_TOTAL_INFLATE_BYTES: usize = 2 * 1024 * 1024;

    let mut combined = extract_pdf_literal_text(bytes);
    let mut total_inflated = 0usize;
    let mut pos = 0usize;
    let len = bytes.len();

    while pos + 6 < len && combined.len() < 32_768 && total_inflated < MAX_TOTAL_INFLATE_BYTES {
        let Some(rel) = bytes[pos..].windows(6).position(|w| w == b"stream") else {
            break;
        };
        let kw_start = pos + rel;
        let prev_is_end = kw_start >= 3 && &bytes[kw_start - 3..kw_start] == b"end";
        let after_kw = kw_start + 6;
        pos = after_kw;
        if prev_is_end || after_kw >= len {
            continue;
        }
        let data_start = if bytes[after_kw] == b'\n' {
            after_kw + 1
        } else if after_kw + 1 < len && bytes[after_kw] == b'\r' && bytes[after_kw + 1] == b'\n' {
            after_kw + 2
        } else {
            continue;
        };

        let Some(end_rel) = bytes[data_start..]
            .windows(9)
            .position(|w| w == b"endstream")
        else {
            break;
        };
        let mut data_end = data_start + end_rel;
        pos = data_end + 9;
        while data_end > data_start
            && (bytes[data_end - 1] == b'\n' || bytes[data_end - 1] == b'\r')
        {
            data_end -= 1;
        }
        let raw_stream = &bytes[data_start..data_end];
        if raw_stream.len() < 2 {
            continue;
        }

        let mut decoder = ZlibDecoder::new(raw_stream).take(MAX_STREAM_INFLATE_BYTES);
        let mut inflated = Vec::new();
        if decoder.read_to_end(&mut inflated).is_ok() && !inflated.is_empty() {
            total_inflated = total_inflated.saturating_add(inflated.len());
            let chunk = extract_pdf_literal_text(&inflated);
            let trimmed = chunk.trim();
            if !trimmed.is_empty() {
                if !combined.is_empty() && !combined.ends_with('\n') {
                    combined.push('\n');
                }
                combined.push_str(trimmed);
            }
        }
    }

    combined
}

/// Lightweight zero-dependency PDF text extractor reading parenthesized PDF string literals
/// inside text blocks (`BT ... ET`) and fallback printable text streams.
fn extract_pdf_literal_text(bytes: &[u8]) -> String {
    let mut out = String::new();
    let mut i = 0usize;
    let len = bytes.len();
    let mut in_text_obj = false;

    while i < len && out.len() < 32_768 {
        if i + 2 <= len && &bytes[i..i + 2] == b"BT" {
            let prev_ok = i == 0 || bytes[i - 1].is_ascii_whitespace();
            let next_ok = i + 2 == len || bytes[i + 2].is_ascii_whitespace();
            if prev_ok && next_ok {
                in_text_obj = true;
                i += 2;
                continue;
            }
        }
        if i + 2 <= len && &bytes[i..i + 2] == b"ET" {
            let prev_ok = i == 0 || bytes[i - 1].is_ascii_whitespace();
            let next_ok = i + 2 == len || bytes[i + 2].is_ascii_whitespace();
            if prev_ok && next_ok {
                in_text_obj = false;
                if !out.ends_with('\n') && !out.is_empty() {
                    out.push('\n');
                }
                i += 2;
                continue;
            }
        }
        if in_text_obj && bytes[i] == b'(' {
            i += 1;
            let mut depth = 1usize;
            let mut escaped = false;
            let mut token = String::new();
            while i < len && depth > 0 {
                let b = bytes[i];
                i += 1;
                if escaped {
                    match b {
                        b'n' => token.push('\n'),
                        b'r' => token.push(' '),
                        b't' => token.push(' '),
                        b'(' | b')' | b'\\' => token.push(b as char),
                        _ => {}
                    }
                    escaped = false;
                } else if b == b'\\' {
                    escaped = true;
                } else if b == b'(' {
                    depth += 1;
                    token.push('(');
                } else if b == b')' {
                    depth -= 1;
                    if depth > 0 {
                        token.push(')');
                    }
                } else if (0x20..=0x7E).contains(&b) {
                    token.push(b as char);
                }
            }
            if !token.trim().is_empty() {
                if !out.is_empty() && !out.ends_with([' ', '\n']) {
                    out.push(' ');
                }
                out.push_str(token.trim());
            }
            continue;
        }
        i += 1;
    }

    out
}

async fn remove_temp_dir_best_effort(dir: &Path) {
    for attempt in 0..5 {
        match tokio::fs::remove_dir_all(dir).await {
            Ok(()) => return,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return,
            Err(_) if attempt < 4 => {
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
            Err(_) => return,
        }
    }
}

const MAX_PREVIEW_FFMPEG_CONCURRENCY: usize = 4;

enum PreviewNoteSpec {
    Composited {
        label: String,
        src_t: f64,
        overlay_count: usize,
    },
    OverlayOnly {
        time_sec: f64,
        overlay_count: usize,
    },
}

fn format_preview_frame_note(spec: &PreviewNoteSpec, width: u32, height: u32) -> String {
    match spec {
        PreviewNoteSpec::Composited {
            label,
            src_t,
            overlay_count,
        } if *overlay_count > 0 => format!(
            "Composited frame ({width}x{height}, {overlay_count} overlays) from '{label}' at source {src_t:.2}s"
        ),
        PreviewNoteSpec::Composited { label, src_t, .. } => format!(
            "Composited graded frame ({width}x{height}) from '{label}' at source {src_t:.2}s"
        ),
        PreviewNoteSpec::OverlayOnly {
            time_sec,
            overlay_count,
        } => format!(
            "Programmatic GFX/caption frame ({width}x{height}, {overlay_count} layer(s)) at {time_sec:.2}s"
        ),
    }
}

fn missing_overlay_frame_error(
    time_sec: f64,
    overlay_render_error: Option<&str>,
    chromium_available: bool,
) -> AgentError {
    let detail = if let Some(err_msg) = overlay_render_error {
        format!(
            "programmatic overlays active at {time_sec:.2}s, but overlay rendering failed: {err_msg}"
        )
    } else if !chromium_available {
        format!(
            "programmatic overlays active at {time_sec:.2}s, but headless Chromium is unavailable to render preview frames"
        )
    } else {
        format!(
            "programmatic overlays active at {time_sec:.2}s produced no renderable overlay frames"
        )
    };
    AgentError::ToolError(detail)
}

struct MediaPathLookupOptions<'a> {
    allowed_kinds: Option<&'a [MediaKind]>,
    validate_ids: bool,
    reject_blank_path: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum MediaPathLookupError {
    InvalidId(String),
    ProjectNotFound,
    MediaNotFound,
    BlankPath,
    UnreadablePath(String),
}

async fn resolve_project_media_path(
    state: &AppState,
    project_id: &str,
    media_id: &str,
    options: MediaPathLookupOptions<'_>,
) -> Result<PathBuf, MediaPathLookupError> {
    if options.validate_ids {
        validate_safe_id(project_id).map_err(|(_, msg)| MediaPathLookupError::InvalidId(msg))?;
        validate_safe_id(media_id).map_err(|(_, msg)| MediaPathLookupError::InvalidId(msg))?;
    }

    let asset_path = {
        let guard = state.inner.projects.read().await;
        let engine = guard
            .get(project_id)
            .ok_or(MediaPathLookupError::ProjectNotFound)?;
        let asset = engine
            .project()
            .media_pool
            .iter()
            .find(|m| {
                m.id == media_id
                    && options
                        .allowed_kinds
                        .is_none_or(|kinds| kinds.contains(&m.kind))
            })
            .ok_or(MediaPathLookupError::MediaNotFound)?;
        asset.path.clone()
    };

    if options.reject_blank_path && asset_path.trim().is_empty() {
        return Err(MediaPathLookupError::BlankPath);
    }

    state
        .resolve_readable_path_async(asset_path)
        .await
        .map_err(|e| MediaPathLookupError::UnreadablePath(e.to_string()))
}

async fn resolve_required_project_media_path(
    state: &AppState,
    project_id: &str,
    media_id: &str,
) -> Result<PathBuf, AgentError> {
    resolve_project_media_path(
        state,
        project_id,
        media_id,
        MediaPathLookupOptions {
            allowed_kinds: None,
            validate_ids: true,
            reject_blank_path: false,
        },
    )
    .await
    .map_err(|err| match err {
        MediaPathLookupError::InvalidId(msg) | MediaPathLookupError::UnreadablePath(msg) => {
            AgentError::ToolError(msg)
        }
        MediaPathLookupError::ProjectNotFound => {
            AgentError::ToolError(format!("project '{project_id}' not found"))
        }
        MediaPathLookupError::MediaNotFound => {
            AgentError::ToolError(format!("media '{media_id}' not found"))
        }
        MediaPathLookupError::BlankPath => {
            AgentError::ToolError(format!("media '{media_id}' path is empty"))
        }
    })
}

async fn resolve_cached_readable_path(
    state: &AppState,
    cache: &mut HashMap<String, Result<PathBuf, String>>,
    raw_path: &str,
) -> Result<PathBuf, String> {
    if let Some(cached) = cache.get(raw_path) {
        return cached.clone();
    }
    let resolved = state
        .resolve_readable_path_async(raw_path.to_string())
        .await
        .map_err(|e| e.to_string());
    cache.insert(raw_path.to_string(), resolved.clone());
    resolved
}

async fn run_preview_capture_worker<F, E>(
    u_idx: usize,
    time_sec: f64,
    out_png: PathBuf,
    semaphore: Arc<Semaphore>,
    note_spec: PreviewNoteSpec,
    render: F,
) -> (usize, Result<CapturedFrame, AgentError>)
where
    F: FnOnce(&Path) -> Result<(PathBuf, u32, u32), E> + Send + 'static,
    E: std::fmt::Display + Send + 'static,
{
    let _permit = match semaphore.acquire_owned().await {
        Ok(p) => p,
        Err(e) => return (u_idx, Err(AgentError::Backend(e.to_string()))),
    };
    let _png_guard = TempFileGuard(out_png.clone());
    let png_clone = out_png.clone();
    let render_res = tokio::task::spawn_blocking(move || render(&png_clone)).await;
    let (_, w, h) = match render_res {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => return (u_idx, Err(AgentError::Backend(e.to_string()))),
        Err(e) => return (u_idx, Err(AgentError::Backend(e.to_string()))),
    };
    let bytes = match tokio::fs::read(&out_png).await {
        Ok(b) => b,
        Err(e) => return (u_idx, Err(AgentError::Backend(e.to_string()))),
    };
    let _ = tokio::fs::remove_file(&out_png).await;
    let note = format_preview_frame_note(&note_spec, w, h);
    (
        u_idx,
        Ok(CapturedFrame {
            time_sec,
            width: w,
            height: h,
            png_base64: BASE64.encode(bytes),
            note,
        }),
    )
}

fn preview_timestamp_ms_key(time_sec: f64) -> Option<u64> {
    if !time_sec.is_finite() || time_sec < 0.0 {
        return None;
    }
    let ms = (time_sec * 1000.0).round();
    if !ms.is_finite() || ms < 0.0 || ms > u64::MAX as f64 {
        return None;
    }
    Some(ms as u64)
}

fn has_active_preview_overlays(project: &Project, time_sec: f64) -> bool {
    project.tracks.iter().any(|t| {
        !t.muted
            && matches!(t.kind, TrackKind::Gfx | TrackKind::Text)
            && t.clips
                .iter()
                .any(|c| time_sec >= c.start_sec && time_sec < c.start_sec + c.duration_sec)
    })
}

fn resolve_effective_preview_grade(
    project: &Project,
    time_sec: f64,
    brand_default_lut: Option<&str>,
) -> solaris_core_ir::ColorGrade {
    // Stack active FX adjustment-layer grades onto project.active_grade to match export.rs & colorLooks.ts
    let mut effective_grade = project.active_grade.clone();
    if let Some(fx_clip) = project
        .tracks
        .iter()
        .find(|t| t.kind == TrackKind::Grade && !t.muted)
        .and_then(|t| {
            t.clips
                .iter()
                .find(|c| time_sec >= c.start_sec && time_sec < c.start_sec + c.duration_sec)
        })
        && let ClipKind::Grade { grade: fx } = &fx_clip.payload
    {
        effective_grade = solaris_core_ir::compose_effective_grade(&project.active_grade, fx);
    }

    if effective_grade.lut_path.is_none() {
        effective_grade.lut_path = brand_default_lut.map(str::to_string);
    }

    effective_grade
}

fn resolve_preview_frame_target(
    project: &Project,
    time_sec: f64,
) -> Option<(String, f64, String, solaris_core_ir::Transform2D)> {
    let resolved = solaris_media_engine::resolve_active_visual_clip(
        project,
        time_sec,
        solaris_media_engine::ActiveVisualClipOptions {
            validate_media_path: false,
            clamp_to_media_eof: true,
        },
    )
    .ok()??;
    Some((
        resolved.asset.path.clone(),
        resolved.local_time_sec,
        resolved.asset.name.clone(),
        resolved.clip.transform.clone(),
    ))
}

#[cfg(test)]
mod tests {
    use super::resolve_preview_frame_target;
    use chrono::Utc;
    use solaris_core_ir::{
        AspectPreset, AudioSettings, Clip, ClipKind, MediaAsset, MediaIntelligenceManifest,
        MediaKind, Project, TrackKind, Transform2D,
    };

    #[test]
    fn preview_frame_target_handles_images_playback_rate_and_eof_clamp() {
        let mut project = Project::new_default("preview_seek", AspectPreset::Vertical9x16);
        project.media_pool.push(MediaAsset {
            id: "m_vid".into(),
            name: "clip.mp4".into(),
            kind: MediaKind::Video,
            role_hint: "a_roll".into(),
            path: "/tmp/clip.mp4".into(),
            added_at: Utc::now(),
            intelligence: std::sync::Arc::new(MediaIntelligenceManifest {
                analyzed: true,
                duration_sec: 10.0,
                ..Default::default()
            }),
        });
        project.media_pool.push(MediaAsset {
            id: "m_img".into(),
            name: "still.png".into(),
            kind: MediaKind::Image,
            role_hint: "b_roll".into(),
            path: "/tmp/still.png".into(),
            added_at: Utc::now(),
            intelligence: std::sync::Arc::new(MediaIntelligenceManifest::default()),
        });

        let v1 = std::sync::Arc::make_mut(
            project
                .tracks
                .iter_mut()
                .find(|t| t.kind == TrackKind::ARoll)
                .unwrap(),
        );
        v1.clips.push(Clip {
            id: "c_vid".into(),
            label: "V1".into(),
            start_sec: 1.0,
            duration_sec: 4.5,
            source_in_sec: 1.0,
            transform: Transform2D::default(),
            audio: AudioSettings::default(),
            payload: ClipKind::Media {
                media_id: "m_vid".into(),
                ken_burns: false,
            },
            transition_in: None,
            playback_rate: Some(2.0),
            speed_ramp: None,
        });

        // At t=2.5, elapsed=1.5 * rate=2.0 + src_in=1.0 -> 4.0
        let (_, src_t_mid, _, _) = resolve_preview_frame_target(&project, 2.5).unwrap();
        assert!((src_t_mid - 4.0).abs() < 1e-9);

        // Right-boundary seek at t=5.5 yields raw 1.0 + 4.5*2.0 = 10.0 -> clamped to 9.96
        let (_, src_t_eof, _, _) = resolve_preview_frame_target(&project, 5.5).unwrap();
        assert!((src_t_eof - 9.96).abs() < 1e-9);

        // B-Roll still image always seeks to 0.0 regardless of clip timing/rate
        let v2 = std::sync::Arc::make_mut(
            project
                .tracks
                .iter_mut()
                .find(|t| t.kind == TrackKind::BRoll)
                .unwrap(),
        );
        v2.clips.push(Clip {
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
        let (_, src_t_img, name_img, _) = resolve_preview_frame_target(&project, 2.5).unwrap();
        assert_eq!(name_img, "still.png");
        assert_eq!(src_t_img, 0.0);

        // Soloing V1 ignores V2 and resolves V1 video clip
        std::sync::Arc::make_mut(
            project
                .tracks
                .iter_mut()
                .find(|t| t.kind == TrackKind::ARoll)
                .unwrap(),
        )
        .solo = true;
        let (_, src_t_solo, name_solo, _) = resolve_preview_frame_target(&project, 2.5).unwrap();
        assert_eq!(name_solo, "clip.mp4");
        assert!((src_t_solo - 4.0).abs() < 1e-9);
    }

    #[test]
    fn backend_transcription_does_not_emit_duplicate_media_analyzed() {
        let src = include_str!("backend.rs");
        let prod_section = src
            .split("#[cfg(test)]")
            .next()
            .expect("production section before tests");
        assert!(
            !prod_section.contains("EngineEvent::MediaAnalyzed"),
            "backend.rs must not emit duplicate EngineEvent::MediaAnalyzed alongside OpCommitted"
        );
    }

    #[test]
    fn preview_timestamp_ms_key_deduplicates_at_ffmpeg_millisecond_precision() {
        use super::preview_timestamp_ms_key;

        assert_eq!(preview_timestamp_ms_key(0.0), Some(0));
        assert_eq!(preview_timestamp_ms_key(0.0001), Some(0));
        assert_eq!(preview_timestamp_ms_key(0.0004), Some(0));
        assert_eq!(preview_timestamp_ms_key(0.0006), Some(1));
        assert_eq!(preview_timestamp_ms_key(1.2344), Some(1234));
        assert_eq!(preview_timestamp_ms_key(1.2346), Some(1235));
        assert_eq!(preview_timestamp_ms_key(-0.01), None);
        assert_eq!(preview_timestamp_ms_key(f64::NAN), None);
        assert_eq!(preview_timestamp_ms_key(f64::INFINITY), None);
    }

    #[test]
    fn preview_helper_notes_and_missing_overlay_errors_match_contract() {
        use super::{PreviewNoteSpec, format_preview_frame_note, missing_overlay_frame_error};
        use solaris_agent_runtime::AgentError;

        assert_eq!(
            format_preview_frame_note(
                &PreviewNoteSpec::Composited {
                    label: "clip.mp4".into(),
                    src_t: 2.5,
                    overlay_count: 2,
                },
                720,
                1280,
            ),
            "Composited frame (720x1280, 2 overlays) from 'clip.mp4' at source 2.50s"
        );
        assert_eq!(
            format_preview_frame_note(
                &PreviewNoteSpec::Composited {
                    label: "clip.mp4".into(),
                    src_t: 2.5,
                    overlay_count: 0,
                },
                720,
                1280,
            ),
            "Composited graded frame (720x1280) from 'clip.mp4' at source 2.50s"
        );
        assert_eq!(
            format_preview_frame_note(
                &PreviewNoteSpec::OverlayOnly {
                    time_sec: 1.5,
                    overlay_count: 1,
                },
                720,
                1280,
            ),
            "Programmatic GFX/caption frame (720x1280, 1 layer(s)) at 1.50s"
        );

        match missing_overlay_frame_error(1.25, Some("cdp timeout"), true) {
            AgentError::ToolError(msg) => assert_eq!(
                msg,
                "programmatic overlays active at 1.25s, but overlay rendering failed: cdp timeout"
            ),
            other => panic!("expected ToolError, got {other:?}"),
        }
        match missing_overlay_frame_error(1.25, None, false) {
            AgentError::ToolError(msg) => assert_eq!(
                msg,
                "programmatic overlays active at 1.25s, but headless Chromium is unavailable to render preview frames"
            ),
            other => panic!("expected ToolError, got {other:?}"),
        }
        match missing_overlay_frame_error(1.25, None, true) {
            AgentError::ToolError(msg) => assert_eq!(
                msg,
                "programmatic overlays active at 1.25s produced no renderable overlay frames"
            ),
            other => panic!("expected ToolError, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn capture_preview_frame_matches_batch_errors_for_invalid_and_empty_timestamps() {
        use crate::state::{AppState, ServerConfig};
        use solaris_agent_runtime::{AgentError, SolarisBackend};
        use uuid::Uuid;

        let dir = std::env::temp_dir().join(format!("solaris_single_err_{}", Uuid::new_v4()));
        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        })
        .expect("init state");
        let project = state
            .create_project(
                "single_err".into(),
                Some(AspectPreset::Vertical9x16),
                None,
                None,
                None,
            )
            .await
            .expect("create project");
        let pid = project.id.clone();

        for ts in [-0.5, f64::NAN, f64::INFINITY, 5.0] {
            let single = state.capture_preview_frame(&pid, ts).await;
            let batch = state
                .capture_preview_frames(&pid, vec![ts])
                .await
                .expect("batch wrapper should succeed")
                .into_iter()
                .next()
                .expect("batch should return one slot");
            match (single, batch) {
                (Err(AgentError::ToolError(single_msg)), Err(AgentError::ToolError(batch_msg))) => {
                    assert_eq!(
                        single_msg, batch_msg,
                        "single and batch errors must match for {ts}"
                    );
                }
                (s, b) => panic!("expected matching ToolError for {ts}, got ({s:?}, {b:?})"),
            }
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn capture_preview_frames_deduplicates_isolates_errors_and_matches_single_frame() {
        use crate::state::{AppState, ServerConfig};
        use base64::Engine as _;
        use base64::engine::general_purpose::STANDARD as BASE64;
        use solaris_agent_runtime::{AgentError, SolarisBackend};
        use solaris_core_ir::{CommandMeta, GfxInstance, TimelineCommand};
        use uuid::Uuid;

        let dir = std::env::temp_dir().join(format!("solaris_batch_srv_{}", Uuid::new_v4()));
        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        })
        .expect("init state");

        let project = state
            .create_project(
                "batch_preview".into(),
                Some(AspectPreset::Vertical9x16),
                None,
                None,
                None,
            )
            .await
            .expect("create project");
        let pid = project.id.clone();

        state
            .apply_op(
                &pid,
                TimelineCommand::PlaceGfx {
                    track_id: "g1".into(),
                    clip_id: "g1-card".into(),
                    label: "Card".into(),
                    start_sec: 0.0,
                    duration_sec: 3.0,
                    gfx: GfxInstance {
                        asset_id: None,
                        props: serde_json::json!({}),
                        inline_html: Some(
                            r#"<div class="clip" data-start="0" data-duration="3.0" style="width:100%;height:100%;display:grid;place-items:center;"><div id="box" style="padding:18px 26px;background:#1A0E0E;color:#F7F5EF;font-size:28px;border-radius:12px;">BATCH</div></div><script>window.__solarisOnSeek=function(t){const el=document.getElementById('box');if(el){el.style.opacity=String((0.5+t*0.15).toFixed(3));}};</script>"#
                                .to_string().into(),
                        ),
                        motion_assertions: Vec::new(),
                    },
                },
                CommandMeta::default(),
            )
            .await
            .expect("place gfx");

        // Empty batch returns Ok(empty)
        assert!(
            state
                .capture_preview_frames(&pid, Vec::new())
                .await
                .unwrap()
                .is_empty()
        );

        // Request includes clamped duplicate 0.0s hook seams, sub-ms duplicate 0.0002s, valid 1.5s,
        // out-of-range 99.0s, and invalid negative -0.5s.
        let req_times = vec![0.0, 0.0, 0.0002, 1.5, 99.0, -0.5];
        let batch = state
            .capture_preview_frames(&pid, req_times.clone())
            .await
            .expect("batch call itself must succeed");
        assert_eq!(batch.len(), req_times.len());

        // Error isolation: out-of-range and negative slots always fail cleanly
        assert!(matches!(batch[4], Err(AgentError::ToolError(_))));
        assert!(matches!(batch[5], Err(AgentError::ToolError(_))));

        if state.inner.toolchain.chromium_path.is_some() {
            let f0 = batch[0].as_ref().expect("slot 0 must succeed");
            let f1 = batch[1].as_ref().expect("slot 1 must succeed");
            let f2 = batch[2].as_ref().expect("slot 2 must succeed");
            let f3 = batch[3].as_ref().expect("slot 3 must succeed");

            // Duplicate timestamps share exact rendered PNG while preserving each slot's requested time_sec
            assert_eq!(f0.png_base64, f1.png_base64);
            assert_eq!(f0.png_base64, f2.png_base64);
            assert_eq!(f0.time_sec, 0.0);
            assert_eq!(f1.time_sec, 0.0);
            assert_eq!(f2.time_sec, 0.0002);
            assert_eq!(f3.time_sec, 1.5);

            // Pixel-for-pixel equivalence against single-frame capture_preview_frame
            for (batch_frame, ts) in [(f0, 0.0), (f3, 1.5)] {
                let single_frame = state
                    .capture_preview_frame(&pid, ts)
                    .await
                    .expect("single-frame capture must succeed");
                assert_eq!(
                    (batch_frame.width, batch_frame.height),
                    (single_frame.width, single_frame.height)
                );
                let b_bytes = BASE64.decode(&batch_frame.png_base64).unwrap();
                let s_bytes = BASE64.decode(&single_frame.png_base64).unwrap();
                let (bw, bh, brgba) = solaris_media_engine::decode_png_rgba(&b_bytes).unwrap();
                let (sw, sh, srgba) = solaris_media_engine::decode_png_rgba(&s_bytes).unwrap();
                assert_eq!((bw, bh), (sw, sh));
                assert_eq!(
                    brgba, srgba,
                    "batch vs single-frame pixel mismatch at {ts}s"
                );
            }
        }

        // Verify temporary batch directories were cleaned up
        let tmp_frames = dir.join("tmp_frames");
        if tmp_frames.exists() {
            let leftover: Vec<_> = std::fs::read_dir(&tmp_frames)
                .unwrap()
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with("batch_"))
                .collect();
            assert!(
                leftover.is_empty(),
                "leftover batch temp dirs found: {leftover:?}"
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    #[ignore = "wall-clock benchmark comparing sequential vs batch preview capture"]
    async fn benchmark_preview_capture_batch_vs_sequential() {
        use crate::state::{AppState, ServerConfig};
        use solaris_agent_runtime::SolarisBackend;
        use solaris_core_ir::{CommandMeta, GfxInstance, TimelineCommand};
        use std::time::Instant;
        use uuid::Uuid;

        let dir = std::env::temp_dir().join(format!("solaris_batch_bench_{}", Uuid::new_v4()));
        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        })
        .expect("init state");
        assert!(
            state.inner.toolchain.chromium_path.is_some(),
            "Chromium required for benchmark"
        );

        let project = state
            .create_project(
                "bench_multi_clip".into(),
                Some(AspectPreset::Vertical9x16),
                None,
                None,
                None,
            )
            .await
            .expect("create project");
        let pid = project.id.clone();

        // 6-scene multi-clip project (18s total) with animated GFX overlays
        for i in 0..6 {
            let start = (i as f64) * 3.0;
            state
                .apply_op(
                    &pid,
                    TimelineCommand::PlaceGfx {
                        track_id: "g1".into(),
                        clip_id: format!("g1-scene-{i}"),
                        label: format!("Scene {}", i + 1),
                        start_sec: start,
                        duration_sec: 3.0,
                        gfx: GfxInstance {
                            asset_id: None,
                            props: serde_json::json!({}),
                            inline_html: Some(std::sync::Arc::new(format!(
                                r#"<div class="clip" data-start="0" data-duration="3.0" style="width:100%;height:100%;display:grid;place-items:center;"><div id="card" style="padding:20px 28px;border-radius:16px;background:#1A0E0E;color:#F7F5EF;font-size:28px;font-weight:700;">SCENE {}</div></div><script>window.__solarisOnSeek=function(t){{const el=document.getElementById('card');if(el){{el.style.transform='translateY('+Math.round(t*12)+'px)';}}}};</script>"#,
                                i + 1
                            ))),
                            motion_assertions: Vec::new(),
                        },
                    },
                    CommandMeta::default(),
                )
                .await
                .expect("place gfx");
        }

        let proj_snapshot = state.get_project(&pid).await.unwrap();

        // 1) 7-frame Vision QA workload
        let qa_times = vec![0.5, 2.0, 4.5, 7.5, 10.5, 13.5, 16.5];
        let t0 = Instant::now();
        let mut seq_qa = Vec::with_capacity(qa_times.len());
        for &ts in &qa_times {
            seq_qa.push(state.capture_preview_frame(&pid, ts).await.unwrap());
        }
        let seq_qa_ms = t0.elapsed().as_millis();

        let t1 = Instant::now();
        let batch_qa = state
            .capture_preview_frames(&pid, qa_times.clone())
            .await
            .unwrap();
        let batch_qa_ms = t1.elapsed().as_millis();
        assert_eq!(batch_qa.len(), seq_qa.len());
        for (idx, (s, b)) in seq_qa.iter().zip(batch_qa.iter()).enumerate() {
            let bf = b.as_ref().unwrap();
            assert_eq!(
                s.png_base64, bf.png_base64,
                "7-frame QA PNG mismatch at slot {idx}"
            );
        }
        println!(
            "BENCH 7-frame Vision QA: sequential={seq_qa_ms}ms batch={batch_qa_ms}ms speedup={:.2}x",
            seq_qa_ms as f64 / (batch_qa_ms.max(1) as f64)
        );

        // 2) 46-frame review sheet workload (cut_seams + beats + phone_360)
        let mut review_times: Vec<f64> = Vec::new();
        for (t, _) in solaris_media_engine::collect_cut_seam_timestamps(&proj_snapshot, 6) {
            review_times.push(t);
        }
        for (t, _) in solaris_media_engine::collect_beat_timestamps(&proj_snapshot, 10) {
            review_times.push(t);
        }
        for (t, _) in solaris_media_engine::collect_phone_360_timestamps(&proj_snapshot, 6) {
            review_times.push(t);
        }
        let review_len = review_times.len();

        let t2 = Instant::now();
        let mut seq_rev = Vec::with_capacity(review_len);
        for &ts in &review_times {
            seq_rev.push(state.capture_preview_frame(&pid, ts).await.unwrap());
        }
        let seq_rev_ms = t2.elapsed().as_millis();

        let t3 = Instant::now();
        let batch_rev = state
            .capture_preview_frames(&pid, review_times.clone())
            .await
            .unwrap();
        let batch_rev_ms = t3.elapsed().as_millis();
        assert_eq!(batch_rev.len(), seq_rev.len());
        for (idx, (s, b)) in seq_rev.iter().zip(batch_rev.iter()).enumerate() {
            let bf = b.as_ref().unwrap();
            assert_eq!(
                s.png_base64, bf.png_base64,
                "{review_len}-frame review sheet PNG mismatch at slot {idx}"
            );
        }
        println!(
            "BENCH {review_len}-frame review sheet: sequential={seq_rev_ms}ms batch={batch_rev_ms}ms speedup={:.2}x",
            seq_rev_ms as f64 / (batch_rev_ms.max(1) as f64)
        );
        assert!(batch_qa_ms < seq_qa_ms, "expected batch QA to be faster");
        assert!(
            batch_rev_ms < seq_rev_ms,
            "expected batch review sheet to be faster"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn import_media_paths_batches_300_files_into_two_chunks_and_two_undo_entries() {
        use crate::state::{AppState, ServerConfig};
        use solaris_agent_runtime::SolarisBackend;
        use solaris_core_ir::EngineEvent;

        let dir =
            std::env::temp_dir().join(format!("solaris_backend_bulk_300_{}", uuid::Uuid::new_v4()));
        let _ = std::fs::remove_dir_all(&dir);
        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        })
        .expect("init state");

        let created = state
            .create_project(
                "backend_bulk_300".to_string(),
                Some(AspectPreset::Landscape16x9),
                None,
                None,
                None,
            )
            .await
            .expect("create project");

        let files_dir = dir.join("uploads").join("backend_300");
        std::fs::create_dir_all(&files_dir).unwrap();
        let mut paths = Vec::with_capacity(300);
        for i in 0..300 {
            let p = files_dir.join(format!("img_{i:03}.png"));
            std::fs::write(&p, b"png").unwrap();
            paths.push((p.to_string_lossy().to_string(), Some("b_roll".to_string())));
        }

        let mut rx = state.inner.events_tx.subscribe();
        let imported = state
            .import_media_paths(&created.id, paths)
            .await
            .expect("import_media_paths");
        assert_eq!(imported.len(), 300);

        let mut batch_upserted_counts = Vec::new();
        while let Ok(frame) = rx.try_recv() {
            let env = frame.decode_envelope().expect("decode broadcast frame");
            if let EngineEvent::OpCommitted {
                command_kind,
                delta,
                ..
            } = env.payload
                && command_kind == "batch"
            {
                batch_upserted_counts.push(delta.upserted_media.len());
            }
        }
        assert_eq!(batch_upserted_counts, vec![256, 44]);

        let after_undo1 = state.undo(&created.id).await.expect("undo 1");
        assert_eq!(after_undo1.media_pool.len(), 256);

        let after_undo2 = state.undo(&created.id).await.expect("undo 2");
        assert_eq!(after_undo2.media_pool.len(), 0);

        let after_redo1 = state.redo(&created.id).await.expect("redo 1");
        assert_eq!(after_redo1.media_pool.len(), 256);

        let after_redo2 = state.redo(&created.id).await.expect("redo 2");
        assert_eq!(after_redo2.media_pool.len(), 300);

        let _ = std::fs::remove_dir_all(&dir);
    }

    fn make_test_gfx_clip(id: &str, headline: &str, low_contrast: bool) -> solaris_core_ir::Clip {
        let text_color = if low_contrast { "#141010" } else { "#F7F5EF" };
        solaris_core_ir::Clip {
            id: id.to_string(),
            label: format!("Clip {id}"),
            start_sec: 0.0,
            duration_sec: 3.5,
            source_in_sec: 0.0,
            transform: solaris_core_ir::Transform2D::default(),
            audio: solaris_core_ir::AudioSettings::default(),
            payload: solaris_core_ir::ClipKind::Gfx {
                gfx: solaris_core_ir::GfxInstance {
                    asset_id: None,
                    props: serde_json::json!({}),
                    inline_html: Some(std::sync::Arc::new(format!(
                        r##"<div class="clip" data-start="0" data-duration="3.5" style="position:fixed;inset:0;width:100vw;height:100vh;padding:10vh 8vw;background:#080404;">
  <h1 id="headline" style="font-size:32px;font-weight:700;color:{text_color};">{headline}</h1>
</div>
<script>
  window.__timelines = {{}};
  const tl = gsap.timeline({{ paused: true }});
  tl.fromTo('#headline', {{ y: 12 }}, {{ y: 40, duration: 3.2, ease: 'none' }}, 0);
  window.__timelines.main = tl;
</script>"##
                    ))),
                    motion_assertions: Vec::new(),
                },
            },
            transition_in: None,
            playback_rate: None,
            speed_ramp: None,
        }
    }

    #[tokio::test]
    async fn audit_gfx_clip_via_chromium_reuses_warm_session_and_rejects_pool_bypass() {
        use crate::state::{AppState, ServerConfig};
        use solaris_agent_runtime::SolarisBackend;
        use solaris_media_engine::{CdpAuditSessionPoolConfig, MediaToolchain};

        let toolchain = MediaToolchain::from_env();
        if toolchain.chromium_path.is_none() {
            return;
        }

        let dir = std::env::temp_dir().join(format!(
            "solaris_cdp_pool_regression_{}",
            uuid::Uuid::new_v4()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let state = AppState::initialize_with_cdp_audit_pool_config(
            &ServerConfig {
                workspace_dir: dir.clone(),
                ..ServerConfig::default()
            },
            toolchain,
            CdpAuditSessionPoolConfig {
                max_sessions: 2,
                idle_ttl: std::time::Duration::from_secs(60),
                max_reuse_count: 100,
            },
        )
        .expect("init state");

        let project = state
            .create_project(
                "cdp_pool_regression".to_string(),
                Some(AspectPreset::Vertical9x16),
                None,
                None,
                None,
            )
            .await
            .expect("create project");

        let clip1 = make_test_gfx_clip("reg-1", "FIRST TURN HEADLINE", false);
        let clip2 = make_test_gfx_clip("reg-2", "SECOND TURN HEADLINE", false);
        let clip3 = make_test_gfx_clip("reg-3", "LOW CONTRAST TURN", true);

        let a1 = state
            .audit_gfx_clip_via_chromium(&project.id, &clip1)
            .await
            .expect("audit 1")
            .expect("audit 1 result");
        let a2 = state
            .audit_gfx_clip_via_chromium(&project.id, &clip2)
            .await
            .expect("audit 2")
            .expect("audit 2 result");
        let a3 = state
            .audit_gfx_clip_via_chromium(&project.id, &clip3)
            .await
            .expect("audit 3")
            .expect("audit 3 result");

        assert_eq!(a1.clip_id, "reg-1");
        assert_eq!(a2.clip_id, "reg-2");
        assert_eq!(a3.clip_id, "reg-3");
        assert!(
            a3.report
                .findings
                .iter()
                .any(|f| f.code == "contrast_aa_failure"),
            "low-contrast clip on reused session must still be flagged: {:?}",
            a3.report.findings
        );

        let stats = state.inner.cdp_audit_pool.stats();
        assert_eq!(
            stats.cold_launches, 1,
            "regression: audit_gfx_clip_via_chromium bypassed pool or spawned fresh Chromium per call: {stats:?}"
        );
        assert_eq!(
            stats.warm_reuses, 2,
            "sequential preflight audits must reuse warm session: {stats:?}"
        );
        assert_eq!(stats.idle_sessions, 1);

        state.cancel_all_active_jobs().await;
        assert_eq!(state.inner.cdp_audit_pool.stats().idle_sessions, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn audit_gfx_clip_via_chromium_caps_8_parallel_requests_to_pool_limit_of_2() {
        use crate::state::{AppState, ServerConfig};
        use solaris_agent_runtime::SolarisBackend;
        use solaris_media_engine::{CdpAuditSessionPoolConfig, MediaToolchain};

        let toolchain = MediaToolchain::from_env();
        if toolchain.chromium_path.is_none() {
            return;
        }

        let dir = std::env::temp_dir().join(format!(
            "solaris_cdp_pool_concurrency_{}",
            uuid::Uuid::new_v4()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let state = AppState::initialize_with_cdp_audit_pool_config(
            &ServerConfig {
                workspace_dir: dir.clone(),
                ..ServerConfig::default()
            },
            toolchain,
            CdpAuditSessionPoolConfig {
                max_sessions: 2,
                idle_ttl: std::time::Duration::from_secs(60),
                max_reuse_count: 100,
            },
        )
        .expect("init state");

        let project = state
            .create_project(
                "cdp_pool_concurrency".to_string(),
                Some(AspectPreset::Vertical9x16),
                None,
                None,
                None,
            )
            .await
            .expect("create project");

        let mut join_set = tokio::task::JoinSet::new();
        for idx in 0..8usize {
            let state_c = state.clone();
            let pid = project.id.clone();
            let low_contrast = idx % 2 == 1;
            let clip = make_test_gfx_clip(
                &format!("par-{idx}"),
                &format!("PARALLEL SCENE {idx}"),
                low_contrast,
            );
            join_set.spawn(async move {
                let audit = state_c
                    .audit_gfx_clip_via_chromium(&pid, &clip)
                    .await
                    .expect("parallel audit ok")
                    .expect("parallel audit Some");
                (idx, low_contrast, audit)
            });
        }

        let mut completed = Vec::new();
        while let Some(res) = join_set.join_next().await {
            completed.push(res.expect("join parallel task"));
        }
        assert_eq!(completed.len(), 8);
        for (idx, low_contrast, audit) in completed {
            assert_eq!(audit.clip_id, format!("par-{idx}"));
            let has_contrast_fail = audit
                .report
                .findings
                .iter()
                .any(|f| f.code == "contrast_aa_failure");
            assert_eq!(
                has_contrast_fail, low_contrast,
                "clip par-{idx} (low_contrast={low_contrast}) returned unexpected findings: {:?}",
                audit.report.findings
            );
        }

        let stats = state.inner.cdp_audit_pool.stats();
        assert!(
            stats.peak_active_sessions <= 2,
            "active Chromium sessions exceeded pool cap of 2: {stats:?}"
        );
        assert!(
            stats.cold_launches <= 2,
            "cold launches exceeded pool cap of 2: {stats:?}"
        );
        assert_eq!(stats.cold_launches + stats.warm_reuses, 8);
        assert_eq!(stats.active_sessions, 0);

        state.cancel_all_active_jobs().await;
        assert_eq!(state.inner.cdp_audit_pool.stats().idle_sessions, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn audit_gfx_clip_via_chromium_reaps_idle_and_drains_on_shutdown() {
        use crate::state::{AppState, ServerConfig};
        use solaris_agent_runtime::SolarisBackend;
        use solaris_media_engine::{CdpAuditSessionPoolConfig, MediaToolchain};

        let toolchain = MediaToolchain::from_env();
        if toolchain.chromium_path.is_none() {
            return;
        }

        let dir = std::env::temp_dir().join(format!(
            "solaris_cdp_pool_idle_shutdown_{}",
            uuid::Uuid::new_v4()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let state = AppState::initialize_with_cdp_audit_pool_config(
            &ServerConfig {
                workspace_dir: dir.clone(),
                ..ServerConfig::default()
            },
            toolchain,
            CdpAuditSessionPoolConfig {
                max_sessions: 2,
                idle_ttl: std::time::Duration::from_millis(120),
                max_reuse_count: 100,
            },
        )
        .expect("init state");

        let project = state
            .create_project(
                "cdp_pool_idle".to_string(),
                Some(AspectPreset::Vertical9x16),
                None,
                None,
                None,
            )
            .await
            .expect("create project");

        let clip = make_test_gfx_clip("idle-1", "IDLE REAP TEST", false);
        let _ = state
            .audit_gfx_clip_via_chromium(&project.id, &clip)
            .await
            .expect("audit ok")
            .expect("audit Some");
        assert_eq!(state.inner.cdp_audit_pool.stats().idle_sessions, 1);

        // Wait for background reaper to evict and tear down the idle Chromium session.
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
        while state.inner.cdp_audit_pool.stats().idle_evictions < 1
            && tokio::time::Instant::now() < deadline
        {
            tokio::time::sleep(std::time::Duration::from_millis(40)).await;
        }
        let after_idle = state.inner.cdp_audit_pool.stats();
        assert_eq!(
            after_idle.idle_sessions, 0,
            "idle session should have been reaped after TTL: {after_idle:?}"
        );
        assert!(after_idle.idle_evictions >= 1);

        // Run one more audit, then cancel AppStateInner::shutdown directly to verify immediate drain.
        let _ = state
            .audit_gfx_clip_via_chromium(&project.id, &clip)
            .await
            .expect("audit 2 ok")
            .expect("audit 2 Some");
        assert_eq!(state.inner.cdp_audit_pool.stats().idle_sessions, 1);

        state.inner.shutdown.cancel();
        let drain_deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
        while state.inner.cdp_audit_pool.stats().shutdown_drains < 1
            && tokio::time::Instant::now() < drain_deadline
        {
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        let after_shutdown = state.inner.cdp_audit_pool.stats();
        assert_eq!(
            after_shutdown.idle_sessions, 0,
            "shutdown cancel must drain all pooled sessions: {after_shutdown:?}"
        );
        assert!(after_shutdown.shutdown_drains >= 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn audit_gfx_clip_via_chromium_10_clip_sequential_benchmark() {
        use crate::state::{AppState, ServerConfig};
        use solaris_agent_runtime::SolarisBackend;
        use solaris_media_engine::{
            CdpAuditSessionPoolConfig, MediaToolchain, audit_single_gfx_clip_via_chromium,
        };

        let toolchain = MediaToolchain::from_env();
        if toolchain.chromium_path.is_none() {
            return;
        }

        let dir =
            std::env::temp_dir().join(format!("solaris_cdp_pool_bench_{}", uuid::Uuid::new_v4()));
        let _ = std::fs::remove_dir_all(&dir);
        let state = AppState::initialize_with_cdp_audit_pool_config(
            &ServerConfig {
                workspace_dir: dir.clone(),
                ..ServerConfig::default()
            },
            toolchain.clone(),
            CdpAuditSessionPoolConfig {
                max_sessions: 2,
                idle_ttl: std::time::Duration::from_secs(60),
                max_reuse_count: 100,
            },
        )
        .expect("init state");

        let project = state
            .create_project(
                "cdp_pool_bench".to_string(),
                Some(AspectPreset::Vertical9x16),
                None,
                None,
                None,
            )
            .await
            .expect("create project");
        let brand_tokens = solaris_core_ir::BrandPlaybook::solaris_default().tokens;
        let clips: Vec<solaris_core_ir::Clip> = (0..10)
            .map(|i| make_test_gfx_clip(&format!("bench-{i}"), &format!("BENCH CLIP {i}"), false))
            .collect();

        // Before: 10 sequential unpooled cold Chromium launches.
        let before_start = std::time::Instant::now();
        let mut before_cold_launches = 0u64;
        for clip in &clips {
            let tc = toolchain.clone();
            let proj = project.clone();
            let tokens = brand_tokens.clone();
            let clip_c = clip.clone();
            let audit = tokio::task::spawn_blocking(move || {
                audit_single_gfx_clip_via_chromium(&tc, &proj, &tokens, &[], &[], &clip_c, true)
            })
            .await
            .expect("join")
            .expect("unpooled audit ok")
            .expect("unpooled audit Some");
            assert_eq!(audit.clip_id, clip.id);
            before_cold_launches += 1;
        }
        let before_elapsed = before_start.elapsed();

        // After: 10 sequential pooled audit_gfx_clip_via_chromium calls.
        let after_start = std::time::Instant::now();
        for clip in &clips {
            let audit = state
                .audit_gfx_clip_via_chromium(&project.id, clip)
                .await
                .expect("pooled audit ok")
                .expect("pooled audit Some");
            assert_eq!(audit.clip_id, clip.id);
        }
        let after_elapsed = after_start.elapsed();

        let stats = state.inner.cdp_audit_pool.stats();
        eprintln!(
            "10-clip sequential CDP preflight benchmark: before(unpooled)={:.1}ms (cold_launches={}) vs after(pooled)={:.1}ms (cold_launches={}, warm_reuses={})",
            before_elapsed.as_secs_f64() * 1000.0,
            before_cold_launches,
            after_elapsed.as_secs_f64() * 1000.0,
            stats.cold_launches,
            stats.warm_reuses,
        );

        assert_eq!(before_cold_launches, 10);
        assert_eq!(stats.cold_launches, 1);
        assert_eq!(stats.warm_reuses, 9);

        state.cancel_all_active_jobs().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    async fn setup_multi_clip_gfx_project(
        state: &crate::state::AppState,
        name: &str,
    ) -> solaris_core_ir::Project {
        use solaris_agent_runtime::SolarisBackend;
        use solaris_core_ir::{CommandMeta, TimelineCommand};

        let project = state
            .create_project(
                name.to_string(),
                Some(AspectPreset::Vertical9x16),
                None,
                None,
                None,
            )
            .await
            .expect("create project");

        let cmds = vec![
            TimelineCommand::PlaceGfx {
                track_id: "g1".to_string(),
                clip_id: "g1-scene-1".to_string(),
                label: "Scene 1 Card".to_string(),
                start_sec: 0.0,
                duration_sec: 3.0,
                gfx: solaris_core_ir::GfxInstance {
                    asset_id: None,
                    props: serde_json::json!({}),
                    inline_html: Some(
                        r##"<div class="clip" data-start="0" data-duration="3" style="position:fixed;inset:0;width:100vw;height:100vh;padding:12vh 8vw;"><div style="background:#1A0E0E;padding:18px;border-radius:12px;"><h1 style="margin:0;font-size:28px;color:#F7F5EF;">UNIFIED POOL SCENE 1</h1></div></div>"##
                            .to_string()
                            .into(),
                    ),
                    motion_assertions: Vec::new(),
                },
            },
            TimelineCommand::PlaceGfx {
                track_id: "g1".to_string(),
                clip_id: "g1-scene-2".to_string(),
                label: "Scene 2 Card".to_string(),
                start_sec: 3.0,
                duration_sec: 3.0,
                gfx: solaris_core_ir::GfxInstance {
                    asset_id: None,
                    props: serde_json::json!({}),
                    inline_html: Some(
                        r##"<div class="clip" data-start="0" data-duration="3" style="position:fixed;inset:0;width:100vw;height:100vh;padding:12vh 8vw;"><div style="background:#1A0E0E;padding:18px;border-radius:12px;"><h1 style="margin:0;font-size:28px;color:#F7F5EF;">UNIFIED POOL SCENE 2</h1></div></div>"##
                            .to_string()
                            .into(),
                    ),
                    motion_assertions: Vec::new(),
                },
            },
            TimelineCommand::PlaceGfx {
                track_id: "t2".to_string(),
                clip_id: "t2-badge".to_string(),
                label: "Top Badge".to_string(),
                start_sec: 0.0,
                duration_sec: 6.0,
                gfx: solaris_core_ir::GfxInstance {
                    asset_id: None,
                    props: serde_json::json!({}),
                    inline_html: Some(
                        r##"<div class="clip" data-start="0" data-duration="6" style="position:fixed;inset:0;width:100vw;height:100vh;padding:12vh 8vw;display:flex;align-items:flex-end;justify-content:flex-start;"><div style="background:#F05A00;padding:8px 14px;border-radius:8px;font-size:16px;color:#F7F5EF;">SOLARIS</div></div>"##
                            .to_string()
                            .into(),
                    ),
                    motion_assertions: Vec::new(),
                },
            },
        ];

        for cmd in cmds {
            state
                .apply_op(&project.id, cmd, CommandMeta::default())
                .await
                .expect("apply gfx clip");
        }
        state.get_project(&project.id).await.expect("get project")
    }

    #[tokio::test]
    async fn unified_cdp_pool_reuses_warm_sessions_across_preview_qa_and_export() {
        use crate::state::{AppState, ServerConfig};
        use solaris_agent_runtime::SolarisBackend;
        use solaris_media_engine::{CdpAuditSessionPoolConfig, MediaToolchain};

        let toolchain = MediaToolchain::from_env();
        if toolchain.chromium_path.is_none() {
            return;
        }

        let dir = std::env::temp_dir().join(format!(
            "solaris_unified_cdp_pool_reg_{}",
            uuid::Uuid::new_v4()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let state = AppState::initialize_with_cdp_audit_pool_config(
            &ServerConfig {
                workspace_dir: dir.clone(),
                ..ServerConfig::default()
            },
            toolchain.clone(),
            CdpAuditSessionPoolConfig {
                max_sessions: 2,
                idle_ttl: std::time::Duration::from_secs(60),
                max_reuse_count: 100,
            },
        )
        .expect("init state");

        let project = setup_multi_clip_gfx_project(&state, "unified_pool_reg").await;
        let brand_tokens = solaris_core_ir::BrandPlaybook::solaris_default().tokens;

        // 1. 3-pass preview capture must borrow from cdp_audit_pool and increment warm_reuses.
        for pass in 0..3 {
            let frames = state
                .capture_preview_frames(&project.id, vec![1.0, 4.0])
                .await
                .expect("capture_preview_frames ok");
            assert_eq!(frames.len(), 2, "pass {pass} frame count");
            for (idx, frame_res) in frames.into_iter().enumerate() {
                let frame = frame_res.expect("preview frame ok");
                assert!(
                    !frame.png_base64.is_empty(),
                    "pass {pass} frame {idx} png_base64 empty"
                );
            }
        }
        let after_preview = state.inner.cdp_audit_pool.stats();
        assert!(
            after_preview.warm_reuses > 0,
            "regression: capture_preview_frames bypassed cdp_audit_pool: {after_preview:?}"
        );
        assert!(after_preview.peak_active_sessions <= 2);

        // 2. 4-pass QA project DOM audit through SolarisBackend must reuse warm sessions.
        let reuses_before_qa = after_preview.warm_reuses;
        for _ in 0..4 {
            let audits = state
                .audit_project_gfx_via_chromium(&project, &brand_tokens, &[], &[], None)
                .await
                .expect("audit_project_gfx ok")
                .expect("audit_project_gfx Some");
            assert_eq!(audits.len(), 3);
        }
        let after_qa = state.inner.cdp_audit_pool.stats();
        assert!(
            after_qa.warm_reuses > reuses_before_qa,
            "regression: audit_project_gfx_via_chromium bypassed cdp_audit_pool: before={reuses_before_qa}, after={after_qa:?}"
        );
        assert!(after_qa.peak_active_sessions <= 2);

        // 3. 2-run export overlay render must reuse warm sessions from the same pool.
        let reuses_before_export = after_qa.warm_reuses;
        for run in 0..2 {
            let exp_dir = dir.join(format!("export_overlays_{run}"));
            let specs = state
                .inner
                .cdp_audit_pool
                .render_project_overlays_with_progress(
                    toolchain.clone(),
                    project.clone(),
                    brand_tokens.clone(),
                    Vec::new(),
                    Vec::new(),
                    exp_dir,
                    |_| {},
                )
                .await
                .expect("pooled export overlay render ok");
            assert_eq!(specs.len(), 3);
        }
        let after_export = state.inner.cdp_audit_pool.stats();
        assert!(
            after_export.warm_reuses > reuses_before_export,
            "regression: export overlay render bypassed cdp_audit_pool: before={reuses_before_export}, after={after_export:?}"
        );
        assert!(after_export.peak_active_sessions <= 2);
        assert!(after_export.cold_launches <= 2);
        assert_eq!(after_export.active_sessions, 0);

        state.cancel_all_active_jobs().await;
        let drained = state.inner.cdp_audit_pool.stats();
        assert_eq!(drained.idle_sessions, 0);
        assert!(drained.shutdown_drains >= 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn interactive_audit_completes_without_waiting_for_export_when_max_sessions_ge_2() {
        use crate::state::{AppState, ServerConfig};
        use solaris_agent_runtime::SolarisBackend;
        use solaris_media_engine::{CdpAuditSessionPoolConfig, MediaToolchain};

        let toolchain = MediaToolchain::from_env();
        if toolchain.chromium_path.is_none() {
            return;
        }

        let dir = std::env::temp_dir().join(format!(
            "solaris_interactive_reserve_{}",
            uuid::Uuid::new_v4()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let state = AppState::initialize_with_cdp_audit_pool_config(
            &ServerConfig {
                workspace_dir: dir.clone(),
                ..ServerConfig::default()
            },
            toolchain.clone(),
            CdpAuditSessionPoolConfig {
                max_sessions: 2,
                idle_ttl: std::time::Duration::from_secs(60),
                max_reuse_count: 100,
            },
        )
        .expect("init state");

        let project = setup_multi_clip_gfx_project(&state, "interactive_reserve").await;
        let brand_tokens = solaris_core_ir::BrandPlaybook::solaris_default().tokens;
        let interactive_clip = make_test_gfx_clip("interactive-1", "LIVE PREFLIGHT", false);

        let exp_state = state.clone();
        let exp_proj = project.clone();
        let exp_tokens = brand_tokens.clone();
        let exp_dir = dir.join("concurrent_export");
        let export_task = tokio::spawn(async move {
            exp_state
                .inner
                .cdp_audit_pool
                .render_project_overlays_with_progress(
                    toolchain,
                    exp_proj,
                    exp_tokens,
                    Vec::new(),
                    Vec::new(),
                    exp_dir,
                    |_| {},
                )
                .await
                .expect("concurrent export ok")
        });

        let interactive_audit = state
            .audit_gfx_clip_via_chromium(&project.id, &interactive_clip)
            .await
            .expect("interactive audit ok")
            .expect("interactive audit Some");
        assert_eq!(interactive_audit.clip_id, "interactive-1");

        let export_specs = export_task.await.expect("export join");
        assert_eq!(export_specs.len(), 3);

        let stats = state.inner.cdp_audit_pool.stats();
        assert!(
            stats.peak_active_sessions <= 2,
            "active sessions exceeded pool cap of 2: {stats:?}"
        );
        assert_eq!(stats.active_sessions, 0);

        state.cancel_all_active_jobs().await;
        assert_eq!(state.inner.cdp_audit_pool.stats().idle_sessions, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn unified_cdp_pool_multi_workflow_benchmark() {
        use crate::state::{AppState, ServerConfig};
        use solaris_agent_runtime::SolarisBackend;
        use solaris_media_engine::{
            CdpAuditSessionPoolConfig, MediaToolchain, audit_project_gfx_via_chromium,
            render_batch_frame_overlays_via_chromium,
            render_project_overlays_via_chromium_with_progress,
        };

        let toolchain = MediaToolchain::from_env();
        if toolchain.chromium_path.is_none() {
            return;
        }

        let dir = std::env::temp_dir().join(format!(
            "solaris_unified_cdp_bench_{}",
            uuid::Uuid::new_v4()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let state = AppState::initialize_with_cdp_audit_pool_config(
            &ServerConfig {
                workspace_dir: dir.clone(),
                ..ServerConfig::default()
            },
            toolchain.clone(),
            CdpAuditSessionPoolConfig {
                max_sessions: 2,
                idle_ttl: std::time::Duration::from_secs(60),
                max_reuse_count: 100,
            },
        )
        .expect("init state");

        let project = setup_multi_clip_gfx_project(&state, "unified_bench").await;
        let brand_tokens = solaris_core_ir::BrandPlaybook::solaris_default().tokens;
        let preview_ts = vec![1.0, 4.0];

        // --- Baseline (unpooled standalone) ---
        let prev_before_start = std::time::Instant::now();
        for pass in 0..3 {
            let tc = toolchain.clone();
            let proj = project.clone();
            let tokens = brand_tokens.clone();
            let ts = preview_ts.clone();
            let out_dir = dir.join(format!("base_prev_{pass}"));
            let res = tokio::task::spawn_blocking(move || {
                render_batch_frame_overlays_via_chromium(
                    &tc,
                    &proj,
                    &ts,
                    &tokens,
                    &[],
                    &[],
                    &out_dir,
                )
            })
            .await
            .expect("join")
            .expect("baseline preview");
            assert_eq!(res.len(), 2);
        }
        let prev_before_ms = prev_before_start.elapsed().as_secs_f64() * 1000.0;

        let qa_before_start = std::time::Instant::now();
        for _ in 0..4 {
            let tc = toolchain.clone();
            let proj = project.clone();
            let tokens = brand_tokens.clone();
            let audits = tokio::task::spawn_blocking(move || {
                audit_project_gfx_via_chromium(&tc, &proj, &tokens, &[], &[], None)
            })
            .await
            .expect("join")
            .expect("baseline qa");
            assert_eq!(audits.len(), 3);
        }
        let qa_before_ms = qa_before_start.elapsed().as_secs_f64() * 1000.0;

        let exp_before_start = std::time::Instant::now();
        for run in 0..2 {
            let tc = toolchain.clone();
            let proj = project.clone();
            let tokens = brand_tokens.clone();
            let out_dir = dir.join(format!("base_exp_{run}"));
            let specs = tokio::task::spawn_blocking(move || {
                render_project_overlays_via_chromium_with_progress(
                    &tc,
                    &proj,
                    &tokens,
                    &[],
                    &[],
                    &out_dir,
                    |_| {},
                )
            })
            .await
            .expect("join")
            .expect("baseline export");
            assert_eq!(specs.len(), 3);
        }
        let exp_before_ms = exp_before_start.elapsed().as_secs_f64() * 1000.0;

        // --- Post-fix (unified shared pool) ---
        let prev_after_start = std::time::Instant::now();
        for pass in 0..3 {
            let out_dir = dir.join(format!("pool_prev_{pass}"));
            let res = state
                .inner
                .cdp_audit_pool
                .render_batch_frame_overlays(
                    toolchain.clone(),
                    project.clone(),
                    preview_ts.clone(),
                    brand_tokens.clone(),
                    Vec::new(),
                    Vec::new(),
                    out_dir,
                )
                .await
                .expect("pooled preview");
            assert_eq!(res.len(), 2);
        }
        let prev_after_ms = prev_after_start.elapsed().as_secs_f64() * 1000.0;
        let stats_after_prev = state.inner.cdp_audit_pool.stats();

        let qa_after_start = std::time::Instant::now();
        for _ in 0..4 {
            let audits = state
                .audit_project_gfx_via_chromium(&project, &brand_tokens, &[], &[], None)
                .await
                .expect("pooled qa")
                .expect("pooled qa Some");
            assert_eq!(audits.len(), 3);
        }
        let qa_after_ms = qa_after_start.elapsed().as_secs_f64() * 1000.0;
        let stats_after_qa = state.inner.cdp_audit_pool.stats();

        let exp_after_start = std::time::Instant::now();
        for run in 0..2 {
            let out_dir = dir.join(format!("pool_exp_{run}"));
            let specs = state
                .inner
                .cdp_audit_pool
                .render_project_overlays_with_progress(
                    toolchain.clone(),
                    project.clone(),
                    brand_tokens.clone(),
                    Vec::new(),
                    Vec::new(),
                    out_dir,
                    |_| {},
                )
                .await
                .expect("pooled export");
            assert_eq!(specs.len(), 3);
        }
        let exp_after_ms = exp_after_start.elapsed().as_secs_f64() * 1000.0;
        let stats_final = state.inner.cdp_audit_pool.stats();

        eprintln!(
            "Unified CDP Pool Benchmark (max_sessions=2):\n  3-pass preview: before={prev_before_ms:.1}ms vs after={prev_after_ms:.1}ms (stats={stats_after_prev:?})\n  4-pass QA DOM:  before={qa_before_ms:.1}ms vs after={qa_after_ms:.1}ms (stats={stats_after_qa:?})\n  2-run export:   before={exp_before_ms:.1}ms vs after={exp_after_ms:.1}ms (stats={stats_final:?})\n  Total:          before={:.1}ms vs after={:.1}ms",
            prev_before_ms + qa_before_ms + exp_before_ms,
            prev_after_ms + qa_after_ms + exp_after_ms,
        );

        assert!(stats_after_prev.warm_reuses > 0);
        assert!(stats_after_qa.warm_reuses > stats_after_prev.warm_reuses);
        assert!(stats_final.warm_reuses > stats_after_qa.warm_reuses);
        assert!(stats_final.peak_active_sessions <= 2);
        assert!(stats_final.cold_launches <= 2);

        state.cancel_all_active_jobs().await;
        assert_eq!(state.inner.cdp_audit_pool.stats().idle_sessions, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn resolve_project_media_path_handles_validation_filters_blank_and_unreadable_paths() {
        use super::{
            MediaPathLookupError, MediaPathLookupOptions, TempDirGuard, resolve_project_media_path,
        };
        use crate::state::{AppState, ServerConfig};
        use solaris_agent_runtime::SolarisBackend;
        use solaris_core_ir::{CommandMeta, TimelineCommand};
        use uuid::Uuid;

        let dir = std::env::temp_dir().join(format!("solaris_media_helper_{}", Uuid::new_v4()));
        let _guard = TempDirGuard(dir.clone());
        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        })
        .expect("init state");

        let project = state
            .create_project(
                "media_helper".into(),
                Some(AspectPreset::Vertical9x16),
                None,
                None,
                None,
            )
            .await
            .expect("create project");
        let pid = project.id.clone();

        let upload_dir = dir.join("uploads").join(&pid);
        std::fs::create_dir_all(&upload_dir).expect("create upload dir");
        let doc_file = upload_dir.join("notes.txt");
        std::fs::write(&doc_file, "hello solaris document excerpt").expect("write doc");
        let canonical_doc = std::fs::canonicalize(&doc_file).expect("canonicalize doc");

        let assets = vec![
            MediaAsset {
                id: "m_doc".into(),
                name: "notes.txt".into(),
                kind: MediaKind::Document,
                role_hint: "document".into(),
                path: doc_file.to_string_lossy().to_string(),
                added_at: Utc::now(),
                intelligence: std::sync::Arc::new(MediaIntelligenceManifest::default()),
            },
            MediaAsset {
                id: "m_blank".into(),
                name: "blank.txt".into(),
                kind: MediaKind::Document,
                role_hint: "document".into(),
                path: "   ".into(),
                added_at: Utc::now(),
                intelligence: std::sync::Arc::new(MediaIntelligenceManifest::default()),
            },
            MediaAsset {
                id: "m_unreadable".into(),
                name: "missing.txt".into(),
                kind: MediaKind::Document,
                role_hint: "document".into(),
                path: upload_dir
                    .join("does_not_exist.txt")
                    .to_string_lossy()
                    .to_string(),
                added_at: Utc::now(),
                intelligence: std::sync::Arc::new(MediaIntelligenceManifest::default()),
            },
        ];

        {
            let mut guard = state.inner.projects.write().await;
            let engine = guard.get_mut(&pid).expect("project exists");
            for asset in assets {
                engine
                    .apply(TimelineCommand::AddMedia { asset }, CommandMeta::default())
                    .expect("add media");
            }
        }

        // Valid resolution with and without kind filter
        let resolved = resolve_project_media_path(
            &state,
            &pid,
            "m_doc",
            MediaPathLookupOptions {
                allowed_kinds: Some(&[MediaKind::Document]),
                validate_ids: true,
                reject_blank_path: true,
            },
        )
        .await
        .expect("resolve valid document");
        assert_eq!(resolved, canonical_doc);

        let resolved_any_kind = resolve_project_media_path(
            &state,
            &pid,
            "m_doc",
            MediaPathLookupOptions {
                allowed_kinds: None,
                validate_ids: true,
                reject_blank_path: false,
            },
        )
        .await
        .expect("resolve valid media without kind filter");
        assert_eq!(resolved_any_kind, canonical_doc);

        // Invalid project ID and media ID when validate_ids is true
        assert!(matches!(
            resolve_project_media_path(
                &state,
                "../bad-pid",
                "m_doc",
                MediaPathLookupOptions {
                    allowed_kinds: None,
                    validate_ids: true,
                    reject_blank_path: false,
                },
            )
            .await,
            Err(MediaPathLookupError::InvalidId(_))
        ));
        assert!(matches!(
            resolve_project_media_path(
                &state,
                &pid,
                "../bad-mid",
                MediaPathLookupOptions {
                    allowed_kinds: None,
                    validate_ids: true,
                    reject_blank_path: false,
                },
            )
            .await,
            Err(MediaPathLookupError::InvalidId(_))
        ));

        // Missing project
        assert_eq!(
            resolve_project_media_path(
                &state,
                "missing_project",
                "m_doc",
                MediaPathLookupOptions {
                    allowed_kinds: None,
                    validate_ids: true,
                    reject_blank_path: true,
                },
            )
            .await,
            Err(MediaPathLookupError::ProjectNotFound)
        );

        // Missing media and MediaKind mismatch
        assert_eq!(
            resolve_project_media_path(
                &state,
                &pid,
                "missing_media",
                MediaPathLookupOptions {
                    allowed_kinds: None,
                    validate_ids: false,
                    reject_blank_path: true,
                },
            )
            .await,
            Err(MediaPathLookupError::MediaNotFound)
        );
        assert_eq!(
            resolve_project_media_path(
                &state,
                &pid,
                "m_doc",
                MediaPathLookupOptions {
                    allowed_kinds: Some(&[MediaKind::Image]),
                    validate_ids: false,
                    reject_blank_path: true,
                },
            )
            .await,
            Err(MediaPathLookupError::MediaNotFound)
        );

        // Blank path: BlankPath when reject_blank_path=true, UnreadablePath when false
        assert_eq!(
            resolve_project_media_path(
                &state,
                &pid,
                "m_blank",
                MediaPathLookupOptions {
                    allowed_kinds: Some(&[MediaKind::Document]),
                    validate_ids: false,
                    reject_blank_path: true,
                },
            )
            .await,
            Err(MediaPathLookupError::BlankPath)
        );
        assert!(matches!(
            resolve_project_media_path(
                &state,
                &pid,
                "m_blank",
                MediaPathLookupOptions {
                    allowed_kinds: None,
                    validate_ids: true,
                    reject_blank_path: false,
                },
            )
            .await,
            Err(MediaPathLookupError::UnreadablePath(_))
        ));

        // Unreadable path
        assert!(matches!(
            resolve_project_media_path(
                &state,
                &pid,
                "m_unreadable",
                MediaPathLookupOptions {
                    allowed_kinds: Some(&[MediaKind::Document]),
                    validate_ids: false,
                    reject_blank_path: true,
                },
            )
            .await,
            Err(MediaPathLookupError::UnreadablePath(_))
        ));
    }

    #[tokio::test]
    async fn backend_media_path_caller_contracts_are_preserved() {
        use super::TempDirGuard;
        use crate::state::{AppState, ServerConfig};
        use solaris_agent_runtime::{AgentError, SolarisBackend};
        use solaris_core_ir::{CommandMeta, TimelineCommand};
        use uuid::Uuid;

        let dir = std::env::temp_dir().join(format!("solaris_media_contracts_{}", Uuid::new_v4()));
        let _guard = TempDirGuard(dir.clone());
        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        })
        .expect("init state");

        let project = state
            .create_project(
                "media_contracts".into(),
                Some(AspectPreset::Vertical9x16),
                None,
                None,
                None,
            )
            .await
            .expect("create project");
        let pid = project.id.clone();

        let upload_dir = dir.join("uploads").join(&pid);
        std::fs::create_dir_all(&upload_dir).expect("create upload dir");

        let doc_file = upload_dir.join("brief.txt");
        std::fs::write(&doc_file, "Solaris brief content for excerpt testing.").expect("write doc");

        let img_file = upload_dir.join("frame.png");
        std::fs::write(&img_file, b"\x89PNG\r\n\x1a\nfake-png-bytes").expect("write png");

        let missing_path = upload_dir
            .join("missing_asset.bin")
            .to_string_lossy()
            .to_string();

        let assets = vec![
            MediaAsset {
                id: "m_doc_ok".into(),
                name: "brief.txt".into(),
                kind: MediaKind::Document,
                role_hint: "document".into(),
                path: doc_file.to_string_lossy().to_string(),
                added_at: Utc::now(),
                intelligence: std::sync::Arc::new(MediaIntelligenceManifest::default()),
            },
            MediaAsset {
                id: "m_doc_blank".into(),
                name: "blank.txt".into(),
                kind: MediaKind::Document,
                role_hint: "document".into(),
                path: "  ".into(),
                added_at: Utc::now(),
                intelligence: std::sync::Arc::new(MediaIntelligenceManifest::default()),
            },
            MediaAsset {
                id: "m_doc_missing".into(),
                name: "missing.txt".into(),
                kind: MediaKind::Document,
                role_hint: "document".into(),
                path: missing_path.clone(),
                added_at: Utc::now(),
                intelligence: std::sync::Arc::new(MediaIntelligenceManifest::default()),
            },
            MediaAsset {
                id: "m_img_ok".into(),
                name: "frame.png".into(),
                kind: MediaKind::Image,
                role_hint: "image".into(),
                path: img_file.to_string_lossy().to_string(),
                added_at: Utc::now(),
                intelligence: std::sync::Arc::new(MediaIntelligenceManifest::default()),
            },
            MediaAsset {
                id: "m_img_blank".into(),
                name: "blank.png".into(),
                kind: MediaKind::Image,
                role_hint: "image".into(),
                path: "".into(),
                added_at: Utc::now(),
                intelligence: std::sync::Arc::new(MediaIntelligenceManifest::default()),
            },
            MediaAsset {
                id: "m_img_missing".into(),
                name: "missing.png".into(),
                kind: MediaKind::Image,
                role_hint: "image".into(),
                path: missing_path.clone(),
                added_at: Utc::now(),
                intelligence: std::sync::Arc::new(MediaIntelligenceManifest::default()),
            },
            MediaAsset {
                id: "m_vid_missing".into(),
                name: "missing.mp4".into(),
                kind: MediaKind::Video,
                role_hint: "a_roll".into(),
                path: missing_path.clone(),
                added_at: Utc::now(),
                intelligence: std::sync::Arc::new(MediaIntelligenceManifest::default()),
            },
            MediaAsset {
                id: "m_aud_missing".into(),
                name: "missing.mp3".into(),
                kind: MediaKind::Audio,
                role_hint: "music".into(),
                path: missing_path,
                added_at: Utc::now(),
                intelligence: std::sync::Arc::new(MediaIntelligenceManifest::default()),
            },
        ];

        {
            let mut guard = state.inner.projects.write().await;
            let engine = guard.get_mut(&pid).expect("project exists");
            for asset in assets {
                engine
                    .apply(TimelineCommand::AddMedia { asset }, CommandMeta::default())
                    .expect("add media");
            }
        }

        // 1. Strict callers: transcribe_media & extract_keyframes
        for res in [
            state
                .transcribe_media("../bad", "m_doc_ok", None)
                .await
                .map(|_| ()),
            state
                .extract_keyframes("../bad", "m_doc_ok", vec![0.0])
                .await
                .map(|_| ()),
        ] {
            assert!(matches!(res, Err(AgentError::ToolError(_))));
        }

        for res in [
            state
                .transcribe_media("no_such_proj", "m_doc_ok", None)
                .await
                .map(|_| ()),
            state
                .extract_keyframes("no_such_proj", "m_doc_ok", vec![0.0])
                .await
                .map(|_| ()),
        ] {
            match res {
                Err(AgentError::ToolError(msg)) => {
                    assert_eq!(msg, "project 'no_such_proj' not found");
                }
                other => panic!("expected missing project ToolError, got {other:?}"),
            }
        }

        for res in [
            state
                .transcribe_media(&pid, "no_such_media", None)
                .await
                .map(|_| ()),
            state
                .extract_keyframes(&pid, "no_such_media", vec![0.0])
                .await
                .map(|_| ()),
        ] {
            match res {
                Err(AgentError::ToolError(msg)) => {
                    assert_eq!(msg, "media 'no_such_media' not found");
                }
                other => panic!("expected missing media ToolError, got {other:?}"),
            }
        }

        // Strict callers pass blank paths and unreadable paths to resolve_readable_path_async -> ToolError
        for mid in ["m_doc_blank", "m_doc_missing"] {
            assert!(matches!(
                state.transcribe_media(&pid, mid, None).await,
                Err(AgentError::ToolError(_))
            ));
            assert!(matches!(
                state.extract_keyframes(&pid, mid, vec![0.0]).await,
                Err(AgentError::ToolError(_))
            ));
        }

        // 2. Document caller: read_document_excerpt
        let excerpt = state
            .read_document_excerpt(&pid, "m_doc_ok", 256)
            .await
            .expect("valid document excerpt");
        assert!(
            excerpt
                .as_deref()
                .is_some_and(|s| s.contains("Solaris brief content")),
            "expected excerpt text, got {excerpt:?}"
        );
        assert_eq!(
            state
                .read_document_excerpt("no_such_proj", "m_doc_ok", 256)
                .await
                .expect("missing project -> Ok(None)"),
            None
        );
        assert_eq!(
            state
                .read_document_excerpt(&pid, "m_img_ok", 256)
                .await
                .expect("kind mismatch -> Ok(None)"),
            None
        );
        assert_eq!(
            state
                .read_document_excerpt(&pid, "m_doc_blank", 256)
                .await
                .expect("blank path -> Ok(None)"),
            None
        );
        assert!(matches!(
            state
                .read_document_excerpt(&pid, "m_doc_missing", 256)
                .await,
            Err(AgentError::ToolError(_))
        ));

        // 3. Optional callers: read_media_image_base64, prepare_llm_video_proxy, read_media_audio_base64
        let img = state
            .read_media_image_base64(&pid, "m_img_ok")
            .await
            .expect("valid png");
        assert!(
            matches!(img, Some((ref mime, ref b64)) if mime == "image/png" && !b64.is_empty()),
            "expected image/png base64, got {img:?}"
        );
        for (p, m) in [
            ("no_such_proj", "m_img_ok"),
            (pid.as_str(), "m_doc_ok"),
            (pid.as_str(), "m_img_blank"),
            (pid.as_str(), "m_img_missing"),
        ] {
            assert_eq!(
                state
                    .read_media_image_base64(p, m)
                    .await
                    .expect("image miss/unreadable -> Ok(None)"),
                None
            );
        }

        for (p, m) in [
            ("no_such_proj", "m_vid_missing"),
            (pid.as_str(), "m_doc_ok"),
            (pid.as_str(), "m_doc_blank"),
            (pid.as_str(), "m_vid_missing"),
        ] {
            assert_eq!(
                state
                    .prepare_llm_video_proxy(p, m, 1024 * 1024)
                    .await
                    .expect("video proxy miss/unreadable -> Ok(None)"),
                None
            );
        }

        for (p, m) in [
            ("no_such_proj", "m_aud_missing"),
            (pid.as_str(), "m_doc_ok"),
            (pid.as_str(), "m_doc_blank"),
            (pid.as_str(), "m_aud_missing"),
            (pid.as_str(), "m_vid_missing"),
        ] {
            assert_eq!(
                state
                    .read_media_audio_base64(p, m, 10.0)
                    .await
                    .expect("audio miss/unreadable -> Ok(None)"),
                None
            );
        }
    }
}
