use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use axum::Json;
use axum::body::Body;
use axum::extract::{Multipart, Path as AxumPath, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::Response;
use chrono::Utc;
use serde::Deserialize;
use tokio::fs::File;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio_util::io::ReaderStream;
use uuid::Uuid;

use solaris_core_ir::{
    CommandMeta, MAX_BATCH_COMMANDS, MediaAsset, MediaIntelligenceManifest, MediaKind, Project,
    TimelineCommand,
};
use solaris_media_engine::{generate_proxy_with_encoders, probe_and_analyze_fast};

use crate::state::{
    AppState, DEFAULT_BATCH_RESOLVE_CONCURRENCY, DEFAULT_BATCH_SYNC_CONCURRENCY,
    ProjectCanonicalPathsEntry, map_core_error, map_storage_error, validate_safe_id,
};

pub(crate) const MAX_JSON_IMPORT_BYTES: usize = 2 * 1024 * 1024; // 2 MiB cap for non-multipart JSON body

/// Unlinks partially written upload files on drop if the request errors or is aborted
/// before state is committed.
pub(crate) struct UploadedFilesGuard {
    paths: Vec<PathBuf>,
    committed: bool,
}

impl UploadedFilesGuard {
    pub(crate) fn new() -> Self {
        Self {
            paths: Vec::new(),
            committed: false,
        }
    }

    pub(crate) fn push(&mut self, path: PathBuf) {
        self.paths.push(path);
    }

    pub(crate) fn commit(&mut self) {
        self.committed = true;
    }
}

impl Drop for UploadedFilesGuard {
    fn drop(&mut self) {
        if !self.committed {
            for path in &self.paths {
                let _ = std::fs::remove_file(path);
            }
        }
    }
}

#[derive(Deserialize)]
pub struct LocalMediaPathImport {
    pub paths: Vec<LocalPathItem>,
}

#[derive(Deserialize)]
pub struct LocalPathItem {
    pub path: String,
    #[serde(default)]
    pub role_hint: Option<String>,
}

pub async fn stream_multipart_field_to_workspace(
    workspace_dir: &Path,
    rel_key: &str,
    mut field: axum::extract::multipart::Field<'_>,
) -> Result<PathBuf, (StatusCode, String)> {
    let rel = Path::new(rel_key);
    if rel.is_absolute()
        || rel.components().any(|c| {
            matches!(
                c,
                std::path::Component::ParentDir
                    | std::path::Component::RootDir
                    | std::path::Component::Prefix(_)
            )
        })
    {
        return Err((
            StatusCode::BAD_REQUEST,
            "invalid relative storage key".to_string(),
        ));
    }
    let dest = workspace_dir.join(rel);
    if let Some(parent) = dest.parent()
        && !parent.as_os_str().is_empty()
    {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    }
    let mut file = File::create(&dest)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    let write_res: Result<(), (StatusCode, String)> = async {
        while let Some(chunk) = field
            .chunk()
            .await
            .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?
        {
            file.write_all(&chunk)
                .await
                .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        }
        file.flush()
            .await
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        Ok(())
    }
    .await;

    if let Err(err) = write_res {
        drop(file);
        let _ = tokio::fs::remove_file(&dest).await;
        return Err(err);
    }

    Ok(dest)
}

pub(crate) struct MediaIngestionConfig<'a> {
    pub storage_key_prefix: String,
    pub metadata_field: &'a str,
    pub default_json_filename: &'a str,
}

pub(crate) struct IngestedMediaItem {
    pub id: String,
    pub name: String,
    pub stored_path: String,
    pub local_path: PathBuf,
    pub role_hint: Option<String>,
}

pub(crate) struct IngestedMediaBatch {
    pub items: Vec<IngestedMediaItem>,
    pub metadata: Option<String>,
    pub upload_guard: UploadedFilesGuard,
}

#[derive(Deserialize)]
struct LocalPathImportPayload {
    paths: Vec<LocalPathItem>,
    #[serde(default)]
    notes: Option<String>,
}

pub(crate) async fn ingest_media_request(
    state: &AppState,
    req: Request,
    config: MediaIngestionConfig<'_>,
) -> Result<IngestedMediaBatch, (StatusCode, String)> {
    let content_type = req
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();

    let mut items = Vec::new();
    let mut metadata: Option<String> = None;
    let mut upload_guard = UploadedFilesGuard::new();

    if content_type.starts_with("multipart/form-data") {
        let mut multipart =
            <Multipart as axum::extract::FromRequest<AppState>>::from_request(req, state)
                .await
                .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;

        struct StagedMultipartFile {
            id: String,
            name: String,
            rel_key: String,
            local_path: PathBuf,
        }

        let mut staged_files: Vec<StagedMultipartFile> = Vec::new();
        while let Some(field) = multipart
            .next_field()
            .await
            .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?
        {
            let field_name = field.name().unwrap_or("").to_string();
            let Some(raw_file_name) = field.file_name().map(|s| s.to_string()) else {
                if field_name == config.metadata_field
                    && let Ok(text) = field.text().await
                {
                    let trimmed = text.trim().to_string();
                    if !trimmed.is_empty() {
                        metadata = Some(trimmed);
                    }
                }
                continue;
            };

            let item_id = Uuid::new_v4().to_string();
            let safe_name = sanitize_file_name(&raw_file_name);
            let rel_key = format!("{}/{item_id}_{safe_name}", config.storage_key_prefix);
            let saved_path =
                stream_multipart_field_to_workspace(&state.inner.workspace_dir, &rel_key, field)
                    .await?;
            upload_guard.push(saved_path.clone());
            staged_files.push(StagedMultipartFile {
                id: item_id,
                name: safe_name,
                rel_key,
                local_path: saved_path,
            });
        }

        let sync_inputs: Vec<(String, PathBuf)> = staged_files
            .iter()
            .map(|f| (f.rel_key.clone(), f.local_path.clone()))
            .collect();
        let synced_paths = state
            .sync_files_concurrent(sync_inputs, DEFAULT_BATCH_SYNC_CONCURRENCY)
            .await
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

        for (staged, synced_path) in staged_files.into_iter().zip(synced_paths) {
            items.push(IngestedMediaItem {
                id: staged.id,
                name: staged.name,
                stored_path: synced_path,
                local_path: staged.local_path,
                role_hint: None,
            });
        }
    } else {
        let is_json = content_type
            .split(';')
            .next()
            .is_some_and(|mt| mt.trim().eq_ignore_ascii_case("application/json"));
        if !is_json {
            return Err((
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "expected Content-Type: application/json or multipart/form-data".to_string(),
            ));
        }
        let bytes = axum::body::to_bytes(req.into_body(), MAX_JSON_IMPORT_BYTES)
            .await
            .map_err(|e| (StatusCode::PAYLOAD_TOO_LARGE, e.to_string()))?;
        let body: LocalPathImportPayload =
            serde_json::from_slice(&bytes).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
        if config.metadata_field == "notes" {
            metadata = body.notes;
        }

        let resolved_paths: HashMap<String, Result<PathBuf, (StatusCode, String)>> = state
            .resolve_readable_paths_concurrent(
                body.paths.iter().map(|item| item.path.as_str()),
                DEFAULT_BATCH_RESOLVE_CONCURRENCY,
            )
            .await
            .into_iter()
            .map(|(k, v)| (k, v.map_err(map_storage_error)))
            .collect();

        for item in body.paths {
            let resolved = match resolved_paths.get(&item.path) {
                Some(Ok(path)) => path.clone(),
                Some(Err(err)) => return Err(err.clone()),
                None => {
                    return Err((
                        StatusCode::INTERNAL_SERVER_ERROR,
                        format!("missing resolved path for '{}'", item.path),
                    ));
                }
            };
            let name = resolved
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(config.default_json_filename)
                .to_string();
            items.push(IngestedMediaItem {
                id: Uuid::new_v4().to_string(),
                name,
                stored_path: resolved.to_string_lossy().to_string(),
                local_path: resolved,
                role_hint: item.role_hint,
            });
        }
    }

    Ok(IngestedMediaBatch {
        items,
        metadata,
        upload_guard,
    })
}

pub async fn import_media(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    req: Request,
) -> Result<Json<Vec<MediaAsset>>, (StatusCode, String)> {
    validate_safe_id(&id)?;
    {
        let guard = state.inner.projects.read().await;
        if !guard.contains_key(&id) {
            return Err((StatusCode::NOT_FOUND, format!("project '{id}' not found")));
        }
    }

    let IngestedMediaBatch {
        items,
        metadata: requested_role_hint,
        mut upload_guard,
    } = ingest_media_request(
        &state,
        req,
        MediaIngestionConfig {
            storage_key_prefix: format!("uploads/{id}"),
            metadata_field: "role_hint",
            default_json_filename: "media",
        },
    )
    .await?;

    let pending_assets: Vec<(MediaAsset, PathBuf)> = items
        .into_iter()
        .map(|item| {
            let kind = infer_media_kind(&item.name);
            let role_hint = item
                .role_hint
                .or_else(|| requested_role_hint.clone())
                .unwrap_or_else(|| infer_default_role_hint(kind, &item.name).to_string());
            let asset = MediaAsset {
                id: item.id,
                name: item.name,
                kind,
                role_hint,
                path: item.stored_path,
                added_at: Utc::now(),
                intelligence: Arc::new(MediaIntelligenceManifest::default()),
            };
            (asset, item.local_path)
        })
        .collect();

    let added: Vec<MediaAsset> = pending_assets
        .iter()
        .map(|(asset, _)| asset.clone())
        .collect();
    let mut pending_events = Vec::new();
    let import_result = {
        let mut guard = state.inner.projects.write().await;
        match guard.get_mut(&id) {
            None => Err((StatusCode::NOT_FOUND, format!("project '{id}' not found"))),
            Some(engine) => {
                let mut apply_err = None;
                for chunk in pending_assets.chunks(MAX_BATCH_COMMANDS) {
                    let cmd = if chunk.len() == 1 {
                        TimelineCommand::AddMedia {
                            asset: chunk[0].0.clone(),
                        }
                    } else {
                        TimelineCommand::Batch {
                            commands: chunk
                                .iter()
                                .map(|(asset, _)| TimelineCommand::AddMedia {
                                    asset: asset.clone(),
                                })
                                .collect(),
                            summary: Some(format!("imported {} media files", chunk.len())),
                        }
                    };
                    match engine.apply(cmd, CommandMeta::default()) {
                        Ok((_, event)) => {
                            pending_events.push((state.reserve_project_emit(&id), event));
                        }
                        Err(err) => {
                            apply_err = Some(map_core_error(err));
                            break;
                        }
                    }
                }
                if let Some(err) = apply_err {
                    Err(err)
                } else {
                    upload_guard.commit();
                    Ok((!pending_assets.is_empty())
                        .then(|| (engine.project_arc(), state.project_persist_lock(&id))))
                }
            }
        }
    };
    for (emit_ticket, event) in pending_events {
        emit_ticket.emit(event);
    }
    let project_with_lock = import_result?;
    if let Some((project_snapshot, persist_lock)) = project_with_lock {
        state
            .persist_project_with_lock(persist_lock, project_snapshot)
            .await;
    }

    // Two-stage background analysis: fast probe/peaks/silences/beats/LUFS first, then proxy video.
    for (asset, path) in pending_assets {
        spawn_media_analysis_task(state.clone(), id.clone(), asset, path);
    }

    Ok(Json(added))
}

/// Safely removes local upload and proxy files for `asset` strictly confined to
/// `uploads/{project_id}/` and `proxies/{project_id}/`, refusing to unlink if any
/// `MediaAsset` in any loaded project still references the same canonical path.
pub(crate) async fn remove_unreferenced_media_files(
    state: &AppState,
    project_id: &str,
    asset: &MediaAsset,
) {
    let workspace_dir = state.inner.workspace_dir.clone();
    let project_id_owned = project_id.to_string();
    let asset_id = asset.id.clone();
    let asset_name = asset.name.clone();
    let asset_path = asset.path.clone();

    let Ok((upload_target, proxy_target, target_calls)) =
        tokio::task::spawn_blocking(move || {
            let mut calls = 0u64;

            let project_uploads_dir = workspace_dir.join("uploads").join(&project_id_owned);
            calls += 1;
            let upload_target = std::fs::canonicalize(&project_uploads_dir).ok().and_then(
                |canon_project_uploads| {
                    let candidate_path = if !asset_path.starts_with("s3://") {
                        PathBuf::from(&asset_path)
                    } else {
                        project_uploads_dir.join(format!("{asset_id}_{asset_name}"))
                    };
                    calls += 1;
                    std::fs::canonicalize(&candidate_path)
                        .ok()
                        .filter(|canon_file| canon_file.starts_with(&canon_project_uploads))
                },
            );

            let project_proxies_dir = workspace_dir.join("proxies").join(&project_id_owned);
            calls += 1;
            let proxy_target = std::fs::canonicalize(&project_proxies_dir).ok().and_then(
                |canon_project_proxies| {
                    let proxy_file = project_proxies_dir.join(format!("{asset_id}.mp4"));
                    calls += 1;
                    std::fs::canonicalize(&proxy_file)
                        .ok()
                        .filter(|canon_proxy| canon_proxy.starts_with(&canon_project_proxies))
                },
            );

            (upload_target, proxy_target, calls)
        })
        .await
    else {
        return;
    };

    state
        .inner
        .media_canonicalize_calls
        .fetch_add(target_calls, Ordering::Relaxed);

    if upload_target.is_none() && proxy_target.is_none() {
        return;
    }

    let (upload_referenced, proxy_referenced) = loop {
        let dirty_projects = {
            let projects_guard = state.inner.projects.read().await;
            let mut cache_guard = state.inner.media_canonical_path_cache.write().await;
            cache_guard.retain(|pid, _| projects_guard.contains_key(pid));

            let mut dirty = Vec::new();
            for (pid, engine) in projects_guard.iter() {
                let proj = engine.project();
                let revision = proj.revision;
                let project_ptr = proj as *const Project as usize;
                let is_fresh = cache_guard
                    .get(pid)
                    .is_some_and(|e| e.revision == revision && e.project_ptr == project_ptr);
                if !is_fresh {
                    let mut raw_paths = Vec::new();
                    for m in &proj.media_pool {
                        if !m.path.is_empty() && !m.path.starts_with("s3://") {
                            raw_paths.push(m.path.clone());
                        }
                        if let Some(proxy) = &m.intelligence.proxy_path
                            && !proxy.is_empty()
                            && !proxy.starts_with("s3://")
                        {
                            raw_paths.push(proxy.clone());
                        }
                    }
                    dirty.push((pid.clone(), revision, project_ptr, raw_paths));
                }
            }

            if dirty.is_empty() {
                let mut upload_ref = false;
                let mut proxy_ref = false;
                for entry in cache_guard.values() {
                    if !upload_ref
                        && let Some(ref target) = upload_target
                        && entry.canonical_paths.contains(target)
                    {
                        upload_ref = true;
                    }
                    if !proxy_ref
                        && let Some(ref target) = proxy_target
                        && entry.canonical_paths.contains(target)
                    {
                        proxy_ref = true;
                    }
                    if (upload_target.is_none() || upload_ref)
                        && (proxy_target.is_none() || proxy_ref)
                    {
                        break;
                    }
                }
                break (upload_ref, proxy_ref);
            }

            dirty
        };

        let Ok((entries, index_calls)) = tokio::task::spawn_blocking(move || {
            let mut calls = 0u64;
            let mut entries = Vec::with_capacity(dirty_projects.len());
            for (pid, revision, project_ptr, raw_paths) in dirty_projects {
                let mut canonical_paths = HashSet::new();
                for p in raw_paths {
                    calls += 1;
                    if let Ok(canon) = std::fs::canonicalize(&p) {
                        canonical_paths.insert(canon);
                    }
                }
                entries.push((
                    pid,
                    ProjectCanonicalPathsEntry {
                        revision,
                        project_ptr,
                        canonical_paths,
                    },
                ));
            }
            (entries, calls)
        })
        .await
        else {
            return;
        };

        state
            .inner
            .media_canonicalize_calls
            .fetch_add(index_calls, Ordering::Relaxed);

        let projects_guard = state.inner.projects.read().await;
        let mut cache_guard = state.inner.media_canonical_path_cache.write().await;
        cache_guard.retain(|pid, _| projects_guard.contains_key(pid));
        for (pid, entry) in entries {
            if let Some(engine) = projects_guard.get(&pid) {
                let proj = engine.project();
                let current_ptr = proj as *const Project as usize;
                if proj.revision == entry.revision && current_ptr == entry.project_ptr {
                    cache_guard.insert(pid, entry);
                }
            }
        }
    };

    if !upload_referenced && let Some(canon_file) = upload_target {
        let _ = tokio::fs::remove_file(canon_file).await;
    }
    if !proxy_referenced && let Some(canon_proxy) = proxy_target {
        let _ = tokio::fs::remove_file(canon_proxy).await;
    }
}

pub async fn delete_media(
    State(state): State<AppState>,
    AxumPath((id, media_id)): AxumPath<(String, String)>,
) -> Result<Json<Arc<Project>>, (StatusCode, String)> {
    validate_safe_id(&id)?;
    validate_safe_id(&media_id)?;

    let (project, persist_lock, removed_asset, defer_file_cleanup, event, emit_ticket) = {
        let mut guard = state.inner.projects.write().await;
        let engine = guard
            .get_mut(&id)
            .ok_or_else(|| (StatusCode::NOT_FOUND, format!("project '{id}' not found")))?;
        let existing = engine
            .project()
            .media_pool
            .iter()
            .find(|m| m.id == media_id)
            .cloned();
        let (_, event) = engine
            .apply(
                TimelineCommand::RemoveMedia {
                    media_id: media_id.clone(),
                },
                CommandMeta::default(),
            )
            .map_err(map_core_error)?;
        let project = engine.project_arc();
        let persist_lock = state.project_persist_lock(&id);
        let defer = engine.can_undo() || engine.can_redo();
        let emit_ticket = state.reserve_project_emit(&id);
        (project, persist_lock, existing, defer, event, emit_ticket)
    };

    emit_ticket.emit(event);
    state
        .persist_project_with_lock(persist_lock, Arc::clone(&project))
        .await;

    // Defer physical deletion while RemoveMedia remains undoable so Undo restores
    // a working stream/preview/export; files are cleaned up on project deletion.
    if !defer_file_cleanup && let Some(asset) = removed_asset {
        remove_unreferenced_media_files(&state, &id, &asset).await;
    }

    Ok(Json(project))
}

#[derive(Deserialize)]
pub struct UpdateMediaRoleRequest {
    pub role_hint: String,
}

pub async fn update_media_role(
    State(state): State<AppState>,
    AxumPath((id, media_id)): AxumPath<(String, String)>,
    Json(req): Json<UpdateMediaRoleRequest>,
) -> Result<Json<solaris_core_ir::OpResult>, (StatusCode, String)> {
    validate_safe_id(&id)?;
    validate_safe_id(&media_id)?;

    let (result, project_snapshot, persist_lock, event, emit_ticket) = {
        let mut guard = state.inner.projects.write().await;
        let engine = guard
            .get_mut(&id)
            .ok_or_else(|| (StatusCode::NOT_FOUND, format!("project '{id}' not found")))?;
        let (res, event) = engine
            .apply(
                TimelineCommand::UpdateMediaRole {
                    media_id,
                    role_hint: req.role_hint,
                },
                CommandMeta::default(),
            )
            .map_err(map_core_error)?;
        let snapshot = engine.project_arc();
        let persist_lock = state.project_persist_lock(&id);
        let emit_ticket = state.reserve_project_emit(&id);
        (res, snapshot, persist_lock, event, emit_ticket)
    };

    emit_ticket.emit(event);
    state
        .persist_project_with_lock(persist_lock, project_snapshot)
        .await;
    Ok(Json(result))
}

pub fn spawn_media_analysis_task(
    state_bg: AppState,
    project_id: String,
    asset: MediaAsset,
    path: PathBuf,
) {
    let state_runner = state_bg.clone();
    state_bg.spawn_background_task(async move {
        let shutdown = state_runner.inner.shutdown.clone();
        if shutdown.is_cancelled() {
            return;
        }
        let toolchain = state_runner.inner.toolchain.clone();
        let kind = asset.kind;
        let media_id = asset.id.clone();
        let path_fast = path.clone();

        let fast_intel = {
            let _analysis_permit = tokio::select! {
                biased;
                _ = shutdown.cancelled() => return,
                res = state_runner.inner.analysis_semaphore.clone().acquire_owned() => match res {
                    Ok(permit) => permit,
                    Err(_) => return,
                },
            };
            if shutdown.is_cancelled() {
                return;
            }
            let fast_handle = tokio::task::spawn_blocking(move || {
                probe_and_analyze_fast(&toolchain, &path_fast, kind)
            });
            tokio::select! {
                res = fast_handle => res.unwrap_or_default(),
                _ = shutdown.cancelled() => return,
            }
        };

        if shutdown.is_cancelled() {
            return;
        }

        // Merge fast probe fields into latest asset intelligence inside write lock so concurrent
        // transcripts or proxy paths are never overwritten by a stale snapshot.
        let snap1 = {
            let mut guard = state_runner.inner.projects.write().await;
            if let Some(engine) = guard.get_mut(&project_id)
                && let Some(existing) = engine
                    .project()
                    .media_pool
                    .iter()
                    .find(|m| m.id == media_id)
                    .map(|m| m.intelligence.clone())
            {
                let mut merged = fast_intel.clone();
                if merged.transcript.is_empty() && !existing.transcript.is_empty() {
                    merged.transcript = existing.transcript.clone();
                }
                if merged.proxy_path.is_none() && existing.proxy_path.is_some() {
                    merged.proxy_path = existing.proxy_path.clone();
                }
                if let Ok((_, op_event)) = engine.apply(
                    TimelineCommand::UpdateMediaIntelligence {
                        media_id: media_id.clone(),
                        intelligence: merged,
                    },
                    CommandMeta::default(),
                ) {
                    let project = engine.project_arc();
                    let persist_lock = state_runner.project_persist_lock(&project_id);
                    let emit_ticket = state_runner.reserve_project_emit(&project_id);
                    Some((project, persist_lock, op_event, emit_ticket))
                } else {
                    None
                }
            } else {
                None
            }
        };
        if let Some((project, persist_lock, op_event, emit_ticket)) = snap1 {
            emit_ticket.emit(op_event);
            state_runner
                .enqueue_project_persist(persist_lock, project)
                .await;
        }

        if shutdown.is_cancelled() {
            return;
        }

        if kind == MediaKind::Video && fast_intel.analyzed {
            let proxy_dir = state_runner
                .inner
                .workspace_dir
                .join("proxies")
                .join(&project_id);
            let proxy_path = proxy_dir.join(format!("{media_id}.mp4"));
            let proxy_path_str = proxy_path.to_string_lossy().to_string();
            let toolchain2 = state_runner.inner.toolchain.clone();
            let encoders = state_runner.inner.capabilities.hw_encoders.clone();

            let ok = {
                let _proxy_permit = tokio::select! {
                    biased;
                    _ = shutdown.cancelled() => return,
                    res = state_runner.inner.proxy_semaphore.clone().acquire_owned() => match res {
                        Ok(permit) => permit,
                        Err(_) => return,
                    },
                };
                if shutdown.is_cancelled() {
                    return;
                }
                let proxy_handle = tokio::task::spawn_blocking(move || {
                    generate_proxy_with_encoders(&toolchain2, &path, &proxy_path, 720, &encoders)
                        .is_ok()
                });
                tokio::select! {
                    res = proxy_handle => res.unwrap_or(false),
                    _ = shutdown.cancelled() => return,
                }
            };

            if ok && !shutdown.is_cancelled() {
                let snap2 = {
                    let mut guard = state_runner.inner.projects.write().await;
                    if let Some(engine) = guard.get_mut(&project_id)
                        && let Some(mut merged) = engine
                            .project()
                            .media_pool
                            .iter()
                            .find(|m| m.id == media_id)
                            .map(|m| (*m.intelligence).clone())
                    {
                        merged.proxy_path = Some(proxy_path_str);
                        if let Ok((_, op_event)) = engine.apply(
                            TimelineCommand::UpdateMediaIntelligence {
                                media_id: media_id.clone(),
                                intelligence: merged,
                            },
                            CommandMeta::default(),
                        ) {
                            let project = engine.project_arc();
                            let persist_lock = state_runner.project_persist_lock(&project_id);
                            let emit_ticket = state_runner.reserve_project_emit(&project_id);
                            Some((project, persist_lock, op_event, emit_ticket))
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                };
                if let Some((project, persist_lock, op_event, emit_ticket)) = snap2 {
                    emit_ticket.emit(op_event);
                    state_runner
                        .enqueue_project_persist(persist_lock, project)
                        .await;
                }
            }
        }
    });
}

pub async fn stream_media(
    State(state): State<AppState>,
    AxumPath((id, media_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, (StatusCode, String)> {
    validate_safe_id(&id)?;
    let (proxy_opt, orig_path) = {
        let guard = state.inner.projects.read().await;
        let engine = guard
            .get(&id)
            .ok_or_else(|| (StatusCode::NOT_FOUND, format!("project '{id}' not found")))?;
        let asset = engine
            .project()
            .media_pool
            .iter()
            .find(|m| m.id == media_id)
            .ok_or_else(|| {
                (
                    StatusCode::NOT_FOUND,
                    format!("media '{media_id}' not found"),
                )
            })?;
        (asset.intelligence.proxy_path.clone(), asset.path.clone())
    };

    let safe_path = match proxy_opt {
        Some(proxy_str) => match state.resolve_readable_path_async(proxy_str).await {
            Ok(p) => p,
            Err(_) => state
                .resolve_readable_path_async(orig_path)
                .await
                .map_err(map_storage_error)?,
        },
        None => state
            .resolve_readable_path_async(orig_path)
            .await
            .map_err(map_storage_error)?,
    };

    stream_file_with_range(safe_path, headers, None).await
}

enum ByteRangeParse {
    Satisfiable(u64, u64),
    Unsatisfiable,
    InvalidSyntax,
}

pub async fn stream_file_with_range(
    safe_path: PathBuf,
    headers: HeaderMap,
    attachment_name: Option<&str>,
) -> Result<Response, (StatusCode, String)> {
    let mut file = File::open(&safe_path)
        .await
        .map_err(|e| (StatusCode::NOT_FOUND, e.to_string()))?;
    let meta = file
        .metadata()
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    if !meta.is_file() {
        return Err((
            StatusCode::NOT_FOUND,
            "requested media path is not a regular file".to_string(),
        ));
    }
    let total_len = meta.len();
    let mime = guess_mime(&safe_path);

    if let Some(range_header) = headers.get(header::RANGE).and_then(|v| v.to_str().ok()) {
        match parse_byte_range(range_header, total_len) {
            ByteRangeParse::Satisfiable(start, end) => {
                let len = end - start + 1;
                file.seek(std::io::SeekFrom::Start(start))
                    .await
                    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

                let stream = ReaderStream::new(file.take(len));
                let mut resp = Response::new(Body::from_stream(stream));
                *resp.status_mut() = StatusCode::PARTIAL_CONTENT;
                resp.headers_mut().insert(
                    header::CONTENT_TYPE,
                    HeaderValue::from_str(mime)
                        .unwrap_or(HeaderValue::from_static("application/octet-stream")),
                );
                resp.headers_mut().insert(
                    header::X_CONTENT_TYPE_OPTIONS,
                    HeaderValue::from_static("nosniff"),
                );
                resp.headers_mut().insert(
                    header::CONTENT_SECURITY_POLICY,
                    HeaderValue::from_static("default-src 'none'; sandbox"),
                );
                resp.headers_mut()
                    .insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
                if let Ok(len_val) = HeaderValue::from_str(&len.to_string()) {
                    resp.headers_mut().insert(header::CONTENT_LENGTH, len_val);
                }
                resp.headers_mut().insert(
                    header::CONTENT_RANGE,
                    HeaderValue::from_str(&format!("bytes {start}-{end}/{total_len}"))
                        .unwrap_or(HeaderValue::from_static("bytes */0")),
                );
                if let Some(name) = attachment_name {
                    let safe_disp = sanitize_file_name(name);
                    if let Ok(val) =
                        HeaderValue::from_str(&format!("attachment; filename=\"{safe_disp}\""))
                    {
                        resp.headers_mut().insert(header::CONTENT_DISPOSITION, val);
                    }
                }
                return Ok(resp);
            }
            ByteRangeParse::Unsatisfiable => {
                let mut resp = Response::new(Body::empty());
                *resp.status_mut() = StatusCode::RANGE_NOT_SATISFIABLE;
                if let Ok(val) = HeaderValue::from_str(&format!("bytes */{total_len}")) {
                    resp.headers_mut().insert(header::CONTENT_RANGE, val);
                }
                return Ok(resp);
            }
            // Per RFC 9110 §14.2: ignore syntactically invalid Range headers and return 200 OK
            ByteRangeParse::InvalidSyntax => {}
        }
    }

    let stream = ReaderStream::new(file);
    let mut resp = Response::new(Body::from_stream(stream));
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(mime).unwrap_or(HeaderValue::from_static("application/octet-stream")),
    );
    resp.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    resp.headers_mut().insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; sandbox"),
    );
    resp.headers_mut()
        .insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    if let Ok(len_val) = HeaderValue::from_str(&total_len.to_string()) {
        resp.headers_mut().insert(header::CONTENT_LENGTH, len_val);
    }
    if let Some(name) = attachment_name {
        let safe_disp = sanitize_file_name(name);
        if let Ok(val) = HeaderValue::from_str(&format!("attachment; filename=\"{safe_disp}\"")) {
            resp.headers_mut().insert(header::CONTENT_DISPOSITION, val);
        }
    }
    Ok(resp)
}

pub fn sanitize_file_name(raw: &str) -> String {
    let mut sanitized = String::with_capacity(raw.len().min(128));
    for ch in raw.chars() {
        if sanitized.len() >= 128 {
            break;
        }
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
            sanitized.push(ch);
        } else {
            sanitized.push('_');
        }
    }
    while sanitized.contains("..") {
        sanitized = sanitized.replace("..", "_");
    }
    let trimmed = sanitized.trim_matches('.').trim_matches('_');
    if trimmed.is_empty() {
        "upload.bin".to_string()
    } else {
        trimmed.to_string()
    }
}

fn infer_media_kind(name: &str) -> MediaKind {
    let ext = name.rsplit('.').next().unwrap_or("").to_lowercase();
    match ext.as_str() {
        "mp4" | "mov" | "webm" | "mkv" | "m4v" => MediaKind::Video,
        "png" | "jpg" | "jpeg" | "webp" | "avif" | "gif" | "svg" => MediaKind::Image,
        "wav" | "mp3" | "aac" | "m4a" | "ogg" | "flac" => MediaKind::Audio,
        _ => MediaKind::Document,
    }
}

fn infer_default_role_hint(kind: MediaKind, name: &str) -> &'static str {
    match kind {
        MediaKind::Video => "a_roll",
        MediaKind::Image => "b_roll",
        MediaKind::Audio => {
            let lower = name.to_ascii_lowercase();
            if lower.contains("voice")
                || lower.contains("vo_")
                || lower.contains("_vo")
                || lower.contains("narration")
                || lower.contains("speech")
                || lower.contains("mic")
                || lower.contains("dialog")
            {
                "voice"
            } else if lower.contains("sfx")
                || lower.contains("whoosh")
                || lower.contains("riser")
                || lower.contains("hit")
                || lower.contains("boom")
            {
                "sfx"
            } else {
                "music"
            }
        }
        MediaKind::Document => "reference",
    }
}

fn guess_mime(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase()
        .as_str()
    {
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "wav" => "audio/wav",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "aac" => "audio/aac",
        "ogg" => "audio/ogg",
        "flac" => "audio/flac",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "pdf" => "application/pdf",
        "md" | "txt" | "cube" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn parse_byte_range(header: &str, total_len: u64) -> ByteRangeParse {
    let Some(spec) = header.trim().strip_prefix("bytes=") else {
        return ByteRangeParse::InvalidSyntax;
    };
    // Multi-range requests are ignored (return full 200 OK) rather than 416
    if spec.contains(',') {
        return ByteRangeParse::InvalidSyntax;
    }
    let Some((start_s, end_s)) = spec.split_once('-') else {
        return ByteRangeParse::InvalidSyntax;
    };
    let start_s = start_s.trim();
    let end_s = end_s.trim();
    if start_s.is_empty() {
        let Ok(suffix) = end_s.parse::<u64>() else {
            return ByteRangeParse::InvalidSyntax;
        };
        if suffix == 0 || total_len == 0 {
            return ByteRangeParse::Unsatisfiable;
        }
        let start = total_len.saturating_sub(suffix);
        return ByteRangeParse::Satisfiable(start, total_len - 1);
    }
    let Ok(start) = start_s.parse::<u64>() else {
        return ByteRangeParse::InvalidSyntax;
    };
    let end_opt = if end_s.is_empty() {
        None
    } else {
        let Ok(v) = end_s.parse::<u64>() else {
            return ByteRangeParse::InvalidSyntax;
        };
        if v < start {
            return ByteRangeParse::InvalidSyntax;
        }
        Some(v)
    };
    if total_len == 0 || start >= total_len {
        return ByteRangeParse::Unsatisfiable;
    }
    let end = end_opt
        .map(|v| v.min(total_len - 1))
        .unwrap_or(total_len - 1);
    ByteRangeParse::Satisfiable(start, end)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::ServerConfig;
    use solaris_core_ir::{AspectPreset, EngineEvent, ProjectEngine};
    use std::time::Duration;

    #[test]
    fn media_routes_do_not_emit_duplicate_media_analyzed_events() {
        let src = include_str!("media.rs");
        let prod_section = src
            .split("#[cfg(test)]")
            .next()
            .expect("production section before tests");
        assert!(
            !prod_section.contains("EngineEvent::MediaAnalyzed"),
            "media.rs must not emit duplicate EngineEvent::MediaAnalyzed alongside OpCommitted"
        );
    }

    #[tokio::test]
    async fn background_analysis_and_proxy_emit_one_event_per_phase() {
        let dir = std::env::temp_dir().join(format!("solaris_media_single_ev_{}", Uuid::new_v4()));
        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        })
        .expect("init state");

        let mut project = Project::new_default("Media Single Emit", AspectPreset::Landscape16x9);
        let pid = project.id.clone();
        let media_id = "media-test-1".to_string();
        let media_path = dir.join("uploads").join(&pid).join("sample.mp4");
        std::fs::create_dir_all(media_path.parent().expect("parent")).expect("mkdir");

        // Generate a tiny 0.5s synthetic MP4 when ffmpeg is available; otherwise test the non-video fast-analysis path.
        let ffmpeg_bin = state
            .inner
            .toolchain
            .ffmpeg_path
            .as_deref()
            .unwrap_or_else(|| Path::new("ffmpeg"));
        let has_ffmpeg = state.inner.capabilities.ffmpeg_available
            && std::process::Command::new(ffmpeg_bin)
                .args([
                    "-y",
                    "-f",
                    "lavfi",
                    "-i",
                    "color=c=black:s=320x180:d=0.5",
                    "-f",
                    "lavfi",
                    "-i",
                    "anullsrc=r=44100:cl=stereo",
                    "-t",
                    "0.5",
                    "-c:v",
                    "libx264",
                    "-pix_fmt",
                    "yuv420p",
                    "-c:a",
                    "aac",
                    media_path.to_str().expect("utf8 path"),
                ])
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false);

        let kind = if has_ffmpeg {
            MediaKind::Video
        } else {
            std::fs::write(&media_path, b"not-a-real-media-file").expect("write dummy");
            MediaKind::Audio
        };

        let asset = MediaAsset {
            id: media_id.clone(),
            name: "sample.mp4".to_string(),
            kind,
            role_hint: "a_roll".to_string(),
            path: media_path.to_string_lossy().to_string(),
            added_at: Utc::now(),
            intelligence: std::sync::Arc::new(MediaIntelligenceManifest::default()),
        };
        project.media_pool.push(asset.clone());
        state
            .inner
            .projects
            .write()
            .await
            .insert(pid.clone(), ProjectEngine::new(project));

        let mut rx = state.inner.events_tx.subscribe();
        spawn_media_analysis_task(state.clone(), pid.clone(), asset, media_path);

        let expected_ops = if has_ffmpeg { 2 } else { 1 };
        let mut received = Vec::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        while received.len() < expected_ops {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            match tokio::time::timeout(remaining, rx.recv()).await {
                Ok(Ok(ev)) => {
                    let decoded = ev.decode_envelope().expect("decode broadcast event");
                    received.push(decoded.payload);
                }
                _ => break,
            }
        }
        // Wait briefly to confirm no trailing duplicate MediaAnalyzed arrives
        if let Ok(Ok(extra)) = tokio::time::timeout(Duration::from_millis(150), rx.recv()).await {
            let decoded = extra.decode_envelope().expect("decode extra event");
            received.push(decoded.payload);
        }

        assert!(
            !received
                .iter()
                .any(|e| matches!(e, EngineEvent::MediaAnalyzed { .. })),
            "must not emit any MediaAnalyzed events; got {received:?}"
        );
        let op_commits: Vec<_> = received
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    EngineEvent::OpCommitted {
                        command_kind,
                        delta,
                        ..
                    } if command_kind == "update_media_intelligence"
                        && delta.upserted_media.len() == 1
                        && delta.upserted_media[0].id == media_id
                )
            })
            .collect();
        assert_eq!(
            op_commits.len(),
            expected_ops,
            "expected exactly {expected_ops} OpCommitted delta event(s) (1 fast analysis + optional 1 proxy)"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn remove_unreferenced_media_files_confines_to_project_and_respects_other_references() {
        let dir = std::env::temp_dir().join(format!("solaris_media_confine_{}", Uuid::new_v4()));
        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        })
        .expect("init state");

        let proj_a = Project::new_default("Project A", AspectPreset::Landscape16x9);
        let mut proj_b = Project::new_default("Project B", AspectPreset::Landscape16x9);
        let pid_a = proj_a.id.clone();
        let pid_b = proj_b.id.clone();

        // File owned by Project B under uploads/{pid_b}/
        let file_b = dir.join("uploads").join(&pid_b).join("b_clip.mp4");
        std::fs::create_dir_all(file_b.parent().unwrap()).unwrap();
        std::fs::write(&file_b, b"project-b-bytes").unwrap();

        // File owned by Project A under uploads/{pid_a}/
        let file_a = dir.join("uploads").join(&pid_a).join("a_clip.mp4");
        std::fs::create_dir_all(file_a.parent().unwrap()).unwrap();
        std::fs::write(&file_a, b"project-a-bytes").unwrap();

        // Project B references Project A's file
        let shared_asset_in_b = MediaAsset {
            id: "media-shared-b".to_string(),
            name: "a_clip.mp4".to_string(),
            kind: MediaKind::Video,
            role_hint: "b_roll".to_string(),
            path: file_a.to_string_lossy().to_string(),
            added_at: Utc::now(),
            intelligence: std::sync::Arc::new(MediaIntelligenceManifest::default()),
        };
        proj_b.media_pool.push(shared_asset_in_b);

        {
            let mut guard = state.inner.projects.write().await;
            guard.insert(pid_a.clone(), ProjectEngine::new(proj_a));
            guard.insert(pid_b.clone(), ProjectEngine::new(proj_b));
        }

        // 1. Deleting from Project A must NOT unlink a file inside uploads/{pid_b}/
        let foreign_asset = MediaAsset {
            id: "media-foreign".to_string(),
            name: "b_clip.mp4".to_string(),
            kind: MediaKind::Video,
            role_hint: "a_roll".to_string(),
            path: file_b.to_string_lossy().to_string(),
            added_at: Utc::now(),
            intelligence: std::sync::Arc::new(MediaIntelligenceManifest::default()),
        };
        remove_unreferenced_media_files(&state, &pid_a, &foreign_asset).await;
        assert!(
            file_b.exists(),
            "Project A must never delete a file in Project B's uploads directory"
        );

        // 2. Deleting from Project A must NOT unlink uploads/{pid_a}/a_clip.mp4 while Project B references it
        let own_shared_asset = MediaAsset {
            id: "media-own-a".to_string(),
            name: "a_clip.mp4".to_string(),
            kind: MediaKind::Video,
            role_hint: "a_roll".to_string(),
            path: file_a.to_string_lossy().to_string(),
            added_at: Utc::now(),
            intelligence: std::sync::Arc::new(MediaIntelligenceManifest::default()),
        };
        remove_unreferenced_media_files(&state, &pid_a, &own_shared_asset).await;
        assert!(
            file_a.exists(),
            "shared file still referenced by another project must not be unlinked"
        );

        // 3. Once Project B no longer references file_a, Project A can unlink its own unreferenced file
        state.inner.projects.write().await.remove(&pid_b);
        remove_unreferenced_media_files(&state, &pid_a, &own_shared_asset).await;
        assert!(
            !file_a.exists(),
            "unreferenced file inside Project A's uploads directory should be unlinked"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn remove_unreferenced_media_files_benchmark_20_projects_1000_assets() {
        let dir = std::env::temp_dir().join(format!("solaris_media_bench_{}", Uuid::new_v4()));
        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        })
        .expect("init state");

        const NUM_PROJECTS: usize = 20;
        const ASSETS_PER_PROJECT: usize = 50;
        const NUM_DELETIONS: usize = 10;

        let mut target_pid = String::new();
        let mut deletion_assets = Vec::with_capacity(NUM_DELETIONS);

        {
            let mut guard = state.inner.projects.write().await;
            for p_idx in 0..NUM_PROJECTS {
                let mut project = Project::new_default(
                    format!("Bench Project {p_idx}"),
                    AspectPreset::Landscape16x9,
                );
                let pid = project.id.clone();
                if p_idx == 0 {
                    target_pid = pid.clone();
                }
                let uploads_dir = dir.join("uploads").join(&pid);
                let proxies_dir = dir.join("proxies").join(&pid);
                std::fs::create_dir_all(&uploads_dir).unwrap();
                std::fs::create_dir_all(&proxies_dir).unwrap();

                for a_idx in 0..ASSETS_PER_PROJECT {
                    let media_id = format!("m-{p_idx}-{a_idx}");
                    let upload_path = uploads_dir.join(format!("{media_id}_clip.mp4"));
                    let proxy_path = proxies_dir.join(format!("{media_id}.mp4"));
                    std::fs::write(&upload_path, b"clip").unwrap();
                    std::fs::write(&proxy_path, b"proxy").unwrap();

                    let asset = MediaAsset {
                        id: media_id,
                        name: "clip.mp4".to_string(),
                        kind: MediaKind::Video,
                        role_hint: "b_roll".to_string(),
                        path: upload_path.to_string_lossy().to_string(),
                        added_at: Utc::now(),
                        intelligence: std::sync::Arc::new(MediaIntelligenceManifest {
                            proxy_path: Some(proxy_path.to_string_lossy().to_string()),
                            ..Default::default()
                        }),
                    };
                    project.media_pool.push(asset);
                }

                if p_idx == 0 {
                    for d_idx in 0..NUM_DELETIONS {
                        let media_id = format!("del-{d_idx}");
                        let upload_path = uploads_dir.join(format!("{media_id}_clip.mp4"));
                        let proxy_path = proxies_dir.join(format!("{media_id}.mp4"));
                        std::fs::write(&upload_path, b"del-clip").unwrap();
                        std::fs::write(&proxy_path, b"del-proxy").unwrap();
                        deletion_assets.push(MediaAsset {
                            id: media_id,
                            name: "clip.mp4".to_string(),
                            kind: MediaKind::Video,
                            role_hint: "a_roll".to_string(),
                            path: upload_path.to_string_lossy().to_string(),
                            added_at: Utc::now(),
                            intelligence: std::sync::Arc::new(MediaIntelligenceManifest {
                                proxy_path: Some(proxy_path.to_string_lossy().to_string()),
                                ..Default::default()
                            }),
                        });
                    }
                }

                guard.insert(pid, ProjectEngine::new(project));
            }
        }

        // Warmup deletion (deletion 0)
        let calls_before_warmup = state.media_canonicalize_calls();
        let t_warmup = std::time::Instant::now();
        remove_unreferenced_media_files(&state, &target_pid, &deletion_assets[0]).await;
        let warmup_elapsed = t_warmup.elapsed();
        let warmup_calls = state.media_canonicalize_calls() - calls_before_warmup;

        // 9 steady-state consecutive deletions (deletions 1..10)
        let calls_before_steady = state.media_canonicalize_calls();
        let t_steady = std::time::Instant::now();
        for asset in &deletion_assets[1..] {
            remove_unreferenced_media_files(&state, &target_pid, asset).await;
        }
        let steady_elapsed = t_steady.elapsed();
        let steady_calls = state.media_canonicalize_calls() - calls_before_steady;

        let total_calls = warmup_calls + steady_calls;
        let total_elapsed = warmup_elapsed + steady_elapsed;
        eprintln!(
            "[BENCH remove_unreferenced_media_files] 20 projects, 1000 assets, 10 deletions: \
             total={:.2}ms ({} calls) | warmup={:.2}ms ({} calls) | 9x steady={:.2}ms ({} calls, {:.1} calls/del)",
            total_elapsed.as_secs_f64() * 1000.0,
            total_calls,
            warmup_elapsed.as_secs_f64() * 1000.0,
            warmup_calls,
            steady_elapsed.as_secs_f64() * 1000.0,
            steady_calls,
            steady_calls as f64 / (NUM_DELETIONS - 1) as f64,
        );

        for asset in &deletion_assets {
            assert!(!Path::new(&asset.path).exists());
            let proxy = dir
                .join("proxies")
                .join(&target_pid)
                .join(format!("{}.mp4", asset.id));
            assert!(!proxy.exists());
        }

        // Warmup indexes all 20 projects once (1000 assets * 2 paths = 2000) + 4 target calls.
        assert_eq!(
            warmup_calls,
            (NUM_PROJECTS * ASSETS_PER_PROJECT * 2 + 4) as u64,
            "warmup should index all 20 projects once plus 4 target canonicalizations"
        );
        // Steady-state deletions perform at most 4 target canonicalizations and 0 for unchanged projects.
        assert_eq!(
            steady_calls,
            ((NUM_DELETIONS - 1) * 4) as u64,
            "steady-state deletions must perform 0 canonicalize calls for unchanged projects"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn remove_unreferenced_media_files_only_reindexes_modified_project() {
        let dir =
            std::env::temp_dir().join(format!("solaris_media_mod_reindex_{}", Uuid::new_v4()));
        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        })
        .expect("init state");

        const NUM_PROJECTS: usize = 20;
        const ASSETS_PER_PROJECT: usize = 10;

        let mut target_pid = String::new();
        {
            let mut guard = state.inner.projects.write().await;
            for p_idx in 0..NUM_PROJECTS {
                let mut project = Project::new_default(
                    format!("Reindex Project {p_idx}"),
                    AspectPreset::Landscape16x9,
                );
                let pid = project.id.clone();
                if p_idx == 0 {
                    target_pid = pid.clone();
                }
                let uploads_dir = dir.join("uploads").join(&pid);
                std::fs::create_dir_all(&uploads_dir).unwrap();
                for a_idx in 0..ASSETS_PER_PROJECT {
                    let media_id = format!("m-{p_idx}-{a_idx}");
                    let upload_path = uploads_dir.join(format!("{media_id}_clip.mp4"));
                    std::fs::write(&upload_path, b"clip").unwrap();
                    project.media_pool.push(MediaAsset {
                        id: media_id,
                        name: "clip.mp4".to_string(),
                        kind: MediaKind::Video,
                        role_hint: "b_roll".to_string(),
                        path: upload_path.to_string_lossy().to_string(),
                        added_at: Utc::now(),
                        intelligence: std::sync::Arc::new(MediaIntelligenceManifest::default()),
                    });
                }
                guard.insert(pid, ProjectEngine::new(project));
            }
        }

        // Remove asset 0 from project 0 via ProjectEngine::apply and clean up (warmup)
        let removed_0 = {
            let mut guard = state.inner.projects.write().await;
            let engine = guard.get_mut(&target_pid).unwrap();
            let asset = engine.project().media_pool[0].clone();
            engine
                .apply(
                    TimelineCommand::RemoveMedia {
                        media_id: asset.id.clone(),
                    },
                    CommandMeta::default(),
                )
                .unwrap();
            asset
        };
        remove_unreferenced_media_files(&state, &target_pid, &removed_0).await;
        assert!(!Path::new(&removed_0.path).exists());

        // Remove asset 1 from project 0 via ProjectEngine::apply: only project 0 (8 remaining assets)
        // should be re-indexed; the 19 unchanged projects (190 assets) must incur 0 syscalls.
        let removed_1 = {
            let mut guard = state.inner.projects.write().await;
            let engine = guard.get_mut(&target_pid).unwrap();
            let asset = engine.project().media_pool[0].clone();
            engine
                .apply(
                    TimelineCommand::RemoveMedia {
                        media_id: asset.id.clone(),
                    },
                    CommandMeta::default(),
                )
                .unwrap();
            asset
        };
        let calls_before = state.media_canonicalize_calls();
        remove_unreferenced_media_files(&state, &target_pid, &removed_1).await;
        let delta = state.media_canonicalize_calls() - calls_before;
        assert!(!Path::new(&removed_1.path).exists());
        // Up to 4 target canonicalizations (3 here because proxies dir does not exist) + 8 remaining in project 0.
        assert!(
            delta <= 4 + (ASSETS_PER_PROJECT - 2) as u64,
            "expected only modified project to be re-indexed (<= 12 calls), got {delta}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn remove_unreferenced_media_files_preserves_symlinked_cross_project_reference() {
        let dir = std::env::temp_dir().join(format!("solaris_media_symlink_{}", Uuid::new_v4()));
        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        })
        .expect("init state");

        let proj_a = Project::new_default("Project A", AspectPreset::Landscape16x9);
        let mut proj_b = Project::new_default("Project B", AspectPreset::Landscape16x9);
        let pid_a = proj_a.id.clone();
        let pid_b = proj_b.id.clone();

        let file_a = dir.join("uploads").join(&pid_a).join("media-a_clip.mp4");
        std::fs::create_dir_all(file_a.parent().unwrap()).unwrap();
        std::fs::write(&file_a, b"physical-bytes").unwrap();

        let symlink_b = dir.join("uploads").join(&pid_b).join("link_to_a.mp4");
        std::fs::create_dir_all(symlink_b.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&file_a, &symlink_b).unwrap();

        proj_b.media_pool.push(MediaAsset {
            id: "media-sym-b".to_string(),
            name: "link_to_a.mp4".to_string(),
            kind: MediaKind::Video,
            role_hint: "b_roll".to_string(),
            path: symlink_b.to_string_lossy().to_string(),
            added_at: Utc::now(),
            intelligence: std::sync::Arc::new(MediaIntelligenceManifest::default()),
        });

        {
            let mut guard = state.inner.projects.write().await;
            guard.insert(pid_a.clone(), ProjectEngine::new(proj_a));
            guard.insert(pid_b.clone(), ProjectEngine::new(proj_b));
        }

        let asset_a = MediaAsset {
            id: "media-a".to_string(),
            name: "clip.mp4".to_string(),
            kind: MediaKind::Video,
            role_hint: "a_roll".to_string(),
            path: file_a.to_string_lossy().to_string(),
            added_at: Utc::now(),
            intelligence: std::sync::Arc::new(MediaIntelligenceManifest::default()),
        };

        // Must preserve file_a while Project B references it via symlink
        remove_unreferenced_media_files(&state, &pid_a, &asset_a).await;
        assert!(
            file_a.exists(),
            "file referenced by another project via symlink must not be unlinked"
        );
        assert!(
            state
                .inner
                .media_canonical_path_cache
                .read()
                .await
                .contains_key(&pid_b),
            "cache should contain Project B before removal"
        );

        // Removing Project B directly from state.inner.projects must prune it from the cache and allow unlink
        state.inner.projects.write().await.remove(&pid_b);
        remove_unreferenced_media_files(&state, &pid_a, &asset_a).await;
        assert!(
            !state
                .inner
                .media_canonical_path_cache
                .read()
                .await
                .contains_key(&pid_b),
            "removed project must be pruned from canonical path cache"
        );
        assert!(
            !file_a.exists(),
            "file should be unlinked once symlink-referencing project is removed"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn remove_unreferenced_media_files_preserves_referenced_proxy_file() {
        let dir = std::env::temp_dir().join(format!("solaris_media_proxy_ref_{}", Uuid::new_v4()));
        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        })
        .expect("init state");

        let proj_a = Project::new_default("Project A", AspectPreset::Landscape16x9);
        let mut proj_b = Project::new_default("Project B", AspectPreset::Landscape16x9);
        let pid_a = proj_a.id.clone();
        let pid_b = proj_b.id.clone();

        let media_id = "media-proxy-shared";
        let upload_a = dir
            .join("uploads")
            .join(&pid_a)
            .join(format!("{media_id}_clip.mp4"));
        let proxy_a = dir
            .join("proxies")
            .join(&pid_a)
            .join(format!("{media_id}.mp4"));
        std::fs::create_dir_all(upload_a.parent().unwrap()).unwrap();
        std::fs::create_dir_all(proxy_a.parent().unwrap()).unwrap();
        std::fs::write(&upload_a, b"upload-bytes").unwrap();
        std::fs::write(&proxy_a, b"proxy-bytes").unwrap();

        // Project B references Project A's proxy_a via intelligence.proxy_path
        proj_b.media_pool.push(MediaAsset {
            id: "media-b-proxy-user".to_string(),
            name: "other.mp4".to_string(),
            kind: MediaKind::Video,
            role_hint: "b_roll".to_string(),
            path: String::new(),
            added_at: Utc::now(),
            intelligence: std::sync::Arc::new(MediaIntelligenceManifest {
                proxy_path: Some(proxy_a.to_string_lossy().to_string()),
                ..Default::default()
            }),
        });

        {
            let mut guard = state.inner.projects.write().await;
            guard.insert(pid_a.clone(), ProjectEngine::new(proj_a));
            guard.insert(pid_b.clone(), ProjectEngine::new(proj_b));
        }

        let asset_a = MediaAsset {
            id: media_id.to_string(),
            name: "clip.mp4".to_string(),
            kind: MediaKind::Video,
            role_hint: "a_roll".to_string(),
            path: upload_a.to_string_lossy().to_string(),
            added_at: Utc::now(),
            intelligence: std::sync::Arc::new(MediaIntelligenceManifest {
                proxy_path: Some(proxy_a.to_string_lossy().to_string()),
                ..Default::default()
            }),
        };

        // Upload is unreferenced (should be unlinked), proxy is referenced by Project B (must survive)
        remove_unreferenced_media_files(&state, &pid_a, &asset_a).await;
        assert!(
            !upload_a.exists(),
            "unreferenced upload file should be unlinked even when proxy is referenced"
        );
        assert!(
            proxy_a.exists(),
            "proxy file referenced by another project must be preserved"
        );

        // Once Project B is removed, proxy_a can be unlinked
        state.inner.projects.write().await.remove(&pid_b);
        remove_unreferenced_media_files(&state, &pid_a, &asset_a).await;
        assert!(
            !proxy_a.exists(),
            "proxy file should be unlinked once referencing project is removed"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn undo_after_delete_media_still_resolves_and_streams_file() {
        use axum::http::Request as HttpRequest;
        use tower::ServiceExt;

        let dir =
            std::env::temp_dir().join(format!("solaris_media_undo_stream_{}", Uuid::new_v4()));
        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        })
        .expect("init state");

        let mut project = Project::new_default("Undo Stream", AspectPreset::Landscape16x9);
        let pid = project.id.clone();
        let media_id = "media-undo-1".to_string();
        let file_path = dir
            .join("uploads")
            .join(&pid)
            .join(format!("{media_id}_clip.mp4"));
        std::fs::create_dir_all(file_path.parent().unwrap()).unwrap();
        let payload = b"solaris-fake-mp4-stream-payload";
        std::fs::write(&file_path, payload).unwrap();

        let asset = MediaAsset {
            id: media_id.clone(),
            name: "clip.mp4".to_string(),
            kind: MediaKind::Video,
            role_hint: "a_roll".to_string(),
            path: file_path.to_string_lossy().to_string(),
            added_at: Utc::now(),
            intelligence: std::sync::Arc::new(MediaIntelligenceManifest::default()),
        };
        project.media_pool.push(asset);
        state
            .inner
            .projects
            .write()
            .await
            .insert(pid.clone(), ProjectEngine::new(project));

        let app = crate::routes::build_router(state);

        // Delete media
        let del_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("DELETE")
                    .uri(format!("/api/v1/projects/{pid}/media/{media_id}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(del_res.status(), StatusCode::OK);
        assert!(
            file_path.exists(),
            "upload file must be preserved while RemoveMedia is undoable"
        );

        // Undo RemoveMedia
        let undo_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri(format!("/api/v1/projects/{pid}/undo"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(undo_res.status(), StatusCode::OK);

        // Stream media after Undo must succeed with original bytes
        let stream_res = app
            .oneshot(
                HttpRequest::builder()
                    .method("GET")
                    .uri(format!("/api/v1/projects/{pid}/media/{media_id}/stream"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(stream_res.status(), StatusCode::OK);
        let streamed = axum::body::to_bytes(stream_res.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(streamed.as_ref(), payload);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn multipart_import_media_applies_trailing_role_hint() {
        use axum::http::Request as HttpRequest;
        use tower::ServiceExt;

        let dir = std::env::temp_dir().join(format!("solaris_media_role_hint_{}", Uuid::new_v4()));
        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        })
        .expect("init state");

        let project = Project::new_default("Role Hint Order", AspectPreset::Landscape16x9);
        let pid = project.id.clone();
        state
            .inner
            .projects
            .write()
            .await
            .insert(pid.clone(), ProjectEngine::new(project));

        let app = crate::routes::build_router(state.clone());
        let boundary = "----SolarisTestBoundary123";
        let body = format!(
            "--{boundary}\r\n\
             Content-Disposition: form-data; name=\"file\"; filename=\"clip.mp4\"\r\n\
             Content-Type: video/mp4\r\n\r\n\
             fake-video-bytes\r\n\
             --{boundary}\r\n\
             Content-Disposition: form-data; name=\"role_hint\"\r\n\r\n\
             b_roll\r\n\
             --{boundary}--\r\n"
        );

        let res = app
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri(format!("/api/v1/projects/{pid}/media/import"))
                    .header(
                        header::CONTENT_TYPE,
                        format!("multipart/form-data; boundary={boundary}"),
                    )
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        let imported: Vec<MediaAsset> = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(imported.len(), 1);
        assert_eq!(
            imported[0].role_hint, "b_roll",
            "trailing role_hint multipart field must apply to uploaded assets"
        );

        state.cancel_all_active_jobs().await;
        state
            .wait_for_background_tasks(Duration::from_secs(2))
            .await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    struct FakeToolchainTracker {
        toolchain: solaris_media_engine::MediaToolchain,
        metrics_dir: PathBuf,
    }

    #[cfg(unix)]
    impl FakeToolchainTracker {
        fn new(root: &Path, ffprobe_sleep_secs: &str, ffmpeg_sleep_secs: &str) -> Self {
            use std::os::unix::fs::PermissionsExt;

            let bin_dir = root.join("fake_bin");
            let metrics_dir = root.join("fake_metrics");
            std::fs::create_dir_all(&bin_dir).expect("create fake_bin");
            std::fs::create_dir_all(&metrics_dir).expect("create fake_metrics");

            let ffprobe_path = bin_dir.join("fake_ffprobe.sh");
            let ffmpeg_path = bin_dir.join("fake_ffmpeg.sh");

            let ffprobe_script = format!(
                r#"#!/bin/sh
if [ "$1" = "-version" ]; then
    echo "ffprobe version 7.0-fake"
    exit 0
fi
METRICS="{metrics}"
LOCK="$METRICS/analysis.lock"
[ -d "$METRICS" ] || exit 0
while ! mkdir "$LOCK" 2>/dev/null; do [ -d "$METRICS" ] || exit 0; sleep 0.005; done
cur=$(cat "$METRICS/analysis.active" 2>/dev/null || echo 0)
cur=$((cur + 1))
echo "$cur" > "$METRICS/analysis.active"
peak=$(cat "$METRICS/analysis.peak" 2>/dev/null || echo 0)
if [ "$cur" -gt "$peak" ]; then echo "$cur" > "$METRICS/analysis.peak"; fi
tot=$(cat "$METRICS/analysis.total" 2>/dev/null || echo 0)
echo "$((tot + 1))" > "$METRICS/analysis.total"
rmdir "$LOCK" 2>/dev/null || true

sleep {ffprobe_sleep}

while ! mkdir "$LOCK" 2>/dev/null; do [ -d "$METRICS" ] || exit 0; sleep 0.005; done
cur=$(cat "$METRICS/analysis.active" 2>/dev/null || echo 1)
cur=$((cur - 1))
echo "$cur" > "$METRICS/analysis.active"
rmdir "$LOCK" 2>/dev/null || true

printf '{{"streams":[{{"codec_type":"video","codec_name":"h264","width":1920,"height":1080,"r_frame_rate":"30/1","duration":"0.4"}}],"format":{{"duration":"0.4"}}}}\n'
"#,
                metrics = metrics_dir.display(),
                ffprobe_sleep = ffprobe_sleep_secs
            );

            let ffmpeg_script = format!(
                r#"#!/bin/sh
case "$1" in
    -version|-hide_banner)
        echo "ffmpeg version 7.0-fake"
        exit 0
        ;;
esac
METRICS="{metrics}"
LOCK="$METRICS/proxy.lock"
[ -d "$METRICS" ] || exit 0
while ! mkdir "$LOCK" 2>/dev/null; do [ -d "$METRICS" ] || exit 0; sleep 0.005; done
cur=$(cat "$METRICS/proxy.active" 2>/dev/null || echo 0)
cur=$((cur + 1))
echo "$cur" > "$METRICS/proxy.active"
peak=$(cat "$METRICS/proxy.peak" 2>/dev/null || echo 0)
if [ "$cur" -gt "$peak" ]; then echo "$cur" > "$METRICS/proxy.peak"; fi
tot=$(cat "$METRICS/proxy.total" 2>/dev/null || echo 0)
echo "$((tot + 1))" > "$METRICS/proxy.total"
rmdir "$LOCK" 2>/dev/null || true

sleep {ffmpeg_sleep}
for out in "$@"; do :; done
printf 'fake-proxy-mp4' > "$out" 2>/dev/null || true

[ -d "$METRICS" ] || exit 0
while ! mkdir "$LOCK" 2>/dev/null; do [ -d "$METRICS" ] || exit 0; sleep 0.005; done
cur=$(cat "$METRICS/proxy.active" 2>/dev/null || echo 1)
cur=$((cur - 1))
echo "$cur" > "$METRICS/proxy.active"
rmdir "$LOCK" 2>/dev/null || true
exit 0
"#,
                metrics = metrics_dir.display(),
                ffmpeg_sleep = ffmpeg_sleep_secs
            );

            std::fs::write(&ffprobe_path, ffprobe_script).expect("write fake_ffprobe");
            std::fs::write(&ffmpeg_path, ffmpeg_script).expect("write fake_ffmpeg");
            std::fs::set_permissions(&ffprobe_path, std::fs::Permissions::from_mode(0o755))
                .expect("chmod fake_ffprobe");
            std::fs::set_permissions(&ffmpeg_path, std::fs::Permissions::from_mode(0o755))
                .expect("chmod fake_ffmpeg");

            Self {
                toolchain: solaris_media_engine::MediaToolchain::with_paths(
                    Some(ffmpeg_path),
                    Some(ffprobe_path),
                ),
                metrics_dir,
            }
        }

        fn read_metric(&self, name: &str) -> usize {
            std::fs::read_to_string(self.metrics_dir.join(name))
                .ok()
                .and_then(|s| s.trim().parse::<usize>().ok())
                .unwrap_or(0)
        }

        fn analysis_peak(&self) -> usize {
            self.read_metric("analysis.peak")
        }

        fn analysis_total(&self) -> usize {
            self.read_metric("analysis.total")
        }

        fn proxy_peak(&self) -> usize {
            self.read_metric("proxy.peak")
        }

        fn proxy_total(&self) -> usize {
            self.read_metric("proxy.total")
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn bulk_import_bounds_analysis_and_proxy_concurrency_and_drops_permits_before_persist() {
        use axum::http::Request as HttpRequest;
        use tower::ServiceExt;

        let dir =
            std::env::temp_dir().join(format!("solaris_bounded_import_reg_{}", Uuid::new_v4()));
        let tracker = FakeToolchainTracker::new(&dir, "0.08", "0.10");
        let state = AppState::initialize_with_test_overrides(
            &ServerConfig {
                workspace_dir: dir.clone(),
                ..ServerConfig::default()
            },
            tracker.toolchain.clone(),
            2,
            1,
        )
        .expect("init state");

        let project = Project::new_default("Bounded Import", AspectPreset::Landscape16x9);
        let pid = project.id.clone();
        state
            .inner
            .projects
            .write()
            .await
            .insert(pid.clone(), ProjectEngine::new(project));

        let files_dir = dir.join("uploads").join("batch_videos");
        std::fs::create_dir_all(&files_dir).unwrap();
        let clip_count = 8usize;
        let mut items = Vec::with_capacity(clip_count);
        for i in 0..clip_count {
            let p = files_dir.join(format!("clip_{i:02}.mp4"));
            std::fs::write(&p, b"fake-mp4-bytes").unwrap();
            items.push(serde_json::json!({
                "path": p.to_string_lossy(),
                "role_hint": "b_roll"
            }));
        }

        let mut rx = state.inner.events_tx.subscribe();
        let app = crate::routes::build_router(state.clone());
        let body = serde_json::to_string(&serde_json::json!({ "paths": items })).unwrap();
        let res = app
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri(format!("/api/v1/projects/{pid}/media/import"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);

        // Wait for all 8 fast analysis + 8 proxy OpCommitted events
        let mut stage_events: std::collections::HashMap<String, Vec<bool>> =
            std::collections::HashMap::new();
        let mut total_intel_ops = 0usize;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        while total_intel_ops < clip_count * 2 {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            match tokio::time::timeout(remaining, rx.recv()).await {
                Ok(Ok(ev)) => {
                    let decoded = ev.decode_envelope().expect("decode event");
                    if let EngineEvent::OpCommitted {
                        command_kind,
                        delta,
                        ..
                    } = decoded.payload
                        && command_kind == "update_media_intelligence"
                        && delta.upserted_media.len() == 1
                    {
                        let m = &delta.upserted_media[0];
                        assert!(m.intelligence.analyzed);
                        stage_events
                            .entry(m.id.clone())
                            .or_default()
                            .push(m.intelligence.proxy_path.is_some());
                        total_intel_ops += 1;
                    }
                }
                _ => break,
            }
        }
        state
            .wait_for_background_tasks(Duration::from_secs(5))
            .await;

        assert_eq!(total_intel_ops, clip_count * 2);
        assert_eq!(tracker.analysis_total(), clip_count);
        assert_eq!(tracker.proxy_total(), clip_count);
        assert!(
            tracker.analysis_peak() <= 2,
            "concurrent analysis peak {} exceeded analysis_semaphore limit 2",
            tracker.analysis_peak()
        );
        assert!(
            tracker.analysis_peak() >= 2,
            "expected analysis tasks to use available parallelism (peak={})",
            tracker.analysis_peak()
        );
        assert_eq!(
            tracker.proxy_peak(),
            1,
            "concurrent proxy peak {} must not exceed proxy_semaphore limit 1",
            tracker.proxy_peak()
        );
        for (media_id, stages) in &stage_events {
            assert_eq!(
                stages,
                &vec![false, true],
                "media {media_id} must emit fast analysis (no proxy) before proxy stage"
            );
        }
        assert_eq!(state.inner.analysis_semaphore.available_permits(), 2);
        assert_eq!(state.inner.proxy_semaphore.available_permits(), 1);

        // Verify permits are dropped BEFORE persist_project_with_lock:
        // Hold project_persist_lock while importing 2 audio clips with analysis_limit=1.
        // Clip 1 finishes ffprobe, drops its analysis permit, blocks on project_persist_lock,
        // and Clip 2 must still acquire the analysis permit and run ffprobe before the lock is released.
        let dir2 = std::env::temp_dir().join(format!(
            "solaris_permit_drop_before_persist_{}",
            Uuid::new_v4()
        ));
        let tracker2 = FakeToolchainTracker::new(&dir2, "0.04", "0.04");
        let state2 = AppState::initialize_with_test_overrides(
            &ServerConfig {
                workspace_dir: dir2.clone(),
                ..ServerConfig::default()
            },
            tracker2.toolchain.clone(),
            1,
            1,
        )
        .expect("init state2");
        let mut proj2 =
            Project::new_default("Persist Lock Non-Blocking", AspectPreset::Landscape16x9);
        let pid2 = proj2.id.clone();
        let mut assets2 = Vec::new();
        for i in 0..2 {
            let p = dir2.join("uploads").join(format!("audio_{i}.wav"));
            std::fs::write(&p, b"wav").unwrap();
            let asset = MediaAsset {
                id: format!("audio-{i}"),
                name: format!("audio_{i}.wav"),
                kind: MediaKind::Audio,
                role_hint: "voice".to_string(),
                path: p.to_string_lossy().to_string(),
                added_at: Utc::now(),
                intelligence: std::sync::Arc::new(MediaIntelligenceManifest::default()),
            };
            proj2.media_pool.push(asset.clone());
            assets2.push((asset, p));
        }
        state2
            .inner
            .projects
            .write()
            .await
            .insert(pid2.clone(), ProjectEngine::new(proj2));

        let persist_lock = state2.project_persist_lock(&pid2);
        let held_persist_guard = persist_lock.lock().await;
        for (asset, p) in assets2 {
            spawn_media_analysis_task(state2.clone(), pid2.clone(), asset, p);
        }

        let wait_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while tracker2.analysis_total() < 2 && tokio::time::Instant::now() < wait_deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(
            tracker2.analysis_total(),
            2,
            "second analysis task must not block on analysis_semaphore while first task waits on project_persist_lock"
        );
        drop(held_persist_guard);
        state2
            .wait_for_background_tasks(Duration::from_secs(3))
            .await;

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&dir2);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn brand_upload_bounds_analysis_concurrency_and_tracks_background_tasks() {
        use axum::http::Request as HttpRequest;
        use tower::ServiceExt;

        let dir =
            std::env::temp_dir().join(format!("solaris_brand_bounded_analysis_{}", Uuid::new_v4()));
        let tracker = FakeToolchainTracker::new(&dir, "0.08", "0.08");
        let state = AppState::initialize_with_test_overrides(
            &ServerConfig {
                workspace_dir: dir.clone(),
                ..ServerConfig::default()
            },
            tracker.toolchain.clone(),
            2,
            1,
        )
        .expect("init state");

        let app = crate::routes::build_router(state.clone());
        let boundary = "----SolarisBrandBatchBoundary";
        let clip_count = 6usize;
        let mut body = String::new();
        for i in 0..clip_count {
            body.push_str(&format!(
                "--{boundary}\r\n\
                 Content-Disposition: form-data; name=\"file\"; filename=\"ref_{i:02}.mp4\"\r\n\
                 Content-Type: video/mp4\r\n\r\n\
                 fake-brand-video-{i}\r\n"
            ));
        }
        body.push_str(&format!("--{boundary}--\r\n"));

        let res = app
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/brands/solaris-default/media")
                    .header(
                        header::CONTENT_TYPE,
                        format!("multipart/form-data; boundary={boundary}"),
                    )
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);

        let tracked_count = state.inner.background_tasks.lock().unwrap().len();
        assert!(
            tracked_count > 0,
            "brand upload analysis tasks must be registered in background_tasks"
        );

        state
            .wait_for_background_tasks(Duration::from_secs(10))
            .await;

        assert_eq!(tracker.analysis_total(), clip_count);
        assert!(
            tracker.analysis_peak() <= 2,
            "brand analysis peak {} exceeded analysis_semaphore limit 2",
            tracker.analysis_peak()
        );
        assert!(
            tracker.analysis_peak() >= 2,
            "expected brand analysis to utilize both permits (peak={})",
            tracker.analysis_peak()
        );
        assert_eq!(state.inner.analysis_semaphore.available_permits(), 2);

        let brands = state.inner.brands.read().await;
        let brand = brands.get("solaris-default").expect("default brand");
        let analyzed_count = brand
            .reference_media
            .iter()
            .filter(|m| m.intelligence.analyzed)
            .count();
        assert_eq!(analyzed_count, clip_count);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn shutdown_cancels_queued_project_and_brand_analysis_tasks_promptly() {
        use axum::http::Request as HttpRequest;
        use tower::ServiceExt;

        let dir = std::env::temp_dir().join(format!(
            "solaris_shutdown_cancel_analysis_{}",
            Uuid::new_v4()
        ));
        let tracker = FakeToolchainTracker::new(&dir, "0.18", "0.18");
        let state = AppState::initialize_with_test_overrides(
            &ServerConfig {
                workspace_dir: dir.clone(),
                ..ServerConfig::default()
            },
            tracker.toolchain.clone(),
            1,
            1,
        )
        .expect("init state");

        let project = Project::new_default("Shutdown Cancel", AspectPreset::Landscape16x9);
        let pid = project.id.clone();
        state
            .inner
            .projects
            .write()
            .await
            .insert(pid.clone(), ProjectEngine::new(project));

        let files_dir = dir.join("uploads").join("shutdown_videos");
        std::fs::create_dir_all(&files_dir).unwrap();
        let mut items = Vec::new();
        for i in 0..6 {
            let p = files_dir.join(format!("clip_{i:02}.mp4"));
            std::fs::write(&p, b"fake-mp4").unwrap();
            items.push(serde_json::json!({
                "path": p.to_string_lossy(),
                "role_hint": "b_roll"
            }));
        }

        let app = crate::routes::build_router(state.clone());
        let import_body = serde_json::to_string(&serde_json::json!({ "paths": items })).unwrap();
        let import_res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri(format!("/api/v1/projects/{pid}/media/import"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(import_body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(import_res.status(), StatusCode::OK);

        let boundary = "----SolarisShutdownBrandBoundary";
        let mut brand_body = String::new();
        for i in 0..4 {
            brand_body.push_str(&format!(
                "--{boundary}\r\n\
                 Content-Disposition: form-data; name=\"file\"; filename=\"brand_{i:02}.mp4\"\r\n\
                 Content-Type: video/mp4\r\n\r\n\
                 fake-brand-video-{i}\r\n"
            ));
        }
        brand_body.push_str(&format!("--{boundary}--\r\n"));
        let brand_res = app
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/brands/solaris-default/media")
                    .header(
                        header::CONTENT_TYPE,
                        format!("multipart/form-data; boundary={boundary}"),
                    )
                    .body(Body::from(brand_body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(brand_res.status(), StatusCode::OK);

        // Give the first task time to acquire the single analysis permit while 9 tasks queue
        tokio::time::sleep(Duration::from_millis(40)).await;

        let cancel_started = std::time::Instant::now();
        state.cancel_all_active_jobs().await;
        state
            .wait_for_background_tasks(Duration::from_secs(2))
            .await;
        let cancel_elapsed = cancel_started.elapsed();

        assert!(
            cancel_elapsed < Duration::from_millis(600),
            "queued analysis tasks should exit promptly on shutdown; took {cancel_elapsed:?}"
        );
        assert!(
            tracker.analysis_total() < 10,
            "queued project and brand tasks must not execute ffprobe after shutdown (ran {})",
            tracker.analysis_total()
        );
        assert_eq!(
            tracker.proxy_total(),
            0,
            "proxy stage must not start after shutdown"
        );
        assert!(
            state.inner.background_tasks.lock().unwrap().is_empty(),
            "all tracked background tasks must drain on shutdown"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn benchmark_bounded_vs_unbounded_import_concurrency_and_interactive_latency() {
        use axum::http::Request as HttpRequest;
        use tower::ServiceExt;

        async fn run_scenario(
            label: &str,
            analysis_limit: usize,
            proxy_limit: usize,
            clip_count: usize,
        ) -> (usize, usize, f64) {
            let dir =
                std::env::temp_dir().join(format!("solaris_bench_{label}_{}", Uuid::new_v4()));
            let tracker = FakeToolchainTracker::new(&dir, "0.08", "0.10");
            let state = AppState::initialize_with_test_overrides(
                &ServerConfig {
                    workspace_dir: dir.clone(),
                    ..ServerConfig::default()
                },
                tracker.toolchain.clone(),
                analysis_limit,
                proxy_limit,
            )
            .expect("init state");

            let project = Project::new_default(label, AspectPreset::Landscape16x9);
            let pid = project.id.clone();
            state
                .inner
                .projects
                .write()
                .await
                .insert(pid.clone(), ProjectEngine::new(project));

            let files_dir = dir.join("uploads").join("bench_clips");
            std::fs::create_dir_all(&files_dir).unwrap();
            let mut items = Vec::with_capacity(clip_count);
            for i in 0..clip_count {
                let p = files_dir.join(format!("clip_{i:02}.mp4"));
                std::fs::write(&p, b"fake-mp4").unwrap();
                items.push(serde_json::json!({
                    "path": p.to_string_lossy(),
                    "role_hint": "b_roll"
                }));
            }

            let app = crate::routes::build_router(state.clone());
            let body = serde_json::to_string(&serde_json::json!({ "paths": items })).unwrap();
            let res = app
                .clone()
                .oneshot(
                    HttpRequest::builder()
                        .method("POST")
                        .uri(format!("/api/v1/projects/{pid}/media/import"))
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(body))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(res.status(), StatusCode::OK);

            // Fire interactive GET requests while background import is actively running
            let mut latencies_ms = Vec::with_capacity(20);
            for _ in 0..20 {
                let t0 = std::time::Instant::now();
                let r = app
                    .clone()
                    .oneshot(
                        HttpRequest::builder()
                            .method("GET")
                            .uri(format!("/api/v1/projects/{pid}"))
                            .body(Body::empty())
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                assert_eq!(r.status(), StatusCode::OK);
                latencies_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
                tokio::time::sleep(Duration::from_millis(10)).await;
            }

            state
                .wait_for_background_tasks(Duration::from_secs(15))
                .await;

            latencies_ms.sort_by(|a, b| a.total_cmp(b));
            let p95_idx = ((latencies_ms.len() as f64) * 0.95).ceil() as usize;
            let p95_ms = latencies_ms[p95_idx.saturating_sub(1).min(latencies_ms.len() - 1)];

            let analysis_peak = tracker.analysis_peak();
            let proxy_peak = tracker.proxy_peak();
            assert_eq!(tracker.analysis_total(), clip_count);
            assert_eq!(tracker.proxy_total(), clip_count);

            let _ = std::fs::remove_dir_all(&dir);
            (analysis_peak, proxy_peak, p95_ms)
        }

        let (unbounded_analysis_peak, unbounded_proxy_peak, unbounded_p95) =
            run_scenario("unbounded", 16, 8, 10).await;
        let (bounded_analysis_peak, bounded_proxy_peak, bounded_p95) =
            run_scenario("bounded", 2, 1, 10).await;

        println!(
            "BENCH bulk import (10 clips): unbounded(analysis_peak={unbounded_analysis_peak}, proxy_peak={unbounded_proxy_peak}, interactive_p95={unbounded_p95:.2}ms) vs bounded(analysis_peak={bounded_analysis_peak}, proxy_peak={bounded_proxy_peak}, interactive_p95={bounded_p95:.2}ms)"
        );

        assert!(bounded_analysis_peak <= 2);
        assert!(bounded_proxy_peak <= 1);
        assert!(
            bounded_analysis_peak < unbounded_analysis_peak,
            "bounded analysis peak ({bounded_analysis_peak}) should be strictly lower than unbounded ({unbounded_analysis_peak})"
        );
        assert!(
            bounded_proxy_peak < unbounded_proxy_peak,
            "bounded proxy peak ({bounded_proxy_peak}) should be strictly lower than unbounded ({unbounded_proxy_peak})"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn bulk_import_coalesces_media_analysis_disk_flushes_and_persists_all_metadata() {
        use axum::http::Request as HttpRequest;
        use tower::ServiceExt;

        let dir = std::env::temp_dir().join(format!(
            "solaris_project_analysis_coalesce_{}",
            Uuid::new_v4()
        ));
        let tracker = FakeToolchainTracker::new(&dir, "0.02", "0.02");
        let state = AppState::initialize_with_test_overrides(
            &ServerConfig {
                workspace_dir: dir.clone(),
                ..ServerConfig::default()
            },
            tracker.toolchain.clone(),
            4,
            2,
        )
        .expect("init state");

        let project = Project::new_default("Coalesced Analysis", AspectPreset::Landscape16x9);
        let pid = project.id.clone();
        state
            .persist_project_locked(Arc::new(project.clone()))
            .await;
        state
            .inner
            .projects
            .write()
            .await
            .insert(pid.clone(), ProjectEngine::new(project));

        let files_dir = dir.join("uploads").join("coalesce_videos");
        std::fs::create_dir_all(&files_dir).unwrap();
        let clip_count = 8usize;
        let mut items = Vec::with_capacity(clip_count);
        for i in 0..clip_count {
            let p = files_dir.join(format!("clip_{i:02}.mp4"));
            std::fs::write(&p, b"fake-mp4-bytes").unwrap();
            items.push(serde_json::json!({
                "path": p.to_string_lossy(),
                "role_hint": "b_roll"
            }));
        }

        let flushes_before = state.project_disk_flushes();
        let mut rx = state.inner.events_tx.subscribe();
        let app = crate::routes::build_router(state.clone());
        let body = serde_json::to_string(&serde_json::json!({ "paths": items })).unwrap();
        let res = app
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri(format!("/api/v1/projects/{pid}/media/import"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);

        // Foreground import must remain synchronously durable (1 flush).
        let flushes_after_import = state.project_disk_flushes();
        assert_eq!(
            flushes_after_import - flushes_before,
            1,
            "initial import_media must perform exactly 1 synchronous disk flush"
        );

        // Wait for all 2*N = 16 fast-probe + proxy OpCommitted events.
        let mut total_intel_ops = 0usize;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        while total_intel_ops < clip_count * 2 {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            match tokio::time::timeout(remaining, rx.recv()).await {
                Ok(Ok(ev)) => {
                    let decoded = ev.decode_envelope().expect("decode event");
                    if let EngineEvent::OpCommitted {
                        command_kind,
                        delta,
                        ..
                    } = decoded.payload
                        && command_kind == "update_media_intelligence"
                        && delta.upserted_media.len() == 1
                    {
                        total_intel_ops += 1;
                    }
                }
                _ => break,
            }
        }
        assert_eq!(total_intel_ops, clip_count * 2);

        state.flush_project(&pid).await;
        let bg_flushes = state.project_disk_flushes() - flushes_after_import;
        assert!(
            bg_flushes >= 1 && bg_flushes < clip_count as u64,
            "expected coalesced background project flushes in 1..{clip_count} (baseline without coalescing = {}), got {bg_flushes}",
            clip_count * 2
        );

        // Reload from disk and verify all N assets have persisted intelligence and proxy paths.
        let reloaded =
            solaris_core_ir::load_project(&state.project_file_path(&pid)).expect("reload project");
        assert_eq!(reloaded.media_pool.len(), clip_count);
        for asset in &reloaded.media_pool {
            assert!(
                asset.intelligence.analyzed,
                "asset {} must have persisted fast analysis",
                asset.id
            );
            assert!(
                asset.intelligence.proxy_path.is_some(),
                "asset {} must have persisted proxy_path",
                asset.id
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn brand_upload_coalesces_analysis_disk_flushes_and_persists_all_intelligence() {
        use axum::http::Request as HttpRequest;
        use tower::ServiceExt;

        let dir = std::env::temp_dir().join(format!(
            "solaris_brand_analysis_coalesce_{}",
            Uuid::new_v4()
        ));
        let tracker = FakeToolchainTracker::new(&dir, "0.02", "0.02");
        let state = AppState::initialize_with_test_overrides(
            &ServerConfig {
                workspace_dir: dir.clone(),
                ..ServerConfig::default()
            },
            tracker.toolchain.clone(),
            4,
            2,
        )
        .expect("init state");

        let app = crate::routes::build_router(state.clone());
        let boundary = "----SolarisBrandCoalesceBoundary";
        let clip_count = 6usize;
        let mut body = String::new();
        for i in 0..clip_count {
            body.push_str(&format!(
                "--{boundary}\r\n\
                 Content-Disposition: form-data; name=\"file\"; filename=\"ref_{i:02}.mp4\"\r\n\
                 Content-Type: video/mp4\r\n\r\n\
                 fake-brand-video-{i}\r\n"
            ));
        }
        body.push_str(&format!("--{boundary}--\r\n"));

        let flushes_before = state.brand_disk_flushes();
        let res = app
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/brands/solaris-default/media")
                    .header(
                        header::CONTENT_TYPE,
                        format!("multipart/form-data; boundary={boundary}"),
                    )
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);

        // Foreground upload must perform exactly 1 synchronous flush.
        let flushes_after_upload = state.brand_disk_flushes();
        assert_eq!(
            flushes_after_upload - flushes_before,
            1,
            "initial upload_brand_media must perform exactly 1 synchronous disk flush"
        );

        // Wait for all 6 background brand analyses to finish in memory.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let analyzed = {
                let guard = state.inner.brands.read().await;
                guard.get("solaris-default").map_or(0, |b| {
                    b.reference_media
                        .iter()
                        .filter(|m| m.intelligence.analyzed)
                        .count()
                })
            };
            if analyzed == clip_count || tokio::time::Instant::now() >= deadline {
                assert_eq!(analyzed, clip_count, "all brand items must finish analysis");
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        state.flush_all_pending_brands().await;
        let bg_flushes = state.brand_disk_flushes() - flushes_after_upload;
        assert!(
            bg_flushes >= 1 && bg_flushes < clip_count as u64,
            "expected coalesced background brand flushes in 1..{clip_count} (baseline without coalescing = {clip_count}), got {bg_flushes}"
        );

        // Reload brand JSON from disk and verify all N reference items have persisted intelligence.
        let raw = std::fs::read_to_string(state.brand_file_path("solaris-default"))
            .expect("read persisted brand JSON");
        let reloaded: solaris_core_ir::BrandPlaybook =
            serde_json::from_str(&raw).expect("parse persisted brand JSON");
        assert_eq!(reloaded.reference_media.len(), clip_count);
        for item in &reloaded.reference_media {
            assert!(
                item.intelligence.analyzed,
                "brand reference {} must have persisted intelligence on disk",
                item.id
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn delete_project_cancels_pending_media_analysis_writes() {
        use axum::http::Request as HttpRequest;
        use tower::ServiceExt;

        let dir = std::env::temp_dir().join(format!(
            "solaris_delete_cancels_analysis_{}",
            Uuid::new_v4()
        ));
        let tracker = FakeToolchainTracker::new(&dir, "0.02", "0.02");
        let state = AppState::initialize_with_test_overrides(
            &ServerConfig {
                workspace_dir: dir.clone(),
                ..ServerConfig::default()
            },
            tracker.toolchain.clone(),
            4,
            2,
        )
        .expect("init state");

        let project = Project::new_default("Delete Pending Analysis", AspectPreset::Landscape16x9);
        let pid = project.id.clone();
        state
            .persist_project_locked(Arc::new(project.clone()))
            .await;
        state
            .inner
            .projects
            .write()
            .await
            .insert(pid.clone(), ProjectEngine::new(project));

        let files_dir = dir.join("uploads").join("delete_videos");
        std::fs::create_dir_all(&files_dir).unwrap();
        let mut items = Vec::new();
        for i in 0..4 {
            let p = files_dir.join(format!("clip_{i:02}.mp4"));
            std::fs::write(&p, b"fake-mp4-bytes").unwrap();
            items.push(serde_json::json!({
                "path": p.to_string_lossy(),
                "role_hint": "b_roll"
            }));
        }

        let mut rx = state.inner.events_tx.subscribe();
        let app = crate::routes::build_router(state.clone());
        let body = serde_json::to_string(&serde_json::json!({ "paths": items })).unwrap();
        let res = app
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri(format!("/api/v1/projects/{pid}/media/import"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);

        // Wait for at least one analysis OpCommitted event so a debounced save is pending.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let mut saw_analysis = false;
        while tokio::time::Instant::now() < deadline {
            if let Ok(Ok(ev)) = tokio::time::timeout(Duration::from_millis(500), rx.recv()).await
                && let Ok(decoded) = ev.decode_envelope()
                && let EngineEvent::OpCommitted { command_kind, .. } = decoded.payload
                && command_kind == "update_media_intelligence"
            {
                saw_analysis = true;
                break;
            }
        }
        assert!(
            saw_analysis,
            "expected at least one analysis update before delete"
        );

        // Delete the project while analysis saves are pending/in-flight.
        let del_res = app
            .oneshot(
                HttpRequest::builder()
                    .method("DELETE")
                    .uri(format!("/api/v1/projects/{pid}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(del_res.status(), StatusCode::NO_CONTENT);
        assert!(!state.project_file_path(&pid).exists());

        // Wait past debounce window and confirm deleted project file is never recreated.
        tokio::time::sleep(Duration::from_millis(350)).await;
        assert!(
            !state.project_file_path(&pid).exists(),
            "pending media analysis writes must not recreate deleted project file"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
