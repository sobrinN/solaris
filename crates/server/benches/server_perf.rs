use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use chrono::Utc;
use solaris_agent_runtime::SolarisBackend;
use solaris_core_ir::{
    AspectPreset, AudioSettings, Clip, ClipKind, CommandMeta, MediaAsset,
    MediaIntelligenceManifest, MediaKind, Project, ProjectEngine, TimelineCommand, TranscriptWord,
    Transform2D,
};
use solaris_server::{AppState, ServerConfig};

struct CountingAlloc;

static ALLOC_COUNT: AtomicU64 = AtomicU64::new(0);
static ALLOC_BYTES: AtomicU64 = AtomicU64::new(0);

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
        ALLOC_BYTES.fetch_add(layout.size() as u64, Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
        ALLOC_BYTES.fetch_add(new_size as u64, Ordering::Relaxed);
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

fn reset_counters() {
    ALLOC_COUNT.store(0, Ordering::SeqCst);
    ALLOC_BYTES.store(0, Ordering::SeqCst);
}

fn read_counters() -> (u64, u64) {
    (
        ALLOC_COUNT.load(Ordering::SeqCst),
        ALLOC_BYTES.load(Ordering::SeqCst),
    )
}

fn build_analyzed_asset(idx: usize) -> MediaAsset {
    let waveform_peaks: Vec<f32> = (0..10_000).map(|i| (i % 100) as f32 / 100.0).collect();
    let transcript: Vec<TranscriptWord> = (0..1_000)
        .map(|i| TranscriptWord {
            word: format!("word_{idx}_{i}"),
            start_sec: i as f64 * 0.25,
            end_sec: i as f64 * 0.25 + 0.2,
        })
        .collect();
    MediaAsset {
        id: format!("media-{idx:03}"),
        name: format!("clip_{idx:03}.mp4"),
        kind: MediaKind::Video,
        role_hint: "a_roll".to_string(),
        path: format!("/tmp/clip_{idx:03}.mp4"),
        added_at: Utc::now(),
        intelligence: MediaIntelligenceManifest {
            analyzed: true,
            duration_sec: 250.0,
            width: Some(1920),
            height: Some(1080),
            fps: Some(30.0),
            codec: Some("h264".to_string()),
            waveform_peaks,
            transcript,
            has_audio: true,
            ..Default::default()
        },
    }
}

fn build_rich_project(asset_count: usize) -> Project {
    let mut project = Project::new_default("server_bench", AspectPreset::Landscape16x9);
    for idx in 0..asset_count {
        project.media_pool.push(build_analyzed_asset(idx));
    }
    project
}

fn main() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");

    rt.block_on(async {
        let dir = std::env::temp_dir().join(format!(
            "solaris_server_bench_{}",
            uuid::Uuid::new_v4()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let state = AppState::initialize(&ServerConfig {
            workspace_dir: dir.clone(),
            ..ServerConfig::default()
        })
        .expect("init state");

        let project = build_rich_project(20);
        let pid = project.id.clone();
        {
            let mut guard = state.inner.projects.write().await;
            guard.insert(pid.clone(), ProjectEngine::new(project));
        }

        // Seed initial clip
        state
            .apply_op(
                &pid,
                TimelineCommand::PlaceClip {
                    track_id: "v1".to_string(),
                    clip: Clip {
                        id: "c_srv".to_string(),
                        label: "Server Bench Clip".to_string(),
                        start_sec: 0.0,
                        duration_sec: 20.0,
                        source_in_sec: 0.0,
                        transform: Transform2D::default(),
                        audio: AudioSettings::default(),
                        payload: ClipKind::Media {
                            media_id: "media-000".to_string(),
                            ken_burns: false,
                        },
                        transition_in: None,
                        playback_rate: None,
                        speed_ramp: None,
                    },
                },
                CommandMeta::default(),
            )
            .await
            .expect("seed clip");

        // 1. 100 edits via AgentBackend::apply_op (includes lock + event emit + persist)
        reset_counters();
        let start_edits = Instant::now();
        for i in 0..100 {
            let _ = state
                .apply_op(
                    &pid,
                    TimelineCommand::TrimClip {
                        track_id: "v1".to_string(),
                        clip_id: "c_srv".to_string(),
                        new_start_sec: Some((i % 5) as f64 * 0.1),
                        new_duration_sec: Some(10.0 + (i % 10) as f64 * 0.25),
                        new_source_in_sec: None,
                    },
                    CommandMeta::default(),
                )
                .await
                .expect("apply_op");
        }
        let elapsed_edits = start_edits.elapsed();
        let (allocs_edits, bytes_edits) = read_counters();

        println!(
            "[server] 100 apply_op calls (20 analyzed assets, 10k peaks + 1k words each): {:.2} ms | allocs={} | bytes={:.2} MiB",
            elapsed_edits.as_secs_f64() * 1000.0,
            allocs_edits,
            bytes_edits as f64 / (1024.0 * 1024.0)
        );

        // 2. 50-file bulk import via AgentBackend::import_media_paths
        let import_dir = dir.join("uploads").join("bulk_bench");
        std::fs::create_dir_all(&import_dir).expect("create import dir");
        let mut paths = Vec::with_capacity(50);
        for i in 0..50 {
            let file_path = import_dir.join(format!("img_{i:03}.png"));
            std::fs::write(&file_path, b"not-a-real-png").expect("write temp file");
            paths.push((file_path.to_string_lossy().to_string(), Some("b_roll".to_string())));
        }

        reset_counters();
        let start_import = Instant::now();
        let imported = state
            .import_media_paths(&pid, paths)
            .await
            .expect("import_media_paths");
        let elapsed_import = start_import.elapsed();
        let (allocs_import, bytes_import) = read_counters();
        assert_eq!(imported.len(), 50);

        println!(
            "[server] 50-file bulk import_media_paths (onto 20-asset project): {:.2} ms | allocs={} | bytes={:.2} MiB",
            elapsed_import.as_secs_f64() * 1000.0,
            allocs_import,
            bytes_import as f64 / (1024.0 * 1024.0)
        );

        let _ = std::fs::remove_dir_all(&dir);
    });
}
