use std::path::{Path, PathBuf};
use std::sync::Arc;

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

use crate::state::{AppState, map_core_error, map_storage_error, validate_safe_id};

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

            let storage = state.inner.storage.clone();
            let rel_clone = rel_key.clone();
            let local_clone = saved_path.clone();
            let synced_path =
                tokio::task::spawn_blocking(move || storage.sync_file(&rel_clone, &local_clone))
                    .await
                    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
                    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

            items.push(IngestedMediaItem {
                id: item_id,
                name: safe_name,
                stored_path: synced_path,
                local_path: saved_path,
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

        for item in body.paths {
            let resolved = state
                .resolve_readable_path_async(item.path)
                .await
                .map_err(map_storage_error)?;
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
                intelligence: MediaIntelligenceManifest::default(),
            };
            (asset, item.local_path)
        })
        .collect();

    let added: Vec<MediaAsset> = pending_assets
        .iter()
        .map(|(asset, _)| asset.clone())
        .collect();
    let project_with_lock = {
        let mut guard = state.inner.projects.write().await;
        let engine = guard
            .get_mut(&id)
            .ok_or_else(|| (StatusCode::NOT_FOUND, format!("project '{id}' not found")))?;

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
            let (_, event) = engine
                .apply(cmd, CommandMeta::default())
                .map_err(map_core_error)?;
            state.emit(event);
        }
        upload_guard.commit();
        (!pending_assets.is_empty())
            .then(|| (engine.project_arc(), state.project_persist_lock(&id)))
    };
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
    let project_uploads_dir = state.inner.workspace_dir.join("uploads").join(project_id);
    if let Ok(canon_project_uploads) = tokio::fs::canonicalize(&project_uploads_dir).await {
        let candidate_opt = if !asset.path.starts_with("s3://") {
            tokio::fs::canonicalize(&asset.path).await.ok()
        } else {
            let expected_local = project_uploads_dir.join(format!("{}_{}", asset.id, asset.name));
            tokio::fs::canonicalize(&expected_local).await.ok()
        };
        if let Some(canon_file) = candidate_opt
            && canon_file.starts_with(&canon_project_uploads)
            && !is_canonical_path_referenced_by_any_project(state, &canon_file).await
        {
            let _ = tokio::fs::remove_file(canon_file).await;
        }
    }

    let project_proxies_dir = state.inner.workspace_dir.join("proxies").join(project_id);
    let proxy_file = project_proxies_dir.join(format!("{}.mp4", asset.id));
    if let Ok(canon_project_proxies) = tokio::fs::canonicalize(&project_proxies_dir).await
        && let Ok(canon_proxy) = tokio::fs::canonicalize(&proxy_file).await
        && canon_proxy.starts_with(&canon_project_proxies)
        && !is_canonical_path_referenced_by_any_project(state, &canon_proxy).await
    {
        let _ = tokio::fs::remove_file(canon_proxy).await;
    }
}

async fn is_canonical_path_referenced_by_any_project(
    state: &AppState,
    canon_target: &Path,
) -> bool {
    let candidate_paths: Vec<String> = {
        let guard = state.inner.projects.read().await;
        let mut paths = Vec::new();
        for engine in guard.values() {
            for m in &engine.project().media_pool {
                if !m.path.is_empty() && !m.path.starts_with("s3://") {
                    paths.push(m.path.clone());
                }
                if let Some(proxy) = &m.intelligence.proxy_path
                    && !proxy.is_empty()
                    && !proxy.starts_with("s3://")
                {
                    paths.push(proxy.clone());
                }
            }
        }
        paths
    };
    for p in candidate_paths {
        if let Ok(canon) = tokio::fs::canonicalize(&p).await
            && canon == canon_target
        {
            return true;
        }
    }
    false
}

pub async fn delete_media(
    State(state): State<AppState>,
    AxumPath((id, media_id)): AxumPath<(String, String)>,
) -> Result<Json<Arc<Project>>, (StatusCode, String)> {
    validate_safe_id(&id)?;
    validate_safe_id(&media_id)?;

    let (project, persist_lock, removed_asset, defer_file_cleanup) = {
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
        state.emit(event);
        (project, persist_lock, existing, defer)
    };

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

    let (result, project_snapshot, persist_lock) = {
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
        state.emit(event);
        (res, snapshot, persist_lock)
    };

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

        let fast_handle = tokio::task::spawn_blocking(move || {
            probe_and_analyze_fast(&toolchain, &path_fast, kind)
        });
        let fast_intel = tokio::select! {
            res = fast_handle => res.unwrap_or_default(),
            _ = shutdown.cancelled() => return,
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
                    merged.transcript = existing.transcript;
                }
                if merged.proxy_path.is_none() && existing.proxy_path.is_some() {
                    merged.proxy_path = existing.proxy_path;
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
                    state_runner.emit(op_event);
                    Some((project, persist_lock))
                } else {
                    None
                }
            } else {
                None
            }
        };
        if let Some((project, persist_lock)) = snap1 {
            state_runner
                .persist_project_with_lock(persist_lock, project)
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
            let proxy_handle = tokio::task::spawn_blocking(move || {
                generate_proxy_with_encoders(&toolchain2, &path, &proxy_path, 720, &encoders)
                    .is_ok()
            });
            let ok = tokio::select! {
                res = proxy_handle => res.unwrap_or(false),
                _ = shutdown.cancelled() => return,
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
                            .map(|m| m.intelligence.clone())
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
                            state_runner.emit(op_event);
                            Some((project, persist_lock))
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                };
                if let Some((project, persist_lock)) = snap2 {
                    state_runner
                        .persist_project_with_lock(persist_lock, project)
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
            intelligence: MediaIntelligenceManifest::default(),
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
            intelligence: MediaIntelligenceManifest::default(),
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
            intelligence: MediaIntelligenceManifest::default(),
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
            intelligence: MediaIntelligenceManifest::default(),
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
            intelligence: MediaIntelligenceManifest::default(),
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
}
