use std::path::PathBuf;
use std::sync::Arc;

use axum::Json;
use axum::body::Body;
use axum::extract::{Path as AxumPath, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::Response;
use chrono::Utc;
use serde::Deserialize;

use solaris_core_ir::{
    BrandPlaybook, BrandReferenceAsset, BrandReferenceKind, MediaIntelligenceManifest, MediaKind,
};
use solaris_media_engine::probe_and_analyze_fast;

use crate::routes::media::{
    IngestedMediaBatch, MediaIngestionConfig, ingest_media_request, stream_file_with_range,
};
use crate::state::{AppState, map_storage_error, validate_safe_id};

pub async fn list_brands(State(state): State<AppState>) -> Json<Vec<BrandPlaybook>> {
    let guard = state.inner.brands.read().await;
    let mut list: Vec<BrandPlaybook> = guard.values().cloned().collect();
    list.sort_by(|a, b| {
        let a_def = a.id == "solaris-default";
        let b_def = b.id == "solaris-default";
        b_def
            .cmp(&a_def)
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.id.cmp(&b.id))
    });
    Json(list)
}

async fn validate_brand_asset_paths(
    state: &AppState,
    brand: &BrandPlaybook,
) -> Result<(), (StatusCode, String)> {
    let mut paths = Vec::new();
    for item in &brand.reference_media {
        paths.push(item.path.clone());
        if let Some(proxy) = &item.intelligence.proxy_path
            && !proxy.trim().is_empty()
        {
            paths.push(proxy.clone());
        }
    }
    if let Some(lut) = &brand.default_lut
        && !lut.trim().is_empty()
    {
        paths.push(lut.clone());
    }
    state
        .validate_readable_paths_async(paths)
        .await
        .map_err(map_storage_error)
}

fn recompute_default_lut_if_matches(brand: &mut BrandPlaybook, path: &str) {
    if brand.default_lut.as_deref() == Some(path) {
        brand.default_lut = brand
            .reference_media
            .iter()
            .find(|r| r.kind == BrandReferenceKind::LutCube)
            .map(|r| r.path.clone());
    }
}

pub async fn upsert_brand(
    State(state): State<AppState>,
    Json(mut brand): Json<BrandPlaybook>,
) -> Result<Json<BrandPlaybook>, (StatusCode, String)> {
    validate_safe_id(&brand.id)?;
    validate_brand_asset_paths(&state, &brand).await?;
    brand.updated_at = Utc::now();
    let (snapshot, persist_lock, revision) = {
        let mut guard = state.inner.brands.write().await;
        guard.insert(brand.id.clone(), brand.clone());
        let revision = state.next_brand_revision(&brand.id);
        let persist_lock = state.brand_persist_lock(&brand.id);
        (Arc::new(brand.clone()), persist_lock, revision)
    };
    state
        .persist_brand_with_lock(persist_lock, snapshot, revision)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    state.invalidate_brand_font_cache(&brand.id).await;
    state.invalidate_brand_lut_cache(&brand.id).await;
    Ok(Json(brand))
}

pub async fn update_brand(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(mut brand): Json<BrandPlaybook>,
) -> Result<Json<BrandPlaybook>, (StatusCode, String)> {
    validate_safe_id(&id)?;
    validate_brand_asset_paths(&state, &brand).await?;
    brand.id = id.clone();
    brand.updated_at = Utc::now();

    let (snapshot, persist_lock, revision) = {
        let mut guard = state.inner.brands.write().await;
        if let Some(existing) = guard.get(&id) {
            // Preserve server-side background analysis on reference_media items
            for item in &mut brand.reference_media {
                if !item.intelligence.analyzed
                    && let Some(prev) = existing.reference_media.iter().find(|r| r.id == item.id)
                    && prev.intelligence.analyzed
                {
                    item.intelligence = prev.intelligence.clone();
                }
            }
        }
        guard.insert(id.clone(), brand.clone());
        let revision = state.next_brand_revision(&id);
        let persist_lock = state.brand_persist_lock(&id);
        (Arc::new(brand.clone()), persist_lock, revision)
    };

    state
        .persist_brand_with_lock(persist_lock, snapshot, revision)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    state.invalidate_brand_font_cache(&id).await;
    state.invalidate_brand_lut_cache(&id).await;
    Ok(Json(brand))
}

pub async fn upload_brand_media(
    State(state): State<AppState>,
    AxumPath(brand_id): AxumPath<String>,
    req: Request,
) -> Result<Json<BrandPlaybook>, (StatusCode, String)> {
    validate_safe_id(&brand_id)?;
    {
        let guard = state.inner.brands.read().await;
        if !guard.contains_key(&brand_id) {
            return Err((
                StatusCode::NOT_FOUND,
                format!("brand '{brand_id}' not found"),
            ));
        }
    }

    let IngestedMediaBatch {
        items,
        metadata: notes,
        mut upload_guard,
    } = ingest_media_request(
        &state,
        req,
        MediaIngestionConfig {
            storage_key_prefix: format!("brands_media/{brand_id}"),
            metadata_field: "notes",
            default_json_filename: "reference",
        },
    )
    .await?;

    let asset_notes = notes.unwrap_or_default();
    let added: Vec<(BrandReferenceAsset, PathBuf)> = items
        .into_iter()
        .map(|item| {
            let kind = infer_brand_reference_kind(&item.name);
            let asset = BrandReferenceAsset {
                id: item.id,
                name: item.name,
                kind,
                path: item.stored_path,
                notes: asset_notes.clone(),
                added_at: Utc::now(),
                intelligence: MediaIntelligenceManifest::default(),
            };
            (asset, item.local_path)
        })
        .collect();

    let (updated_brand, snapshot, persist_lock, revision) = {
        let mut guard = state.inner.brands.write().await;
        let brand = guard.get_mut(&brand_id).ok_or_else(|| {
            (
                StatusCode::NOT_FOUND,
                format!("brand '{brand_id}' not found"),
            )
        })?;
        for (asset, _) in &added {
            if asset.kind == BrandReferenceKind::LutCube {
                brand.default_lut = Some(asset.path.clone());
            }
            brand.reference_media.push(asset.clone());
        }
        brand.updated_at = Utc::now();
        let revision = state.next_brand_revision(&brand_id);
        let persist_lock = state.brand_persist_lock(&brand_id);
        let next = brand.clone();
        let snapshot = Arc::new(next.clone());
        (next, snapshot, persist_lock, revision)
    };
    state
        .persist_brand_with_lock(persist_lock, snapshot, revision)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    state.invalidate_brand_font_cache(&brand_id).await;
    state.invalidate_brand_lut_cache(&brand_id).await;
    upload_guard.commit();

    for (asset, path) in added {
        let media_kind = match asset.kind {
            BrandReferenceKind::ReferenceVideo => Some(MediaKind::Video),
            BrandReferenceKind::AudioIdentity => Some(MediaKind::Audio),
            _ => None,
        };
        if let Some(mk) = media_kind {
            let state_bg = state.clone();
            let b_id = brand_id.clone();
            let a_id = asset.id.clone();
            state.spawn_background_task(async move {
                let shutdown = state_bg.inner.shutdown.clone();
                if shutdown.is_cancelled() {
                    return;
                }
                let intel = {
                    let _analysis_permit = tokio::select! {
                        biased;
                        _ = shutdown.cancelled() => return,
                        res = state_bg.inner.analysis_semaphore.clone().acquire_owned() => match res {
                            Ok(permit) => permit,
                            Err(_) => return,
                        },
                    };
                    if shutdown.is_cancelled() {
                        return;
                    }
                    let toolchain = state_bg.inner.toolchain.clone();
                    let fast_handle = tokio::task::spawn_blocking(move || {
                        probe_and_analyze_fast(&toolchain, &path, mk)
                    });
                    tokio::select! {
                        res = fast_handle => res.unwrap_or_default(),
                        _ = shutdown.cancelled() => return,
                    }
                };
                if shutdown.is_cancelled() {
                    return;
                }
                let next_snapshot = {
                    let mut guard = state_bg.inner.brands.write().await;
                    guard.get_mut(&b_id).and_then(|brand| {
                        let item = brand.reference_media.iter_mut().find(|r| r.id == a_id)?;
                        item.intelligence = intel;
                        brand.updated_at = Utc::now();
                        let revision = state_bg.next_brand_revision(&b_id);
                        let persist_lock = state_bg.brand_persist_lock(&b_id);
                        Some((Arc::new(brand.clone()), persist_lock, revision))
                    })
                };
                if let Some((snapshot, persist_lock, revision)) = next_snapshot {
                    state_bg
                        .enqueue_brand_persist(persist_lock, snapshot, revision)
                        .await;
                }
            });
        }
    }

    Ok(Json(updated_brand))
}

#[derive(Deserialize)]
pub struct UpdateBrandMediaRequest {
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub kind: Option<BrandReferenceKind>,
}

pub async fn update_brand_media(
    State(state): State<AppState>,
    AxumPath((brand_id, asset_id)): AxumPath<(String, String)>,
    Json(req): Json<UpdateBrandMediaRequest>,
) -> Result<Json<BrandPlaybook>, (StatusCode, String)> {
    validate_safe_id(&brand_id)?;
    let (next, snapshot, persist_lock, revision) = {
        let mut guard = state.inner.brands.write().await;
        let brand = guard.get_mut(&brand_id).ok_or_else(|| {
            (
                StatusCode::NOT_FOUND,
                format!("brand '{brand_id}' not found"),
            )
        })?;
        let mut changed_path: Option<String> = None;
        let mut new_kind: Option<BrandReferenceKind> = None;
        {
            let item = brand
                .reference_media
                .iter_mut()
                .find(|r| r.id == asset_id)
                .ok_or_else(|| {
                    (
                        StatusCode::NOT_FOUND,
                        format!("brand reference '{asset_id}' not found"),
                    )
                })?;
            if let Some(notes) = req.notes {
                item.notes = notes;
            }
            if let Some(kind) = req.kind {
                item.kind = kind;
                changed_path = Some(item.path.clone());
                new_kind = Some(kind);
            }
        }

        // Keep brand.default_lut synchronized when a reference's kind switches to/from LutCube
        if let (Some(p), Some(k)) = (changed_path, new_kind) {
            if k == BrandReferenceKind::LutCube {
                brand.default_lut = Some(p);
            } else {
                recompute_default_lut_if_matches(brand, &p);
            }
        }

        brand.updated_at = Utc::now();
        let revision = state.next_brand_revision(&brand_id);
        let persist_lock = state.brand_persist_lock(&brand_id);
        let next = brand.clone();
        let snapshot = Arc::new(next.clone());
        (next, snapshot, persist_lock, revision)
    };
    state
        .persist_brand_with_lock(persist_lock, snapshot, revision)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    state.invalidate_brand_font_cache(&brand_id).await;
    state.invalidate_brand_lut_cache(&brand_id).await;
    Ok(Json(next))
}

pub async fn delete_brand_media(
    State(state): State<AppState>,
    AxumPath((brand_id, asset_id)): AxumPath<(String, String)>,
) -> Result<Json<BrandPlaybook>, (StatusCode, String)> {
    validate_safe_id(&brand_id)?;
    let (next_brand, removed, snapshot, persist_lock, revision) = {
        let mut guard = state.inner.brands.write().await;
        let brand = guard.get_mut(&brand_id).ok_or_else(|| {
            (
                StatusCode::NOT_FOUND,
                format!("brand '{brand_id}' not found"),
            )
        })?;
        let Some(pos) = brand.reference_media.iter().position(|r| r.id == asset_id) else {
            return Err((
                StatusCode::NOT_FOUND,
                format!("brand reference '{asset_id}' not found"),
            ));
        };
        let removed = brand.reference_media.remove(pos);

        recompute_default_lut_if_matches(brand, &removed.path);

        brand.updated_at = Utc::now();
        let revision = state.next_brand_revision(&brand_id);
        let persist_lock = state.brand_persist_lock(&brand_id);
        let next = brand.clone();
        let snapshot = Arc::new(next.clone());
        (next, removed, snapshot, persist_lock, revision)
    };
    state
        .persist_brand_with_lock(persist_lock, snapshot, revision)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    state.invalidate_brand_font_cache(&brand_id).await;
    state.invalidate_brand_lut_cache(&brand_id).await;

    // Scope local file deletion strictly to this brand's own brands_media/{brand_id}/ directory
    // (works cleanly for both LocalFsStorage paths and S3 cached/uploaded files)
    let brand_dir = state
        .inner
        .workspace_dir
        .join("brands_media")
        .join(&brand_id);
    if let Ok(canon_brand_dir) = tokio::fs::canonicalize(&brand_dir).await {
        if !removed.path.starts_with("s3://") {
            if let Ok(canon_file) = tokio::fs::canonicalize(&removed.path).await
                && canon_file.starts_with(&canon_brand_dir)
            {
                let _ = tokio::fs::remove_file(canon_file).await;
            }
        } else {
            // Also clean up any matching local upload copy under brands_media/{brand_id}/
            let expected_local = brand_dir.join(format!("{}_{}", removed.id, removed.name));
            if let Ok(canon_file) = tokio::fs::canonicalize(&expected_local).await
                && canon_file.starts_with(&canon_brand_dir)
            {
                let _ = tokio::fs::remove_file(canon_file).await;
            }
        }
    }

    Ok(Json(next_brand))
}

pub async fn stream_brand_media(
    State(state): State<AppState>,
    AxumPath((brand_id, asset_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, (StatusCode, String)> {
    validate_safe_id(&brand_id)?;
    let path_str = {
        let guard = state.inner.brands.read().await;
        let brand = guard.get(&brand_id).ok_or_else(|| {
            (
                StatusCode::NOT_FOUND,
                format!("brand '{brand_id}' not found"),
            )
        })?;
        let item = brand
            .reference_media
            .iter()
            .find(|r| r.id == asset_id)
            .ok_or_else(|| {
                (
                    StatusCode::NOT_FOUND,
                    format!("brand reference '{asset_id}' not found"),
                )
            })?;
        item.path.clone()
    };
    let safe_path = state
        .resolve_readable_path_async(path_str)
        .await
        .map_err(map_storage_error)?;
    stream_file_with_range(safe_path, headers, None).await
}

fn if_none_match_matches(headers: &HeaderMap, etag: &str) -> bool {
    let target = etag.strip_prefix("W/").unwrap_or(etag);
    for value in headers.get_all(header::IF_NONE_MATCH) {
        let Ok(raw) = value.to_str() else {
            continue;
        };
        for candidate in raw.split(',') {
            let candidate = candidate.trim();
            if candidate == "*" {
                return true;
            }
            let normalized = candidate.strip_prefix("W/").unwrap_or(candidate);
            if normalized == target {
                return true;
            }
        }
    }
    false
}

pub async fn get_brand_lut(
    State(state): State<AppState>,
    AxumPath(brand_id): AxumPath<String>,
    headers: HeaderMap,
) -> Result<Response, (StatusCode, String)> {
    validate_safe_id(&brand_id)?;
    let lut_path = {
        let guard = state.inner.brands.read().await;
        let brand = guard.get(&brand_id).ok_or_else(|| {
            (
                StatusCode::NOT_FOUND,
                format!("brand '{brand_id}' not found"),
            )
        })?;
        brand.default_lut.clone().ok_or_else(|| {
            (
                StatusCode::NOT_FOUND,
                "no default_lut configured for this brand".to_string(),
            )
        })?
    };
    let (json_bytes, etag) = state.load_brand_lut_cached(&brand_id, &lut_path).await?;
    if if_none_match_matches(&headers, &etag) {
        return Response::builder()
            .status(StatusCode::NOT_MODIFIED)
            .header(header::ETAG, etag)
            .header(header::CACHE_CONTROL, "private, no-cache")
            .body(Body::empty())
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()));
    }
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ETAG, etag)
        .header(header::CACHE_CONTROL, "private, no-cache")
        .body(Body::from(json_bytes))
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

fn infer_brand_reference_kind(name: &str) -> BrandReferenceKind {
    let ext = name.rsplit('.').next().unwrap_or("").to_lowercase();
    match ext.as_str() {
        "mp4" | "mov" | "webm" | "mkv" | "m4v" => BrandReferenceKind::ReferenceVideo,
        "cube" => BrandReferenceKind::LutCube,
        "woff2" | "woff" | "ttf" | "otf" => BrandReferenceKind::Font,
        "wav" | "mp3" | "aac" | "m4a" | "ogg" | "flac" => BrandReferenceKind::AudioIdentity,
        "svg" => BrandReferenceKind::Logo,
        "png" | "jpg" | "jpeg" | "webp" | "avif" => {
            if name.to_lowercase().contains("logo") {
                BrandReferenceKind::Logo
            } else {
                BrandReferenceKind::StyleFrame
            }
        }
        _ => BrandReferenceKind::Document,
    }
}
