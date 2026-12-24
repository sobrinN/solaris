use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use chrono::Utc;
use solaris_agent_runtime::SolarisBackend;
use solaris_core_ir::{
    AspectPreset, AudioSettings, BrandPlaybook, BrandReferenceAsset, BrandReferenceKind, Clip,
    ClipKind, CommandMeta, MediaAsset, MediaIntelligenceManifest, MediaKind, Project,
    ProjectEngine, TimelineCommand, TranscriptWord, Transform2D,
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
        intelligence: std::sync::Arc::new(MediaIntelligenceManifest {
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
        }),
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

        // 3. Repeated load_brand_render_context & load_brand_fonts with multi-megabyte brand fonts
        let font_dir = dir.join("brands_media").join("bench-brand");
        std::fs::create_dir_all(&font_dir).expect("create font dir");
        let font_a = font_dir.join("DisplayHeavy.ttf");
        let font_b = font_dir.join("BodyRegular.woff2");
        let payload_a = vec![0x41u8; 4 * 1024 * 1024];
        let payload_b = vec![0x42u8; 4 * 1024 * 1024];
        std::fs::write(&font_a, &payload_a).expect("write font_a");
        std::fs::write(&font_b, &payload_b).expect("write font_b");

        let mut brand = BrandPlaybook::solaris_default();
        brand.id = "bench-brand".to_string();
        brand.name = "Bench Brand".to_string();
        brand.reference_media = vec![
            BrandReferenceAsset {
                id: "font-a".to_string(),
                name: "DisplayHeavy.ttf".to_string(),
                kind: BrandReferenceKind::Font,
                path: font_a.to_string_lossy().to_string(),
                notes: String::new(),
                added_at: Utc::now(),
                intelligence: MediaIntelligenceManifest::default(),
            },
            BrandReferenceAsset {
                id: "font-b".to_string(),
                name: "BodyRegular.woff2".to_string(),
                kind: BrandReferenceKind::Font,
                path: font_b.to_string_lossy().to_string(),
                notes: String::new(),
                added_at: Utc::now(),
                intelligence: MediaIntelligenceManifest::default(),
            },
        ];
        {
            let mut guard = state.inner.brands.write().await;
            guard.insert(brand.id.clone(), brand);
        }

        // Cold call
        reset_counters();
        let disk_loads_before_cold = state.brand_font_disk_loads();
        let cold_start = Instant::now();
        let (_, _, cold_fonts) = state.load_brand_render_context("bench-brand").await;
        let cold_ms = cold_start.elapsed().as_secs_f64() * 1000.0;
        let cold_disk_loads = state.brand_font_disk_loads() - disk_loads_before_cold;
        let (cold_allocs, cold_bytes) = read_counters();
        assert_eq!(cold_fonts.len(), 2);
        assert_eq!(cold_disk_loads, 2);

        // 20 repeated warm calls
        reset_counters();
        let disk_loads_before_warm = state.brand_font_disk_loads();
        let mut warm_latencies_ms = Vec::with_capacity(20);
        for _ in 0..20 {
            let t0 = Instant::now();
            let fonts = state
                .load_brand_fonts("bench-brand")
                .await
                .expect("load_brand_fonts");
            warm_latencies_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
            assert_eq!(fonts.len(), 2);
        }
        let warm_disk_loads = state.brand_font_disk_loads() - disk_loads_before_warm;
        let (warm_allocs, warm_bytes) = read_counters();
        assert_eq!(warm_disk_loads, 0);
        warm_latencies_ms.sort_by(|a, b| a.total_cmp(b));
        let p50 = warm_latencies_ms[warm_latencies_ms.len() / 2];
        let p95 = warm_latencies_ms[(warm_latencies_ms.len() * 95) / 100];

        println!(
            "[server] brand fonts cold load (2x4 MiB): {:.2} ms | disk_loads={} | allocs={} | bytes={:.2} MiB",
            cold_ms,
            cold_disk_loads,
            cold_allocs,
            cold_bytes as f64 / (1024.0 * 1024.0)
        );
        println!(
            "[server] brand fonts 20x warm calls (2x4 MiB): p50={:.2} ms | p95={:.2} ms | disk_loads={} | allocs={} | bytes={:.2} MiB",
            p50,
            p95,
            warm_disk_loads,
            warm_allocs,
            warm_bytes as f64 / (1024.0 * 1024.0)
        );

        // 4. Ephemeral auth token verification & revocation at full map caps
        //    (256 sessions, 256 media tickets, 512 GFX sandbox tokens)
        const FULL_SESSIONS: usize = 256;
        const FULL_MEDIA_TICKETS: usize = 256;
        const FULL_GFX_TOKENS: usize = 512;
        const AUTH_ITERS: usize = 500;

        let mut sessions = Vec::with_capacity(FULL_SESSIONS);
        for _ in 0..FULL_SESSIONS {
            sessions.push(state.issue_session_id().await);
        }
        let mut media_tickets = Vec::with_capacity(FULL_MEDIA_TICKETS);
        for i in 0..FULL_MEDIA_TICKETS {
            media_tickets.push(
                state
                    .issue_media_ticket(Some(sessions[i % FULL_SESSIONS].clone()))
                    .await,
            );
        }
        let mut gfx_tokens = Vec::with_capacity(FULL_GFX_TOKENS);
        for i in 0..FULL_GFX_TOKENS {
            let (tok, _) = state
                .issue_gfx_sandbox_token("bench-sandbox", Some(sessions[i % FULL_SESSIONS].clone()))
                .await;
            gfx_tokens.push(tok);
        }

        let hit_session = sessions[FULL_SESSIONS / 2].clone();
        let hit_ticket = media_tickets[FULL_MEDIA_TICKETS / 2].clone();
        let hit_gfx = gfx_tokens[FULL_GFX_TOKENS / 2].clone();
        let miss_token = "nonexistent-ephemeral-token-value-for-benchmark";

        reset_counters();
        let t_sess_hit = Instant::now();
        for _ in 0..AUTH_ITERS {
            assert!(state.verify_session_id(&hit_session).await);
        }
        let sess_hit_us = t_sess_hit.elapsed().as_secs_f64() * 1_000_000.0 / AUTH_ITERS as f64;

        let t_sess_miss = Instant::now();
        for _ in 0..AUTH_ITERS {
            assert!(!state.verify_session_id(miss_token).await);
        }
        let sess_miss_us = t_sess_miss.elapsed().as_secs_f64() * 1_000_000.0 / AUTH_ITERS as f64;

        let t_ticket_hit = Instant::now();
        for _ in 0..AUTH_ITERS {
            assert!(state.verify_media_ticket(&hit_ticket).await);
        }
        let ticket_hit_us =
            t_ticket_hit.elapsed().as_secs_f64() * 1_000_000.0 / AUTH_ITERS as f64;

        let t_ticket_miss = Instant::now();
        for _ in 0..AUTH_ITERS {
            assert!(!state.verify_media_ticket(miss_token).await);
        }
        let ticket_miss_us =
            t_ticket_miss.elapsed().as_secs_f64() * 1_000_000.0 / AUTH_ITERS as f64;

        let t_gfx_hit = Instant::now();
        for _ in 0..AUTH_ITERS {
            assert!(state.verify_gfx_sandbox_token("bench-sandbox", &hit_gfx).await);
        }
        let gfx_hit_us = t_gfx_hit.elapsed().as_secs_f64() * 1_000_000.0 / AUTH_ITERS as f64;

        let t_gfx_miss = Instant::now();
        for _ in 0..AUTH_ITERS {
            assert!(!state.verify_gfx_sandbox_token("bench-sandbox", miss_token).await);
        }
        let gfx_miss_us = t_gfx_miss.elapsed().as_secs_f64() * 1_000_000.0 / AUTH_ITERS as f64;

        let t_revoke_miss = Instant::now();
        for _ in 0..50 {
            state.revoke_session_id(miss_token).await;
        }
        let revoke_miss_us = t_revoke_miss.elapsed().as_secs_f64() * 1_000_000.0 / 50.0;

        let mut revoke_hit_total_us = 0.0;
        for sid in sessions.iter().take(50) {
            let t0 = Instant::now();
            state.revoke_session_id(sid).await;
            revoke_hit_total_us += t0.elapsed().as_secs_f64() * 1_000_000.0;
            // Re-populate one session, one ticket, and two gfx tokens to keep maps near full cap
            let replacement = state.issue_session_id().await;
            let _ = state.issue_media_ticket(Some(replacement.clone())).await;
            let _ = state
                .issue_gfx_sandbox_token("bench-sandbox", Some(replacement.clone()))
                .await;
            let _ = state
                .issue_gfx_sandbox_token("bench-sandbox", Some(replacement))
                .await;
        }
        let revoke_hit_us = revoke_hit_total_us / 50.0;

        println!(
            "[server] auth tokens @ full cap (256 sess / 256 ticket / 512 gfx): \
             sess_hit={sess_hit_us:.2} us | sess_miss={sess_miss_us:.2} us | \
             ticket_hit={ticket_hit_us:.2} us | ticket_miss={ticket_miss_us:.2} us | \
             gfx_hit={gfx_hit_us:.2} us | gfx_miss={gfx_miss_us:.2} us | \
             revoke_hit={revoke_hit_us:.2} us | revoke_miss={revoke_miss_us:.2} us"
        );

        let _ = std::fs::remove_dir_all(&dir);
    });
}
