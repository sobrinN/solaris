use std::collections::HashMap;
use std::fs;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use chrono::Utc;
use solaris_agent_runtime::{AgentError, SolarisBackend};
use solaris_core_ir::{
    AspectPreset, AudioSettings, Clip, ClipKind, ColorGrade, ExportFormat, ExportQuality,
    ExportRequest, ExportState, MediaAsset, MediaIntelligenceManifest, MediaKind, Project,
    ProjectEngine, Transform2D,
};
use solaris_media_engine::S3StorageConfig;
use solaris_server::routes::exports::enqueue_export_job;
use solaris_server::state::DEFAULT_BATCH_RESOLVE_CONCURRENCY;
use solaris_server::{AppState, ServerConfig};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use uuid::Uuid;

struct MockS3Server {
    addr: SocketAddr,
    get_counts: Arc<Mutex<HashMap<String, usize>>>,
    task: tokio::task::JoinHandle<()>,
}

impl MockS3Server {
    async fn start(objects: HashMap<String, Vec<u8>>, get_delay: Duration) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock s3");
        let addr = listener.local_addr().expect("local addr");
        let store = Arc::new(objects);
        let get_counts: Arc<Mutex<HashMap<String, usize>>> = Arc::new(Mutex::new(HashMap::new()));
        let store_bg = Arc::clone(&store);
        let counts_bg = Arc::clone(&get_counts);

        let task = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let store_conn = Arc::clone(&store_bg);
                let counts_conn = Arc::clone(&counts_bg);
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 2048];
                    loop {
                        let n = sock.read(&mut tmp).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                            break;
                        }
                    }
                    let head = String::from_utf8_lossy(&buf);
                    let req_line = head.lines().next().unwrap_or("");
                    let mut parts = req_line.split_whitespace();
                    let method = parts.next().unwrap_or("");
                    let path = parts.next().unwrap_or("").to_string();

                    if method == "GET" {
                        *counts_conn.lock().unwrap().entry(path.clone()).or_insert(0) += 1;
                        if !get_delay.is_zero() {
                            tokio::time::sleep(get_delay).await;
                        }
                        if let Some(bytes) = store_conn.get(&path) {
                            let hdr = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                bytes.len()
                            );
                            let _ = sock.write_all(hdr.as_bytes()).await;
                            let _ = sock.write_all(bytes).await;
                        } else {
                            let _ = sock
                                .write_all(
                                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                )
                                .await;
                        }
                    } else {
                        let _ = sock
                            .write_all(
                                b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                            )
                            .await;
                    }
                    let _ = sock.shutdown().await;
                });
            }
        });

        Self {
            addr,
            get_counts,
            task,
        }
    }

    fn s3_config(&self) -> S3StorageConfig {
        S3StorageConfig {
            bucket: "solaris-media".to_string(),
            region: "us-east-1".to_string(),
            endpoint: Some(format!("http://{}", self.addr)),
            access_key_id: "AKIAIOSFODNN7EXAMPLE".to_string(),
            secret_access_key: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".to_string(),
            session_token: None,
            key_prefix: "studio".to_string(),
            force_path_style: true,
            timeout_secs: 30,
            multipart_concurrency: 4,
        }
    }

    fn total_gets(&self) -> usize {
        self.get_counts.lock().unwrap().values().sum()
    }

    fn get_count_for(&self, http_path: &str) -> usize {
        *self.get_counts.lock().unwrap().get(http_path).unwrap_or(&0)
    }

    fn reset_counts(&self) {
        self.get_counts.lock().unwrap().clear();
    }
}

impl Drop for MockS3Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn make_media_asset(idx: usize, path: String) -> MediaAsset {
    MediaAsset {
        id: format!("media-{idx}"),
        name: format!("clip_{idx}.mp4"),
        kind: MediaKind::Video,
        role_hint: "a_roll".to_string(),
        path,
        added_at: Utc::now(),
        intelligence: std::sync::Arc::new(MediaIntelligenceManifest {
            analyzed: true,
            duration_sec: 2.0,
            width: Some(1280),
            height: Some(720),
            fps: Some(30.0),
            codec: Some("h264".to_string()),
            ..Default::default()
        }),
    }
}

fn make_media_clip(idx: usize, start_sec: f64) -> Clip {
    Clip {
        id: format!("clip-{idx}"),
        label: format!("Clip {idx}"),
        start_sec,
        duration_sec: 1.0,
        source_in_sec: 0.0,
        transform: Transform2D::default(),
        audio: AudioSettings::default(),
        payload: ClipKind::Media {
            media_id: format!("media-{idx}"),
            ken_burns: false,
        },
        transition_in: None,
        playback_rate: None,
        speed_ramp: None,
    }
}

fn make_grade_clip(idx: usize, start_sec: f64, lut_uri: &str) -> Clip {
    Clip {
        id: format!("grade-{idx}"),
        label: format!("Grade {idx}"),
        start_sec,
        duration_sec: 1.0,
        source_in_sec: 0.0,
        transform: Transform2D::default(),
        audio: AudioSettings::default(),
        payload: ClipKind::Grade {
            grade: ColorGrade {
                lut_path: Some(lut_uri.to_string()),
                ..Default::default()
            },
        },
        transition_in: None,
        playback_rate: None,
        speed_ramp: None,
    }
}

fn seed_s3_objects(count: usize) -> HashMap<String, Vec<u8>> {
    let mut objects = HashMap::new();
    for i in 0..count {
        objects.insert(
            format!("/solaris-media/studio/uploads/p1/clip_{i}.mp4"),
            format!("mock-media-payload-{i}").into_bytes(),
        );
    }
    objects.insert(
        "/solaris-media/studio/luts/shared.cube".to_string(),
        b"TITLE \"Shared\"\nLUT_3D_SIZE 2\n".to_vec(),
    );
    objects.insert(
        "/solaris-media/studio/luts/default.cube".to_string(),
        b"TITLE \"Default\"\nLUT_3D_SIZE 2\n".to_vec(),
    );
    objects
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn resolve_readable_paths_concurrent_is_parallel_and_deduplicates_s3_gets() {
    let mock = MockS3Server::start(seed_s3_objects(8), Duration::from_millis(80)).await;

    // 1) Sequential baseline using resolve_readable_path_async on 8 distinct uncached assets
    let seq_dir = std::env::temp_dir().join(format!("solaris_s3_seq_{}", Uuid::new_v4()));
    let seq_state = AppState::initialize(&ServerConfig {
        workspace_dir: seq_dir.clone(),
        s3_config: Some(mock.s3_config()),
        ..ServerConfig::default()
    })
    .expect("init seq state");

    let uris: Vec<String> = (0..8)
        .map(|i| format!("s3://solaris-media/studio/uploads/p1/clip_{i}.mp4"))
        .collect();
    let seq_start = Instant::now();
    for uri in &uris {
        seq_state
            .resolve_readable_path_async(uri.clone())
            .await
            .expect("seq resolve");
    }
    let seq_elapsed = seq_start.elapsed();
    assert!(
        seq_elapsed >= Duration::from_millis(600),
        "expected sequential 8x80ms baseline >= 600ms, got {:?}",
        seq_elapsed
    );
    assert_eq!(mock.total_gets(), 8);

    // 2) Parallel batch resolution with repeated shared LUT path
    mock.reset_counts();
    let par_dir = std::env::temp_dir().join(format!("solaris_s3_par_{}", Uuid::new_v4()));
    let par_state = AppState::initialize(&ServerConfig {
        workspace_dir: par_dir.clone(),
        s3_config: Some(mock.s3_config()),
        ..ServerConfig::default()
    })
    .expect("init par state");

    let mut batch_inputs = uris.clone();
    let shared_lut = "s3://solaris-media/studio/luts/shared.cube".to_string();
    for _ in 0..4 {
        batch_inputs.push(shared_lut.clone());
    }

    let par_start = Instant::now();
    let resolved = par_state
        .resolve_readable_paths_concurrent(batch_inputs, DEFAULT_BATCH_RESOLVE_CONCURRENCY)
        .await;
    let par_elapsed = par_start.elapsed();

    println!(
        "[s3-bench] resolve_readable_paths_concurrent (8 assets + 4x repeated LUT, 80ms/GET): sequential={:.1}ms, parallel={:.1}ms, speedup={:.2}x",
        seq_elapsed.as_secs_f64() * 1000.0,
        par_elapsed.as_secs_f64() * 1000.0,
        seq_elapsed.as_secs_f64() / par_elapsed.as_secs_f64()
    );

    assert_eq!(resolved.len(), 9);
    for uri in &uris {
        let path = resolved
            .get(uri)
            .expect("missing uri")
            .as_ref()
            .expect("uri should resolve");
        assert!(path.exists());
    }
    assert!(
        resolved
            .get(&shared_lut)
            .unwrap()
            .as_ref()
            .unwrap()
            .exists()
    );
    assert_eq!(
        mock.total_gets(),
        9,
        "repeated LUT must be deduplicated to 1 GET per unique key"
    );
    assert_eq!(
        mock.get_count_for("/solaris-media/studio/luts/shared.cube"),
        1
    );
    assert!(
        par_elapsed < Duration::from_millis(350),
        "expected parallel batch resolution < 350ms, got {:?}",
        par_elapsed
    );

    // 3) LocalFsStorage fast path deduplicates and resolves directly
    let local_dir = std::env::temp_dir().join(format!("solaris_local_batch_{}", Uuid::new_v4()));
    let local_state = AppState::initialize(&ServerConfig {
        workspace_dir: local_dir.clone(),
        ..ServerConfig::default()
    })
    .expect("init local state");
    let local_file = local_dir.join("uploads/local_a.mp4");
    fs::create_dir_all(local_file.parent().unwrap()).unwrap();
    fs::write(&local_file, b"local-bytes").unwrap();
    let local_str = local_file.to_string_lossy().to_string();

    assert!(
        local_state
            .resolve_readable_paths_concurrent(Vec::<String>::new(), 6)
            .await
            .is_empty()
    );
    let local_res = local_state
        .resolve_readable_paths_concurrent(vec![local_str.clone(), local_str.clone()], 6)
        .await;
    assert_eq!(local_res.len(), 1);
    assert!(local_res.get(&local_str).unwrap().is_ok());

    let _ = fs::remove_dir_all(&seq_dir);
    let _ = fs::remove_dir_all(&par_dir);
    let _ = fs::remove_dir_all(&local_dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn enqueue_export_job_resolves_s3_assets_in_parallel_deduplicates_luts_and_preserves_errors()
{
    let mock = MockS3Server::start(seed_s3_objects(8), Duration::from_millis(80)).await;
    let dir = std::env::temp_dir().join(format!("solaris_export_s3_{}", Uuid::new_v4()));
    let state = AppState::initialize(&ServerConfig {
        workspace_dir: dir.clone(),
        s3_config: Some(mock.s3_config()),
        ..ServerConfig::default()
    })
    .expect("init state");

    let shared_lut = "s3://solaris-media/studio/luts/shared.cube";
    let default_lut = "s3://solaris-media/studio/luts/default.cube";

    let mut project = Project::new_default("s3_export_parallel", AspectPreset::Landscape16x9);
    for i in 0..8 {
        project.media_pool.push(make_media_asset(
            i,
            format!("s3://solaris-media/studio/uploads/p1/clip_{i}.mp4"),
        ));
    }
    let v1 = std::sync::Arc::make_mut(
        project
            .tracks
            .iter_mut()
            .find(|t| t.id == "v1")
            .expect("v1 track"),
    );
    for i in 0..8 {
        v1.clips.push(make_media_clip(i, i as f64));
    }
    let fx = std::sync::Arc::make_mut(
        project
            .tracks
            .iter_mut()
            .find(|t| t.id == "fx")
            .expect("fx track"),
    );
    for i in 0..4 {
        fx.clips.push(make_grade_clip(i, i as f64, shared_lut));
    }
    project.active_grade.lut_path = Some(default_lut.to_string());

    let pid = project.id.clone();
    {
        let mut guard = state.inner.projects.write().await;
        guard.insert(pid.clone(), ProjectEngine::new(project));
    }

    let req = ExportRequest {
        format: ExportFormat::Mp4,
        quality: ExportQuality::Standard,
        target_lufs: -14.0,
        output_name: Some("parallel_export".to_string()),
    };

    let start = Instant::now();
    let status = enqueue_export_job(&state, &pid, req.clone())
        .await
        .expect("enqueue_export_job must succeed");
    let elapsed = start.elapsed();

    println!(
        "[s3-bench] enqueue_export_job (8 uncached assets + 4x repeated clip LUT + 1 default LUT, 80ms/GET): {:.1}ms (total GETs={})",
        elapsed.as_secs_f64() * 1000.0,
        mock.total_gets()
    );

    assert_eq!(status.state, ExportState::Queued);
    assert_eq!(
        mock.total_gets(),
        10,
        "expected 8 media + 1 deduplicated clip LUT + 1 default LUT = 10 GETs"
    );
    assert_eq!(
        mock.get_count_for("/solaris-media/studio/luts/shared.cube"),
        1,
        "repeated clip LUT must only be fetched once"
    );
    assert!(
        elapsed < Duration::from_millis(350),
        "expected parallel enqueue_export_job < 350ms, got {:?}",
        elapsed
    );

    state.cancel_all_active_jobs().await;

    // Verify empty referenced asset.path returns BAD_REQUEST BEFORE any S3 GET
    mock.reset_counts();
    let mut bad_project = Project::new_default("s3_export_empty_path", AspectPreset::Landscape16x9);
    bad_project.media_pool.push(make_media_asset(
        0,
        "s3://solaris-media/studio/uploads/p1/clip_0.mp4".to_string(),
    ));
    bad_project
        .media_pool
        .push(make_media_asset(1, "   ".to_string()));
    let v1_bad = std::sync::Arc::make_mut(
        bad_project
            .tracks
            .iter_mut()
            .find(|t| t.id == "v1")
            .expect("v1 track"),
    );
    v1_bad.clips.push(make_media_clip(0, 0.0));
    v1_bad.clips.push(make_media_clip(1, 1.0));
    let bad_pid = bad_project.id.clone();
    {
        let mut guard = state.inner.projects.write().await;
        guard.insert(bad_pid.clone(), ProjectEngine::new(bad_project));
    }

    let err = enqueue_export_job(&state, &bad_pid, req)
        .await
        .expect_err("empty asset path must return BAD_REQUEST");
    assert_eq!(err.0, StatusCode::BAD_REQUEST);
    assert!(err.1.contains("has no readable file path"));
    assert_eq!(
        mock.total_gets(),
        0,
        "empty referenced asset.path must fail before any S3 network call"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn capture_preview_frames_pre_resolves_s3_assets_in_parallel_and_isolates_errors() {
    let mock = MockS3Server::start(seed_s3_objects(8), Duration::from_millis(80)).await;
    let dir = std::env::temp_dir().join(format!("solaris_preview_s3_{}", Uuid::new_v4()));
    let state = AppState::initialize(&ServerConfig {
        workspace_dir: dir.clone(),
        s3_config: Some(mock.s3_config()),
        ..ServerConfig::default()
    })
    .expect("init state");

    let shared_lut = "s3://solaris-media/studio/luts/shared.cube";
    let mut project = Project::new_default("s3_preview_parallel", AspectPreset::Landscape16x9);
    for i in 0..8 {
        project.media_pool.push(make_media_asset(
            i,
            format!("s3://solaris-media/studio/uploads/p1/clip_{i}.mp4"),
        ));
    }
    let v1 = std::sync::Arc::make_mut(
        project
            .tracks
            .iter_mut()
            .find(|t| t.id == "v1")
            .expect("v1 track"),
    );
    for i in 0..8 {
        v1.clips.push(make_media_clip(i, i as f64));
    }
    project.active_grade.lut_path = Some(shared_lut.to_string());

    let pid = project.id.clone();
    {
        let mut guard = state.inner.projects.write().await;
        guard.insert(pid.clone(), ProjectEngine::new(project));
    }

    let timestamps: Vec<f64> = (0..8).map(|i| i as f64 + 0.5).collect();
    let start = Instant::now();
    let results = state
        .capture_preview_frames(&pid, timestamps)
        .await
        .expect("capture_preview_frames batch call must succeed");
    let elapsed = start.elapsed();

    println!(
        "[s3-bench] capture_preview_frames (8 uncached clips + shared LUT, 80ms/GET): {:.1}ms (total GETs={})",
        elapsed.as_secs_f64() * 1000.0,
        mock.total_gets()
    );

    assert_eq!(results.len(), 8);
    assert_eq!(
        mock.total_gets(),
        9,
        "expected 8 distinct media GETs + 1 deduplicated shared LUT GET"
    );
    assert_eq!(
        mock.get_count_for("/solaris-media/studio/luts/shared.cube"),
        1
    );
    assert!(
        elapsed < Duration::from_millis(350),
        "expected parallel capture_preview_frames < 350ms, got {:?}",
        elapsed
    );

    // Per-frame error isolation: 1 valid media + 1 missing media + missing LUT
    mock.reset_counts();
    let mut iso_project = Project::new_default("s3_preview_isolation", AspectPreset::Landscape16x9);
    iso_project.media_pool.push(make_media_asset(
        0,
        "s3://solaris-media/studio/uploads/p1/clip_0.mp4".to_string(),
    ));
    iso_project.media_pool.push(make_media_asset(
        1,
        "s3://solaris-media/studio/uploads/p1/missing_clip.mp4".to_string(),
    ));
    let v1_iso = std::sync::Arc::make_mut(
        iso_project
            .tracks
            .iter_mut()
            .find(|t| t.id == "v1")
            .expect("v1 track"),
    );
    v1_iso.clips.push(make_media_clip(0, 0.0));
    v1_iso.clips.push(make_media_clip(1, 1.0));
    iso_project.active_grade.lut_path =
        Some("s3://solaris-media/studio/luts/missing.cube".to_string());

    let iso_pid = iso_project.id.clone();
    {
        let mut guard = state.inner.projects.write().await;
        guard.insert(iso_pid.clone(), ProjectEngine::new(iso_project));
    }

    let iso_results = state
        .capture_preview_frames(&iso_pid, vec![0.5, 1.5])
        .await
        .expect("batch call itself must succeed");
    assert_eq!(iso_results.len(), 2);

    // Slot 1 (missing media) must fail with a storage/S3 error
    match &iso_results[1] {
        Err(AgentError::ToolError(msg)) => {
            assert!(
                msg.contains("404") || msg.contains("storage"),
                "expected S3 storage error for missing clip, got: {msg}"
            );
        }
        other => panic!("expected ToolError for missing media frame, got: {other:?}"),
    }

    // Slot 0 (valid media, missing LUT) must NOT fail with an S3/storage error (LUT degrades to None)
    if let Err(AgentError::ToolError(msg)) = &iso_results[0] {
        assert!(
            !msg.contains("404") && !msg.contains("S3 GET"),
            "valid media frame with missing LUT must degrade LUT to None, got: {msg}"
        );
    }

    let _ = fs::remove_dir_all(&dir);
}
