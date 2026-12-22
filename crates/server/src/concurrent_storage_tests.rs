use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use chrono::Utc;
use solaris_agent_runtime::{AgentError, SolarisBackend};
use solaris_core_ir::{
    AspectPreset, BrandPlaybook, BrandReferenceAsset, BrandReferenceKind, MediaAsset,
    MediaIntelligenceManifest, Project, ProjectEngine,
};
use solaris_media_engine::{AssetStorage, LocalFsStorage, MediaError};
use tower::ServiceExt;
use uuid::Uuid;

use crate::routes::build_router;
use crate::state::{
    AppState, DEFAULT_BATCH_RESOLVE_CONCURRENCY, DEFAULT_BATCH_SYNC_CONCURRENCY, ServerConfig,
};

struct LatencyMockStorage {
    backend: &'static str,
    local: LocalFsStorage,
    sync_delay: Duration,
    resolve_delay: Duration,
    sync_in_flight: AtomicUsize,
    sync_peak: AtomicUsize,
    sync_calls: AtomicUsize,
    resolve_in_flight: AtomicUsize,
    resolve_peak: AtomicUsize,
    resolve_calls: AtomicUsize,
    fail_sync_if_contains: Option<String>,
    verify_file_exists_after_sleep: bool,
    raced_missing_file: AtomicBool,
}

impl LatencyMockStorage {
    fn new_s3(workspace_root: &Path, sync_delay: Duration, resolve_delay: Duration) -> Self {
        Self {
            backend: "s3",
            local: LocalFsStorage::new(workspace_root, false),
            sync_delay,
            resolve_delay,
            sync_in_flight: AtomicUsize::new(0),
            sync_peak: AtomicUsize::new(0),
            sync_calls: AtomicUsize::new(0),
            resolve_in_flight: AtomicUsize::new(0),
            resolve_peak: AtomicUsize::new(0),
            resolve_calls: AtomicUsize::new(0),
            fail_sync_if_contains: None,
            verify_file_exists_after_sleep: false,
            raced_missing_file: AtomicBool::new(false),
        }
    }

    fn new_local_fs(workspace_root: &Path, sync_delay: Duration, resolve_delay: Duration) -> Self {
        Self {
            backend: "local_fs",
            ..Self::new_s3(workspace_root, sync_delay, resolve_delay)
        }
    }

    fn reset_counters(&self) {
        self.sync_in_flight.store(0, Ordering::SeqCst);
        self.sync_peak.store(0, Ordering::SeqCst);
        self.sync_calls.store(0, Ordering::SeqCst);
        self.resolve_in_flight.store(0, Ordering::SeqCst);
        self.resolve_peak.store(0, Ordering::SeqCst);
        self.resolve_calls.store(0, Ordering::SeqCst);
        self.raced_missing_file.store(false, Ordering::SeqCst);
    }
}

fn record_peak(counter: &AtomicUsize, peak: &AtomicUsize) -> usize {
    let active = counter.fetch_add(1, Ordering::SeqCst) + 1;
    peak.fetch_max(active, Ordering::SeqCst);
    active
}

impl AssetStorage for LatencyMockStorage {
    fn backend_kind(&self) -> &'static str {
        self.backend
    }

    fn resolve_readable_path(&self, raw_path: &str) -> Result<PathBuf, MediaError> {
        record_peak(&self.resolve_in_flight, &self.resolve_peak);
        self.resolve_calls.fetch_add(1, Ordering::SeqCst);
        std::thread::sleep(self.resolve_delay);
        let mapped = raw_path
            .strip_prefix("s3://mock-bucket/")
            .unwrap_or(raw_path);
        let res = self.local.resolve_readable_path(mapped);
        self.resolve_in_flight.fetch_sub(1, Ordering::SeqCst);
        res
    }

    fn save_bytes(&self, relative_key: &str, bytes: &[u8]) -> Result<PathBuf, MediaError> {
        self.local.save_bytes(relative_key, bytes)
    }

    fn sync_file(&self, relative_key: &str, local_path: &Path) -> Result<String, MediaError> {
        record_peak(&self.sync_in_flight, &self.sync_peak);
        self.sync_calls.fetch_add(1, Ordering::SeqCst);

        if let Some(ref needle) = self.fail_sync_if_contains
            && relative_key.contains(needle.as_str())
        {
            std::thread::sleep(Duration::from_millis(10));
            self.sync_in_flight.fetch_sub(1, Ordering::SeqCst);
            return Err(MediaError::StorageError(format!(
                "injected S3 sync failure for {relative_key}"
            )));
        }

        std::thread::sleep(self.sync_delay);
        if self.verify_file_exists_after_sleep && !local_path.exists() {
            self.raced_missing_file.store(true, Ordering::SeqCst);
        }
        self.sync_in_flight.fetch_sub(1, Ordering::SeqCst);

        if self.backend == "local_fs" {
            Ok(local_path.to_string_lossy().to_string())
        } else {
            Ok(format!("s3://mock-bucket/{relative_key}"))
        }
    }
}

fn build_multipart_body(boundary: &str, files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut body = Vec::new();
    for (filename, content) in files {
        body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        body.extend_from_slice(
            format!(
                "Content-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\n\
                 Content-Type: application/octet-stream\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(content);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    body
}

fn temp_workspace(prefix: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("{prefix}_{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("create temp workspace");
    dir
}

#[tokio::test]
async fn multipart_project_and_brand_uploads_sync_concurrently_and_preserve_order() {
    let dir = temp_workspace("solaris_concurrent_multipart");
    let delay = Duration::from_millis(50);
    let storage = Arc::new(LatencyMockStorage::new_s3(&dir, delay, delay));
    let state = AppState::initialize_with_test_storage(
        &ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        },
        storage.clone(),
    )
    .expect("init state");

    // Baseline sequential measurement: 6 * 50ms >= 300ms.
    let baseline_file = dir.join("baseline.txt");
    std::fs::write(&baseline_file, b"baseline").expect("write baseline");
    let seq_start = Instant::now();
    for i in 0..6 {
        storage
            .sync_file(&format!("baseline/{i}.txt"), &baseline_file)
            .expect("baseline sync");
    }
    let seq_elapsed = seq_start.elapsed();
    assert!(
        seq_elapsed >= Duration::from_millis(300),
        "expected sequential baseline >= 300ms, got {seq_elapsed:?}"
    );
    storage.reset_counters();

    // Register a project.
    let project = Project::new_default("Concurrent Upload Test", AspectPreset::Landscape16x9);
    let pid = project.id.clone();
    state
        .inner
        .projects
        .write()
        .await
        .insert(pid.clone(), ProjectEngine::new(project));

    let app = build_router(state.clone());

    let files: Vec<(&str, &[u8])> = vec![
        ("clip_0.txt", b"payload-0"),
        ("clip_1.txt", b"payload-1"),
        ("clip_2.txt", b"payload-2"),
        ("clip_3.txt", b"payload-3"),
        ("clip_4.txt", b"payload-4"),
        ("clip_5.txt", b"payload-5"),
    ];
    let boundary = "solaris-test-boundary";
    let body = build_multipart_body(boundary, &files);

    let start = Instant::now();
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/projects/{pid}/media/import"))
                .header(
                    header::CONTENT_TYPE,
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(Body::from(body))
                .expect("build request"),
        )
        .await
        .expect("multipart upload response");
    let elapsed = start.elapsed();

    assert_eq!(resp.status(), StatusCode::OK);
    assert!(
        elapsed < Duration::from_millis(120),
        "expected concurrent project multipart upload < 120ms, got {elapsed:?} (sequential baseline {seq_elapsed:?})"
    );
    let peak = storage.sync_peak.load(Ordering::SeqCst);
    assert!(
        peak > 1 && peak <= DEFAULT_BATCH_SYNC_CONCURRENCY,
        "expected 1 < sync_peak <= {DEFAULT_BATCH_SYNC_CONCURRENCY}, got {peak}"
    );
    assert_eq!(storage.sync_calls.load(Ordering::SeqCst), 6);

    let body_bytes = to_bytes(resp.into_body(), usize::MAX)
        .await
        .expect("read body");
    let assets: Vec<MediaAsset> = serde_json::from_slice(&body_bytes).expect("parse assets");
    let names: Vec<&str> = assets.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(
        names,
        vec![
            "clip_0.txt",
            "clip_1.txt",
            "clip_2.txt",
            "clip_3.txt",
            "clip_4.txt",
            "clip_5.txt",
        ]
    );
    for asset in &assets {
        assert!(
            asset
                .path
                .starts_with(&format!("s3://mock-bucket/uploads/{pid}/")),
            "expected s3 synced path, got {}",
            asset.path
        );
    }

    // Now test POST /api/v1/brands/{id}/media with 6 files.
    storage.reset_counters();
    let brand_files: Vec<(&str, &[u8])> = vec![
        ("ref_0.txt", b"b0"),
        ("ref_1.txt", b"b1"),
        ("ref_2.txt", b"b2"),
        ("ref_3.txt", b"b3"),
        ("ref_4.txt", b"b4"),
        ("ref_5.txt", b"b5"),
    ];
    let brand_body = build_multipart_body(boundary, &brand_files);

    let start = Instant::now();
    let brand_resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/brands/solaris-default/media")
                .header(
                    header::CONTENT_TYPE,
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(Body::from(brand_body))
                .expect("build brand request"),
        )
        .await
        .expect("brand multipart upload response");
    let brand_elapsed = start.elapsed();

    assert_eq!(brand_resp.status(), StatusCode::OK);
    assert!(
        brand_elapsed < Duration::from_millis(120),
        "expected concurrent brand multipart upload < 120ms, got {brand_elapsed:?}"
    );
    let brand_peak = storage.sync_peak.load(Ordering::SeqCst);
    assert!(
        brand_peak > 1 && brand_peak <= DEFAULT_BATCH_SYNC_CONCURRENCY,
        "expected 1 < brand sync_peak <= {DEFAULT_BATCH_SYNC_CONCURRENCY}, got {brand_peak}"
    );

    let brand_bytes = to_bytes(brand_resp.into_body(), usize::MAX)
        .await
        .expect("read brand body");
    let brand: BrandPlaybook = serde_json::from_slice(&brand_bytes).expect("parse brand");
    let uploaded_names: Vec<&str> = brand
        .reference_media
        .iter()
        .rev()
        .take(6)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .map(|r| r.name.as_str())
        .collect();
    assert_eq!(
        uploaded_names,
        vec![
            "ref_0.txt",
            "ref_1.txt",
            "ref_2.txt",
            "ref_3.txt",
            "ref_4.txt",
            "ref_5.txt",
        ]
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn json_media_import_resolves_concurrently_deduplicates_and_preserves_order() {
    let dir = temp_workspace("solaris_concurrent_json_import");
    let delay = Duration::from_millis(50);
    let storage = Arc::new(LatencyMockStorage::new_s3(&dir, delay, delay));
    let state = AppState::initialize_with_test_storage(
        &ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        },
        storage.clone(),
    )
    .expect("init state");

    let project = Project::new_default("Concurrent JSON Import", AspectPreset::Landscape16x9);
    let pid = project.id.clone();
    state
        .inner
        .projects
        .write()
        .await
        .insert(pid.clone(), ProjectEngine::new(project));

    let media_dir = dir.join("uploads").join(&pid);
    std::fs::create_dir_all(&media_dir).expect("mkdir");
    for i in 0..6 {
        std::fs::write(media_dir.join(format!("item_{i}.txt")), b"content").expect("write file");
    }

    let app = build_router(state.clone());

    // 6 unique paths + 2 duplicates (8 items total).
    let payload = serde_json::json!({
        "paths": [
            { "path": format!("s3://mock-bucket/uploads/{pid}/item_0.txt"), "role_hint": "a_roll" },
            { "path": format!("s3://mock-bucket/uploads/{pid}/item_1.txt"), "role_hint": "b_roll" },
            { "path": format!("s3://mock-bucket/uploads/{pid}/item_2.txt") },
            { "path": format!("s3://mock-bucket/uploads/{pid}/item_3.txt") },
            { "path": format!("s3://mock-bucket/uploads/{pid}/item_4.txt") },
            { "path": format!("s3://mock-bucket/uploads/{pid}/item_5.txt") },
            { "path": format!("s3://mock-bucket/uploads/{pid}/item_1.txt"), "role_hint": "dup_1" },
            { "path": format!("s3://mock-bucket/uploads/{pid}/item_0.txt"), "role_hint": "dup_0" }
        ]
    });

    let start = Instant::now();
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/projects/{pid}/media/import"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(payload.to_string()))
                .expect("build json request"),
        )
        .await
        .expect("json import response");
    let elapsed = start.elapsed();

    assert_eq!(resp.status(), StatusCode::OK);
    assert!(
        elapsed < Duration::from_millis(120),
        "expected concurrent JSON import < 120ms, got {elapsed:?}"
    );
    let peak = storage.resolve_peak.load(Ordering::SeqCst);
    assert!(
        peak > 1 && peak <= DEFAULT_BATCH_RESOLVE_CONCURRENCY,
        "expected 1 < resolve_peak <= {DEFAULT_BATCH_RESOLVE_CONCURRENCY}, got {peak}"
    );
    assert_eq!(
        storage.resolve_calls.load(Ordering::SeqCst),
        6,
        "duplicate paths must only resolve once"
    );

    let bytes = to_bytes(resp.into_body(), usize::MAX)
        .await
        .expect("read body");
    let assets: Vec<MediaAsset> = serde_json::from_slice(&bytes).expect("parse assets");
    let names: Vec<&str> = assets.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(
        names,
        vec![
            "item_0.txt",
            "item_1.txt",
            "item_2.txt",
            "item_3.txt",
            "item_4.txt",
            "item_5.txt",
            "item_1.txt",
            "item_0.txt",
        ]
    );
    assert_eq!(assets[6].role_hint, "dup_1");
    assert_eq!(assets[7].role_hint, "dup_0");

    // Verify error parity: first failing path in input order is returned.
    let err_payload = serde_json::json!({
        "paths": [
            { "path": format!("s3://mock-bucket/uploads/{pid}/item_0.txt") },
            { "path": format!("s3://mock-bucket/uploads/{pid}/missing_first.txt") },
            { "path": format!("s3://mock-bucket/uploads/{pid}/missing_second.txt") }
        ]
    });
    let err_resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/projects/{pid}/media/import"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(err_payload.to_string()))
                .expect("build error request"),
        )
        .await
        .expect("error response");
    assert!(err_resp.status().is_client_error());
    let err_body = String::from_utf8(
        to_bytes(err_resp.into_body(), usize::MAX)
            .await
            .expect("read err body")
            .to_vec(),
    )
    .expect("utf8 err");
    assert!(
        err_body.contains("missing_first.txt"),
        "expected first failing path in error message, got: {err_body}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn backend_import_media_paths_resolves_concurrently_and_preserves_order() {
    let dir = temp_workspace("solaris_concurrent_backend_import");
    let delay = Duration::from_millis(50);
    let storage = Arc::new(LatencyMockStorage::new_s3(&dir, delay, delay));
    let state = AppState::initialize_with_test_storage(
        &ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        },
        storage.clone(),
    )
    .expect("init state");

    let project = Project::new_default("Backend Import Test", AspectPreset::Landscape16x9);
    let pid = project.id.clone();
    state
        .inner
        .projects
        .write()
        .await
        .insert(pid.clone(), ProjectEngine::new(project));

    let media_dir = dir.join("uploads").join(&pid);
    std::fs::create_dir_all(&media_dir).expect("mkdir");
    for i in 0..6 {
        std::fs::write(media_dir.join(format!("agent_{i}.txt")), b"data").expect("write");
    }

    let paths = vec![
        (
            format!("s3://mock-bucket/uploads/{pid}/agent_0.txt"),
            Some("r0".to_string()),
        ),
        (
            format!("s3://mock-bucket/uploads/{pid}/agent_1.txt"),
            Some("r1".to_string()),
        ),
        (format!("s3://mock-bucket/uploads/{pid}/agent_2.txt"), None),
        (format!("s3://mock-bucket/uploads/{pid}/agent_3.txt"), None),
        (format!("s3://mock-bucket/uploads/{pid}/agent_4.txt"), None),
        (format!("s3://mock-bucket/uploads/{pid}/agent_5.txt"), None),
        (
            format!("s3://mock-bucket/uploads/{pid}/agent_2.txt"),
            Some("dup".to_string()),
        ),
    ];

    let start = Instant::now();
    let assets = SolarisBackend::import_media_paths(&state, &pid, paths)
        .await
        .expect("import_media_paths succeeded");
    let elapsed = start.elapsed();

    assert!(
        elapsed < Duration::from_millis(120),
        "expected concurrent import_media_paths < 120ms, got {elapsed:?}"
    );
    let peak = storage.resolve_peak.load(Ordering::SeqCst);
    assert!(
        peak > 1 && peak <= DEFAULT_BATCH_RESOLVE_CONCURRENCY,
        "expected 1 < resolve_peak <= {DEFAULT_BATCH_RESOLVE_CONCURRENCY}, got {peak}"
    );
    assert_eq!(storage.resolve_calls.load(Ordering::SeqCst), 6);

    let names: Vec<&str> = assets.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(
        names,
        vec![
            "agent_0.txt",
            "agent_1.txt",
            "agent_2.txt",
            "agent_3.txt",
            "agent_4.txt",
            "agent_5.txt",
            "agent_2.txt",
        ]
    );
    assert_eq!(assets[6].role_hint, "dup");

    // Verify error maps to AgentError::ToolError.
    let err = SolarisBackend::import_media_paths(
        &state,
        &pid,
        vec![(
            format!("s3://mock-bucket/uploads/{pid}/nonexistent.txt"),
            None,
        )],
    )
    .await
    .expect_err("expected ToolError");
    assert!(
        matches!(err, AgentError::ToolError(_)),
        "expected AgentError::ToolError, got {err:?}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn brand_fonts_cache_miss_resolves_concurrently_and_preserves_order() {
    let dir = temp_workspace("solaris_concurrent_brand_fonts");
    let delay = Duration::from_millis(50);
    let storage = Arc::new(LatencyMockStorage::new_s3(&dir, delay, delay));
    let state = AppState::initialize_with_test_storage(
        &ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        },
        storage.clone(),
    )
    .expect("init state");

    let fonts_dir = dir.join("brands_media").join("brand-concurrent");
    std::fs::create_dir_all(&fonts_dir).expect("mkdir fonts");
    let mut reference_media = Vec::new();
    for i in 0..6 {
        let filename = format!("Font{i}.ttf");
        std::fs::write(fonts_dir.join(&filename), format!("font-bytes-{i}")).expect("write font");
        reference_media.push(BrandReferenceAsset {
            id: format!("font-{i}"),
            name: filename.clone(),
            kind: BrandReferenceKind::Font,
            path: format!("s3://mock-bucket/brands_media/brand-concurrent/{filename}"),
            notes: String::new(),
            added_at: Utc::now(),
            intelligence: MediaIntelligenceManifest::default(),
        });
    }
    // Add an unresolved font (must be skipped) and a duplicate font ref (must resolve once).
    reference_media.push(BrandReferenceAsset {
        id: "font-missing".to_string(),
        name: "MissingFont.ttf".to_string(),
        kind: BrandReferenceKind::Font,
        path: "s3://mock-bucket/brands_media/brand-concurrent/MissingFont.ttf".to_string(),
        notes: String::new(),
        added_at: Utc::now(),
        intelligence: MediaIntelligenceManifest::default(),
    });
    reference_media.push(BrandReferenceAsset {
        id: "font-dup".to_string(),
        name: "Font1Alias.ttf".to_string(),
        kind: BrandReferenceKind::Font,
        path: "s3://mock-bucket/brands_media/brand-concurrent/Font1.ttf".to_string(),
        notes: String::new(),
        added_at: Utc::now(),
        intelligence: MediaIntelligenceManifest::default(),
    });

    let mut brand = BrandPlaybook::solaris_default();
    brand.id = "brand-concurrent".to_string();
    brand.reference_media = reference_media;
    state
        .inner
        .brands
        .write()
        .await
        .insert(brand.id.clone(), brand);

    let start = Instant::now();
    let loaded = state.load_brand_fonts_cached("brand-concurrent").await;
    let elapsed = start.elapsed();

    assert!(
        elapsed < Duration::from_millis(120),
        "expected concurrent brand font load < 120ms, got {elapsed:?}"
    );
    let peak = storage.resolve_peak.load(Ordering::SeqCst);
    assert!(
        peak > 1 && peak <= DEFAULT_BATCH_RESOLVE_CONCURRENCY,
        "expected 1 < resolve_peak <= {DEFAULT_BATCH_RESOLVE_CONCURRENCY}, got {peak}"
    );
    assert_eq!(
        storage.resolve_calls.load(Ordering::SeqCst),
        7,
        "6 unique valid + 1 unique missing font should be resolved once each"
    );

    let families: Vec<&str> = loaded.iter().map(|f| f.family.as_str()).collect();
    assert_eq!(
        families,
        vec![
            "Font0",
            "Font1",
            "Font2",
            "Font3",
            "Font4",
            "Font5",
            "Font1Alias",
        ]
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn sync_files_concurrent_enforces_cap_and_failure_cleans_up_without_race() {
    let dir = temp_workspace("solaris_concurrent_sync_cap_and_fail");
    let delay = Duration::from_millis(40);
    let storage = Arc::new(LatencyMockStorage::new_s3(&dir, delay, delay));
    let state = AppState::initialize_with_test_storage(
        &ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        },
        storage.clone(),
    )
    .expect("init state");

    // 1. Verify explicit concurrency cap (8 files, cap 3 => 1 < peak <= 3, exact order).
    let mut inputs = Vec::new();
    for i in 0..8 {
        let p = dir.join(format!("cap_{i}.txt"));
        std::fs::write(&p, b"x").expect("write");
        inputs.push((format!("uploads/cap_{i}.txt"), p));
    }
    let synced = state
        .sync_files_concurrent(inputs, 3)
        .await
        .expect("sync with cap 3");
    let peak = storage.sync_peak.load(Ordering::SeqCst);
    assert!(
        peak > 1 && peak <= 3,
        "expected 1 < sync_peak <= 3, got {peak}"
    );
    for (i, path) in synced.iter().enumerate() {
        assert_eq!(path, &format!("s3://mock-bucket/uploads/cap_{i}.txt"));
    }

    // 2. Verify failing S3 sync waits for in-flight blocking syncs before UploadedFilesGuard drops.
    let fail_dir = temp_workspace("solaris_concurrent_sync_fail");
    let mut fail_storage = LatencyMockStorage::new_s3(
        &fail_dir,
        Duration::from_millis(60),
        Duration::from_millis(10),
    );
    fail_storage.fail_sync_if_contains = Some("fail_me.txt".to_string());
    fail_storage.verify_file_exists_after_sleep = true;
    let fail_storage = Arc::new(fail_storage);

    let fail_state = AppState::initialize_with_test_storage(
        &ServerConfig {
            workspace_dir: fail_dir.clone(),
            ..ServerConfig::default()
        },
        fail_storage.clone(),
    )
    .expect("init fail state");

    let project = Project::new_default("Sync Fail Cleanup", AspectPreset::Landscape16x9);
    let pid = project.id.clone();
    fail_state
        .inner
        .projects
        .write()
        .await
        .insert(pid.clone(), ProjectEngine::new(project));

    let app = build_router(fail_state.clone());
    let boundary = "fail-boundary";
    let files: Vec<(&str, &[u8])> = vec![
        ("ok_0.txt", b"0"),
        ("ok_1.txt", b"1"),
        ("fail_me.txt", b"boom"),
        ("ok_3.txt", b"3"),
        ("ok_4.txt", b"4"),
        ("ok_5.txt", b"5"),
    ];
    let body = build_multipart_body(boundary, &files);

    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/projects/{pid}/media/import"))
                .header(
                    header::CONTENT_TYPE,
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(Body::from(body))
                .expect("build fail request"),
        )
        .await
        .expect("fail response");

    assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert!(
        !fail_storage.raced_missing_file.load(Ordering::SeqCst),
        "UploadedFilesGuard must not delete staged files while an in-flight sync_file is still running"
    );

    let upload_dir = fail_dir.join("uploads").join(&pid);
    let remaining: Vec<_> = std::fs::read_dir(&upload_dir)
        .map(|entries| entries.flatten().collect())
        .unwrap_or_default();
    assert!(
        remaining.is_empty(),
        "expected UploadedFilesGuard to remove all staged files, found: {remaining:?}"
    );

    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&fail_dir);
}

#[tokio::test]
async fn local_fs_fast_path_skips_concurrent_pool_and_enforces_confinement() {
    let dir = temp_workspace("solaris_local_fs_fast_path");
    let delay = Duration::from_millis(5);
    let local_mock = Arc::new(LatencyMockStorage::new_local_fs(&dir, delay, delay));
    let state = AppState::initialize_with_test_storage(
        &ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        },
        local_mock.clone(),
    )
    .expect("init local_fs mock state");

    let mut sync_inputs = Vec::new();
    let mut resolve_inputs = Vec::new();
    for i in 0..4 {
        let rel = format!("uploads/local_{i}.txt");
        let full = dir.join(&rel);
        std::fs::create_dir_all(full.parent().expect("parent")).expect("mkdir");
        std::fs::write(&full, b"local").expect("write");
        sync_inputs.push((rel.clone(), full));
        resolve_inputs.push(rel);
    }

    let synced = state
        .sync_files_concurrent(sync_inputs, DEFAULT_BATCH_SYNC_CONCURRENCY)
        .await
        .expect("local_fs sync");
    assert_eq!(synced.len(), 4);
    assert_eq!(
        local_mock.sync_peak.load(Ordering::SeqCst),
        1,
        "local_fs sync_files_concurrent must take sequential fast path without spawning concurrent tasks"
    );

    let resolved = state
        .resolve_readable_paths_concurrent(resolve_inputs, DEFAULT_BATCH_RESOLVE_CONCURRENCY)
        .await;
    assert_eq!(resolved.len(), 4);
    assert_eq!(
        local_mock.resolve_peak.load(Ordering::SeqCst),
        1,
        "local_fs resolve_readable_paths_concurrent must take sequential fast path"
    );

    // Real LocalFsStorage: verify traversal rejection on JSON import when confined.
    let real_state = AppState::initialize(&ServerConfig {
        workspace_dir: dir.clone(),
        allow_external_media_reads: false,
        ..ServerConfig::default()
    })
    .expect("init real local state");
    let project = Project::new_default("Local Confinement", AspectPreset::Landscape16x9);
    let pid = project.id.clone();
    real_state
        .inner
        .projects
        .write()
        .await
        .insert(pid.clone(), ProjectEngine::new(project));

    let app = build_router(real_state);
    let traversal_payload = serde_json::json!({
        "paths": [{ "path": "../../../etc/passwd" }]
    });
    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v1/projects/{pid}/media/import"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(traversal_payload.to_string()))
                .expect("build traversal request"),
        )
        .await
        .expect("traversal response");
    assert!(
        resp.status().is_client_error(),
        "expected traversal to be rejected, got {}",
        resp.status()
    );

    let _ = std::fs::remove_dir_all(&dir);
}
