use std::path::PathBuf;

use axum::Json;
use axum::extract::{Path as AxumPath, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use chrono::Utc;
use serde::Deserialize;

use solaris_core_ir::{
    BrandPlaybook, BrandReferenceAsset, BrandReferenceKind, MediaIntelligenceManifest, MediaKind,
};
use solaris_media_engine::{ParsedCubeLut, parse_cube_file, probe_and_analyze_fast};

use crate::routes::media::{
    IngestedMediaBatch, MediaIngestionConfig, ingest_media_request, stream_file_with_range,
};
use crate::state::{AppState, map_storage_error, save_json_atomic_async, validate_safe_id};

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
    for item in &brand.reference_media {
        state
            .resolve_readable_path_async(item.path.clone())
            .await
            .map_err(map_storage_error)?;
        if let Some(proxy) = &item.intelligence.proxy_path
            && !proxy.trim().is_empty()
        {
            state
                .resolve_readable_path_async(proxy.clone())
                .await
                .map_err(map_storage_error)?;
        }
    }
    if let Some(lut) = &brand.default_lut
        && !lut.trim().is_empty()
    {
        state
            .resolve_readable_path_async(lut.clone())
            .await
            .map_err(map_storage_error)?;
    }
    Ok(())
}

pub async fn upsert_brand(
    State(state): State<AppState>,
    Json(mut brand): Json<BrandPlaybook>,
) -> Result<Json<BrandPlaybook>, (StatusCode, String)> {
    validate_safe_id(&brand.id)?;
    validate_brand_asset_paths(&state, &brand).await?;
    brand.updated_at = Utc::now();
    let path = state
        .inner
        .workspace_dir
        .join("brands")
        .join(format!("{}.json", brand.id));
    let _persist = state.inner.brand_persist_lock.lock().await;
    save_json_atomic_async(brand.clone(), path)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    state
        .inner
        .brands
        .write()
        .await
        .insert(brand.id.clone(), brand.clone());
    state.invalidate_brand_font_cache(&brand.id).await;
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

    let _persist = state.inner.brand_persist_lock.lock().await;
    {
        let guard = state.inner.brands.read().await;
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
    }

    let path = state
        .inner
        .workspace_dir
        .join("brands")
        .join(format!("{}.json", brand.id));
    save_json_atomic_async(brand.clone(), path)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    state
        .inner
        .brands
        .write()
        .await
        .insert(brand.id.clone(), brand.clone());
    state.invalidate_brand_font_cache(&brand.id).await;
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

    let updated_brand = {
        let _persist = state.inner.brand_persist_lock.lock().await;
        let mut next = {
            let guard = state.inner.brands.read().await;
            guard.get(&brand_id).cloned().ok_or_else(|| {
                (
                    StatusCode::NOT_FOUND,
                    format!("brand '{brand_id}' not found"),
                )
            })?
        };
        for (asset, _) in &added {
            if asset.kind == BrandReferenceKind::LutCube {
                next.default_lut = Some(asset.path.clone());
            }
            next.reference_media.push(asset.clone());
        }
        next.updated_at = Utc::now();
        let path = state
            .inner
            .workspace_dir
            .join("brands")
            .join(format!("{}.json", next.id));
        save_json_atomic_async(next.clone(), path)
            .await
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
        state
            .inner
            .brands
            .write()
            .await
            .insert(brand_id.clone(), next.clone());
        state.invalidate_brand_font_cache(&brand_id).await;
        upload_guard.commit();
        next
    };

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
                let _persist = state_bg.inner.brand_persist_lock.lock().await;
                if shutdown.is_cancelled() {
                    return;
                }
                let next_snapshot = {
                    let guard = state_bg.inner.brands.read().await;
                    guard.get(&b_id).cloned().and_then(|mut brand| {
                        let item = brand.reference_media.iter_mut().find(|r| r.id == a_id)?;
                        item.intelligence = intel;
                        brand.updated_at = Utc::now();
                        Some(brand)
                    })
                };
                if let Some(snapshot) = next_snapshot {
                    let json_path = state_bg
                        .inner
                        .workspace_dir
                        .join("brands")
                        .join(format!("{}.json", snapshot.id));
                    if save_json_atomic_async(snapshot.clone(), json_path)
                        .await
                        .is_ok()
                    {
                        state_bg.inner.brands.write().await.insert(b_id, snapshot);
                    }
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
    let _persist = state.inner.brand_persist_lock.lock().await;
    let mut next = {
        let guard = state.inner.brands.read().await;
        guard.get(&brand_id).cloned().ok_or_else(|| {
            (
                StatusCode::NOT_FOUND,
                format!("brand '{brand_id}' not found"),
            )
        })?
    };
    let mut changed_path: Option<String> = None;
    let mut new_kind: Option<BrandReferenceKind> = None;
    {
        let item = next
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
            next.default_lut = Some(p);
        } else if next.default_lut.as_deref() == Some(p.as_str()) {
            next.default_lut = next
                .reference_media
                .iter()
                .find(|r| r.kind == BrandReferenceKind::LutCube)
                .map(|r| r.path.clone());
        }
    }

    next.updated_at = Utc::now();
    let path = state
        .inner
        .workspace_dir
        .join("brands")
        .join(format!("{}.json", next.id));
    save_json_atomic_async(next.clone(), path)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    state
        .inner
        .brands
        .write()
        .await
        .insert(brand_id.clone(), next.clone());
    state.invalidate_brand_font_cache(&brand_id).await;
    Ok(Json(next))
}

pub async fn delete_brand_media(
    State(state): State<AppState>,
    AxumPath((brand_id, asset_id)): AxumPath<(String, String)>,
) -> Result<Json<BrandPlaybook>, (StatusCode, String)> {
    validate_safe_id(&brand_id)?;
    let (next_brand, removed) = {
        let _persist = state.inner.brand_persist_lock.lock().await;
        let mut next = {
            let guard = state.inner.brands.read().await;
            guard.get(&brand_id).cloned().ok_or_else(|| {
                (
                    StatusCode::NOT_FOUND,
                    format!("brand '{brand_id}' not found"),
                )
            })?
        };
        let Some(pos) = next.reference_media.iter().position(|r| r.id == asset_id) else {
            return Err((
                StatusCode::NOT_FOUND,
                format!("brand reference '{asset_id}' not found"),
            ));
        };
        let removed = next.reference_media.remove(pos);

        if next.default_lut.as_deref() == Some(removed.path.as_str()) {
            next.default_lut = next
                .reference_media
                .iter()
                .find(|r| r.kind == BrandReferenceKind::LutCube)
                .map(|r| r.path.clone());
        }

        next.updated_at = Utc::now();
        let path = state
            .inner
            .workspace_dir
            .join("brands")
            .join(format!("{}.json", next.id));
        save_json_atomic_async(next.clone(), path)
            .await
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
        state
            .inner
            .brands
            .write()
            .await
            .insert(brand_id.clone(), next.clone());
        state.invalidate_brand_font_cache(&brand_id).await;
        (next, removed)
    };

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

pub async fn get_brand_lut(
    State(state): State<AppState>,
    AxumPath(brand_id): AxumPath<String>,
) -> Result<Json<ParsedCubeLut>, (StatusCode, String)> {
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
    let safe_path = state
        .resolve_readable_path_async(lut_path)
        .await
        .map_err(map_storage_error)?;
    let parsed = tokio::task::spawn_blocking(move || parse_cube_file(&safe_path))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    Ok(Json(parsed))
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
