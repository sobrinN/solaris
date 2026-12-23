use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use chrono::Utc;
use serde_json::json;
use solaris_agent_runtime::{SolarisBackend, SwarmRunRequest, run_swarm};
use solaris_core_ir::{
    AspectPreset, AudioSettings, Clip, ClipKind, CommandMeta, MediaAsset,
    MediaIntelligenceManifest, MediaKind, Project, ProjectEngine, TimeSpan, TimelineCommand,
    TranscriptWord, Transform2D, load_project,
};
use solaris_server::{AppState, ServerConfig, build_router, spawn_embedded_handle};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tower::ServiceExt;
use uuid::Uuid;

fn build_heavy_media_project(name: &str) -> Project {
    let mut project = Project::new_default(name, AspectPreset::Vertical9x16);

    // Seed multi-megabyte MediaIntelligenceManifest (~4 MB pretty JSON)
    let waveform_peaks: Vec<f32> = (0..60_000).map(|i| ((i % 100) as f32) / 100.0).collect();
    let transcript: Vec<TranscriptWord> = (0..10_000)
        .map(|i| TranscriptWord {
            word: format!("word{i}"),
            start_sec: i as f64 * 0.25,
            end_sec: (i as f64 + 0.8) * 0.25,
        })
        .collect();
    let silences: Vec<TimeSpan> = (0..10)
        .map(|i| TimeSpan {
            start_sec: i as f64 * 2.0 + 1.0,
            end_sec: i as f64 * 2.0 + 1.5,
        })
        .collect();

    project.media_pool.push(MediaAsset {
        id: "media-vo-heavy".to_string(),
        name: "voiceover_heavy.wav".to_string(),
        kind: MediaKind::Audio,
        role_hint: "voiceover".to_string(),
        path: "/tmp/voiceover_heavy.wav".to_string(),
        added_at: Utc::now(),
        intelligence: std::sync::Arc::new(MediaIntelligenceManifest {
            analyzed: true,
            duration_sec: 22.0,
            waveform_peaks: waveform_peaks.clone(),
            silences: silences.clone(),
            transcript: transcript.clone(),
            has_audio: true,
            ..MediaIntelligenceManifest::default()
        }),
    });

    project.media_pool.push(MediaAsset {
        id: "media-vid-heavy".to_string(),
        name: "aroll_heavy.mp4".to_string(),
        kind: MediaKind::Video,
        role_hint: "a_roll".to_string(),
        path: "/tmp/aroll_heavy.mp4".to_string(),
        added_at: Utc::now(),
        intelligence: std::sync::Arc::new(MediaIntelligenceManifest {
            analyzed: true,
            duration_sec: 22.0,
            width: Some(1080),
            height: Some(1920),
            fps: Some(30.0),
            waveform_peaks,
            silences,
            transcript,
            has_audio: true,
            ..MediaIntelligenceManifest::default()
        }),
    });

    project
}

fn sample_media_clip(idx: usize, media_id: &str) -> Clip {
    Clip {
        id: format!("bench-clip-{idx}"),
        label: format!("Clip {idx}"),
        start_sec: idx as f64 * 0.5,
        duration_sec: 0.45,
        source_in_sec: 0.0,
        transform: Transform2D::default(),
        audio: AudioSettings::default(),
        payload: ClipKind::Media {
            media_id: media_id.to_string(),
            ken_burns: false,
        },
        transition_in: None,
        playback_rate: None,
        speed_ramp: None,
    }
}

fn percentile(sorted_ms: &[f64], p: f64) -> f64 {
    if sorted_ms.is_empty() {
        return 0.0;
    }
    let idx = ((sorted_ms.len() as f64 - 1.0) * p).round() as usize;
    sorted_ms[idx.min(sorted_ms.len() - 1)]
}

#[tokio::test]
async fn burst_50_ops_coalesces_disk_flushes_and_persists_final_revision() {
    let dir = std::env::temp_dir().join(format!("solaris_burst_50_ops_{}", Uuid::new_v4()));
    let state = AppState::initialize(&ServerConfig {
        workspace_dir: dir.clone(),
        ..ServerConfig::default()
    })
    .expect("init state");

    let project = build_heavy_media_project("burst-50-ops");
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

    let flushes_before = state.project_disk_flushes();
    let app = build_router(state.clone());

    for i in 0..50usize {
        let body = serde_json::to_vec(&json!({
            "command": TimelineCommand::PlaceClip {
                track_id: "v1".to_string(),
                clip: sample_media_clip(i, "media-vid-heavy"),
            },
            "meta": CommandMeta::default(),
        }))
        .unwrap();
        let req = Request::builder()
            .method(Method::POST)
            .uri(format!("/api/v1/projects/{pid}/ops"))
            .header("content-type", "application/json")
            .body(Body::from(body))
            .unwrap();
        let resp = app.clone().oneshot(req).await.expect("oneshot");
        assert_eq!(resp.status(), StatusCode::OK);
    }

    let flushes_during_burst = state.project_disk_flushes() - flushes_before;
    assert!(
        flushes_during_burst <= 2,
        "50 rapid ops must coalesce into <= 2 disk flushes during burst, got {flushes_during_burst}"
    );

    // Wait for debounce window (250 ms) + write completion without calling flush_project explicitly.
    let path = state.project_file_path(&pid);
    let mut persisted_rev = 0u64;
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        if let Ok(loaded) = load_project(&path) {
            persisted_rev = loaded.revision;
            if persisted_rev == 50 {
                break;
            }
        }
    }
    assert_eq!(
        persisted_rev, 50,
        "final revision 50 must be persisted to disk after debounce"
    );

    let total_flushes = state.project_disk_flushes() - flushes_before;
    assert!(
        total_flushes <= 2,
        "expected <= 2 total disk flushes after debounce, got {total_flushes}"
    );

    let loaded = load_project(&path).expect("load persisted project");
    let v1_clips = loaded
        .tracks
        .iter()
        .find(|t| t.id == "v1")
        .map_or(0, |t| t.clips.len());
    assert_eq!(v1_clips, 50);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn clean_shutdown_embedded_and_standalone_flushes_dirty_projects() {
    // 1) Embedded server shutdown via EmbeddedServerHandle::shutdown_with_timeout
    let dir_embedded =
        std::env::temp_dir().join(format!("solaris_embedded_flush_{}", Uuid::new_v4()));
    let config = ServerConfig {
        host: "127.0.0.1".to_string(),
        port: 0,
        workspace_dir: dir_embedded.clone(),
        ..ServerConfig::default()
    };
    let (addr, handle) = spawn_embedded_handle(config)
        .await
        .expect("spawn embedded server");

    // Create project via HTTP
    let create_body = serde_json::to_string(&json!({ "name": "embedded-flush-proj" })).unwrap();
    let create_resp = send_http_request(addr, "POST", "/api/v1/projects", Some(&create_body)).await;
    assert!(create_resp.starts_with("HTTP/1.1 201"));
    let created_json: serde_json::Value =
        serde_json::from_str(http_body(&create_resp)).expect("parse created project");
    let pid = created_json["id"].as_str().expect("project id").to_string();

    // Send 3 rapid ops + 1 undo + 1 redo -> final revision = 5
    for i in 0..3usize {
        let op_body = serde_json::to_string(&json!({
            "command": TimelineCommand::PlaceClip {
                track_id: "v1".to_string(),
                clip: sample_media_clip(i, "media-none"),
            },
            "meta": CommandMeta::default(),
        }))
        .unwrap();
        let resp = send_http_request(
            addr,
            "POST",
            &format!("/api/v1/projects/{pid}/ops"),
            Some(&op_body),
        )
        .await;
        assert!(
            resp.starts_with("HTTP/1.1 200"),
            "unexpected op resp: {resp}"
        );
    }
    let undo_resp =
        send_http_request(addr, "POST", &format!("/api/v1/projects/{pid}/undo"), None).await;
    assert!(undo_resp.starts_with("HTTP/1.1 200"));
    let redo_resp =
        send_http_request(addr, "POST", &format!("/api/v1/projects/{pid}/redo"), None).await;
    assert!(redo_resp.starts_with("HTTP/1.1 200"));

    // Immediately shut down before the 250 ms debounce expires
    handle.shutdown_with_timeout(Duration::from_secs(3)).await;

    let disk_path = dir_embedded.join("projects").join(format!("{pid}.json"));
    let reloaded = load_project(&disk_path).expect("reload embedded project after shutdown");
    assert_eq!(reloaded.revision, 5);
    assert_eq!(
        reloaded
            .tracks
            .iter()
            .find(|t| t.id == "v1")
            .map_or(0, |t| t.clips.len()),
        3
    );
    let _ = std::fs::remove_dir_all(&dir_embedded);

    // 2) Standalone shutdown sequence across multiple dirty projects
    let dir_standalone =
        std::env::temp_dir().join(format!("solaris_standalone_flush_{}", Uuid::new_v4()));
    let state = AppState::initialize(&ServerConfig {
        workspace_dir: dir_standalone.clone(),
        ..ServerConfig::default()
    })
    .expect("init standalone state");

    let mut pids = Vec::new();
    for idx in 0..3 {
        let p = state
            .create_project(format!("standalone-{idx}"), None, None, None, None)
            .await
            .expect("create project");
        for c in 0..4usize {
            state
                .apply_op(
                    &p.id,
                    TimelineCommand::PlaceClip {
                        track_id: "v1".to_string(),
                        clip: sample_media_clip(c, "media-none"),
                    },
                    CommandMeta::default(),
                )
                .await
                .expect("apply op");
        }
        pids.push(p.id);
    }

    // Mirror crates/server/src/main.rs shutdown sequence
    state.cancel_all_active_jobs().await;
    state.flush_all_pending_projects().await;
    state
        .wait_for_background_tasks(Duration::from_secs(3))
        .await;

    for pid in &pids {
        let reloaded =
            load_project(&state.project_file_path(pid)).expect("reload standalone project");
        assert_eq!(reloaded.revision, 4);
    }
    let _ = std::fs::remove_dir_all(&dir_standalone);
}

#[tokio::test]
async fn delete_project_while_debounced_save_pending_or_in_flight_never_recreates_file() {
    let dir = std::env::temp_dir().join(format!("solaris_delete_debounced_{}", Uuid::new_v4()));
    let state = AppState::initialize(&ServerConfig {
        workspace_dir: dir.clone(),
        ..ServerConfig::default()
    })
    .expect("init state");

    // Case 1: Delete while debounced save is pending in debounce window
    let p1 = state
        .create_project("delete-pending".to_string(), None, None, None, None)
        .await
        .expect("create p1");
    state
        .apply_op(
            &p1.id,
            TimelineCommand::PlaceClip {
                track_id: "v1".to_string(),
                clip: sample_media_clip(0, "media-none"),
            },
            CommandMeta::default(),
        )
        .await
        .expect("apply op p1");

    let app = build_router(state.clone());
    let del_req = Request::builder()
        .method(Method::DELETE)
        .uri(format!("/api/v1/projects/{}", p1.id))
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(del_req).await.expect("delete p1");
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    assert!(!state.project_file_path(&p1.id).exists());

    // Wait past the 250 ms debounce window to ensure the cancelled worker never recreates it
    tokio::time::sleep(Duration::from_millis(350)).await;
    assert!(
        !state.project_file_path(&p1.id).exists(),
        "debounced worker must not recreate deleted project file"
    );

    // Case 2: Delete while a background write is queued behind io_lock (simulating in-flight save)
    let p2 = state
        .create_project("delete-inflight".to_string(), None, None, None, None)
        .await
        .expect("create p2");
    let lock_p2 = state.project_persist_lock(&p2.id);
    let io_lock_p2 = lock_p2.lock().await.io_lock.clone();
    let io_guard = io_lock_p2.lock().await;

    state
        .apply_op(
            &p2.id,
            TimelineCommand::PlaceClip {
                track_id: "v1".to_string(),
                clip: sample_media_clip(1, "media-none"),
            },
            CommandMeta::default(),
        )
        .await
        .expect("apply op p2");

    // Trigger immediate flush so worker advances to waiting on io_lock
    let state_flush = state.clone();
    let pid2_flush = p2.id.clone();
    let flush_task = tokio::spawn(async move {
        state_flush.flush_project(&pid2_flush).await;
    });
    tokio::time::sleep(Duration::from_millis(30)).await;

    let state_del = state.clone();
    let pid2_del = p2.id.clone();
    let del_task = tokio::spawn(async move {
        state_del.delete_project_file_locked(&pid2_del).await;
    });
    tokio::time::sleep(Duration::from_millis(30)).await;

    drop(io_guard);
    flush_task.await.expect("flush task");
    del_task.await.expect("delete task");

    assert!(
        !state.project_file_path(&p2.id).exists(),
        "in-flight background save must not leave projects/<id>.json behind after delete"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn foreground_update_brand_never_overwritten_by_stale_background_snapshot() {
    let dir = std::env::temp_dir().join(format!("solaris_brand_stale_guard_{}", Uuid::new_v4()));
    let state = AppState::initialize(&ServerConfig {
        workspace_dir: dir.clone(),
        ..ServerConfig::default()
    })
    .expect("init state");

    let app = build_router(state.clone());

    // Case 1: Stale background snapshot is pending in the debounce queue when foreground update_brand runs.
    let mut stale_pending = state
        .inner
        .brands
        .read()
        .await
        .get("solaris-default")
        .expect("default brand")
        .clone();
    stale_pending.name = "Stale Pending Snapshot".to_string();
    let rev1 = state.next_brand_revision("solaris-default");
    let lock = state.brand_persist_lock("solaris-default");
    state
        .enqueue_brand_persist(lock.clone(), Arc::new(stale_pending.clone()), rev1)
        .await;

    let mut fg_brand = stale_pending.clone();
    fg_brand.name = "Foreground Edit Wins".to_string();
    let put_req = Request::builder()
        .method(Method::PUT)
        .uri("/api/v1/brands/solaris-default")
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_vec(&fg_brand).unwrap()))
        .unwrap();
    let resp = app.clone().oneshot(put_req).await.expect("put brand");
    assert_eq!(resp.status(), StatusCode::OK);

    // Case 2: An even older/stale background snapshot arrives AFTER foreground update_brand persisted.
    state
        .enqueue_brand_persist(lock.clone(), Arc::new(stale_pending), rev1)
        .await;
    state.flush_brand("solaris-default").await;
    tokio::time::sleep(Duration::from_millis(320)).await;

    let raw =
        std::fs::read_to_string(state.brand_file_path("solaris-default")).expect("read brand file");
    let reloaded: solaris_core_ir::BrandPlaybook =
        serde_json::from_str(&raw).expect("parse brand file");
    assert_eq!(
        reloaded.name, "Foreground Edit Wins",
        "stale background snapshot must never overwrite foreground update_brand"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn graceful_shutdown_flushes_pending_project_and_brand_snapshots() {
    let dir = std::env::temp_dir().join(format!(
        "solaris_shutdown_project_and_brand_{}",
        Uuid::new_v4()
    ));
    let state = AppState::initialize(&ServerConfig {
        workspace_dir: dir.clone(),
        ..ServerConfig::default()
    })
    .expect("init state");

    let proj = state
        .create_project("shutdown-proj".to_string(), None, None, None, None)
        .await
        .expect("create project");
    state
        .apply_op(
            &proj.id,
            TimelineCommand::PlaceClip {
                track_id: "v1".to_string(),
                clip: sample_media_clip(0, "media-none"),
            },
            CommandMeta::default(),
        )
        .await
        .expect("apply op");

    // Enqueue pending debounced updates for two independent brands.
    for (brand_id, brand_name) in [
        ("solaris-default", "Shutdown Default Brand"),
        ("brand-secondary", "Shutdown Secondary Brand"),
    ] {
        let mut brand = solaris_core_ir::BrandPlaybook::solaris_default();
        brand.id = brand_id.to_string();
        brand.name = brand_name.to_string();
        let (snap, lock, rev) = {
            let mut guard = state.inner.brands.write().await;
            guard.insert(brand_id.to_string(), brand.clone());
            let rev = state.next_brand_revision(brand_id);
            let lock = state.brand_persist_lock(brand_id);
            (Arc::new(brand), lock, rev)
        };
        state.enqueue_brand_persist(lock, snap, rev).await;
    }

    // Mirror crates/server/src/main.rs shutdown sequence before the 250 ms debounce expires.
    state.cancel_all_active_jobs().await;
    state.flush_all_pending_projects().await;
    state.flush_all_pending_brands().await;
    state
        .wait_for_background_tasks(Duration::from_secs(3))
        .await;

    let reloaded_proj =
        load_project(&state.project_file_path(&proj.id)).expect("reload project after shutdown");
    assert_eq!(reloaded_proj.revision, 1);

    for (brand_id, expected_name) in [
        ("solaris-default", "Shutdown Default Brand"),
        ("brand-secondary", "Shutdown Secondary Brand"),
    ] {
        let raw = std::fs::read_to_string(state.brand_file_path(brand_id))
            .expect("read brand after shutdown");
        let reloaded_brand: solaris_core_ir::BrandPlaybook =
            serde_json::from_str(&raw).expect("parse brand after shutdown");
        assert_eq!(reloaded_brand.name, expected_name);
    }

    let _ = std::fs::remove_dir_all(&dir);
}

async fn send_http_request(
    addr: std::net::SocketAddr,
    method: &str,
    path: &str,
    body: Option<&str>,
) -> String {
    let mut stream = TcpStream::connect(addr).await.expect("connect");
    let payload = body.unwrap_or("");
    let req = if body.is_some() {
        format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
            payload.len()
        )
    } else {
        format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
    };
    stream.write_all(req.as_bytes()).await.expect("write req");
    let mut resp = String::new();
    stream.read_to_string(&mut resp).await.expect("read resp");
    resp
}

fn http_body(resp: &str) -> &str {
    resp.split_once("\r\n\r\n").map_or("", |(_, body)| body)
}

#[tokio::test]
#[ignore = "benchmark: run with --ignored --nocapture"]
async fn bench_50_ops_and_deterministic_spine() {
    let dir = std::env::temp_dir().join(format!("solaris_bench_coalesce_{}", Uuid::new_v4()));
    let state = AppState::initialize(&ServerConfig {
        workspace_dir: dir.clone(),
        ..ServerConfig::default()
    })
    .expect("init state");

    // 1) 50 sequential POST /api/v1/projects/{id}/ops on a multi-MB project
    let project = build_heavy_media_project("bench-50-ops");
    let json_bytes = serde_json::to_string_pretty(&project).unwrap().len();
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

    let ops_flushes_before = state.project_disk_flushes();
    let app = build_router(state.clone());
    let mut latencies_ms = Vec::with_capacity(50);
    let burst_start = Instant::now();
    for i in 0..50usize {
        let body = serde_json::to_vec(&json!({
            "command": TimelineCommand::PlaceClip {
                track_id: "v1".to_string(),
                clip: sample_media_clip(i, "media-vid-heavy"),
            },
            "meta": CommandMeta::default(),
        }))
        .unwrap();
        let req = Request::builder()
            .method(Method::POST)
            .uri(format!("/api/v1/projects/{pid}/ops"))
            .header("content-type", "application/json")
            .body(Body::from(body))
            .unwrap();
        let t0 = Instant::now();
        let resp = app.clone().oneshot(req).await.expect("oneshot");
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(resp.status(), StatusCode::OK);
        latencies_ms.push(elapsed_ms);
    }
    let burst_wall_ms = burst_start.elapsed().as_secs_f64() * 1000.0;
    let ops_flushes_during = state.project_disk_flushes() - ops_flushes_before;
    state.flush_project(&pid).await;
    let ops_flushes_after_flush = state.project_disk_flushes() - ops_flushes_before;
    latencies_ms.sort_by(|a, b| a.total_cmp(b));
    let p50 = percentile(&latencies_ms, 0.50);
    let p95 = percentile(&latencies_ms, 0.95);

    // 2) Deterministic swarm spine run on a fresh multi-MB project with cuts
    let swarm_proj = build_heavy_media_project("bench-swarm-spine");
    let swarm_pid = swarm_proj.id.clone();
    state
        .persist_project_locked(Arc::new(swarm_proj.clone()))
        .await;
    state
        .inner
        .projects
        .write()
        .await
        .insert(swarm_pid.clone(), ProjectEngine::new(swarm_proj));

    let swarm_flushes_before = state.project_disk_flushes();
    let backend: Arc<dyn SolarisBackend> = Arc::new(state.clone());
    let cancel = tokio_util::sync::CancellationToken::new();
    let swarm_start = Instant::now();
    let run_status = run_swarm(
        backend,
        state.inner.openrouter.clone(),
        state.inner.model_advisor.clone(),
        swarm_pid.clone(),
        Uuid::new_v4().to_string(),
        SwarmRunRequest {
            prompt: "Cut silences and tighten the pacing for a snappy short".to_string(),
            model_override: None,
            allow_local_fallback: true,
            max_turns_per_worker: None,
            skip_qa: true,
            approved_plan: None,
            mode: Default::default(),
            selected_clip_ids: Vec::new(),
            playhead_sec: None,
            conversation_history: Vec::new(),
        },
        cancel,
        |_| {},
    )
    .await;
    let swarm_wall_ms = swarm_start.elapsed().as_secs_f64() * 1000.0;
    let swarm_flushes_during = state.project_disk_flushes() - swarm_flushes_before;
    state.flush_project(&swarm_pid).await;
    let swarm_flushes_after_flush = state.project_disk_flushes() - swarm_flushes_before;

    let live_swarm = state
        .inner
        .projects
        .read()
        .await
        .get(&swarm_pid)
        .unwrap()
        .project()
        .clone();
    let a1_clips = live_swarm
        .tracks
        .iter()
        .find(|t| t.id == "a1")
        .map_or(0, |t| t.clips.len());
    let v1_clips = live_swarm
        .tracks
        .iter()
        .find(|t| t.id == "v1")
        .map_or(0, |t| t.clips.len());

    println!(
        "BENCH_RESULT: project_json_kb={:.1} ops_p50_ms={:.2} ops_p95_ms={:.2} ops_wall_ms={:.2} ops_flushes_during={} ops_flushes_total={} swarm_wall_ms={:.2} swarm_flushes_during={} swarm_flushes_total={} swarm_state={:?} swarm_ops={} a1_clips={} v1_clips={}",
        json_bytes as f64 / 1024.0,
        p50,
        p95,
        burst_wall_ms,
        ops_flushes_during,
        ops_flushes_after_flush,
        swarm_wall_ms,
        swarm_flushes_during,
        swarm_flushes_after_flush,
        run_status.state,
        run_status.ops_committed,
        a1_clips,
        v1_clips,
    );

    let _ = std::fs::remove_dir_all(&dir);
}
